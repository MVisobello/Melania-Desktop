//! Opt-in rootless XWayland bridge for the nested compositor only.
//! X11 applications share the nested Space and surface renderer. This does
//! not enable XWayland on DRM/KMS or grant access to the host X11 display.
use super::{Melania,ManagedWindow,ActiveInteraction};
use melania_core::{Rect as CoreRect,interaction::{Edges,Interaction,Operation}};
use calloop::EventLoop;
use smithay::{
    desktop::Window,
    reexports::wayland_server::{DisplayHandle,protocol::wl_surface::WlSurface},
    utils::{Logical,Rectangle},
    wayland::{
        xwayland_shell::{XWaylandShellHandler,XWaylandShellState},
        selection::{SelectionTarget,SelectionSource,data_device::{
            set_data_device_selection,clear_data_device_selection,
            current_data_device_selection_userdata,request_data_device_client_selection,
        }},
    },
    xwayland::{X11Surface,X11Wm,XWayland,XWaylandEvent,XwmHandler,
        xwm::{XwmId,Reorder,ResizeEdge,X11Window}},
};
use std::{error::Error,process::Stdio,os::fd::OwnedFd};

pub(super) fn start(display:&DisplayHandle)
    ->Result<Option<EventLoop<'static,Melania>>,Box<dyn Error>>
{
    if std::env::var("MELANIA_NESTED_XWAYLAND").as_deref()!=Ok("1") {
        return Ok(None);
    }
    let events=EventLoop::<Melania>::try_new()?;
    let handle=events.handle();
    let wm_handle=handle.clone();
    let (server,client)=XWayland::spawn(display,None,
        std::iter::empty::<(&str,&str)>(),false,
        Stdio::null(),Stdio::inherit(),|_|{})?;
    handle.insert_source(server,move |event,_,state|{
        match event {
            XWaylandEvent::Ready{x11_socket,display_number}=>{
                match X11Wm::start_wm(wm_handle.clone(),x11_socket,client.clone()) {
                    Ok(wm)=>{
                        state.xwm=Some(wm);
                        state.x11_loop=Some(wm_handle.clone());
                        state.x11_display=Some(display_number);
                        println!("MELANIA_XWAYLAND_READY DISPLAY=:{display_number}");
                    },
                    Err(error)=>eprintln!("Melania XWayland WM startup failed: {error}"),
                }
            },
            XWaylandEvent::Error=>eprintln!("Melania XWayland server startup failed"),
        }
    }).map_err(|error|error.error)?;
    Ok(Some(events))
}

/// Initially expose only text clipboard formats. No arbitrary file or
/// image selections are proxied until their resource limits are tested.
fn text_mimes(types:Vec<String>)->Vec<String> {
    let mut allowed=Vec::new();
    for mime in types {
        if matches!(mime.as_str(),"text/plain"|"text/plain;charset=utf-8") &&
            !allowed.contains(&mime) {allowed.push(mime);}
    }
    allowed
}

impl Melania {
    fn x11_clipboard_focused(&self,xwm:XwmId)->bool {
        if self.x11_display.is_none() ||
            !self.xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {return false;}
        let focus=self.seat.get_keyboard().and_then(|keyboard|keyboard.current_focus());
        self.managed.iter().any(|w|w.window.x11_surface().is_some() &&
            !w.minimized && self.workspaces.is_visible(w.id) &&
            focus.as_ref()==Some(&w.surface))
    }

    pub(super) fn publish_wayland_clipboard(&mut self,ty:SelectionTarget,
        source:Option<SelectionSource>) {
        if ty!=SelectionTarget::Clipboard {return;}
        self.x11_clipboard_mimes.clear();
        let mimes=source.map(|source|text_mimes(source.mime_types()))
            .filter(|mimes|!mimes.is_empty());
        if let Some(wm)=self.xwm.as_mut() {
            if let Err(error)=wm.new_selection(ty,mimes) {
                eprintln!("Melania X11 clipboard announcement: {error}");
            }
        }
    }

    pub(super) fn read_x11_clipboard(&mut self,ty:SelectionTarget,mime:String,fd:OwnedFd) {
        if ty!=SelectionTarget::Clipboard || !self.x11_clipboard_mimes.contains(&mime) ||
            self.x11_display.is_none() {return;}
        if let (Some(wm),Some(handle))=(self.xwm.as_mut(),self.x11_loop.clone()) {
            if let Err(error)=wm.send_selection(ty,mime,fd,handle) {
                eprintln!("Melania X11 clipboard transfer: {error}");
            }
        }
    }

    fn clear_x11_clipboard(&mut self) {
        // Only clear our own compositor proxy. A later Wayland client
        // selection must survive an old X11 owner disappearing.
        if !self.x11_clipboard_mimes.is_empty() &&
            current_data_device_selection_userdata(&self.seat).is_some() {
            clear_data_device_selection(&self.display,&self.seat);
        }
        self.x11_clipboard_mimes.clear();
    }

