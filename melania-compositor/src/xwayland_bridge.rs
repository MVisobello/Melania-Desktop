//! Opt-in rootless XWayland bridge for the nested compositor only.
//! X11 applications share the nested Space and surface renderer. This does
//! not enable XWayland on DRM/KMS or grant access to the host X11 display.
use super::{Melania,ManagedWindow};
use calloop::EventLoop;
use smithay::{
    desktop::Window,
    reexports::wayland_server::{DisplayHandle,protocol::wl_surface::WlSurface},
    utils::{Logical,Rectangle},
    wayland::xwayland_shell::{XWaylandShellHandler,XWaylandShellState},
    xwayland::{X11Surface,X11Wm,XWayland,XWaylandEvent,XwmHandler,
        xwm::{XwmId,Reorder,ResizeEdge,X11Window}},
};
use std::{error::Error,process::Stdio};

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

impl Melania {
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

    fn remove_x11(&mut self,x11:&X11Surface) {
        let element=self.space.elements().find(|w|w.x11_surface()==Some(x11)).cloned();
        if let Some(window)=element {self.space.unmap_elem(&window);}
        if let Some(index)=self.managed.iter().position(|w|w.window.x11_surface()==Some(x11)) {
            let removed=self.managed.remove(index);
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
    // Interactive X11 move/resize and clipboard access need their own
    // authenticated grab/selection policy. Do not grant either implicitly.
    fn resize_request(&mut self,_:XwmId,_:X11Surface,_:u32,_:ResizeEdge) {}
    fn move_request(&mut self,_:XwmId,_:X11Surface,_:u32) {}
    fn disconnected(&mut self,_:XwmId) {
        let mut windows:Vec<_>=self.managed.iter().filter_map(|w|w.window.x11_surface().cloned()).collect();
        windows.extend(self.space.elements().filter_map(|w|w.x11_surface().cloned()));
        for window in windows {self.remove_x11(&window);}
        self.x11_display=None;
        // Keep XWM ownership until the event source finishes disconnecting.
        eprintln!("MELANIA_XWAYLAND_DISCONNECTED");
    }
}