    fn map_x11(&mut self,x11:X11Surface,surface:Option<WlSurface>) {
        if !x11.alive() || !x11.is_mapped() {return;}
        let Some(surface)=surface.or_else(||x11.wl_surface()) else{return;};
        if self.managed.iter().any(|w|w.window.x11_surface()==Some(&x11)) ||
            self.space.elements().any(|w|w.x11_surface()==Some(&x11)) {return;}
        let geo=x11.geometry();
        let window=Window::new_x11_window(x11.clone());
        let origin=(geo.loc.x,geo.loc.y);
        if x11.is_override_redirect() {
            self.space.map_element(window,origin,true);
        } else {
            if self.managed.len()>=96 {let _=x11.set_mapped(false);return;}
            let id=self.next_window_id;
            let Some(next)=id.checked_add(1) else{return;};
            if self.workspaces.register(id).is_err() {return;}
            self.next_window_id=next;
            self.space.map_element(window.clone(),origin,true);
            self.managed.push(ManagedWindow{id,window,surface,minimized:false,
                saved_position:origin,restore_geometry:None,initial_fit_pending:false});
        }
        self.visual_dirty=true;
        println!("MELANIA_X11_WINDOW_MAPPED={}",x11.window_id());
    }

    fn begin_x11_interaction(&mut self,xwm:XwmId,x11:&X11Surface,button:u32,op:Operation) {
        // X11 _NET_WM_MOVERESIZE carries a button but no Wayland serial.
        // Consume an actual held compositor press on this exact surface.
        // Reject synthetic, stale, background or other-window requests.
        if button!=1 || !self.x11_left_button_held || self.interaction.is_some() ||
            !self.x11_clipboard_focused(xwm) || x11.is_override_redirect() {return;}
        let Some(surface)=x11.wl_surface() else{return;};
        if !self.last_press.as_ref().is_some_and(|press|press.surface==surface) {return;}
        let Some(managed)=self.managed.iter().find(|w|w.surface==surface &&
            !w.minimized && self.workspaces.is_visible(w.id) &&
            w.restore_geometry.is_none()) else{return;};
        let Some(position)=self.space.element_location(&managed.window) else{return;};
        let size=managed.window.geometry().size;
        if size.w<=0 || size.h<=0 {return;}
        let rect=CoreRect{x:position.x,y:position.y,width:size.w as u32,height:size.h as u32};
        let location=self.seat.get_pointer().expect("pointer").current_location();
        self.last_press=None;
        self.interaction=Some(ActiveInteraction{surface,
            model:Interaction::new(rect,(location.x,location.y),op)});
    }

    fn remove_x11(&mut self,x11:&X11Surface) {
        let element=self.space.elements().find(|w|w.x11_surface()==Some(x11)).cloned();
        if let Some(window)=element {self.space.unmap_elem(&window);}
        if let Some(index)=self.managed.iter().position(|w|w.window.x11_surface()==Some(x11)) {
            let removed=self.managed.remove(index);
            if self.interaction.as_ref().is_some_and(|grab|grab.surface==removed.surface) {
                self.interaction=None;
            }
            self.workspaces.forget(removed.id);
            self.refocus_after_departure(removed.id,&removed.surface);
        }
        self.visual_dirty=true;
    }

    pub(super) fn sync_x11_focus(&mut self,focus:Option<&WlSurface>) {
        let mut raised=None;
        for managed in &self.managed {
            if let Some(x11)=managed.window.x11_surface() {
                let active=focus==Some(&managed.surface) && !managed.minimized;
                let _=x11.set_activated(active);
                if active {raised=Some(x11.clone());}
            }
        }
        if let (Some(wm),Some(x11))=(self.xwm.as_mut(),raised) {
            let _=wm.raise_window(&x11);
        }
    }
}

impl XWaylandShellHandler for Melania {
    fn xwayland_shell_state(&mut self)->&mut XWaylandShellState {
        &mut self.xwayland_shell
    }
    fn surface_associated(&mut self,_:XwmId,surface:WlSurface,x11:X11Surface) {
        self.map_x11(x11,Some(surface));
    }
}
smithay::delegate_xwayland_shell!(Melania);

impl XwmHandler for Melania {
    fn xwm_state(&mut self,_:XwmId)->&mut X11Wm {
        self.xwm.as_mut().expect("active XWayland window manager")
    }
    fn new_window(&mut self,_:XwmId,_:X11Surface) {}
    fn new_override_redirect_window(&mut self,_:XwmId,_:X11Surface) {}
    fn map_window_request(&mut self,_:XwmId,window:X11Surface) {
        if window.set_mapped(true).is_ok() {self.map_x11(window,None);}
    }
    fn map_window_notify(&mut self,_:XwmId,window:X11Surface) {
        self.map_x11(window,None);
    }
    fn mapped_override_redirect_window(&mut self,_:XwmId,window:X11Surface) {
        self.map_x11(window,None);
    }
    fn unmapped_window(&mut self,_:XwmId,window:X11Surface) {
        self.remove_x11(&window);
    }
    fn destroyed_window(&mut self,_:XwmId,window:X11Surface) {
        self.remove_x11(&window);
    }
    fn configure_request(&mut self,_:XwmId,window:X11Surface,
        x:Option<i32>,y:Option<i32>,w:Option<u32>,h:Option<u32>,_:Option<Reorder>)
    {
        if window.is_override_redirect() {return;}
        let mut geo=window.geometry();
        if let Some(x)=x {geo.loc.x=x.clamp(-16384,16384);}
        if let Some(y)=y {geo.loc.y=y.clamp(-16384,16384);}
        if let Some(w)=w {geo.size.w=w.clamp(1,8192) as i32;}
        if let Some(h)=h {geo.size.h=h.clamp(1,8192) as i32;}
        let _=window.configure(geo);
    }
    fn configure_notify(&mut self,_:XwmId,window:X11Surface,
        geometry:Rectangle<i32,Logical>,_:Option<X11Window>)
    {
        // A configure notification must never restore a minimized window
        // or move it back onto the active workspace without user action.
        if let Some(managed)=self.managed.iter_mut().find(|w|w.window.x11_surface()==Some(&window)) {
            managed.saved_position=(geometry.loc.x,geometry.loc.y);
            if managed.minimized || !self.workspaces.is_visible(managed.id) {return;}
        }
        let mapped=self.space.elements().find(|w|w.x11_surface()==Some(&window)).cloned();
        if let Some(element)=mapped {
            self.space.map_element(element,geometry.loc,false);
            self.visual_dirty=true;
        }
    }
    fn resize_request(&mut self,xwm:XwmId,window:X11Surface,button:u32,edge:ResizeEdge) {
        // Translate X11 direction to the existing XDG edge bit mask.
        let mask=match edge {
            ResizeEdge::Top=>1,ResizeEdge::Bottom=>2,
            ResizeEdge::Left=>4,ResizeEdge::Right=>8,
            ResizeEdge::TopLeft=>5,ResizeEdge::BottomLeft=>6,
            ResizeEdge::TopRight=>9,ResizeEdge::BottomRight=>10,
            _=>return,
        };
        if let Some(edges)=Edges::from_xdg(mask) {
            self.begin_x11_interaction(xwm,&window,button,Operation::Resize(edges));
        }
    }
    fn move_request(&mut self,xwm:XwmId,window:X11Surface,button:u32) {
        self.begin_x11_interaction(xwm,&window,button,Operation::Move);
    }
    fn allow_selection_access(&mut self,xwm:XwmId,selection:SelectionTarget)->bool {
        selection==SelectionTarget::Clipboard && self.x11_clipboard_focused(xwm)
    }
    fn send_selection(&mut self,xwm:XwmId,selection:SelectionTarget,mime_type:String,fd:OwnedFd) {
        if !self.allow_selection_access(xwm,selection) ||
            text_mimes(vec![mime_type.clone()]).is_empty() {return;}
        if let Err(error)=request_data_device_client_selection(&self.seat,mime_type,fd) {
            eprintln!("Melania Wayland clipboard transfer: {error}");
        }
    }
    fn new_selection(&mut self,xwm:XwmId,selection:SelectionTarget,mime_types:Vec<String>) {
        if selection!=SelectionTarget::Clipboard || !self.x11_clipboard_focused(xwm) {return;}
        let mimes=text_mimes(mime_types);
        if mimes.is_empty() {self.clear_x11_clipboard();return;}
        self.x11_clipboard_mimes=mimes.clone();
        set_data_device_selection(&self.display,&self.seat,mimes,());
    }
    fn cleared_selection(&mut self,xwm:XwmId,selection:SelectionTarget) {
        if selection==SelectionTarget::Clipboard &&
            self.xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {self.clear_x11_clipboard();}
    }
    fn disconnected(&mut self,_:XwmId) {
        self.clear_x11_clipboard();
        self.x11_loop=None;
        self.x11_left_button_held=false;
        let mut windows:Vec<_>=self.managed.iter().filter_map(|w|w.window.x11_surface().cloned()).collect();
        windows.extend(self.space.elements().filter_map(|w|w.x11_surface().cloned()));
        for window in windows {self.remove_x11(&window);}
        self.x11_display=None;
        // Keep XWM ownership until the event source finishes disconnecting.
        eprintln!("MELANIA_XWAYLAND_DISCONNECTED");
    }
}

#[cfg(test)]
mod clipboard_tests {
    use super::*;
    #[test]
    fn only_deduplicated_plain_text_formats_are_exposed() {
        let types=["text/plain","image/png","text/uri-list","text/plain",
                   "text/plain;charset=utf-8","application/octet-stream"];
        assert_eq!(text_mimes(types.into_iter().map(str::to_owned).collect()),
                   vec!["text/plain".to_owned(),"text/plain;charset=utf-8".to_owned()]);
    }
}
