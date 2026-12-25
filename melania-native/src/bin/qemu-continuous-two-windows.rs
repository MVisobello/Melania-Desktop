//! Stage 48: two independent Wayland xdg_toplevel surfaces, each retained across real KMS flips.
//! VM-only scenario; ordinary and candidate frame callbacks require their
//! own KMS receipts.
use std::{error::Error,fs::OpenOptions,io::{Read,Write},net::Shutdown,
    os::{fd::AsFd,unix::net::UnixStream},thread,time::{Duration,Instant}};
use wayland_client::{
    Connection,Dispatch,Proxy,QueueHandle,
    protocol::{wl_registry,wl_compositor,wl_surface,wl_shm,wl_shm_pool,wl_buffer,wl_output,wl_callback,wl_seat,wl_keyboard,wl_pointer},
};
use wayland_protocols::xdg::shell::client::{
    xdg_wm_base,xdg_surface,xdg_toplevel,
};

use wayland_protocols::wp::{
    fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as fraction_manager,wp_fractional_scale_v1 as fraction},
    viewporter::client::{wp_viewport,wp_viewporter},
};

#[path="qemu_s3_dmabuf/client_transport.rs"]
mod qemu_s3_transport;
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_buffer_params_v1 as s3_params,zwp_linux_dmabuf_v1 as s3_dmabuf,
};

const W:usize=360;
const H:usize=224;

// The packaged Ubuntu VM acquires the native 75 Hz mode on both heads.
// Keep the longstanding direct-QEMU 60 Hz right-head fixture strict.
fn initial_multihead_modes(installed_mixed:bool)->[(i32,i32,i32);2] {
    [(1280,800,74994),(1024,768,if installed_mixed {74993} else {60004})]
}

fn installed_mixed_would_block(error:&wayland_client::backend::WaylandError)->bool {
    matches!(error,wayland_client::backend::WaylandError::Io(e)
        if e.kind()==std::io::ErrorKind::WouldBlock)
}

#[test]
fn installed_mixed_fixture_modes_and_transient_errors() {
    assert_eq!(initial_multihead_modes(true),[(1280,800,74994),(1024,768,74993)]);
    assert_eq!(initial_multihead_modes(false),[(1280,800,74994),(1024,768,60004)]);
    use std::io::{Error,ErrorKind};
    use wayland_client::backend::WaylandError;
    assert!(installed_mixed_would_block(&WaylandError::Io(Error::from(ErrorKind::WouldBlock))));
    for kind in [ErrorKind::BrokenPipe,ErrorKind::ConnectionReset,ErrorKind::Interrupted,
        ErrorKind::TimedOut,ErrorKind::PermissionDenied] {
        assert!(!installed_mixed_would_block(&WaylandError::Io(Error::from(kind))));
    }
}

/// Optional capture for the translated pre-detach fixture. No entry point
/// enables it yet. wl_output.Done is the commit boundary for all four fields.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
struct TranslatedOutputFields {
    mode:Option<(i32,i32,i32)>,
    origin:Option<(i32,i32)>,
    transform:Option<wl_output::Transform>,
    scale:Option<i32>,
}

#[derive(Default)]
struct TranslatedPreviewWire {
    outputs:Vec<TranslatedOutput>,
    failed:bool,
    track_frames:bool,
    pending:Option<TranslatedFrame>,
    completed:[Option<wl_buffer::WlBuffer>;2],
}

struct TranslatedOutput {
    name:u32,
    proxy:wl_output::WlOutput,
    batch:TranslatedOutputBatch,
}

#[derive(Default)]
struct TranslatedOutputBatch {
    pending:TranslatedOutputFields,
    committed:TranslatedOutputFields,
    done:u32,
}

impl TranslatedOutputBatch {
    fn observe(&mut self,event:&wl_output::Event)->bool {
        match event {
            wl_output::Event::Mode{flags,width,height,refresh} if matches!(flags,
                wayland_client::WEnum::Value(value) if value.contains(wl_output::Mode::Current))=>{
                self.pending.mode=Some((*width,*height,*refresh));
            },
            wl_output::Event::Geometry{x,y,transform,..}=>{
                self.pending.origin=Some((*x,*y));
                self.pending.transform=match transform {wayland_client::WEnum::Value(value)=>Some(*value),_=>None};
            },
            wl_output::Event::Scale{factor}=>self.pending.scale=Some(*factor),
            wl_output::Event::Done=>{
                let Some(next)=self.done.checked_add(1) else {return false;};
                self.done=next;
                self.committed=self.pending;
            },
            _=>{},
        }
        true
    }
}

#[test]
fn translated_right_output_commits_geometry_scale_and_transform_only_at_done() {
    use wayland_client::WEnum::Value;
    let mut batch=TranslatedOutputBatch::default();
    let geometry=|transform|wl_output::Event::Geometry{x:1344,y:0,
        physical_width:250,physical_height:200,subpixel:Value(wl_output::Subpixel::Unknown),
        make:"fixture".into(),model:"Virtual-2".into(),transform:Value(transform)};
    assert!(batch.observe(&wl_output::Event::Mode{flags:Value(wl_output::Mode::Current),
        width:1024,height:768,refresh:60004}));
    assert!(batch.observe(&geometry(wl_output::Transform::Normal)));
    assert!(batch.observe(&wl_output::Event::Scale{factor:1}));
    assert_eq!(batch.done,0);
    assert_eq!(batch.committed,TranslatedOutputFields::default());
    assert!(batch.observe(&wl_output::Event::Done));
    assert_eq!(batch.committed,TranslatedOutputFields{
        mode:Some((1024,768,60004)),origin:Some((1344,0)),
        transform:Some(wl_output::Transform::Normal),scale:Some(1),
    });
    assert!(batch.observe(&geometry(wl_output::Transform::_180)));
    assert_eq!(batch.committed.transform,Some(wl_output::Transform::Normal));
    assert!(batch.observe(&wl_output::Event::Done));
    assert_eq!(batch.committed.transform,Some(wl_output::Transform::_180));
    assert_eq!(batch.committed.scale,Some(1));
    assert_eq!(batch.done,2);
}

struct TranslatedFrame {
    role:usize,
    buffer:wl_buffer::WlBuffer,
    callback:wl_callback::WlCallback,
    released:bool,
    called:bool,
}

impl TranslatedPreviewWire {
    fn add(&mut self,name:u32,proxy:&wl_output::WlOutput) {
        if self.outputs.len()==2 || self.outputs.iter().any(|o|o.name==name || &o.proxy==proxy) {
            self.failed=true;
            return;
        }
        self.outputs.push(TranslatedOutput{name,proxy:proxy.clone(),batch:Default::default()});
    }

    fn remove(&mut self,name:u32) {
        if self.outputs.iter().any(|o|o.name==name) {self.failed=true;}
    }

    fn output(&mut self,proxy:&wl_output::WlOutput,event:&wl_output::Event) {
        let Some(o)=self.outputs.iter_mut().find(|o|&o.proxy==proxy) else {self.failed=true;return;};
        if !o.batch.observe(event) {self.failed=true;}
    }

    fn callback(&mut self,proxy:&wl_callback::WlCallback) {
        if !self.track_frames {return;}
        if let Some(frame)=self.pending.as_mut().filter(|frame|!frame.called && &frame.callback==proxy) {
            frame.called=true;
            self.complete();
        } else {self.failed=true;}
    }

    fn release(&mut self,proxy:&wl_buffer::WlBuffer) {
        if !self.track_frames {return;}
        if let Some(frame)=self.pending.as_mut().filter(|frame|!frame.released && &frame.buffer==proxy) {
            frame.released=true;
            self.complete();
        } else {self.failed=true;}
    }

    fn complete(&mut self) {
        if self.pending.as_ref().is_some_and(|frame|frame.released && frame.called) {
            let frame=self.pending.take().expect("checked translated client's pending frame");
            self.completed[frame.role]=Some(frame.buffer);
        }
    }

    fn checked_outputs(&self,turned:bool)->Result<[&TranslatedOutput;2],Box<dyn Error>> {
        use wl_output::Transform::{Normal,_180};
        if self.failed || self.outputs.len()!=2 {return Err("translated original output inventory changed".into());}
        let at=|x,mode,transform|{
            let expected=TranslatedOutputFields{mode:Some(mode),origin:Some((x,0)),transform:Some(transform),scale:Some(1)};
            self.outputs.iter().find(|o|o.batch.done>0 && o.proxy.is_alive() && o.batch.committed==expected)
                .ok_or("translated output lacks complete exact wl_output.done fields")
        };
        // wl_output.scale=1 and this lane must exclude fractional/mixed
        // buffers: the exact compositor scale numerator is 120/120 (100%).
        Ok([at(64,(1280,800,74994),Normal)?,at(1344,(1024,768,60004),if turned {_180}else{Normal})?])
    }
}

/// Keep real app surfaces and output proxies from boot through restoration.
/// The setup/driver must enable wire capture before registry traffic.
struct TranslatedPreviewAssertions {
    outputs:[wl_output::WlOutput;2],
    roles:[wl_surface::WlSurface;2],
    previous:[Option<wl_buffer::WlBuffer>;2],
    before_right_done:u32,
    turned_right_done:Option<u32>,
}

impl TranslatedPreviewAssertions {
    fn begin(state:&Client)->Result<Self,Box<dyn Error>> {
        if !state.multihead_shm || state.multihead_mixed_scale || state.fractional_probe ||
            state.preview_withdrawal {
            return Err("translated preview must be the fixed independent 100% retained pair".into());
        }
        let wire=state.translated_preview.as_ref().ok_or("missing translated wire observer")?;
        let [left,right]=wire.checked_outputs(false)?;
        let a=state.first_surface.as_ref().filter(|s|s.is_alive()).ok_or("missing original role A")?;
        let b=state.second_surface.as_ref().filter(|s|s.is_alive() && *s!=a).ok_or("missing original role B")?;
        Ok(Self{outputs:[left.proxy.clone(),right.proxy.clone()],roles:[a.clone(),b.clone()],
            previous:[None,None],before_right_done:right.batch.done,turned_right_done:None})
    }

    fn same_roles(&self,state:&Client)->bool {
        state.first_surface.as_ref()==Some(&self.roles[0]) && state.second_surface.as_ref()==Some(&self.roles[1]) &&
            self.roles.iter().all(Proxy::is_alive)
    }

    fn remember_baseline(&mut self,surface:&wl_surface::WlSurface,buffer:&wl_buffer::WlBuffer)
        ->Result<(),Box<dyn Error>> {
        let role=self.roles.iter().position(|original|original==surface).ok_or("replacement translated role")?;
        if self.turned_right_done.is_some() || !buffer.is_alive() || self.previous[role].is_some() ||
            self.previous.iter().flatten().any(|known|known==buffer) {
            return Err("invalid translated baseline buffer".into());
        }
        self.previous[role]=Some(buffer.clone());
        Ok(())
    }

    fn observe_turn(&mut self,state:&Client)->Result<(),Box<dyn Error>> {
        let wire=state.translated_preview.as_ref().ok_or("missing translated wire observer")?;
        let [left,right]=wire.checked_outputs(true)?;
        if self.turned_right_done.is_some() || !self.same_roles(state) || self.previous.iter().any(Option::is_none) ||
            (&left.proxy,&right.proxy)!=(&self.outputs[0],&self.outputs[1]) || right.batch.done<=self.before_right_done {
            return Err("translated preview did not turn the original right output".into());
        }
        self.turned_right_done=Some(right.batch.done);
        Ok(())
    }

    /// The caller sets this for each exact new buffer/callback pair
    /// immediately before that original role's attach + damage + commit.
    fn track_fresh(&self,state:&mut Client,surface:&wl_surface::WlSurface,buffer:&wl_buffer::WlBuffer,
        callback:&wl_callback::WlCallback)->Result<(),Box<dyn Error>> {
        let role=self.roles.iter().position(|original|original==surface).ok_or("replacement translated role")?;
        if self.turned_right_done.is_none() || !self.same_roles(state) ||
            !buffer.is_alive() || !callback.is_alive() || self.previous.iter().flatten().any(|old|old==buffer) {
            return Err("not fresh translated client work".into());
        }
        let wire=state.translated_preview.as_mut().ok_or("missing translated wire observer")?;
        let [left,right]=wire.checked_outputs(true)?;
        if (&left.proxy,&right.proxy)!=(&self.outputs[0],&self.outputs[1]) ||
            wire.pending.is_some() || wire.completed[role].is_some() ||
            wire.completed.iter().flatten().any(|done|done==buffer) {
            return Err("duplicate or unsettled translated client frame".into());
        }
        wire.track_frames=true;
        wire.pending=Some(TranslatedFrame{role,buffer:buffer.clone(),callback:callback.clone(),released:false,called:false});
        Ok(())
    }

    fn require_fresh_before_revert(&self,state:&Client)->Result<(),Box<dyn Error>> {
        let wire=state.translated_preview.as_ref().ok_or("missing translated wire observer")?;
        let [left,right]=wire.checked_outputs(true)?;
        if self.turned_right_done.is_none() || !self.same_roles(state) || wire.pending.is_some() ||
            wire.completed.iter().any(Option::is_none) || (&left.proxy,&right.proxy)!=(&self.outputs[0],&self.outputs[1]) {
            return Err("translated preview must hold both original fresh frames before Revert".into());
        }
        Ok(())
    }

    /// Wire-only. The fixture controller must independently prove a
    /// MODE STATUS of the original live revision and a real REVERT of
    /// that same revision. Normal alone could indicate ordinary expiry.
    fn observe_normal_after_revert(self,state:&Client)->Result<(),Box<dyn Error>> {
        let wire=state.translated_preview.as_ref().ok_or("missing translated wire observer")?;
        let [left,right]=wire.checked_outputs(false)?;
        if wire.pending.is_some() || wire.completed.iter().any(Option::is_none) || !self.same_roles(state) ||
            (&left.proxy,&right.proxy)!=(&self.outputs[0],&self.outputs[1]) ||
            self.turned_right_done.is_none_or(|previous|right.batch.done<=previous) {
            return Err("translated Revert did not restore Normal on the same live right output".into());
        }
        Ok(())
    }
}


// Registry names and live wl_output proxies have different lifetimes.
// wayland-server may recycle a name after global_remove; never recycle
// the still-present survivor or equate two actual resource objects.
fn reconnect_global_name_allowed(name:u32,removed:Option<u32>,original:&[u32])->bool {
    original.len()==2 && removed.is_some_and(|id|original.contains(&id)) &&
        original.iter().all(|id|*id!=name || Some(*id)==removed)
}
#[test]
fn reconnect_global_names_accept_only_removed_or_new_names() {
    assert!(reconnect_global_name_allowed(11,Some(11),&[10,11]));
    assert!(reconnect_global_name_allowed(12,Some(11),&[10,11]));
    assert!(!reconnect_global_name_allowed(10,Some(11),&[10,11]));
    assert!(!reconnect_global_name_allowed(12,None,&[10,11]));
    assert!(!reconnect_global_name_allowed(12,Some(9),&[10,11]));
}

#[derive(Default)]
struct Client {
    translated_preview:Option<TranslatedPreviewWire>,
    compositor:Option<wl_compositor::WlCompositor>,
    wm:Option<xdg_wm_base::XdgWmBase>,
    shm:Option<wl_shm::WlShm>,
    output:Option<wl_output::WlOutput>,
    seat:Option<wl_seat::WlSeat>,
    alt_tab_probe:bool,
    hover_focus_probe:bool,
    tab_probe:bool,
    combined_probe:bool,
    tab_focus_b:bool,
    tab_focus_a:bool,
    tab_guest_release:bool,
    wake_input_probe:bool,
    wake_key_focus_b:bool,
    live_lock_input_probe:bool,
    live_lock_focus_b:bool,
    live_lock_key_edges:u8,
    live_lock_shortcut_probe:bool,
    live_lock_meta_edges:u8,
    live_lock_input_error:bool,
    wake_pointer_focus_b:bool,
    wake_clicked_b:u8,
    wake_f9_b:u8,
    wake_wrong_target:bool,
    wake_s3_protocol:bool,
    s3_globals:Vec<(u32,s3_dmabuf::ZwpLinuxDmabufV1)>,
    s3_removed:Vec<u32>,
    s3_events:Vec<(s3_params::ZwpLinuxBufferParamsV1,Option<wl_buffer::WlBuffer>)>,
    s3_error:bool,
    first_surface:Option<wl_surface::WlSurface>,
    second_surface:Option<wl_surface::WlSurface>,
    saw_focus_b:bool,
    saw_focus_a:bool,
    saw_alt_f4_close_a:bool,
    output_mode_received:bool,
    current_refresh_millihz:Option<i32>,
    live_mode_client_shm:bool,
    live_mode_buffer_released:bool,
    live_mode_frame_done:bool,
    live_mode_current:Option<(i32,i32,i32)>,
    live_mode_phase:u8,
    live_mode_error:bool,
    alternate_output:bool,
    dmabuf_advertised:bool,
    fraction_manager:Option<fraction_manager::WpFractionalScaleManagerV1>,
    viewporter:Option<wp_viewporter::WpViewporter>,
    fractions:[u32;2],
    right_scale_history:Vec<u32>,
    left_scale_history:Vec<u32>,
    fractional_probe:bool,
    verify_output_membership:bool,
    multihead_shm:bool,
    multihead_mixed_scale:bool,
    multihead_pointer_probe:bool,
    bound_absolute_probe:bool,
    multi_modes:Vec<(wl_output::WlOutput,(i32,i32,i32))>,
    original_membership_outputs:[Option<wl_output::WlOutput>;2],
    paired_origins:Vec<(wl_output::WlOutput,(i32,i32))>,
    paired_transforms:Vec<(wl_output::WlOutput,wl_output::Transform)>,
    paired_done:Vec<(wl_output::WlOutput,(i32,i32,i32),(i32,i32),u32)>,
    output_enters:[u32;2],
    output_enter_error:bool,
    preview_withdrawal:bool,
    installed_withdrawal_fixture:bool,
    installed_withdrawal_active:bool,
    installed_withdrawal_app_race:bool,
    installed_withdrawal_primary:bool,
    installed_reconnect_fixture:bool,
    reconnect_armed:bool,
    returned_global:Option<(u32,wl_output::WlOutput)>,
    withdrawal_armed:bool,
    withdrawal_wire_failed:bool,
    original_output_names:Vec<(u32,wl_output::WlOutput)>,
    withdrawn_global:Option<u32>,
    relocated_membership:u8,
    integer_output_scale:Option<i32>,
    fractional_pointer_started:bool,
    fractional_pointer_step:u8,
    fractional_pointer_focus:Option<u8>,
    fractional_pointer_error:bool,
    xdg_acked:bool,
    buffer_released:bool,
    frame_done_count:u32,
    s3_expected_buffer:Option<wl_buffer::WlBuffer>,
    s3_expected_callback:Option<wl_callback::WlCallback>,
    s3_releases:u32,
    s3_callbacks:u32,
    s3_pre_callbacks:u32,
    dynamic_xdg_resize:bool,
    resize_requested_a:Option<(usize,usize)>,
    resize_requested_b:Option<(usize,usize)>,
    resize_acked_a:bool,
    resize_acked_b:bool,
}

impl Dispatch<wl_registry::WlRegistry,()> for Client {
    fn event(state:&mut Self,registry:&wl_registry::WlRegistry,
             event:wl_registry::Event,_:&(),_:&Connection,qh:&QueueHandle<Self>) {
        if let wl_registry::Event::GlobalRemove{name}=event {
            if let Some(wire)=state.translated_preview.as_mut() {wire.remove(name);}
            if (state.preview_withdrawal || state.installed_withdrawal_fixture) &&
                state.original_output_names.iter().any(|(id,_)|*id==name) {
                let removed=if state.installed_withdrawal_primary {0}else{1};
                let retired=state.original_membership_outputs[removed].as_ref().is_some_and(|original|
                    state.original_output_names.iter().any(|(id,output)|*id==name && output==original));
                if !state.withdrawal_armed || !retired || state.withdrawn_global.replace(name).is_some() {
                    state.withdrawal_wire_failed=true;
                }
            }
            if state.returned_global.as_ref().is_some_and(|(id,_)|*id==name) {
                state.withdrawal_wire_failed=true;
            }
            if state.wake_s3_protocol && state.s3_globals.iter().any(|(id,_)|*id==name) {
                if state.s3_removed.contains(&name) {state.s3_error=true;}
                else {state.s3_removed.push(name);}
            }
            return;
        }
        if let wl_registry::Event::Global{name,interface,version}=event {
            match interface.as_str() {
                "wl_compositor"=>state.compositor=Some(registry.bind(name,version.min(4),qh,())),
                "xdg_wm_base"=>state.wm=Some(registry.bind(name,version.min(3),qh,())),
                "wl_shm"=>state.shm=Some(registry.bind(name,version.min(1),qh,())),
                "wl_output"=>{
                    let output:wl_output::WlOutput=registry.bind(name,version.min(3),qh,());
                    if let Some(wire)=state.translated_preview.as_mut() {wire.add(name,&output);}
                    if state.preview_withdrawal || state.installed_withdrawal_fixture {
                        if state.installed_reconnect_fixture && state.reconnect_armed &&
                            reconnect_global_name_allowed(name,state.withdrawn_global,
                                &state.original_output_names.iter().map(|(id,_)|*id).collect::<Vec<_>>()) &&
                            state.original_output_names.iter().all(|(_,original)|original!=&output &&
                                original.id().protocol_id()!=output.id().protocol_id()) &&
                            state.returned_global.is_none() {
                            state.returned_global=Some((name,output.clone()));
                        } else if state.original_output_names.len()>=2 ||
                            state.original_output_names.iter().any(|(id,_)|*id==name) {
                            println!("MELANIA_QEMU_PACKAGED_RECONNECT_UNEXPECTED_GLOBAL name={name} proxy={} removed={:?} armed={}",
                                output.id().protocol_id(),state.withdrawn_global,state.reconnect_armed);
                            state.withdrawal_wire_failed=true;
                        } else {
                            state.original_output_names.push((name,output.clone()));
                        }
                    }
                    state.output=Some(output);
                },
                "wl_seat"=>state.seat=Some(registry.bind(name,version.min(7),qh,())),
                "zwp_linux_dmabuf_v1" if state.wake_s3_protocol=>{
                    if version<3 || state.s3_globals.len()>=2 || state.s3_globals.iter().any(|(id,_)|*id==name) {
                        state.s3_error=true;
                    } else {state.s3_globals.push((name,registry.bind(name,3,qh,())));}
                }
                "zwp_linux_dmabuf_v1"=>state.dmabuf_advertised=true,
                "wp_fractional_scale_manager_v1"=>state.fraction_manager=Some(registry.bind(name,1,qh,())),
                "wp_viewporter"=>state.viewporter=Some(registry.bind(name,1,qh,())),
                _=>{}
            }
        }
    }
}
impl Dispatch<s3_dmabuf::ZwpLinuxDmabufV1,()> for Client {
    fn event(_: &mut Self,_:&s3_dmabuf::ZwpLinuxDmabufV1,_:s3_dmabuf::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {}
}
impl Dispatch<s3_params::ZwpLinuxBufferParamsV1,()> for Client {
    fn event(state:&mut Self,proxy:&s3_params::ZwpLinuxBufferParamsV1,event:s3_params::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if !state.wake_s3_protocol || !state.s3_events.is_empty() {state.s3_error=true;return;}
        match event {
            s3_params::Event::Failed=>state.s3_events.push((proxy.clone(),None)),
            s3_params::Event::Created{buffer}=>state.s3_events.push((proxy.clone(),Some(buffer))),
            _=>state.s3_error=true,
        }
    }
    wayland_client::event_created_child!(Client,s3_params::ZwpLinuxBufferParamsV1,
        [0 => (wl_buffer::WlBuffer,())]);
}
impl Dispatch<wl_seat::WlSeat,()> for Client {
    fn event(_: &mut Self,_:&wl_seat::WlSeat,_:wl_seat::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_pointer::WlPointer,()> for Client {
    fn event(s:&mut Self,_:&wl_pointer::WlPointer,event:wl_pointer::Event,
        _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if s.wake_input_probe {
            Self::handle_wake_pointer(s,event);
            return;
        }
        if !s.fractional_pointer_started {return;}
        let slot=|surface:&wl_surface::WlSurface|(
            if s.first_surface.as_ref()==Some(surface) {Some(1u8)}
            else if s.second_surface.as_ref()==Some(surface) {Some(2u8)}
            else {None}
        );
        // Allow subpixel USB tablet quantization but never raw physical
        // 90x56 / 150x112, a different origin, or the wrong surface.
        let near=|x:f64,y:f64,u:f64,v:f64|(x-u).abs()<=1.2 && (y-v).abs()<=1.2;
        let diagnostic=s.bound_absolute_probe.then(||format!("{event:?}"));
        let next=match event {
            wl_pointer::Event::Enter{surface,surface_x:x,surface_y:y,..}=>{
                let target=slot(&surface);
                let wanted=match s.fractional_pointer_step {
                    0 if s.bound_absolute_probe=>2,
                    0=>1,
                    3 if !s.bound_absolute_probe=>2,
                    _=>0,
                };
                if target==Some(wanted) && s.fractional_pointer_focus.is_none() &&
                    near(x,y,60.0,37.25) {
                    s.fractional_pointer_focus=target;
                    Some(s.fractional_pointer_step+1)
                } else {s.fractional_pointer_error=true;None}
            },
            wl_pointer::Event::Motion{surface_x:x,surface_y:y,..}=>{
                // Smithay may also report motion at the Enter coordinate.
                let at_enter=near(x,y,60.0,37.25);
                let expected=if s.bound_absolute_probe {(s.fractional_pointer_step,s.fractional_pointer_focus)==(1,Some(2))}
                    else {matches!((s.fractional_pointer_step,s.fractional_pointer_focus),(1,Some(1))|(4,Some(2)))};
                if expected && near(x,y,100.0,74.5) {
                    Some(s.fractional_pointer_step+1)
                } else if (at_enter && matches!(s.fractional_pointer_step,1|4)) ||
                    (near(x,y,100.0,74.5) && if s.bound_absolute_probe {
                        matches!(s.fractional_pointer_step,2..=4)
                    } else {matches!(s.fractional_pointer_step,2|5)}) {
                    None
                } else {s.fractional_pointer_error=true;None}
            },
            wl_pointer::Event::Leave{surface,..}=>{
                let target=slot(&surface);
                let expected=if s.bound_absolute_probe {(s.fractional_pointer_step,target)==(4,Some(2))}
                    else {matches!((s.fractional_pointer_step,target),(2,Some(1))|(5,Some(2)))};
                if s.fractional_pointer_focus==target && expected {
                    s.fractional_pointer_focus=None;
                    Some(s.fractional_pointer_step+1)
                } else {s.fractional_pointer_error=true;None}
            },
            wl_pointer::Event::Button{button:0x110,state,..} if s.bound_absolute_probe=>{
                use wayland_client::WEnum::Value;
                use wl_pointer::ButtonState::{Pressed,Released};
                if s.fractional_pointer_focus==Some(2) &&
                    matches!((s.fractional_pointer_step,state),(2,Value(Pressed))|(3,Value(Released))) {
                    Some(s.fractional_pointer_step+1)
                } else {s.fractional_pointer_error=true;None}
            },
            wl_pointer::Event::Button{..}|wl_pointer::Event::Axis{..}=>{
                s.fractional_pointer_error=true;
                None
            },
            _=>None,
        };
        if s.fractional_pointer_error {
            if let Some(event)=diagnostic {
                println!("MELANIA_QEMU_BOUND_ABSOLUTE_UNEXPECTED step={} focus={:?} event={event}",
                    s.fractional_pointer_step,s.fractional_pointer_focus);
                let _=std::io::stdout().flush();
            }
        }
        if let Some(step)=next {
            s.fractional_pointer_step=step;
            if s.bound_absolute_probe {
                println!("MELANIA_QEMU_BOUND_ABSOLUTE_STEP={step}");
            } else if s.multihead_pointer_probe {
                println!("MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_STEP={step}");
            } else {
                println!("MELANIA_QEMU_FRACTIONAL_SHM_POINTER_STEP={step}");
            }
            let _=std::io::stdout().flush();
        }
    }
}
impl Dispatch<wl_keyboard::WlKeyboard,()> for Client {
    fn event(s:&mut Self,_:&wl_keyboard::WlKeyboard,event:wl_keyboard::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if s.wake_input_probe {
            match event {
                wl_keyboard::Event::Enter{surface,..}=>
                    s.wake_key_focus_b=s.second_surface.as_ref()==Some(&surface),
                wl_keyboard::Event::Leave{..}=>s.wake_key_focus_b=false,
                wl_keyboard::Event::Key{key:67,state,..} if s.frame_done_count==2=>{
                    if !s.wake_key_focus_b {s.wake_wrong_target=true;}
                    else {
                        use wayland_client::WEnum::Value;
                        use wl_keyboard::KeyState::{Pressed,Released};
                        s.wake_f9_b=match (s.wake_f9_b,state) {
                            (0,Value(Pressed))=>1,
                            (1,Value(Released))=>2,
                            (current,_)=>current,
                        };
                    }
                },
                _=>{},
            }
            return;
        }
        if s.live_lock_input_probe {
            use wayland_client::WEnum::Value;
            use wl_keyboard::KeyState::{Pressed,Released};
            match event {
                wl_keyboard::Event::Enter{surface,..}=>
                    s.live_lock_focus_b=s.second_surface.as_ref()==Some(&surface),
                wl_keyboard::Event::Leave{..}=>s.live_lock_focus_b=false,
                wl_keyboard::Event::Key{key,state,..}=>{
                    if s.frame_done_count!=12 || !s.live_lock_focus_b {
                        s.live_lock_input_error=true;
                    } else if s.live_lock_shortcut_probe && s.live_lock_key_edges==2 && key==125 {
                        // Only the installed Super+L probe forwards this
                        // balanced modifier pair. L itself must stay private
                        // to the compositor, as must all input while locked.
                        match (s.live_lock_meta_edges,state) {
                            (0,Value(Pressed))=>s.live_lock_meta_edges=1,
                            (1,Value(Released))=>{
                                s.live_lock_meta_edges=2;
                                println!("MELANIA_QEMU_LIVE_LOCK_CLIENT_SHORTCUT_MODIFIER_PAIR=true");
                                let _=std::io::stdout().flush();
                            },
                            _=>s.live_lock_input_error=true,
                        }
                    } else if !matches!((s.live_lock_key_edges,key,state),
                            (0,65,Value(Pressed)) | (1,65,Value(Released)) |
                            (2,67,Value(Pressed)) | (3,67,Value(Released))) ||
                        (s.live_lock_shortcut_probe && s.live_lock_key_edges>=2 && s.live_lock_meta_edges!=2) {
                        // F8 must never reach either original surface, even
                        // delayed until after the compositor reopens input.
                        s.live_lock_input_error=true;
                    } else {
                        s.live_lock_key_edges+=1;
                        match s.live_lock_key_edges {
                            2=>println!("MELANIA_QEMU_LIVE_LOCK_CLIENT_BASELINE_KEYS=true"),
                            4=>println!("MELANIA_QEMU_LIVE_LOCK_CLIENT_RESTORED_KEYS=true"),
                            _=>{},
                        }
                        let _=std::io::stdout().flush();
                    }
                },
                _=>{},
            }
            return;
        }
        if !(s.alt_tab_probe || s.tab_probe || s.hover_focus_probe) || s.frame_done_count<12 {return;}
        match event {
            wl_keyboard::Event::Enter{surface,..}=>{
                if s.tab_probe {
                    if s.second_surface.as_ref()==Some(&surface) && !s.tab_focus_b {
                        s.tab_focus_b=true;
                        println!("MELANIA_QEMU_TAB_REAL_WL_KEYBOARD_ENTER=B");
                        let _=std::io::stdout().flush();
                    } else if s.first_surface.as_ref()==Some(&surface) && s.tab_focus_b {
                        s.tab_focus_a=true;
                        println!("MELANIA_QEMU_TAB_REAL_WL_KEYBOARD_ENTER=A");
                        let _=std::io::stdout().flush();
                    }
                } else if s.second_surface.as_ref()==Some(&surface) && !s.saw_focus_b {
                    s.saw_focus_b=true;
                    if s.hover_focus_probe {
                        println!("MELANIA_QEMU_HOVER_REAL_WL_KEYBOARD_ENTER=B");
                    } else {
                        println!("MELANIA_QEMU_ALT_TAB_REAL_WL_KEYBOARD_ENTER=B");
                    }
                    let _=std::io::stdout().flush();
                } else if s.first_surface.as_ref()==Some(&surface) && s.saw_focus_b {
                    s.saw_focus_a=true;
                    if s.hover_focus_probe {
                        println!("MELANIA_QEMU_HOVER_REAL_WL_KEYBOARD_ENTER=A");
                    } else {
                        println!("MELANIA_QEMU_ALT_TAB_REAL_WL_KEYBOARD_ENTER=A");
                    }
                    let _=std::io::stdout().flush();
                }
            },
            wl_keyboard::Event::Key{key,state,..}
                if s.tab_probe && key==66 &&
                   state==wayland_client::WEnum::Value(wl_keyboard::KeyState::Pressed) =>{
                // Real physical USB F8 is the shutdown gate *after* QMP
                // verified all four retained CRTC tab transitions.
                s.tab_guest_release=true;
                println!("MELANIA_QEMU_TAB_REAL_USB_RELEASE=F8");
                let _=std::io::stdout().flush();
            },
            _=>{},
        }
    }
}
impl Client {
    fn handle_wake_pointer(s:&mut Self,event:wl_pointer::Event) {
        match event {
            wl_pointer::Event::Enter{surface,..}=>
                s.wake_pointer_focus_b=s.second_surface.as_ref()==Some(&surface),
            wl_pointer::Event::Leave{..}=>s.wake_pointer_focus_b=false,
            wl_pointer::Event::Button{button:0x110,state,..} if s.frame_done_count==2=>{
                if !s.wake_pointer_focus_b {s.wake_wrong_target=true;}
                else {
                    use wayland_client::WEnum::Value;
                    use wl_pointer::ButtonState::{Pressed,Released};
                    s.wake_clicked_b=match (s.wake_clicked_b,state) {
                        (0,Value(Pressed))=>1,
                        (1,Value(Released))=>2,
                        (current,_)=>current,
                    };
                }
            },
            _=>{},
        }
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase,()> for Client {
    fn event(_: &mut Self,wm:&xdg_wm_base::XdgWmBase,
             event:xdg_wm_base::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping{serial}=event {wm.pong(serial);}
    }
}
impl Dispatch<xdg_surface::XdgSurface,u8> for Client {
    fn event(state:&mut Self,surface:&xdg_surface::XdgSurface,
             event:xdg_surface::Event,slot:&u8,_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_surface::Event::Configure{serial}=event {
            // ACK the actual xdg_surface serial, never merely the paired
            // xdg_toplevel size notification.
            surface.ack_configure(serial);
            state.xdg_acked=true;
            if state.dynamic_xdg_resize {
                if *slot==1 && state.resize_requested_a.is_some() {
                    state.resize_acked_a=true;
                } else if *slot==2 && state.resize_requested_b.is_some() {
                    state.resize_acked_b=true;
                }
            }
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel,u8> for Client {
    fn event(state:&mut Self,_:&xdg_toplevel::XdgToplevel,
             event:xdg_toplevel::Event,slot:&u8,_:&Connection,_:&QueueHandle<Self>) {
        if state.alt_tab_probe && state.saw_focus_a && *slot==1 &&
           matches!(&event,xdg_toplevel::Event::Close) {
            state.saw_alt_f4_close_a=true;
            println!("MELANIA_QEMU_ALT_F4_REAL_XDG_CLOSE_RECEIVED=A");
            let _=std::io::stdout().flush();
        }
        if state.dynamic_xdg_resize {
            if let xdg_toplevel::Event::Configure{width,height,..}=event {
                if width>0 && height>0 {
                    let requested=(width as usize,height as usize);
                    match *slot {
                        1=>{state.resize_requested_a=Some(requested);
                            state.resize_acked_a=false;},
                        2=>{state.resize_requested_b=Some(requested);
                            state.resize_acked_b=false;},
                        _=>{}
                    }
                }
            }
        }
    }
}
impl Dispatch<wl_compositor::WlCompositor,()> for Client {
    fn event(_: &mut Self,_:&wl_compositor::WlCompositor,_:wl_compositor::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_surface::WlSurface,()> for Client {
    fn event(state:&mut Self,surface:&wl_surface::WlSurface,event:wl_surface::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){
        if (state.preview_withdrawal || state.installed_withdrawal_fixture) && state.withdrawal_armed {
            if let wl_surface::Event::Enter{output}|wl_surface::Event::Leave{output}=&event {
                let removed=if state.installed_withdrawal_primary {0}else{1};
                let survivor=1-removed;
                let relocating=if removed==0 {&state.first_surface}else{&state.second_surface};
                if relocating.as_ref()!=Some(surface) {
                    state.withdrawal_wire_failed=true;
                } else if matches!(&event,wl_surface::Event::Leave{..}) &&
                    state.original_membership_outputs[removed].as_ref()==Some(output) &&
                    state.relocated_membership==0 {
                    state.relocated_membership=1;
                } else if matches!(&event,wl_surface::Event::Enter{..}) &&
                    state.original_membership_outputs[survivor].as_ref()==Some(output) &&
                    state.relocated_membership==1 {
                    state.relocated_membership=2;
                } else {
                    println!("MELANIA_QEMU_PACKAGED_RECONNECT_UNEXPECTED_MEMBERSHIP surface={} output={} enter={} relocated={}",
                        surface.id().protocol_id(),output.id().protocol_id(),
                        matches!(&event,wl_surface::Event::Enter{..}),state.relocated_membership);
                    state.withdrawal_wire_failed=true;
                }
                return;
            }
        }
        if let wl_surface::Event::Enter{output}=event {
            if state.verify_output_membership {
                for (i,key) in [&state.first_surface,&state.second_surface].into_iter().enumerate() {
                    if key.as_ref()==Some(surface) {
                        let valid=if state.multihead_shm {
                            // A modeset may precede the first buffered
                            // callback. Compare the original registered
                            // output proxy, never its mutable dimensions.
                            state.original_membership_outputs[i].as_ref()==Some(&output)
                        } else {state.output.as_ref()==Some(&output)};
                        if !valid || state.output_enters[i]!=0 ||
                            state.frame_done_count!=i as u32 || state.buffer_released {
                            state.output_enter_error=true;
                        }
                        state.output_enters[i]+=1;
                    }
                }
            }
        }
    }
}
wayland_client::delegate_noop!(Client: ignore fraction_manager::WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(Client: ignore wp_viewport::WpViewport);
wayland_client::delegate_noop!(Client: ignore wp_viewporter::WpViewporter);
impl Dispatch<fraction::WpFractionalScaleV1,usize> for Client {
    fn event(state:&mut Self,_:&fraction::WpFractionalScaleV1,event:fraction::Event,
             slot:&usize,_:&Connection,_:&QueueHandle<Self>){
        if let fraction::Event::PreferredScale{scale}=event {
            state.fractions[*slot]=scale;
            if *slot==0 && state.left_scale_history.last()!=Some(&scale) {
                state.left_scale_history.push(scale);
            }
            if *slot==1 && state.right_scale_history.last()!=Some(&scale) {
                state.right_scale_history.push(scale);
            }
        }
    }
}
impl Dispatch<wl_output::WlOutput,()> for Client {
    fn event(state:&mut Self,output:&wl_output::WlOutput,event:wl_output::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let Some(wire)=state.translated_preview.as_mut() {wire.output(output,&event);}
        match event {
            wl_output::Event::Mode{flags,width,height,refresh} if refresh>0=>{
                let expected=if state.alternate_output {(1024,768)} else {(1280,800)};
                let current=matches!(flags,wayland_client::WEnum::Value(value)
                    if value.contains(wl_output::Mode::Current));
                if (width,height)==expected {
                    state.output_mode_received=true;
                    if current {state.current_refresh_millihz=Some(refresh);}
                }
                if current {
                    if state.multihead_shm {
                        if let Some((_,mode))=state.multi_modes.iter_mut().find(|(head,_)|head==output) {
                            *mode=(width,height,refresh);
                        } else {state.multi_modes.push((output.clone(),(width,height,refresh)));}
                    }
                    state.live_mode_current=Some((width,height,refresh));
                }
            }
            wl_output::Event::Geometry{x,y,transform,..} if state.multihead_shm=>{
                if let wayland_client::WEnum::Value(value)=transform {
                    if let Some((_,old))=state.paired_transforms.iter_mut().find(|(head,_)|head==output) {
                        *old=value;
                    } else {state.paired_transforms.push((output.clone(),value));}
                }
                if let Some((_,origin))=state.paired_origins.iter_mut().find(|(head,_)|head==output) {
                    *origin=(x,y);
                } else {state.paired_origins.push((output.clone(),(x,y)));}
            }
            wl_output::Event::Scale{factor}=>state.integer_output_scale=Some(factor),
            wl_output::Event::Done=>{
                if state.multihead_shm {
                    let mode=state.multi_modes.iter().find(|(head,_)|head==output).map(|(_,mode)|*mode);
                    let origin=state.paired_origins.iter().find(|(head,_)|head==output).map(|(_,origin)|*origin);
                    if let (Some(mode),Some(origin))=(mode,origin) {
                        if let Some((_,last_mode,last_origin,count))=state.paired_done.iter_mut()
                            .find(|(head,_,_,_)|head==output) {
                            *last_mode=mode; *last_origin=origin; *count=count.saturating_add(1);
                        } else {state.paired_done.push((output.clone(),mode,origin,1));}
                    }
                }
                if !state.live_mode_client_shm {return;}
                match state.live_mode_current.take() {
                    Some((1024,768,refresh)) if state.live_mode_phase==0=>{
                        state.live_mode_phase=1;
                        println!("MELANIA_QEMU_WL_OUTPUT_LIVE_CANDIDATE=1024x768 refresh_millihz={refresh}");
                    }
                    Some((1280,800,refresh)) if state.live_mode_phase==1=>{
                        state.live_mode_phase=2;
                        println!("MELANIA_QEMU_WL_OUTPUT_LIVE_RESTORED=1280x800 refresh_millihz={refresh}");
                    }
                    Some((1280,800,_)) if state.live_mode_phase==0=>{},
                    None=>{},
                    _=>state.live_mode_error=true,
                }
            }
            _=>{},
        }
    }
}
impl Dispatch<wl_shm::WlShm,()> for Client {
    fn event(_: &mut Self,_:&wl_shm::WlShm,_:wl_shm::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_shm_pool::WlShmPool,()> for Client {
    fn event(_: &mut Self,_:&wl_shm_pool::WlShmPool,_:wl_shm_pool::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_callback::WlCallback,()> for Client {
    fn event(state:&mut Self,proxy:&wl_callback::WlCallback,event:wl_callback::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_callback::Event::Done{callback_data}=event {
            if let Some(wire)=state.translated_preview.as_mut() {wire.callback(proxy);}
            if let Some(expected)=state.s3_expected_callback.as_ref() {
                if expected==proxy {state.s3_callbacks+=1;} else {state.s3_error=true;}
            }
            state.frame_done_count=state.frame_done_count.saturating_add(1);
            println!("MELANIA_NATIVE_CLIENT_FRAME_CALLBACK_DONE={} at_ms={}",
                     state.frame_done_count,callback_data);
        }
    }
}
struct PreSleepGpuCallback;
impl Dispatch<wl_callback::WlCallback,PreSleepGpuCallback> for Client {
    fn event(state:&mut Self,_:&wl_callback::WlCallback,event:wl_callback::Event,
        _:&PreSleepGpuCallback,_:&Connection,_:&QueueHandle<Self>) {
        if let wl_callback::Event::Done{..}=event {state.s3_pre_callbacks+=1;}
    }
}

struct LiveCandidateCallback;

impl Dispatch<wl_callback::WlCallback,LiveCandidateCallback> for Client {
    fn event(state:&mut Self,_:&wl_callback::WlCallback,event:wl_callback::Event,
             _: &LiveCandidateCallback,_:&Connection,_:&QueueHandle<Self>) {
        if let wl_callback::Event::Done{..}=event {
            if state.live_mode_phase!=1 || state.live_mode_frame_done || state.frame_done_count!=1 {
                state.live_mode_error=true;
                return;
            }
            let Some(role)=state.second_surface.as_ref() else {state.live_mode_error=true;return;};
            state.live_mode_frame_done=true;
            // An empty commit on the same connection proves the callback
            // was dispatched while the candidate was still current.
            role.commit();
            println!("MELANIA_QEMU_CANDIDATE_CALLBACK_WHILE_CURRENT=true");
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer,()> for Client {
    fn event(state: &mut Self,proxy:&wl_buffer::WlBuffer,event:wl_buffer::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_buffer::Event::Release=event {
            if let Some(wire)=state.translated_preview.as_mut() {wire.release(proxy);}
            if let Some(expected)=state.s3_expected_buffer.as_ref() {
                if expected==proxy {state.s3_releases+=1;} else {state.s3_error=true;}
            }
            state.buffer_released=true;
        }
    }
}

struct LiveCandidateBuffer;

impl Dispatch<wl_buffer::WlBuffer,LiveCandidateBuffer> for Client {
    fn event(state:&mut Self,_:&wl_buffer::WlBuffer,event:wl_buffer::Event,
             _: &LiveCandidateBuffer,_:&Connection,_:&QueueHandle<Self>) {
        if let wl_buffer::Event::Release=event {state.live_mode_buffer_released=true;}
    }
}

/// The same bounded IPC used by Melania Panel. Stage99 exercises a
/// *real* compositor-only transition without attaching a new client buffer.
fn control_request(path:&str,command:&str)->Result<String,Box<dyn Error>>{
    let mut stream=UnixStream::connect(path)?;
    stream.set_read_timeout(Some(Duration::from_millis(700)))?;
    stream.set_write_timeout(Some(Duration::from_millis(700)))?;
    stream.write_all(command.as_bytes())?;
    stream.shutdown(Shutdown::Write)?;
    let mut reply=String::new();
    stream.take(8192).read_to_string(&mut reply)?;
    Ok(reply)
}

fn await_presented_frame(frame:u32)->Result<(),Box<dyn Error>>{
    let path=format!("/run/melania-native-qemu/managed-minimize-frame{frame}-acked");
    let deadline=Instant::now()+Duration::from_secs(20);
    while !std::path::Path::new(&path).is_file(){
        if Instant::now()>=deadline{
            return Err(format!("no verified kernel CRTC ACK for compositor-only frame {frame}").into());
        }
        thread::sleep(Duration::from_millis(25));
    }
    let marker=std::fs::read_to_string(&path)?;
    if marker!="verified CRTC route and framebuffer ACK\n" {
        return Err(format!("invalid compositor/DRM ACK marker for frame {frame}").into());
    }
    Ok(())
}

#[path="qemu_single_display/client.rs"]
mod qemu_single_display;

fn main()->Result<(),Box<dyn Error>> {
    if std::env::var("MELANIA_QEMU_PACKAGED_SINGLE_DISPLAY").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        return qemu_single_display::run();
    }
    if std::env::var("MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS").as_deref()!=Ok("YES_QEMU_VM") {
        return Err("two-window continuous Wayland probe requires explicit disposable VM opt-in".into());
    }
    let translated=std::env::var("MELANIA_QEMU_LATE_PREVIEW").as_deref()==Ok("HALF_TURN_TRANSLATED_REVERT");
    if translated {
        let guest_has_qemu_dmi=["sys_vendor","product_name"].iter().any(|field|
            std::fs::read_to_string(format!("/sys/class/dmi/id/{field}")).is_ok_and(|value|
                ["QEMU","Bochs","KVM"].iter().any(|name|value.contains(name))));
        let exact=|flag:&str,value:&str|std::env::var(flag).as_deref()==Ok(value);
        let excluded=[
            "MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT","MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_MIXED_SCALE",
            "MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_POINTER","MELANIA_QEMU_EXPECT_BOUND_ABSOLUTE",
            "MELANIA_QEMU_PREVIEW_SECONDARY","MELANIA_QEMU_LIVE_PORTRAIT_DEGREES",
            "MELANIA_QEMU_PACED_LIVE_MODE_KEEP","MELANIA_QEMU_EXPECT_ALT_SHM_MODE",
            "MELANIA_QEMU_LIVE_MODE_CLIENT_SHM","MELANIA_QEMU_IDLE_CATALOG",
        ];
        if !guest_has_qemu_dmi || !exact("MELANIA_QEMU_EXPECT_SHM_ONLY_GPU","YES_QEMU_VM") ||
            !exact("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM","YES_DISPOSABLE_QEMU") ||
            !exact("MELANIA_QEMU_PACED_LIVE_MODE_PREVIEW","YES_DISPOSABLE_QEMU") ||
            !exact("MELANIA_QEMU_PACED_LIVE_MODE_REVERT","YES_DISPOSABLE_QEMU") ||
            !exact("MELANIA_QEMU_PREVIEW_HALF_TURN","YES_DISPOSABLE_QEMU") ||
            excluded.iter().any(|flag|std::env::var_os(flag).is_some()) {
            return Err("translated preview client requires isolated QEMU two-window SHM Revert with no loss".into());
        }
    }
    let connection=Connection::connect_to_env()?;
    let mut queue=connection.new_event_queue::<Client>();
    let qh=queue.handle();
    let _registry=connection.display().get_registry(&qh,());
    let mut state=Client{translated_preview:translated.then(TranslatedPreviewWire::default),..Client::default()};
    let direct_shm_only=std::env::var("MELANIA_QEMU_EXPECT_SHM_ONLY_GPU").as_deref()==Ok("YES_QEMU_VM");
    state.verify_output_membership=direct_shm_only;
    state.multihead_shm=match std::env::var("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if direct_shm_only=>true,
        _=>return Err("invalid ordinary XDG multihead client opt-in".into()),
    };
    state.multihead_mixed_scale=match std::env::var("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_MIXED_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm=>true,
        _=>return Err("invalid ordinary XDG mixed scale client opt-in".into()),
    };
    state.preview_withdrawal=match std::env::var("MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm=>true,
        _=>return Err("preview survivor client requires the explicit isolated two-head fixture".into()),
    };
    state.installed_withdrawal_fixture=match std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU"|"ACTIVE_PREVIEW_DISPOSABLE_QEMU"|"RECONNECT_DISPOSABLE_QEMU"|"APP_RACE_DISPOSABLE_QEMU"|"ACTIVE_ORIENTATION_DISPOSABLE_QEMU"|"ACTIVE_RESOLUTION_DISPOSABLE_QEMU"|"PRIMARY_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_SCALE_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_ORIENTATION_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_RESOLUTION_DISPOSABLE_QEMU") if !state.preview_withdrawal && state.multihead_mixed_scale &&
            std::env::var("MELANIA_QEMU_PACKAGED_GENERIC_DISPLAY").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_QEMU_PACKAGED_APP_MIXED_SCALE").as_deref()==Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("withdrawal wire fixture requires the ordinary authenticated generic controller".into()),
    };
    let active_geometry=match std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref() {
        Ok("ACTIVE_ORIENTATION_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_ORIENTATION_DISPOSABLE_QEMU")=>Some("orientation"),
        Ok("ACTIVE_RESOLUTION_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_RESOLUTION_DISPOSABLE_QEMU")=>Some("resolution"),
        _=>None,
    };
    state.installed_withdrawal_active=state.installed_withdrawal_fixture &&
        (matches!(std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref(),Ok("ACTIVE_PREVIEW_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_SCALE_DISPOSABLE_QEMU")) ||
         active_geometry.is_some());
    state.installed_withdrawal_app_race=state.installed_withdrawal_fixture &&
        std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref()==Ok("APP_RACE_DISPOSABLE_QEMU");
    state.installed_withdrawal_primary=state.installed_withdrawal_fixture &&
        matches!(std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref(),Ok("PRIMARY_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_SCALE_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_ORIENTATION_DISPOSABLE_QEMU"|"ACTIVE_SURVIVOR_RESOLUTION_DISPOSABLE_QEMU"));
    state.installed_reconnect_fixture=state.installed_withdrawal_fixture &&
        std::env::var("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL").as_deref()==Ok("RECONNECT_DISPOSABLE_QEMU");
    let withdraw_at=if state.installed_withdrawal_active {4}else if state.installed_reconnect_fixture {6}else{10};
    let dense_left=match std::env::var("MELANIA_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.preview_withdrawal && state.multihead_mixed_scale=>true,
        _=>return Err("150% survivor requires the exact mixed-density loss client".into()),
    };
    let left_origin=if translated {64}else{0};
    let original_seam=if translated {1344}else if dense_left {854}else{1280};
    let candidate_seam=if dense_left {683}else{1024};
    let before_loss=if dense_left {[180,120]}else{[120,180]};
    let after_loss=if dense_left {[180,180]}else{[120,120]};
    state.multihead_pointer_probe=match std::env::var("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_POINTER").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_mixed_scale=>true,
        _=>return Err("invalid ordinary XDG multihead pointer fixture opt-in".into()),
    };
    state.bound_absolute_probe=match std::env::var("MELANIA_QEMU_EXPECT_BOUND_ABSOLUTE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_mixed_scale && !state.multihead_pointer_probe &&
            std::env::var("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_ROTATED_RIGHT").as_deref()==Ok("YES_DISPOSABLE_QEMU_270")=>true,
        _=>return Err("bound input test requires the isolated rotated 150% head".into()),
    };
    state.alternate_output=match std::env::var("MELANIA_QEMU_EXPECT_ALT_SHM_MODE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("1024x768") if direct_shm_only=>true,
        _=>return Err("unexpected alternate SHM fixture".into()),
    };
    state.live_mode_client_shm=match std::env::var("MELANIA_QEMU_LIVE_MODE_CLIENT_SHM").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if direct_shm_only && !state.alternate_output=>true,
        _=>return Err("invalid live candidate SHM client fixture".into()),
    };
    state.fractional_probe=match std::env::var("MELANIA_QEMU_EXPECT_SHM_FRACTIONAL").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if direct_shm_only && !state.alternate_output && !state.live_mode_client_shm=>true,
        _=>return Err("invalid fractional direct SHM client fixture".into()),
    };
    let managed_role_pixels=std::env::var("MELANIA_QEMU_MANAGED_ROLE_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    let wake_input_only=match std::env::var("MELANIA_QEMU_DUAL_WAKE_INPUT_ONLY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm=>true,
        _=>return Err("dual retained input fixture requires two verified outputs".into()),
    };
    let dual_wake_redraw=match std::env::var("MELANIA_QEMU_DUAL_WAKE_REDRAW").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm && !wake_input_only=>true,
        _=>return Err("dual redraw fixture requires two verified outputs and its own mode".into()),
    };
    state.wake_s3_protocol=match std::env::var("MELANIA_QEMU_S3_DMABUF_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if dual_wake_redraw=>true,
        _=>return Err("scoped DMA-BUF client needs the retained authenticated dual redraw proof".into()),
    };
    state.wake_input_probe=wake_input_only || dual_wake_redraw || std::env::var("MELANIA_QEMU_SLEEP_POST_AUTH_INPUT").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU");
    state.alt_tab_probe=std::env::var("MELANIA_QEMU_ALT_TAB_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    state.hover_focus_probe=std::env::var("MELANIA_QEMU_HOVER_FOCUS_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    state.combined_probe=std::env::var("MELANIA_QEMU_COMBINED_TAB_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    state.tab_probe=std::env::var("MELANIA_QEMU_TAB_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM") || state.combined_probe;
    if state.alt_tab_probe && state.tab_probe {
        return Err("two QEMU keyboard acceptance modes cannot overlap".into());
    }
    if state.hover_focus_probe && (state.alt_tab_probe || state.tab_probe) {
        return Err("hover cannot share an input acceptance client".into());
    }
    state.dynamic_xdg_resize=std::env::var("MELANIA_QEMU_XDG_RESIZE_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM") || managed_role_pixels ||
        state.combined_probe;
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    if direct_shm_only && state.dmabuf_advertised {
        return Err("SHM-only GPU session unexpectedly advertised DMA-BUF".into());
    }
    if !state.output_mode_received {
        return Err("two-window continuous client did not see the expected VM output dimensions".into());
    }
    if direct_shm_only {
        if state.alternate_output {println!("MELANIA_QEMU_DIRECT_SHM_ALT_CLIENT_SIZE=1024x768");}
        println!("MELANIA_QEMU_DIRECT_SHM_CURRENT_REFRESH_MILLIHZ={}",
            state.current_refresh_millihz.ok_or("SHM-only client never received current wl_output mode")?);
    }
    let installed_mixed=match std::env::var("MELANIA_QEMU_PACKAGED_APP_MIXED_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_mixed_scale && direct_shm_only &&
            !state.preview_withdrawal && !state.fractional_probe && !state.wake_input_probe &&
            !state.multihead_pointer_probe && !state.bound_absolute_probe &&
            !state.live_mode_client_shm &&
            std::env::var_os("MELANIA_QEMU_LATE_PREVIEW").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACED_LIVE_MODE_PREVIEW").is_none() &&
            std::env::var_os("MELANIA_QEMU_CONTINUOUS_DYNAMIC_CLIENT").is_none() &&
            std::env::var_os("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_ROTATED_RIGHT").is_none() &&
            ["sys_vendor","product_name"].iter().any(|field|
                std::fs::read_to_string(format!("/sys/class/dmi/id/{field}")).is_ok_and(|value|
                    ["QEMU","Bochs","KVM"].iter().any(|name|value.contains(name))))=>true,
        _=>return Err("installed mixed-scale client requires the isolated packaged guest".into()),
    };
    let generic_display=match std::env::var("MELANIA_QEMU_PACKAGED_GENERIC_DISPLAY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_mixed &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        _=>return Err("generic display client requires authenticated installed fixture".into()),
    };
    let generic_x11_display=match std::env::var("MELANIA_QEMU_PACKAGED_GENERIC_X11_DISPLAY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("YES_DISPOSABLE_QEMU") if generic_display && state.installed_reconnect_fixture=>true,
        _=>return Err("mixed X11 topology witness requires authenticated installed reconnect fixture".into()),
    };
    let wait_x11_stage=|expected:&str|->Result<(),Box<dyn Error>> {
        use std::{fs,os::unix::fs::MetadataExt};
        let runtime=std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?);
        let owner=fs::symlink_metadata(&runtime)?;
        if !runtime.is_absolute() || !owner.is_dir() || owner.mode()&0o777!=0o700 {
            return Err("untrusted generic X11 display runtime".into());
        }
        let path=runtime.join("melania-display-x11-stage");
        let deadline=Instant::now()+Duration::from_secs(18);
        loop {
            if fs::symlink_metadata(&path).is_ok_and(|meta|meta.is_file() &&
                meta.uid()==owner.uid() && meta.mode()&0o777==0o600) &&
                fs::read_to_string(&path).ok().as_deref()==Some(expected) {
                return Ok(());
            }
            if Instant::now()>=deadline {return Err(format!("X11 display stage not verified: {expected}").into());}
            thread::sleep(Duration::from_millis(50));
        }
    };
    if state.installed_withdrawal_fixture && !generic_display {
        return Err("installed withdrawal fixture lost the exact generic display admission".into());
    }
    let trial_scale=match std::env::var("MELANIA_QEMU_PACKAGED_TRIAL_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>150u32,
        Ok("150") if installed_mixed=>150,
        Ok("210") if installed_mixed=>210,
        _=>return Err("trial scale selector requires the isolated packaged guest".into()),
    };
    let repeat_scale=match std::env::var("MELANIA_QEMU_PACKAGED_REPEAT_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("yes") if installed_mixed && trial_scale==150 &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        _=>return Err("repeat scale fixture requires isolated protocol Revert".into()),
    };
    let repeat_keep=match std::env::var("MELANIA_QEMU_PACKAGED_REPEAT_KEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("yes") if repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some()=>true,
        _=>return Err("repeat Keep fixture requires the isolated protocol decisions".into()),
    };
    let primary_scale=match std::env::var("MELANIA_QEMU_PACKAGED_PRIMARY_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("yes") if installed_mixed && !repeat_scale && trial_scale==150 &&
            (std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
             std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none() ||
             std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_some() &&
             matches!(std::env::var("MELANIA_QEMU_PACKAGED_GUI_DECISION").as_deref(),Ok("revert"|"keep"|"expire")) &&
             std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none())=>true,
        _=>return Err("primary scale test requires isolated registered decision".into()),
    };
    let combined_rotated_scale=std::env::var("MELANIA_QEMU_PACKAGED_ORIENTATION").as_deref()==Ok("right90-keep-scale-revert");
    let installed_orientation=match std::env::var("MELANIA_QEMU_PACKAGED_ORIENTATION").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("right90-revert"|"primary90-revert") if installed_mixed && !repeat_scale && !primary_scale &&
            (std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
                std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none() ||
             std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_some() &&
                std::env::var("MELANIA_QEMU_PACKAGED_GUI_DECISION").as_deref()==Ok("revert") &&
                std::env::var("MELANIA_QEMU_PACKAGED_ORIENTATION").as_deref()==Ok("right90-revert"))=>true,
        Ok("right90-keep") if installed_mixed && !repeat_scale && !primary_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right90-keep-scale-revert") if installed_mixed && !repeat_scale && !primary_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right90-expire") if installed_mixed && !repeat_scale && !primary_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        _=>return Err("orientation trial requires the isolated packaged guest".into()),
    };
    let orientation_expiry=installed_orientation && std::env::var("MELANIA_QEMU_PACKAGED_ORIENTATION").as_deref()==Ok("right90-expire");
    let installed_refresh=match std::env::var("MELANIA_QEMU_PACKAGED_REFRESH").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("right-refresh-revert") if installed_mixed && !installed_orientation && !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right-refresh-keep") if installed_mixed && !installed_orientation && !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right-refresh-expire") if installed_mixed && !installed_orientation && !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        _=>return Err("refresh fixture requires isolated installed two-head guest".into()),
    };
    let resolution_reject_retry=std::env::var("MELANIA_QEMU_PACKAGED_RESOLUTION").as_deref()==Ok("right-resolution-reject-retry");
    let installed_resolution=match std::env::var("MELANIA_QEMU_PACKAGED_RESOLUTION").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("no") if installed_mixed=>false,
        Ok("right-resolution-revert") if installed_mixed && !installed_orientation && !installed_refresh &&
            !primary_scale && !repeat_scale &&
            (std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
             std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none() ||
             std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_some() &&
             std::env::var("MELANIA_QEMU_PACKAGED_GUI_DECISION").as_deref()==Ok("revert"))=>true,
        Ok("right-resolution-reject-retry") if installed_mixed && !installed_orientation && !installed_refresh &&
            !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right-resolution-keep") if installed_mixed && !installed_orientation && !installed_refresh &&
            !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        Ok("right-resolution-expire") if installed_mixed && !installed_orientation && !installed_refresh &&
            !primary_scale && !repeat_scale &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET").is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET").is_none() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_none()=>true,
        _=>return Err("resolution fixture requires isolated installed two-head guest".into()),
    };
    let resolution_expiry=installed_resolution && std::env::var("MELANIA_QEMU_PACKAGED_RESOLUTION").as_deref()==Ok("right-resolution-expire");
    let mut resolution_key=(0u16,0u16,0u32);
    let mut resolution_done=0u32;
    let mut resolution_previous:Option<melania_control::display_catalog::DisplayChoice>=None;
    let refresh_expiry=installed_refresh && std::env::var("MELANIA_QEMU_PACKAGED_REFRESH").as_deref()==Ok("right-refresh-expire");
    let mut installed_refresh_rate=0u32;
    let mut installed_refresh_done=0u32;
    let orientation_primary=installed_orientation && std::env::var("MELANIA_QEMU_PACKAGED_ORIENTATION").as_deref()==Ok("primary90-revert");
    let orientation_slot=if orientation_primary {0}else{1};
    let mut installed_orientation_done=0u32;
    let mut installed_orientation_neighbor_done=0u32;
    let mut previous_scale_choice:Option<melania_control::display_catalog::ScaleChoice>=None;
    let gui_decision=std::env::var("MELANIA_QEMU_PACKAGED_GUI_DECISION").ok();
    let installed_gui=installed_mixed && std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET").is_some() &&
        matches!(gui_decision.as_deref(),Some("revert"|"keep"|"expire"));
    let gui_keep=installed_gui && gui_decision.as_deref()==Some("keep");
    let installed_keep=installed_mixed && (gui_keep || std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET").is_some());
    let installed_runtime=if installed_mixed {
        use std::os::unix::fs::MetadataExt;
        let dir=std::path::PathBuf::from(std::env::var("XDG_RUNTIME_DIR")?);
        let meta=std::fs::symlink_metadata(&dir)?;
        if !dir.is_absolute() || !meta.is_dir() || meta.mode()&0o777!=0o700 {
            return Err("installed mixed-scale SHM requires a private runtime directory".into());
        }
        Some(dir)
    } else {None};
    let rotated_fixture=match std::env::var("MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_ROTATED_RIGHT").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm=>Some((180,wl_output::Transform::_180)),
        Ok("YES_DISPOSABLE_QEMU_90") if state.multihead_shm=>Some((270,wl_output::Transform::_270)),
        Ok("YES_DISPOSABLE_QEMU_270") if state.multihead_shm=>Some((90,wl_output::Transform::_90)),
        _=>return Err("invalid isolated rotated output expectation".into()),
    };
    if state.multihead_shm {
        if state.multi_modes.len()!=2 || !state.multi_modes.iter().any(|(_,mode)|(mode.0,mode.1)==(1280,800)) ||
            !state.multi_modes.iter().any(|(_,mode)|(mode.0,mode.1)==(1024,768)) {
            return Err("ordinary XDG client did not see two independent current modes".into());
        }
        for (index,expected) in initial_multihead_modes(installed_mixed).into_iter().enumerate() {
            let origin=if index==0 {left_origin} else {original_seam};
            // Mixed scaling can differ in physical layout but the original
            // first head still starts at zero and the second at its right edge.
            let (output,_,_,_)=state.paired_done.iter()
                .find(|(_,mode,pos,_)|*mode==expected && *pos==(origin,0))
                .ok_or("missing original verified multihead output proxy")?;
            state.original_membership_outputs[index]=Some(output.clone());
        }
        if let Some((degrees,transform))=rotated_fixture {
            for (i,wanted) in [wl_output::Transform::Normal,transform].into_iter().enumerate() {
                let bound=state.original_membership_outputs[i].as_ref().ok_or("rotated head lost original global")?;
                if !state.paired_transforms.iter().any(|(output,transform)|output==bound && *transform==wanted) {
                    return Err("real Wayland outputs did not advertise the expected per-head transform".into());
                }
            }
            println!("MELANIA_QEMU_XDG_SHM_MULTIHEAD_RIGHT_TRANSFORM_{degrees}=true");
        }
        for (_, (width,height,refresh)) in &state.multi_modes {
            println!("MELANIA_QEMU_XDG_SHM_MULTIHEAD_CLIENT_MODE size={width}x{height} refresh_millihz={refresh}");
        }
    }
    state.live_lock_input_probe=match std::env::var("MELANIA_QEMU_LIVE_LOCK_INPUT_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.multihead_shm &&
            std::env::var("MELANIA_QEMU_LIVE_LOCK_HOLD_CLIENT").as_deref()==Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("live lock input requires the explicit two-head hold fixture".into()),
    };
    state.live_lock_shortcut_probe=match std::env::var("MELANIA_QEMU_LIVE_LOCK_SHORTCUT_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.live_lock_input_probe=>true,
        _=>return Err("shortcut client requires the explicit live lock input fixture".into()),
    };
    let _keyboard=if state.alt_tab_probe || state.tab_probe || state.hover_focus_probe ||
        state.wake_input_probe || state.live_lock_input_probe {
        Some(state.seat.as_ref().ok_or("real wl_seat required for Alt+Tab")?
            .get_keyboard(&qh,()))
    } else {None};
    if state.wake_input_probe && (state.fractional_probe || state.multihead_pointer_probe || state.bound_absolute_probe) {
        return Err("wake and fractional pointer fixtures are mutually exclusive".into());
    }
    let _diagnostic_pointer=if state.wake_input_probe || state.fractional_probe || state.multihead_pointer_probe || state.bound_absolute_probe {
        Some(state.seat.as_ref().ok_or("real wl_seat required for diagnostic pointer")?
            .get_pointer(&qh,()))
    }else{None};
    if state.verify_output_membership && !state.multihead_mixed_scale &&
        state.integer_output_scale!=Some(if state.fractional_probe {2}else{1}) {
        return Err("wl_output did not advertise the expected integer scale".into());
    }
    let compositor=state.compositor.take().ok_or("wl_compositor missing")?;
    let wm=state.wm.take().ok_or("xdg_wm_base missing")?;
    let shm=state.shm.take().ok_or("wl_shm missing")?;
    let first=compositor.create_surface(&qh,());
    state.first_surface=Some(first.clone());
    let first_xdg=wm.get_xdg_surface(&first,&qh,1u8);
    let first_top=first_xdg.get_toplevel(&qh,1u8);
    first_top.set_title("Melania QEMU retained continuous A".into());
    let _first_fraction=if state.fractional_probe || state.multihead_mixed_scale {
        let scale=state.fraction_manager.as_ref().ok_or("fractional scale manager missing")?
            .get_fractional_scale(&first,&qh,0usize);
        let viewport=state.viewporter.as_ref().ok_or("viewporter missing")?.get_viewport(&first,&qh,());
        let (w,h)=if state.multihead_mixed_scale {(W as i32,H as i32)} else {(240,149)};
        viewport.set_destination(w,h);
        first.set_buffer_scale(1);
        first_xdg.set_window_geometry(0,0,w,h);
        Some((scale,viewport))
    }else{None};
    first.commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state)?;
        if state.xdg_acked {break;}
    }
    if !state.xdg_acked {return Err("first xdg configure not received".into());}
    state.xdg_acked=false;
    let second=compositor.create_surface(&qh,());
    state.second_surface=Some(second.clone());
    let second_xdg=wm.get_xdg_surface(&second,&qh,2u8);
    let second_top=second_xdg.get_toplevel(&qh,2u8);
    second_top.set_title("Melania QEMU retained continuous B".into());
    let _second_fraction=if state.fractional_probe || state.multihead_mixed_scale {
        let scale=state.fraction_manager.as_ref().ok_or("fractional scale manager missing")?
            .get_fractional_scale(&second,&qh,1usize);
        let viewport=state.viewporter.as_ref().ok_or("viewporter missing")?.get_viewport(&second,&qh,());
        let (w,h)=if state.multihead_mixed_scale {(W as i32,H as i32)} else {(240,149)};
        viewport.set_destination(w,h);
        second.set_buffer_scale(1);
        second_xdg.set_window_geometry(0,0,w,h);
        Some((scale,viewport))
    }else{None};
    second.commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state)?;
        if state.xdg_acked {break;}
    }
    if !state.xdg_acked {return Err("second xdg configure not received".into());}
    if state.verify_output_membership && (state.output_enters!=[0,0] || state.output_enter_error) {
        return Err("unbuffered xdg role acquired output membership before presentation".into());
    }
    if state.fractional_probe {
        if state.fractions!=[180,180] {
            return Err("expected fractional recommendation before first buffer".into());
        }
        println!("MELANIA_QEMU_FRACTIONAL_SHM_TWO_PREFERENCES=180,180");
    }
    println!("MELANIA_NATIVE_CONTINUOUS_TWO_XDG_CONFIGURED=true");
    std::io::stdout().flush()?;

    // A1 B2 A3 B4 ... A11 B12. A's old image survives B's commit.
    // Each client owns an independent wl_shm buffer and wl_surface.
    let dynamic=std::env::var("MELANIA_QEMU_CONTINUOUS_DYNAMIC_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    if state.live_mode_client_shm && (dynamic || managed_role_pixels || state.tab_probe ||
        state.alt_tab_probe || state.hover_focus_probe) {
        return Err("candidate SHM requires the fixed two-window fixture".into());
    }
    let vt_hold=match std::env::var("MELANIA_QEMU_PREPARED_VT_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("DUAL_IDLE_LOSS_DISPOSABLE_QEMU") if !dynamic && !managed_role_pixels && !state.live_mode_client_shm &&
            !state.tab_probe && !state.alt_tab_probe && !state.hover_focus_probe=>true,
        _=>return Err("two-window VT client requires the fixed copied-SHM layout".into()),
    };
    if state.wake_input_probe && !vt_hold {
        return Err("authenticated wake input client requires the fixed retained pair".into());
    }
    if dynamic {
        println!("MELANIA_NATIVE_CONTINUOUS_DYNAMIC_SIZES=320x192;220x180");
        println!("MELANIA_NATIVE_CONTINUOUS_DYNAMIC_SHRINK=400x240->320x192;280x200->220x180");
        std::io::stdout().flush()?;
    }
    let paced_mode_preview=state.multihead_shm &&
        std::env::var("MELANIA_QEMU_PACED_LIVE_MODE_PREVIEW").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let manual_mode_revert=paced_mode_preview &&
        std::env::var("MELANIA_QEMU_PACED_LIVE_MODE_REVERT").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let manual_mode_keep=paced_mode_preview &&
        std::env::var("MELANIA_QEMU_PACED_LIVE_MODE_KEEP").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if manual_mode_keep && manual_mode_revert {return Err("two resolution choices overlap".into());}
    let preview_secondary=std::env::var("MELANIA_QEMU_PREVIEW_SECONDARY").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let preview_half_turn=std::env::var("MELANIA_QEMU_PREVIEW_HALF_TURN").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let preview_portrait=match std::env::var("MELANIA_QEMU_LIVE_PORTRAIT_DEGREES").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok("90") if preview_half_turn && state.multihead_mixed_scale=>Some((90,wl_output::Transform::_270)),
        Ok("270") if preview_half_turn && state.multihead_mixed_scale=>Some((270,wl_output::Transform::_90)),
        _=>return Err("invalid isolated live portrait client expectation".into()),
    };
    let (software_angle,candidate_transform)=preview_portrait.unwrap_or((180,wl_output::Transform::_180));
    let late_kind=std::env::var("MELANIA_QEMU_LATE_PREVIEW");
    let rotate_removed=late_kind.as_deref()==Ok("HALF_TURN_WITHDRAWAL") && preview_half_turn &&
        state.preview_withdrawal && !state.multihead_mixed_scale && preview_portrait.is_none();
    if late_kind.as_deref()==Ok("HALF_TURN_WITHDRAWAL") && !rotate_removed {
        return Err("software turn on the removed head requires the exact unscaled fixture".into());
    }
    let half_turn_expiry=preview_half_turn && late_kind.as_deref()==Ok("HALF_TURN_EXPIRES");
    if preview_half_turn && (preview_secondary || !paced_mode_preview ||
        !matches!((late_kind.as_deref(),manual_mode_revert,manual_mode_keep),
            (Ok("REARM_AFTER_REVERT"|"HALF_TURN_TRANSLATED_REVERT"),true,false)|(Ok("HALF_TURN_KEEP"),false,true)|
            (Ok("HALF_TURN_EXPIRES"),false,false)|(Ok("HALF_TURN_WITHDRAWAL"),false,false))) {
        return Err("live half-turn client requires the explicit isolated settlement fixture".into());
    }
    if preview_secondary && !manual_mode_keep {
        return Err("secondary fixture requires the paced confirmed mode".into());
    }
    let repeat_mode=late_kind.as_deref()==Ok("REPEAT_RESTORE_KEEP");
    let kept_repeat=late_kind.as_deref()==Ok("REPEAT_KEEP_RESTORE");
    let late_preview=preview_half_turn || repeat_mode || kept_repeat ||
        matches!(late_kind.as_deref(),Ok("YES_DISPOSABLE_QEMU"|"REARM_AFTER_REVERT"));
    if late_preview && ((preview_secondary && late_kind.as_deref()!=Ok("YES_DISPOSABLE_QEMU")) ||
        (late_kind.as_deref()==Ok("REARM_AFTER_REVERT") && !manual_mode_revert) ||
        ((late_kind.as_deref()==Ok("YES_DISPOSABLE_QEMU") || repeat_mode || kept_repeat) && !manual_mode_keep)) {
        return Err("late Settings fixture requires the declared monitor and mode decision".into());
    }
    if state.preview_withdrawal && (!paced_mode_preview || manual_mode_keep || manual_mode_revert ||
        preview_secondary || (!rotate_removed && (preview_half_turn || late_preview)) || state.wake_input_probe ||
        dynamic || managed_role_pixels || state.tab_probe || state.alt_tab_probe ||
        state.multihead_pointer_probe || state.bound_absolute_probe || rotated_fixture.is_some()) {
        return Err("preview survivor client must not overlap another fixture".into());
    }
    if translated && (!preview_half_turn || !manual_mode_revert || state.preview_withdrawal ||
        state.fractional_probe || dynamic || managed_role_pixels || state.tab_probe ||
        state.alt_tab_probe || state.hover_focus_probe || state.wake_input_probe || vt_hold || rotated_fixture.is_some()) {
        return Err("translated preview cannot overlap another client fixture".into());
    }
    let first_candidate=if late_preview {5} else {3};
    let idle_catalog=std::env::var("MELANIA_QEMU_IDLE_CATALOG").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if idle_catalog && (!state.multihead_shm || paced_mode_preview) {
        return Err("unrequested display fixture requires the ordinary two-head client".into());
    }
    let idle_started=Instant::now();
    let saved_heads=if paced_mode_preview || idle_catalog {
        let find=|mode,origin|state.paired_done.iter()
            .find(|(_,m,o,_)|(*m,*o)==(mode,origin))
            .map(|(head,_,_,count)|(head.clone(),*count)).ok_or("missing original wl_output.done cohort");
        Some([find((1280,800,74994),(left_origin,0))?,find((1024,768,60004),(original_seam,0))?])
    } else {None};
    let mut translated_assertions=translated.then(||TranslatedPreviewAssertions::begin(&state)).transpose()?;
    let mut previous_done=saved_heads.as_ref().map(|[a,b]|[a.1,b.1]).unwrap_or_default();
    let refresh_trial=std::env::var("MELANIA_QEMU_OWNED_REFRESH_CLIENT").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let keep_refresh=match std::env::var("MELANIA_QEMU_OWNED_REFRESH_DECISION").as_deref() {
        Ok("keep") if refresh_trial=>true,
        Ok("expire" | "revert") if refresh_trial=>false,
        Err(_) if !refresh_trial=>false,
        _=>return Err("invalid isolated refresh decision".into()),
    };
    let refresh_outputs=if refresh_trial {
        if !state.multihead_shm || paced_mode_preview || state.multihead_mixed_scale ||
            state.paired_done.len()!=2 {
            return Err("owned refresh observer requires the original two-head plain client".into());
        }
        let find=|origin|state.paired_done.iter().find(|(_,_,o,_)|*o==origin)
            .map(|(proxy,mode,origin,_)|(proxy.clone(),*mode,*origin)).ok_or("missing original output");
        Some([find((0,0))?,find((1280,0))?])
    } else {None};
    for index in 1..=12u32 {
        if state.installed_withdrawal_fixture && index==withdraw_at+1 {
            // The original two windows remain mapped. No more frame is
            // submitted until the independently unplugged right global
            // vanishes and B enters the exact original primary proxy.
            let surviving_index=if state.installed_withdrawal_primary {1}else{0};
            let surviving_mode=if state.installed_withdrawal_primary {(1024,768,74993)}else{(1280,800,74994)};
            let surviving=state.original_membership_outputs[surviving_index].clone().ok_or("lost original surviving output")?;
            let deadline=Instant::now()+Duration::from_secs(22);
            loop {
                queue.roundtrip(&mut state)?;
                if state.withdrawal_wire_failed || state.frame_done_count!=withdraw_at ||
                    state.first_surface.as_ref()!=Some(&first) || state.second_surface.as_ref()!=Some(&second) ||
                    !first.is_alive() || !second.is_alive() {
                    return Err("installed withdrawal created a false callback or replaced an original role".into());
                }
                if state.withdrawn_global.is_some() && state.relocated_membership==2 &&
                    state.fractions==[120,120] &&
                    state.paired_done.iter().any(|(proxy,mode,origin,_)|
                        proxy==&surviving && *mode==surviving_mode && *origin==(0,0)) &&
                    state.paired_transforms.iter().any(|(output,transform)|output==&surviving && *transform==wl_output::Transform::Normal) {
                    if state.installed_withdrawal_active {
                        use melania_control::display_mode::{request,ModeCommand,ModeReply};
                        let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET")
                            .ok_or("withdrawal lost authenticated mode endpoint")?);
                        let old=(1u64<<63)+2;
                        // A verified surviving wl_output batch can arrive
                        // before the managed shell finishes acknowledging its
                        // new geometry. Pending is not a stale decision grant.
                        // Both old commands MUST be rejected immediately and
                        // on every bounded poll; do not send a new app frame
                        // until the original transaction actually becomes Idle.
                        let status=request(&path,ModeCommand::Status)?;
                        let keep=request(&path,ModeCommand::Keep(old))?;
                        let revert=request(&path,ModeCommand::Revert(old))?;
                        if keep!=ModeReply::Rejected || revert!=ModeReply::Rejected {
                            return Err(format!("unplugged preview accepted stale decision: keep={keep:?} revert={revert:?} status={status:?}").into());
                        }
                        if status==ModeReply::Pending {
                            if Instant::now()>=deadline {
                                return Err("unplugged preview never settled after rejecting both stale decisions".into());
                            }
                            thread::sleep(Duration::from_millis(40));
                            continue;
                        }
                        if status!=ModeReply::Idle {
                            return Err(format!("unplugged preview did not retire old confirmation: {status:?}").into());
                        }
                        println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_STALE_TRIAL_REJECTED=true");
                        if state.installed_withdrawal_primary {
                            println!("MELANIA_QEMU_PACKAGED_SELECTED_SURVIVOR_ORIGINAL_WIRE=1024x768@74993 origin=0,0 scale120=120 transform=0");
                        }
                    }
                    println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_WIRE_VERIFIED role_a={} role_b={} removed_global={}",
                        first.id().protocol_id(),second.id().protocol_id(),state.withdrawn_global.unwrap());
                    std::io::stdout().flush()?;
                    if generic_x11_display {wait_x11_stage("withdrawal-painted\n")?;}
                    break;
                }
                if Instant::now()>=deadline {return Err("installed withdrawal wire publication expired".into());}
                thread::sleep(Duration::from_millis(40));
            }
        }
        if state.installed_reconnect_fixture && index==9 {
            let left=state.original_membership_outputs[0].clone().ok_or("reconnect lost original surviving proxy")?;
            let old_right=state.original_membership_outputs[1].clone().ok_or("reconnect lost original retired proxy")?;
            let deadline=Instant::now()+Duration::from_secs(22);
            loop {
                queue.roundtrip(&mut state)?;
                if state.withdrawal_wire_failed || state.frame_done_count!=8 ||
                    state.first_surface.as_ref()!=Some(&first) || state.second_surface.as_ref()!=Some(&second) ||
                    !first.is_alive() || !second.is_alive() || state.relocated_membership!=2 ||
                    state.fractions!=[120,120] {
                    println!("MELANIA_QEMU_PACKAGED_RECONNECT_WIRE_FAILURE callbacks={} membership={} fractions={:?} wire_failed={} role_a_alive={} role_b_alive={}",
                        state.frame_done_count,state.relocated_membership,state.fractions,state.withdrawal_wire_failed,first.is_alive(),second.is_alive());
                    return Err("reconnect replaced an original role, moved it or generated a false callback".into());
                }
                if let Some((name,returning))=state.returned_global.as_ref() {
                    if returning!=&old_right && returning!=&left &&
                        returning.id().protocol_id()!=old_right.id().protocol_id() &&
                        returning.id().protocol_id()!=left.id().protocol_id() &&
                        reconnect_global_name_allowed(*name,state.withdrawn_global,
                            &state.original_output_names.iter().map(|(id,_)|*id).collect::<Vec<_>>()) &&
                        state.paired_done.iter().any(|(proxy,mode,origin,_)|
                            proxy==returning && *mode==(1024,768,74993) && *origin==(1280,0)) &&
                        state.paired_done.iter().any(|(proxy,mode,origin,_)|
                            proxy==&left && *mode==(1280,800,74994) && *origin==(0,0)) {
                        let survivor_name=state.original_output_names.iter().find(|(_,proxy)|proxy==&left)
                            .map(|(id,_)|*id).ok_or("reconnect lost original survivor registry name")?;
                        println!("MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_FRESH_GLOBAL old={} new={} survivor={} old_proxy={} new_proxy={} survivor_proxy={} role_a={} role_b={} reused={}",
                            state.withdrawn_global.unwrap(),name,survivor_name,old_right.id().protocol_id(),
                            returning.id().protocol_id(),left.id().protocol_id(),first.id().protocol_id(),second.id().protocol_id(),
                            Some(*name)==state.withdrawn_global);
                        std::io::stdout().flush()?;
                        if generic_x11_display {wait_x11_stage("reconnect-painted\n")?;}
                        break;
                    }
                }
                if Instant::now()>=deadline {return Err("reconnect did not advertise a new actual original-size wl_output".into());}
                thread::sleep(Duration::from_millis(40));
            }
        }
        if let Some([left,right])=&refresh_outputs {
            if index==3 || index==5 {
                let (stage,rate)=if index==3 {("candidate",74993)}else if keep_refresh {("kept",74993)}else{("restored",60004)};
                let gate=std::path::Path::new("/run/melania-native-qemu").join(format!("owned-refresh-{stage}-sampled"));
                let deadline=Instant::now()+Duration::from_secs(if index==3 {25}else{63});
                loop {
                    queue.roundtrip(&mut state)?;
                    let match_proxy=|(proxy,mode,origin):&(wl_output::WlOutput,(i32,i32,i32),(i32,i32))|
                        state.paired_done.iter().any(|(actual,m,o,_)|actual==proxy && m==mode && o==origin);
                    if gate.is_file() {
                        if state.paired_done.len()!=2 || !match_proxy(left) ||
                            !match_proxy(&(right.0.clone(),(1024,768,rate),right.2)) {
                            return Err("same-proxy selected refresh or unchanged spectator not observed".into());
                        }
                        println!("MELANIA_QEMU_OWNED_REFRESH_CLIENT_OUTPUT={stage} rate={rate} proxy={} surface={}",
                            right.0.id().protocol_id(),second.id().protocol_id());
                        break;
                    }
                    if Instant::now()>=deadline {return Err("owned refresh kernel sample timed out".into());}
                    thread::sleep(Duration::from_millis(20));
                }
            }
        }
        if idle_catalog && index>1 {
            std::thread::sleep(Duration::from_millis(900));
            queue.roundtrip(&mut state)?;
            let baseline=saved_heads.as_ref().ok_or("missing idle display baseline")?;
            if state.paired_done.len()!=2 || !baseline.iter().enumerate().all(|(i,(proxy,done))|{
                let expected=if i==0 {((1280,800,74994),(0,0))} else {((1024,768,60004),(1280,0))};
                state.paired_done.iter().any(|(output,mode,origin,count)|
                    output==proxy && (*mode,*origin)==expected && count==done)
            }) {
                return Err("idle Settings unexpectedly changed a registered output".into());
            }
        }
        // The real Wayland windows remain mapped. Produce frames on
        // both sides of the actual 50s native preview deadline.
        if paced_mode_preview && (4..=11).contains(&index) &&
            (!state.preview_withdrawal || index<11) {
            let pace=if state.preview_withdrawal {
                Duration::from_millis(350)
            } else if manual_mode_keep {
                Duration::from_millis(if index==11 {51000}else{350})
            } else if manual_mode_revert {
                Duration::from_millis(if index==11 {3000}else{350})
            } else if half_turn_expiry {
                // Both windows draw during the countdown, but frame 11
                // waits on the actual Wayland rollback notification below.
                Duration::from_millis(350)
            } else {Duration::from_secs(if index==11 {19}else{5})};
            std::thread::sleep(pace);
        }
        if kept_repeat && matches!(index,7|8|11) {
            let heads=saved_heads.as_ref().ok_or("missing original two proxies")?;
            let report=std::env::var_os("MELANIA_QEMU_SECONDARY_CHOICE_FILE")
                .ok_or("missing kept-followup GTK timing receipt")?;
            if index==7 {
                let ready=std::path::PathBuf::from(&report).with_extension("kept");
                let end=Instant::now()+Duration::from_secs(22);
                while std::fs::read_to_string(&ready).ok().and_then(|line|
                    line.trim().parse::<u64>().ok()).is_none_or(|revision|revision==0) {
                    if Instant::now()>=end {return Err("GTK did not observe the kept catalog before frame 7".into());}
                    queue.roundtrip(&mut state)?;
                    thread::sleep(Duration::from_millis(40));
                }
            }
            let right=if index==8 {
                let end=Instant::now()+Duration::from_secs(22);
                let text=loop {
                    if let Ok(text)=std::fs::read_to_string(&report) {break text;}
                    if Instant::now()>=end {return Err("GTK did not select the kept followup mode".into());}
                    queue.roundtrip(&mut state)?;
                    thread::sleep(Duration::from_millis(40));
                };
                let fields=text.split_whitespace().map(str::parse::<i32>).collect::<Result<Vec<_>,_>>()?;
                let [connector,w,h,hz]=fields.as_slice() else {return Err("invalid GTK followup timing receipt".into());};
                if *connector<=0 || (*w,*h)==(1024,768) || *hz<=0 {
                    return Err("invalid kept-followup secondary timing".into());
                }
                (*w,*h,*hz)
            } else {(1024,768,60004)};
            let end=Instant::now()+Duration::from_secs(22);
            loop {
                queue.roundtrip(&mut state)?;
                let expected=[((1024,768,60004),(0,0)),(right,(1024,0))];
                if state.paired_done.len()==2 && heads.iter().enumerate().all(|(i,(proxy,_))|
                    state.paired_done.iter().any(|(output,mode,origin,done)|
                        output==proxy && (*mode,*origin)==expected[i] &&
                        (if index==7 {*done==previous_done[i]}
                            else if i==1 {*done>previous_done[i]}else{*done>=previous_done[i]}))) {
                    for (i,(proxy,_)) in heads.iter().enumerate() {
                        previous_done[i]=state.paired_done.iter().find(|(output,_,_,_)|output==proxy)
                            .ok_or("lost original kept proxy")?.3;
                    }
                    break;
                }
                if Instant::now()>=end {return Err(format!("kept-followup metadata did not settle before frame {index}").into());}
                thread::sleep(Duration::from_millis(40));
            }
            println!("MELANIA_QEMU_XDG_KEEP_FOLLOWUP_SAME_PROXIES_BEFORE_FRAME={index}");
        }
        if state.preview_withdrawal && index==11 {
            let heads=saved_heads.as_ref().ok_or("missing original preview head proxies")?;
            let (a,b)=(&first,&second);
            let end=Instant::now()+Duration::from_secs(18);
            loop {
                queue.roundtrip(&mut state)?;
                if state.withdrawal_wire_failed || state.frame_done_count!=10 ||
                    state.first_surface.as_ref()!=Some(a) || state.second_surface.as_ref()!=Some(b) ||
                    !a.is_alive() || !b.is_alive() {
                    return Err("preview withdrawal changed the original roles or completed a false frame".into());
                }
                if state.withdrawn_global.is_some() && state.relocated_membership==2 &&
                    (!state.multihead_mixed_scale || state.fractions==after_loss) &&
                    state.paired_done.iter().any(|(proxy,mode,origin,done)|
                        proxy==&heads[0].0 && *mode==(1280,800,74994) &&
                        *origin==(0,0) && if rotate_removed {
                            *done>=previous_done[0] && state.paired_transforms.iter().any(|(head,angle)|
                                head==proxy && *angle==wl_output::Transform::Normal)
                        } else {*done>previous_done[0]}) {
                    println!("MELANIA_QEMU_PREVIEW_SURVIVOR_SAME_ROLES role_a={} role_b={} removed_global={}",
                        a.id().protocol_id(),b.id().protocol_id(),state.withdrawn_global.unwrap());
                    if state.multihead_mixed_scale {
                        println!("MELANIA_QEMU_PREVIEW_SURVIVOR_SCALE_CHANGED={},{}:{},{} before_frame=11",
                            before_loss[0],before_loss[1],after_loss[0],after_loss[1]);
                    }
                    std::io::stdout().flush()?;
                    break;
                }
                if Instant::now()>=end {return Err("preview survivor did not publish the exact loss and membership".into());}
                thread::sleep(Duration::from_millis(40));
            }
        }
        if let Some(heads)=saved_heads.as_ref().filter(|_|paced_mode_preview &&
            (index==first_candidate || (index==11 && !kept_repeat && !state.preview_withdrawal) ||
                (repeat_mode && matches!(index,7|8)))) {
            if late_preview && (index==first_candidate || (repeat_mode && matches!(index,7|8)) ||
                (preview_half_turn && index==11 && !manual_mode_keep)) {
                // The verified Wayland transition, not a local sleep,
                // releases the next app frame after each control decision.
                let end=Instant::now()+Duration::from_secs(if half_turn_expiry && index==11 {55}else{22});
                let wanted=if repeat_mode && index==7 {(1280,800,74994)}else{(1024,768,60004)};
                loop {
                    queue.roundtrip(&mut state)?;
                    let target=if preview_secondary || preview_half_turn {1} else {0};
                    if state.paired_done.iter().any(|(output,mode,origin,count)|
                        output==&heads[target].0 && *count>previous_done[target] &&
                        (if preview_half_turn {
                            let transform=if index==11 {wl_output::Transform::Normal}else{candidate_transform};
                            (*mode,*origin)==((1024,768,60004),(original_seam,0)) &&
                                state.paired_transforms.iter().any(|(proxy,angle)|
                                    proxy==output && *angle==transform)
                        } else if preview_secondary {
                            // The exact independent GTK timing receipt is
                            // checked below, after the selected head changes.
                            *origin==(1280,0) && *mode!=(1024,768,60004)
                        } else {(*mode,*origin)==(wanted,(0,0))})) {break;}
                    if Instant::now()>=end {return Err(format!("late live preview never updated the real output before frame {index}").into());}
                    thread::sleep(Duration::from_millis(40));
                }
            }
            queue.roundtrip(&mut state)?;
            let restore=(index==11 && !manual_mode_keep) || (repeat_mode && index==7);
            let kept=index==11 && manual_mode_keep;
            let left=if restore || preview_secondary || preview_half_turn {(1280,800,74994)}else{(1024,768,60004)};
            let right=if preview_secondary && !restore {
                let report=std::env::var_os("MELANIA_QEMU_SECONDARY_CHOICE_FILE")
                    .ok_or("missing GTK secondary choice receipt path")?;
                let text=std::fs::read_to_string(report)?;
                let fields=text.split_whitespace().map(str::parse::<i32>).collect::<Result<Vec<_>,_>>()?;
                let [connector,w,h,hz]=fields.as_slice() else {return Err("invalid GTK secondary choice receipt".into());};
                if *connector<=0 || !(640..=1600).contains(w) || !(480..=1200).contains(h) ||
                    (*w,*h)==(1024,768) || *hz<=0 {
                    return Err("invalid advertised GTK secondary timing".into());
                }
                (*w,*h,*hz)
            } else {(1024,768,60004)};
            let seam=if restore || preview_secondary || preview_half_turn {original_seam}else{candidate_seam};
            let expected=[(left,(left_origin,0)),(right,(seam,0))];
            if state.paired_done.len()!=2 {return Err("live wl_output replaced an original global".into());}
            for (i,(output,_)) in heads.iter().enumerate() {
                let (_,mode,origin,done)=state.paired_done.iter().find(|(head,_,_,_)|head==output)
                    .ok_or("live wl_output lost a bound head")?;
                let complete=if kept {*done==previous_done[i]}
                    else if (preview_secondary || preview_half_turn) && i==0 {*done>=previous_done[i]}
                    else {*done>previous_done[i]};
                if (*mode,*origin)!=expected[i] || !complete {
                    return Err(format!("wl_output did not publish the exact paired mode and origin before frame {index}: {mode:?} at {origin:?}").into());
                }
                previous_done[i]=*done;
                if preview_half_turn {
                    let wanted=if i==1 && !restore {candidate_transform}else{wl_output::Transform::Normal};
                    if !state.paired_transforms.iter().any(|(proxy,orientation)|proxy==output && *orientation==wanted) {
                        return Err("live half-turn did not update only the original right head".into());
                    }
                }
            }
            if preview_half_turn {
                println!("MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES={} before_frame={index}",
                    if restore {0}else{software_angle});
                if let Some((angle,_))=preview_portrait {
                    println!("MELANIA_QEMU_XDG_LIVE_PORTRAIT_WIRE={} before_frame={index}",
                        if restore {0}else{360-angle});
                }
            }
            println!("MELANIA_QEMU_XDG_SHM_MULTIHEAD_WL_OUTPUT={} right_x={seam} before_frame={index}",
                if kept {"kept"}else if restore {"restored"}else{"candidate"});
            if repeat_mode && kept {
                println!("MELANIA_QEMU_XDG_REPEATED_PREVIEW_SAME_PROXIES=true");
            }
            if preview_secondary && kept {
                println!("MELANIA_QEMU_XDG_SECONDARY_ONLY_KEEP_SAME_PROXIES=true");
            }
        }
        let surface=if index%2==1 {&first} else {&second};
        if managed_role_pixels && matches!(index,3|5|7|9) {
            // A real client request (not a state-model fixture) changes the
            // xdg_toplevel role. Wait for the paired xdg_surface ack before
            // attaching a new wl_shm image of exactly the configured size.
            state.resize_requested_a=None;
            state.resize_acked_a=false;
            match index {
                3=>first_top.set_maximized(),
                5=>first_top.unset_maximized(),
                7=>first_top.set_fullscreen(None),
                9=>first_top.unset_fullscreen(),
                _=>unreachable!(),
            }
            let deadline=Instant::now()+Duration::from_secs(10);
            while !state.resize_acked_a {
                if Instant::now()>=deadline {
                    return Err(format!("managed role frame {index} configure/ACK timed out").into());
                }
                queue.roundtrip(&mut state)?;
            }
            let expected=if index==3 || index==7 {(1280,800)} else {(W,H)};
            if state.resize_requested_a!=Some(expected) {
                return Err(format!(
                    "managed role frame {index} size {:?} not {expected:?}",
                    state.resize_requested_a).into());
            }
            println!("MELANIA_NATIVE_MANAGED_ROLE_CLIENT_ACK={index} size={}x{}",
                     expected.0,expected.1);
            std::io::stdout().flush()?;
        }
        // Frames 7 and 8 must honor the compositor's xdg_toplevel.configure
        // dimensions and the matching xdg_surface.ack_configure serial.
        // No buffer from the smaller geometry is submitted beforehand.
        if dynamic && state.dynamic_xdg_resize && (index==7 || index==8) {
            let deadline=Instant::now()+Duration::from_secs(10);
            loop {
                let done=if index==7 {state.resize_acked_a}
                         else {state.resize_acked_b};
                if done {break;}
                if Instant::now()>deadline {
                    return Err("xdg resize configure/ACK roundtrip timed out".into());
                }
                queue.roundtrip(&mut state)?;
            }
            let size=if index==7 {state.resize_requested_a}
                     else {state.resize_requested_b};
            let expected=if index==7 {(320,192)} else {(220,180)};
            if size!=Some(expected) {
                return Err(format!("xdg configure geometry mismatch at frame {index}").into());
            }
            println!("MELANIA_NATIVE_CLIENT_XDG_RESIZE_ACK_{}=true",
                     if index==7 {"A"} else {"B"});
            std::io::stdout().flush()?;
        }
        // Both clients replace their old wl_shm content with the requested
        // geometry and the CPU compositor clears the old pixels in QMP.
        let dense_frame=if dense_left {(index>=3 && index%2==1) || index>=11}
            else {active_geometry.is_none() && state.multihead_mixed_scale && index>=4 && index%2==0 &&
                (!generic_display || index==4) && (!state.preview_withdrawal || index<=10)};
        let (client_w,client_h)=if primary_scale && (index==3 || installed_keep && index>=5 && index%2==1) {
            if state.fractions!=[150,180] {return Err("primary trial lacks real fractional preference".into());}
            (W*5/4,H*5/4)
        } else if dense_frame {
            let slot=if index%2==1 {0}else{1};
            if combined_rotated_scale && index==8 {
                if state.fractions[slot]!=150 {return Err("rotated trial lacks actual 125% preference".into());}
                (W*5/4,H*5/4)
            } else if installed_mixed && !installed_orientation && !installed_refresh && !installed_resolution && !primary_scale && (index==4 || installed_keep || repeat_scale && index==8) {
                let requested=if repeat_scale && index==8 {210}else{trial_scale};
                if state.fractions[slot]!=requested {return Err("trial window did not receive selected fractional preference".into());}
                (W*requested as usize/120,H*requested as usize/120)
            } else {
                if state.fractions[slot]!=180 {return Err("XDG role did not receive the verified 150% preference".into());}
                (W*3/2,H*3/2)
            }
        } else if managed_role_pixels {
            if index%2==1 {state.resize_requested_a.unwrap_or((W,H))}
            else {(W,H)}
        } else if dynamic {
            if index%2==1 {
                if index<7 {(400usize,240usize)}
                else if state.dynamic_xdg_resize {
                    state.resize_requested_a.ok_or("unconfigured xdg window A")?
                } else {(320usize,192usize)}
            } else if index<8 {(280usize,200usize)}
            else if state.dynamic_xdg_resize {
                state.resize_requested_b.ok_or("unconfigured xdg window B")?
            } else {(220usize,180usize)}
        } else {(W,H)};
        let mut pixels=vec![0u8;client_w*client_h*4];
        let red=(30+(index*17)%200) as u8;
        let green=(40+(index*31)%190) as u8;
        let blue=(25+(index*43)%210) as u8;
        // A second independent proof: B uses actual premultiplied Wayland
        // ARGB8888 at half opacity. The generic renderer must blend ONCE.
        let translucent=dynamic && index%2==0;
        let premul=|component:u8|((u16::from(component)*128+127)/255) as u8;
        let portrait=rotated_fixture.is_some_and(|(degrees,_)|degrees!=180) && index%2==0;
        for (offset,pixel) in pixels.chunks_exact_mut(4).enumerate() {
            if translucent {
                pixel.copy_from_slice(&[
                    premul(blue),premul(green),premul(red),128
                ]);
            } else if portrait {
                let red=if offset%client_w>=client_w/2 {red.wrapping_add(79)} else {red};
                let green=if offset/client_w>=client_h/2 {green.wrapping_add(83)} else {green};
                pixel.copy_from_slice(&[blue,green,red,0]);
            } else {
                pixel.copy_from_slice(&[blue,green,red,0]);
            }
        }
        // The same disposable VM runs Stage48 before Stage49. Use a distinct
        // source filename in the reopen scenario: create_new must not
        // overwrite earlier client-owned wl_shm fixtures.
        let path=if let Some(dir)=installed_runtime.as_ref() {
            dir.join(format!("melania-packaged-mixed-client-{}-{index}.bgra",std::process::id()))
                .into_os_string().into_string().map_err(|_|"invalid private runtime directory")?
        } else if vt_hold || direct_shm_only {
            format!("/run/melania-native-qemu/dual-vt-client-{}-{index}.bgra",std::process::id())
        } else if state.combined_probe {
            format!("/run/melania-native-qemu/combined-tab-client-{index}.bgra")
        } else if state.tab_probe {
            format!("/run/melania-native-qemu/tab-stack-client-{index}.bgra")
        } else if state.alt_tab_probe {
            format!("/run/melania-native-qemu/alt-tab-client-{index}.bgra")
        } else if state.hover_focus_probe {
            format!("/run/melania-native-qemu/hover-focus-client-{index}.bgra")
        } else if managed_role_pixels {
            // Stage81B runs after Stage48 in the SAME QEMU guest: create_new
            // must not collide with earlier two-window fixture filenames.
            format!("/run/melania-native-qemu/managed-role-client-{index}.bgra")
        } else if dynamic {
            format!("/run/melania-native-qemu/continuous-dynamic-client-{index}.bgra")
        } else if std::env::var("MELANIA_QEMU_CONTINUOUS_REOPEN_CLIENT")
            .as_deref()==Ok("YES_QEMU_VM") {
            format!("/run/melania-native-qemu/continuous-reopen-seed-{index}.bgra")
        } else {
            format!("/run/melania-native-qemu/continuous-two-client-{index}.bgra")
        };
        let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
        if vt_hold || direct_shm_only { std::fs::remove_file(&path)?; }
        file.write_all(&pixels)?;
        file.sync_all()?;
        let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&qh,());
        let buffer=pool.create_buffer(
            0,client_w as i32,client_h as i32,
            (client_w*4) as i32,
            if translucent {wl_shm::Format::Argb8888} else {wl_shm::Format::Xrgb8888},
            &qh,()
        );
        let live_candidate=if index==2 && state.live_mode_client_shm {
            let path=format!("/run/melania-native-qemu/live-candidate-client-{}.bgra",std::process::id());
            let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
            std::fs::remove_file(&path)?;
            let changed=[167u8,93,211,0].repeat(W*H);
            file.write_all(&changed)?;
            let candidate_pool=shm.create_pool(file.as_fd(),changed.len() as i32,&qh,());
            let candidate_buffer=candidate_pool.create_buffer(0,W as i32,H as i32,(W*4) as i32,
                wl_shm::Format::Xrgb8888,&qh,LiveCandidateBuffer);
            Some((candidate_pool,candidate_buffer))
        }else{None};
        let mut candidate_sent=false;
        state.buffer_released=false;
        if index==first_candidate {
            if let Some(assertions)=translated_assertions.as_mut() {assertions.observe_turn(&state)?;}
        }
        if translated && index==11 {
            translated_assertions.take().ok_or("missing translated original roles before restore")?
                .observe_normal_after_revert(&state)?;
            state.translated_preview.as_mut().ok_or("translated observer lost")?.track_frames=false;
        }
        if state.installed_withdrawal_app_race && index==10 {
            if state.fractions!=[120,120] || state.frame_done_count!=9 ||
                state.original_output_names.len()!=2 || state.withdrawn_global.is_some() {
                return Err("app withdrawal baseline did not retain both original 100% outputs".into());
            }
            state.withdrawal_armed=true;
            println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true");
            std::io::stdout().flush()?;
            use std::os::unix::fs::MetadataExt;
            let witness=std::path::Path::new("/run/melania-native-login/withdrawal-app-race");
            let deadline=Instant::now()+Duration::from_secs(8);
            loop {
                if witness.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
                    std::fs::read_to_string(witness).ok().as_deref()==Some("installed-withdrawal-app-race\n") {break;}
                if Instant::now()>=deadline {return Err("disposable app race witness did not arrive".into());}
                thread::sleep(Duration::from_millis(40));
            }
        }
        let callback=surface.frame(&qh,());
        if let Some(assertions)=translated_assertions.as_ref().filter(|_|matches!(index,9|10)) {
            assertions.track_fresh(&mut state,surface,&buffer,&callback)?;
        }
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,client_w as i32,client_h as i32);
        let frame_start=Instant::now();
        surface.commit();
        let deadline=frame_start+Duration::from_secs(if state.installed_withdrawal_app_race && index==10 {22}else{10});
        let mut read_backpressure=0u32;
        let mut write_backpressure=0u32;
        while !state.buffer_released || state.frame_done_count<index ||
            (live_candidate.is_some() && !state.live_mode_buffer_released) {
            if installed_mixed {
                // In the installed VM the GPU fence can outlive a synchronous
                // roundtrip; use the same bounded event path as integer HiDPI.
                use rustix::event::{poll,PollFd,PollFlags};
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>{
                        write_backpressure=write_backpressure.saturating_add(1);true
                    },
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if state.installed_withdrawal_app_race && index==10 &&
                    (state.buffer_released || state.frame_done_count>=index) &&
                    (state.withdrawn_global.is_none() || state.relocated_membership!=2) {
                    return Err("app callback or buffer release preceded verified survivor wire".into());
                }
                if state.buffer_released && state.frame_done_count>=index {break;}
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT} else {PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    let remaining=deadline.saturating_duration_since(Instant::now()).as_millis().min(50);
                    match poll(&mut fds,i32::try_from(remaining)?) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                        return Err("mixed Wayland event source lost".into());
                    }
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{
                                read_backpressure=read_backpressure.saturating_add(1);
                            },
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
                queue.dispatch_pending(&mut state)?;
            } else {
                queue.roundtrip(&mut state)?;
            }
            if let Some((_,candidate_buffer))=live_candidate.as_ref() {
                if !candidate_sent && state.live_mode_phase==1 {
                    if state.frame_done_count>=index {
                        return Err("ordinary frame callback arrived before candidate commit".into());
                    }
                    // This callback belongs only to the new SHM pixels and
                    // must not be completed by the older in-flight frame.
                    let _candidate_callback=surface.frame(&qh,LiveCandidateCallback);
                    surface.attach(Some(candidate_buffer),0,0);
                    surface.damage_buffer(0,0,W as i32,H as i32);
                    surface.commit();
                    candidate_sent=true;
                    println!("MELANIA_QEMU_WL_OUTPUT_CANDIDATE_CLIENT_COMMIT=true");
                }
            }
            if Instant::now()>=deadline {
                return Err(format!("two-window continuous real KMS frame {index} timed out").into());
            }
            if !installed_mixed {thread::sleep(Duration::from_millis(12));}
        }
        if installed_mixed {
            if Instant::now()>=deadline {
                return Err(format!("installed mixed-density frame {index} exceeded deadline").into());
            }
            println!("MELANIA_QEMU_PACKAGED_APP_MIXED_WALL_MS={index} elapsed_ms={}",frame_start.elapsed().as_millis());
            println!("MELANIA_QEMU_PACKAGED_APP_MIXED_BACKPRESSURE={index} read={read_backpressure} write={write_backpressure}");
        }
        if state.frame_done_count!=index {
            return Err("duplicate or premature Wayland callback in two-window mode".into());
        }
        if idle_catalog && index==12 {
            if idle_started.elapsed()<Duration::from_secs(8) {
                return Err("idle display proof did not cross the previous wait limit".into());
            }
            println!("MELANIA_QEMU_NATIVE_DISPLAY_IDLE_UNCHANGED_AFTER_12=true");
        }
        if state.verify_output_membership &&
            (state.output_enter_error || state.output_enters!=(if index==1 {[1,0]} else {[1,1]})) {
            return Err("Wayland buffer callback did not follow unique verified output enter".into());
        }
        if state.live_mode_client_shm &&
            (state.live_mode_error || (index==2 && (!candidate_sent || !state.live_mode_frame_done || state.live_mode_phase!=2))) {
            return Err("live Wayland mode did not complete before frame 2".into());
        }
        if state.preview_withdrawal {
            if state.withdrawal_wire_failed || (index>10 && state.relocated_membership!=2) {
                return Err("preview survivor did not retain only the original role binding".into());
            }
            if index==10 {
                if state.multihead_mixed_scale && state.fractions!=before_loss {
                    return Err("preview withdrawal did not start with the actual mixed preferences".into());
                }
                state.withdrawal_armed=true;
            }
            if index>10 {
                println!("MELANIA_QEMU_PREVIEW_SURVIVOR_FRESH_ORIGINAL_CALLBACK={index} role={}",
                    surface.id().protocol_id());
            }
        }
        if let Some(assertions)=translated_assertions.as_mut() {
            if matches!(index,3|4) {assertions.remember_baseline(surface,&buffer)?;}
            if index==10 {
                assertions.require_fresh_before_revert(&state)?;
                println!("MELANIA_QEMU_TRANSLATED_ORIGINAL_PAIR_FRESH=true");
                std::io::stdout().flush()?;
            }
        }
        if translated && state.translated_preview.as_ref().is_none_or(|wire|wire.failed) {
            return Err("translated preview wire refused an unexpected event".into());
        }
        println!("MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED={index} window={}",
                 if index%2==1 {"A"} else {"B"});
        if state.installed_withdrawal_fixture {
            if state.withdrawal_wire_failed || (index>withdraw_at && state.relocated_membership!=2) {
                return Err("installed withdrawal lost original wire membership".into());
            }
            if state.installed_withdrawal_app_race && index==10 {
                if state.fractions!=[120,120] || state.frame_done_count!=10 ||
                    state.withdrawn_global.is_none() || state.relocated_membership!=2 {
                    return Err("quarantined app callback was not delivered on the verified surviving output".into());
                }
                println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_APP_CALLBACK_AFTER_WIRE=true");
            } else if index==withdraw_at {
                let expected=if state.installed_withdrawal_active && active_geometry.is_none() {[120,150]}else{[120,120]};
                if state.fractions!=expected || state.frame_done_count!=withdraw_at ||
                    state.original_output_names.len()!=2 || state.withdrawn_global.is_some() {
                    return Err("withdrawal baseline did not retain both original outputs".into());
                }
                if state.installed_withdrawal_active {
                    use melania_control::display_mode::{request,ModeCommand,ModeReply};
                    let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET")
                        .ok_or("missing authenticated withdrawal trial endpoint")?);
                    match request(&path,ModeCommand::Status)? {
                        ModeReply::Preview{generation,remaining_ms} if generation==(1u64<<63)+2 &&
                            (1..=50000).contains(&remaining_ms)=>{
                            println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ACTIVE_TRIAL generation={generation} remaining_ms={remaining_ms}");
                        },
                        _=>return Err("withdrawal could not prove an active unfinished geometry preview".into()),
                    }
                }
                state.withdrawal_armed=true;
                println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true");
            }
            if index>withdraw_at {
                println!("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_FRESH_CALLBACK={index} role={}",surface.id().protocol_id());
            }
            if state.installed_reconnect_fixture && index==8 {
                if state.frame_done_count!=8 || state.relocated_membership!=2 ||
                    state.withdrawn_global.is_none() || state.returned_global.is_some() {
                    return Err("reconnect not ready on verified original single-head frames".into());
                }
                state.reconnect_armed=true;
                println!("MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ARMED=true");
            }
            if state.installed_reconnect_fixture && index>=9 {
                if state.returned_global.is_none() || state.withdrawal_wire_failed ||
                    state.relocated_membership!=2 || state.fractions!=[120,120] {
                    return Err("reconnected original roles did not continue on surviving output".into());
                }
                println!("MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_FRESH_CALLBACK={index} role={}",surface.id().protocol_id());
            }
        }
        if state.installed_reconnect_fixture && index==10 {
            use melania_control::display_catalog::{request_scale,ScaleCommand,ScaleReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("reconnect lost authenticated display catalog endpoint")?);
            let old=previous_scale_choice.ok_or("reconnect lost original display catalog revision")?;
            let deadline=Instant::now()+Duration::from_secs(6);
            loop {
                match request_scale(&path,ScaleCommand::Options)? {
                    ScaleReply::Options{revision,connector,current120,mask} if revision>old.revision &&
                        connector==old.connector && current120==120 && mask!=0=>{
                        if request_scale(&path,ScaleCommand::Try(old))?!=ScaleReply::Rejected {
                            return Err("reconnect admitted old pre-withdrawal display catalog".into());
                        }
                        println!("MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_CATALOG_VERIFIED revision={revision} connector={connector}");
                        break;
                    },
                    ScaleReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("reconnect did not restore a new authenticated display catalog".into()),
                }
            }
        }
        if managed_role_pixels {
            // The client callback is delivered only after the actual Rust
            // KMS worker confirms the virtual CRTC framebuffer.
            println!("MELANIA_NATIVE_MANAGED_ROLE_KMS_CALLBACK={index}");
        }
        std::io::stdout().flush()?;
        buffer.destroy();
        pool.destroy();
        if installed_mixed && !state.installed_withdrawal_active && (index==4 && !repeat_keep && !resolution_reject_retry && !combined_rotated_scale || (repeat_scale || resolution_reject_retry || combined_rotated_scale) && index==8) {
            if let Some(path)=std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET") {
                use melania_control::display_mode::{request,ModeCommand,ModeReply};
                let path=std::path::PathBuf::from(path);
                let deadline=Instant::now()+Duration::from_secs(12);
                let (generation,remaining_ms)=loop {
                    match request(&path,ModeCommand::Status)? {
                        ModeReply::Preview{generation,remaining_ms}=>break (generation,remaining_ms),
                        ModeReply::Pending if primary_scale && Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                        _=>return Err("Settings endpoint did not expose the active installed scale preview".into()),
                    }
                };
                if !(1..=50000).contains(&remaining_ms) ||
                    ((repeat_scale || resolution_reject_retry || combined_rotated_scale) && index==8 && (generation!=(1u64<<63)+4 ||
                        request(&path,ModeCommand::Keep((1u64<<63)+2))?!=ModeReply::Rejected ||
                        request(&path,ModeCommand::Revert((1u64<<63)+2))?!=ModeReply::Rejected)) ||
                    request(&path,ModeCommand::Revert(generation-1))?!=ModeReply::Rejected ||
                    request(&path,ModeCommand::Revert(generation))?!=ModeReply::Accepted ||
                    request(&path,ModeCommand::Revert(generation))?!=ModeReply::Rejected {
                    return Err("installed scale decision did not reject stale or duplicate requests".into());
                }
                println!("MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation={generation} remaining_ms={remaining_ms}");
                std::io::stdout().flush()?;
            }
        }
        if installed_keep && index==4 {
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os(if gui_keep {
                "MELANIA_QEMU_PACKAGED_GUI_SOCKET"
            }else{"MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET"}).ok_or("missing Keep witness endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(16);
            let (generation,remaining_ms)=loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Preview{generation,remaining_ms}=>break (generation,remaining_ms),
                    ModeReply::Pending if primary_scale && Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("Settings Keep did not find the live preview".into()),
                }
            };
            let expected_kept=if installed_orientation || installed_refresh || installed_resolution {[120,180]}else if primary_scale {[trial_scale,180]}else{[120,trial_scale]};
            let orientation_kept=|state:&Client| {
                !installed_orientation || state.original_membership_outputs[1].as_ref().is_some_and(|right|
                    state.paired_transforms.iter().any(|(output,angle)|output==right && *angle==wl_output::Transform::_270) &&
                    state.paired_done.iter().any(|(output,mode,origin,_)|output==right && *mode==(1024,768,74993) && *origin==(1280,0))) &&
                    state.original_membership_outputs[0].as_ref().is_some_and(|left|
                        state.paired_transforms.iter().any(|(output,angle)|output==left && *angle==wl_output::Transform::Normal) &&
                        state.paired_done.iter().any(|(output,mode,origin,_)|output==left && *mode==(1280,800,74994) && *origin==(0,0)))
            };
            let refresh_kept=|state:&Client| {
                !installed_refresh || state.original_membership_outputs[1].as_ref().is_some_and(|right|
                    state.paired_transforms.iter().any(|(output,angle)|output==right && *angle==wl_output::Transform::Normal) &&
                    state.paired_done.iter().any(|(output,mode,origin,_)|output==right &&
                        (mode.0,mode.1)==(1024,768) && u32::try_from(mode.2).ok()==Some(installed_refresh_rate) && *origin==(1280,0))) &&
                    state.original_membership_outputs[0].as_ref().is_some_and(|left|
                        state.paired_transforms.iter().any(|(output,angle)|output==left && *angle==wl_output::Transform::Normal) &&
                        state.paired_done.iter().any(|(output,mode,origin,_)|output==left && *mode==(1280,800,74994) && *origin==(0,0)))
            };
            let resolution_kept=|state:&Client| {
                !installed_resolution || state.original_membership_outputs[1].as_ref().is_some_and(|right|
                    state.paired_transforms.iter().any(|(output,angle)|output==right && *angle==wl_output::Transform::Normal) &&
                    state.paired_done.iter().any(|(output,mode,origin,_)|output==right &&
                        (u16::try_from(mode.0).ok(),u16::try_from(mode.1).ok(),u32::try_from(mode.2).ok())==
                        (Some(resolution_key.0),Some(resolution_key.1),Some(resolution_key.2)) && *origin==(1280,0))) &&
                    state.original_membership_outputs[0].as_ref().is_some_and(|left|
                        state.paired_transforms.iter().any(|(output,angle)|output==left && *angle==wl_output::Transform::Normal) &&
                        state.paired_done.iter().any(|(output,mode,origin,_)|output==left && *mode==(1280,800,74994) && *origin==(0,0)))
            };
            if !(1..=50000).contains(&remaining_ms) {return Err("invalid Keep deadline".into());}
            if gui_keep {
                // Read-only witness; the actual GTK button alone decides.
                println!("MELANIA_QEMU_PACKAGED_GUI_KEEP_READY generation={generation} remaining_ms={remaining_ms}");
                std::io::stdout().flush()?;
            } else if request(&path,ModeCommand::Keep(generation-1))?!=ModeReply::Rejected ||
                request(&path,ModeCommand::Keep(generation))?!=ModeReply::Accepted ||
                request(&path,ModeCommand::Keep(generation))?!=ModeReply::Rejected {
                return Err("Keep admitted stale or duplicated generation".into());
            }
            let start=Instant::now();
            let pending_deadline=start+Duration::from_secs(if gui_keep {20}else{8});
            loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Idle=>break,
                    ModeReply::Pending if Instant::now()<pending_deadline=>thread::sleep(Duration::from_millis(50)),
                    ModeReply::Preview{generation:live,..} if gui_keep && live==generation &&
                        Instant::now()<pending_deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("Keep did not settle on verified current fronts".into()),
                }
            }
            println!("MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation={generation} remaining_ms={remaining_ms}");
            // Stay connected beyond the original deadline, still at 125%.
            use rustix::event::{poll,PollFd,PollFlags};
            while start.elapsed()<Duration::from_millis(52000) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if state.fractions!=expected_kept || state.frame_done_count!=4 || state.output_enter_error || !orientation_kept(&state) || !refresh_kept(&state) || !resolution_kept(&state) {
                    return Err("unconfirmed scale change while retained Keep was idle".into());
                }
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT} else {PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                        return Err("kept scale lost the original client".into());
                    }
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            queue.dispatch_pending(&mut state)?;
            if state.fractions!=expected_kept || state.frame_done_count!=4 || !orientation_kept(&state) || !refresh_kept(&state) || !resolution_kept(&state) ||
                state.output_enters!=[1,1] || state.output_enter_error ||
                request(&path,ModeCommand::Status)?!=ModeReply::Idle ||
                (!gui_keep && request(&path,ModeCommand::Revert(generation))?!=ModeReply::Rejected) {
                return Err("kept scale expired or changed an original client role".into());
            }
            if primary_scale {
                if state.left_scale_history.last()!=Some(&trial_scale) ||
                    !state.original_membership_outputs[1].as_ref().is_some_and(|right|
                        state.paired_done.iter().any(|(output,mode,origin,_)|output==right &&
                            *mode==(1024,768,74993) && *origin==(1024,0))) {
                    return Err("retained primary scale lost its verified neighbor seam".into());
                }
                println!("MELANIA_QEMU_PACKAGED_PRIMARY_KEPT_SEAM=1024");
            }
            if installed_orientation {
                println!("MELANIA_QEMU_PACKAGED_ORIENTATION_KEEP_PAST_DEADLINE=270 raw=1024x768 scale120=180 elapsed_ms={}",start.elapsed().as_millis());
            }
            if installed_refresh {
                println!("MELANIA_QEMU_PACKAGED_REFRESH_KEEP_PAST_DEADLINE={} raw=1024x768 scale120=180 elapsed_ms={}",installed_refresh_rate,start.elapsed().as_millis());
            }
            if installed_resolution {
                println!("MELANIA_QEMU_PACKAGED_RESOLUTION_KEEP_PAST_DEADLINE={}x{}@{} scale120=180 elapsed_ms={}",
                    resolution_key.0,resolution_key.1,resolution_key.2,start.elapsed().as_millis());
            }
            println!("MELANIA_QEMU_PACKAGED_SCALE_KEEP_PAST_DEADLINE elapsed_ms={}",start.elapsed().as_millis());
            std::io::stdout().flush()?;
        }
        if installed_gui && index==2 {
            println!("MELANIA_QEMU_PACKAGED_GUI_WAITING=true");
            std::io::stdout().flush()?;
        }
        if installed_refresh && index==2 {
            use melania_control::display_catalog::{request,CatalogCommand,CatalogReply,DisplayChoice,Orientation};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing authenticated refresh endpoint")?);
            let right=state.original_membership_outputs[1].as_ref().ok_or("missing original refresh output")?;
            installed_refresh_done=state.paired_done.iter().find(|(output,_,_,_)|output==right)
                .ok_or("missing original refresh done receipt")?.3;
            let deadline=Instant::now()+Duration::from_secs(8);
            let revision=loop {
                match request(&path,CatalogCommand::List)? {
                    CatalogReply::Catalog{revision,heads:2}=>break revision,
                    CatalogReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("installed refresh catalog did not expose both original heads".into()),
                }
            };
            let mut selected=None;
            for head in 0..2u8 {
                let CatalogReply::Head{revision:r,connector,current,modes,orientations}
                    =request(&path,CatalogCommand::Head{revision,index:head})? else {
                    return Err("missing refresh catalog head".into());
                };
                if r!=revision || current>=modes || orientations&Orientation::Normal.bit()==0 {
                    return Err("refresh catalog has stale head metadata".into());
                }
                let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                    =request(&path,CatalogCommand::Mode{revision,connector,index:current})? else {
                    return Err("refresh catalog lost the current raw mode".into());
                };
                if (r,id,index)!=(revision,connector,current) {
                    return Err("refresh catalog replaced original current mode".into());
                }
                if (width,height,refresh_millihz)!=(1024,768,74993) {continue;}
                let mut best=None;
                for index in 0..modes {
                    if index==current {continue;}
                    let CatalogReply::Mode{revision:r,connector:id,index:row,width,height,refresh_millihz}
                        =request(&path,CatalogCommand::Mode{revision,connector,index})? else {
                        return Err("refresh catalog lost alternate raw mode".into());
                    };
                    if (r,id,row)!=(revision,connector,index) {
                        return Err("installed refresh catalog returned stale mode row".into());
                    }
                    if (width,height)!=(1024,768) {continue;}
                    if refresh_millihz==74993 {
                        return Err("installed refresh catalog admitted ambiguous current timing".into());
                    }
                    if best.is_none() || refresh_millihz==60004 {best=Some((index,refresh_millihz));}
                }
                let (mode,rate)=best.ok_or("no distinct advertised same-size refresh timing")?;
                if selected.replace((DisplayChoice{revision,connector,mode,orientation:Orientation::Normal},current,rate)).is_some() {
                    return Err("duplicate right-head refresh catalog".into());
                }
            }
            let (choice,current,rate)=selected.ok_or("missing right-hand original refresh selection")?;
            if request(&path,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{connector:choice.connector+100,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{mode:current,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{orientation:Orientation::Degrees90,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
                return Err("installed refresh admitted stale, foreign, no-op, combined or duplicate choice".into());
            }
            installed_refresh_rate=rate;
            println!("MELANIA_QEMU_PACKAGED_REFRESH_SELECTION_ACCEPTED revision={revision} connector={} mode={} refresh_millihz={rate}",choice.connector,choice.mode);
        }
        if installed_refresh && (index==2 || index==4 && !installed_keep) {
            use rustix::event::{poll,PollFd,PollFlags};
            let trial=index==2;
            let right=state.original_membership_outputs[1].clone().ok_or("missing original refresh output")?;
            let left=state.original_membership_outputs[0].clone().ok_or("missing original refresh spectator")?;
            let rate=if trial {i32::try_from(installed_refresh_rate)?}else{74993};
            let deadline=Instant::now()+Duration::from_secs(if !trial && refresh_expiry {70}else{20});
            let observed=|state:&Client| {
                state.paired_done.iter().any(|(output,mode,origin,done)|output==&right &&
                    *mode==(1024,768,rate) && *origin==(1280,0) && *done>installed_refresh_done) &&
                state.paired_done.iter().any(|(output,mode,origin,_)|output==&left &&
                    *mode==(1280,800,74994) && *origin==(0,0)) &&
                [&left,&right].into_iter().all(|head|state.paired_transforms.iter().any(|(output,angle)|
                    output==head && *angle==wl_output::Transform::Normal))
            };
            while !observed(&state) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if observed(&state) {break;}
                if Instant::now()>=deadline {return Err("installed refresh did not publish actual selected mode".into());}
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT}else{PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {return Err("refresh lost original client".into());}
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            installed_refresh_done=state.paired_done.iter().find(|(output,_,_,_)|output==&right)
                .ok_or("missing refresh done")?.3;
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing refresh confirmation endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(16);
            loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Preview{generation,remaining_ms} if trial && generation==(1u64<<63)+2 &&
                        (1..=50000).contains(&remaining_ms)=>break,
                    ModeReply::Idle if !trial=>break,
                    ModeReply::Pending if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("installed refresh policy not settled after real wire".into()),
                }
            }
            queue.dispatch_pending(&mut state)?;
            if state.fractions!=[120,180] || state.frame_done_count!=index ||
                state.output_enters!=[1,1] || state.output_enter_error {
                return Err("installed refresh altered original role, scale or callbacks".into());
            }
            if trial {println!("MELANIA_QEMU_PACKAGED_REFRESH_WIRE_CANDIDATE=74993,{} raw=1024x768 scale120=180",installed_refresh_rate);}
            else {println!("MELANIA_QEMU_PACKAGED_REFRESH_WIRE_ROUNDTRIP=74993,{},74993 raw=1024x768 scale120=180",installed_refresh_rate);}
            std::io::stdout().flush()?;
        }
        if installed_resolution && (index==2 || resolution_reject_retry && index==6) {
            use melania_control::display_catalog::{request,CatalogCommand,CatalogReply,DisplayChoice,Orientation};
            let path=std::path::PathBuf::from(std::env::var_os(if installed_gui {"MELANIA_QEMU_PACKAGED_GUI_SOCKET"}else{"MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET"})
                .ok_or("missing authenticated resolution endpoint")?);
            let right=state.original_membership_outputs[1].as_ref().ok_or("missing original resolution output")?;
            resolution_done=state.paired_done.iter().find(|(output,_,_,_)|output==right)
                .ok_or("missing original resolution done receipt")?.3;
            if !installed_gui {
            let deadline=Instant::now()+Duration::from_secs(8);
            let revision=loop {
                match request(&path,CatalogCommand::List)? {
                    CatalogReply::Catalog{revision,heads:2}=>break revision,
                    CatalogReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("installed resolution catalog did not expose both original heads".into()),
                }
            };
            let mut selected=None;
            for head in 0..2u8 {
                let CatalogReply::Head{revision:r,connector,current,modes,orientations}
                    =request(&path,CatalogCommand::Head{revision,index:head})? else {
                    return Err("missing resolution catalog head".into());
                };
                if r!=revision || current>=modes || orientations&Orientation::Normal.bit()==0 {
                    return Err("resolution catalog has stale head metadata".into());
                }
                let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                    =request(&path,CatalogCommand::Mode{revision,connector,index:current})? else {
                    return Err("resolution catalog lost the current raw mode".into());
                };
                if (r,id,index)!=(revision,connector,current) {
                    return Err("resolution catalog replaced original current mode".into());
                }
                if (width,height,refresh_millihz)!=(1024,768,74993) {continue;}
                let mut best=None;
                for index in 0..modes {
                    if index==current {continue;}
                    let CatalogReply::Mode{revision:r,connector:id,index:row,width,height,refresh_millihz}
                        =request(&path,CatalogCommand::Mode{revision,connector,index})? else {
                        return Err("resolution catalog lost alternate raw mode".into());
                    };
                    if (r,id,row)!=(revision,connector,index) {
                        return Err("installed resolution catalog returned stale mode row".into());
                    }
                    if (width,height)==(1024,768) || width<600 || height<400 {continue;}
                    let candidate=(index,width,height,refresh_millihz);
                    if best.is_none() || (width,height,refresh_millihz)==(800,600,60317) {
                        best=Some(candidate);
                    }
                }
                let (mode,width,height,rate)=best.ok_or("no independently staged distinct raw resolution timing")?;
                if selected.replace((DisplayChoice{revision,connector,mode,orientation:Orientation::Normal},current,(width,height,rate))).is_some() {
                    return Err("duplicate right-head resolution catalog".into());
                }
            }
            let (choice,current,key)=selected.ok_or("missing right-hand original resolution selection")?;
            if resolution_reject_retry && index==6 {
                let previous=resolution_previous.ok_or("rejected resolution lost original typed choice")?;
                if choice.revision<=previous.revision || choice.connector!=previous.connector ||
                    key!=resolution_key || request(&path,CatalogCommand::Try(previous))?!=CatalogReply::Rejected {
                    return Err("resolution rejection accepted stale catalog or replaced original timing".into());
                }
            }
            if request(&path,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{connector:choice.connector+100,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{mode:current,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{orientation:Orientation::Degrees90,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
                return Err("installed resolution admitted stale, foreign, no-op, combined or duplicate choice".into());
            }
            resolution_key=key;
            if resolution_reject_retry && index==2 {
                resolution_previous=Some(choice);
                println!("MELANIA_QEMU_PACKAGED_RESOLUTION_REJECTION_SELECTED revision={revision} connector={} mode={}",choice.connector,choice.mode);
            } else {
            println!("MELANIA_QEMU_PACKAGED_RESOLUTION_SELECTION_ACCEPTED revision={revision} connector={} mode={} width={} height={} refresh_millihz={}",choice.connector,choice.mode,key.0,key.1,key.2);
            }
            }
        }
        if resolution_reject_retry && index==2 {
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing resolution rejection endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(20);
            loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Idle=>break,
                    ModeReply::Pending if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("allocation-budget refusal did not retire pending transaction".into()),
                }
            }
            queue.dispatch_pending(&mut state)?;
            let right=state.original_membership_outputs[1].as_ref().ok_or("rejected resolution lost original right output")?;
            if !state.paired_done.iter().any(|(output,mode,origin,_)|output==right && *mode==(1024,768,74993) && *origin==(1280,0)) ||
                state.fractions!=[120,180] || state.frame_done_count!=2 || state.output_enters!=[1,1] || state.output_enter_error {
                return Err("allocation-budget refusal altered original mode or role".into());
            }
            println!("MELANIA_QEMU_PACKAGED_RESOLUTION_REJECTION_WIRE_UNCHANGED=1024x768@74993");
        }
        if installed_resolution && (if resolution_reject_retry {matches!(index,6|8)}else{index==2 || index==4 && !installed_keep}) {
            use rustix::event::{poll,PollFd,PollFlags};
            let trial=if resolution_reject_retry {index==6}else{index==2};
            let right=state.original_membership_outputs[1].clone().ok_or("missing original resolution output")?;
            let left=state.original_membership_outputs[0].clone().ok_or("missing original resolution spectator")?;
            let wire=if trial {(i32::try_from(resolution_key.0)?,i32::try_from(resolution_key.1)?,i32::try_from(resolution_key.2)?)}else{(1024,768,74993)};
            let deadline=Instant::now()+Duration::from_secs(if !trial && resolution_expiry {75}else if installed_gui {40}else{30});
            let observed=|state:&Client| {
                state.paired_done.iter().any(|(output,mode,origin,done)|output==&right &&
                    (if trial && installed_gui {(mode.0,mode.1)!=(1024,768) && mode.0>=600 && mode.1>=400 && mode.2>0}else{*mode==wire}) &&
                    *origin==(1280,0) && *done>resolution_done) &&
                state.paired_done.iter().any(|(output,mode,origin,_)|output==&left &&
                    *mode==(1280,800,74994) && *origin==(0,0)) &&
                [&left,&right].into_iter().all(|head|state.paired_transforms.iter().any(|(output,angle)|
                    output==head && *angle==wl_output::Transform::Normal))
            };
            while !observed(&state) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if observed(&state) {break;}
                if Instant::now()>=deadline {return Err("installed resolution did not publish actual selected mode".into());}
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT}else{PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {return Err("resolution lost original client".into());}
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            let (_,actual,_,done)=state.paired_done.iter().find(|(output,_,_,_)|output==&right)
                .ok_or("missing resolution done")?;
            resolution_done=*done;
            if trial && installed_gui {
                resolution_key=(u16::try_from(actual.0)?,u16::try_from(actual.1)?,u32::try_from(actual.2)?);
            }
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os(if installed_gui {"MELANIA_QEMU_PACKAGED_GUI_SOCKET"}else{"MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET"})
                .ok_or("missing resolution confirmation endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(16);
            loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Preview{generation,remaining_ms} if trial && generation==(1u64<<63)+(if resolution_reject_retry {4}else{2}) &&
                        (1..=50000).contains(&remaining_ms)=>break,
                    ModeReply::Idle if !trial=>break,
                    ModeReply::Pending if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("installed resolution policy not settled after real wire".into()),
                }
            }
            queue.dispatch_pending(&mut state)?;
            if state.fractions!=[120,180] || state.frame_done_count!=index ||
                state.output_enters!=[1,1] || state.output_enter_error {
                return Err("installed resolution altered original role, scale or callbacks".into());
            }
            if trial {println!("MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_CANDIDATE={}x{}@{} scale120=180",resolution_key.0,resolution_key.1,resolution_key.2);}
            else {println!("MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=1024x768@74993,{}x{}@{},1024x768@74993 scale120=180",resolution_key.0,resolution_key.1,resolution_key.2);}
            std::io::stdout().flush()?;
        }
        if installed_orientation && index==2 {
            use melania_control::display_catalog::{request,CatalogCommand,CatalogReply,DisplayChoice,Orientation};
            let path=std::path::PathBuf::from(std::env::var_os(if installed_gui {"MELANIA_QEMU_PACKAGED_GUI_SOCKET"}else{"MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET"})
                .ok_or("missing authenticated orientation endpoint")?);
            let target=state.original_membership_outputs[orientation_slot].as_ref().ok_or("missing original orientation output")?;
            let neighbor=state.original_membership_outputs[1-orientation_slot].as_ref().ok_or("missing original neighboring output")?;
            installed_orientation_done=state.paired_done.iter().find(|(output,_,_,_)|output==target)
                .ok_or("original orientation output has no done receipt")?.3;
            installed_orientation_neighbor_done=state.paired_done.iter().find(|(output,_,_,_)|output==neighbor)
                .ok_or("original neighboring output has no done receipt")?.3;
            if !installed_gui {
            let deadline=Instant::now()+Duration::from_secs(8);
            let revision=loop {
                match request(&path,CatalogCommand::List)? {
                    CatalogReply::Catalog{revision,heads:2}=>break revision,
                    CatalogReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("installed orientation catalog is not verified for both heads".into()),
                }
            };
            let mut selected=None;
            for head in 0..2u8 {
                let CatalogReply::Head{revision:returned,connector,current,modes,orientations}
                    =request(&path,CatalogCommand::Head{revision,index:head})? else {
                    return Err("orientation catalog exposed unqualified raw modes".into());
                };
                if returned!=revision || current>=modes {return Err("stale orientation catalog head".into());}
                let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                    =request(&path,CatalogCommand::Mode{revision,connector,index:current})? else {
                    return Err("orientation catalog lost original raw timing".into());
                };
                if (r,id,index)!=(revision,connector,current) {
                    return Err("orientation catalog returned a replaced mode".into());
                }
                if (width,height,refresh_millihz)==(if orientation_primary {(1280,800,74994)}else{(1024,768,74993)}) &&
                    orientations&Orientation::Degrees90.bit()!=0 {
                    if selected.replace(DisplayChoice{revision,connector,mode:current,orientation:Orientation::Degrees90}).is_some() {
                        return Err("orientation catalog offered duplicate selected head".into());
                    }
                }
            }
            let choice=selected.ok_or("no verified selected-head portrait orientation")?;
            if request(&path,CatalogCommand::CurrentOrientation{revision,connector:choice.connector})?!=
                (CatalogReply::CurrentOrientation{revision,connector:choice.connector,orientation:Orientation::Normal}) ||
                request(&path,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{connector:choice.connector+100,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{mode:choice.mode+1,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(DisplayChoice{orientation:Orientation::Normal,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
                return Err("orientation catalog accepted stale, foreign, no-op, raw timing or duplicate choice".into());
            }
            println!("MELANIA_QEMU_PACKAGED_ORIENTATION_SELECTION_ACCEPTED revision={revision} connector={} degrees=90",choice.connector);
            }
        }
        if installed_orientation && (index==2 || index==4 && !installed_keep) {
            use rustix::event::{poll,PollFd,PollFlags};
            let trial=index==2;
            let target=state.original_membership_outputs[orientation_slot].clone().ok_or("missing selected output")?;
            let neighbor=state.original_membership_outputs[1-orientation_slot].clone().ok_or("missing neighboring output")?;
            let wanted=if trial {wl_output::Transform::_270}else{wl_output::Transform::Normal};
            let deadline=Instant::now()+Duration::from_secs(if trial {if installed_gui {35}else{16}}else if orientation_expiry {70}else{20});
            let target_mode=if orientation_primary {(1280,800,74994)}else{(1024,768,74993)};
            let target_origin=if orientation_primary {(0,0)}else{(1280,0)};
            let neighbor_mode=if orientation_primary {(1024,768,74993)}else{(1280,800,74994)};
            let neighbor_origin=if orientation_primary {(if trial {800}else{1280},0)}else{(0,0)};
            let observed=|state:&Client| {
                state.paired_done.iter().any(|(output,mode,origin,done)|output==&target &&
                    *mode==target_mode && *origin==target_origin && *done>installed_orientation_done) &&
                state.paired_transforms.iter().any(|(output,angle)|output==&target && *angle==wanted) &&
                state.paired_transforms.iter().any(|(output,angle)|output==&neighbor && *angle==wl_output::Transform::Normal) &&
                state.paired_done.iter().any(|(output,mode,origin,done)|output==&neighbor &&
                    *mode==neighbor_mode && *origin==neighbor_origin &&
                    (!orientation_primary || *done>installed_orientation_neighbor_done))
            };
            while !observed(&state) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if observed(&state) {break;}
                if Instant::now()>=deadline {return Err("installed orientation wire receipt timed out".into());}
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT}else{PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                        return Err("orientation publication lost original client".into());
                    }
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            installed_orientation_done=state.paired_done.iter().find(|(output,_,_,_)|output==&target)
                .ok_or("missing orientation done receipt")?.3;
            installed_orientation_neighbor_done=state.paired_done.iter().find(|(output,_,_,_)|output==&neighbor)
                .ok_or("missing neighbor done receipt")?.3;
            if state.fractions!=[120,180] || state.frame_done_count!=index ||
                state.output_enters!=[1,1] || state.output_enter_error {
                return Err("orientation changed original role membership, scale or callbacks".into());
            }
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os(if installed_gui {"MELANIA_QEMU_PACKAGED_GUI_SOCKET"}else{"MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET"})
                .ok_or("missing orientation status endpoint")?);
            // The primary shell may have a fresh configure pending after
            // the actual output event. Wait for its real ordinary KMS ACKs
            // before starting frame 3/5; the compositor's timer is untouched.
            let started=Instant::now();
            let deadline=started+Duration::from_secs(16);
            let status=loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Pending if orientation_primary && Instant::now()<deadline=>
                        thread::sleep(Duration::from_millis(50)),
                    status=>break status,
                }
            };
            if trial {
                let ModeReply::Preview{generation,remaining_ms}=status else {
                    return Err("orientation wire lacked its actual confirmation window".into());
                };
                if generation!=(1u64<<63)+2 || !(1..=50000).contains(&remaining_ms) {
                    return Err("orientation wire has invalid confirmation bounds".into());
                }
                if orientation_primary {
                    if started.elapsed()>=Duration::from_secs(16) {
                        return Err("primary orientation shell stage expired".into());
                    }
                    println!("MELANIA_QEMU_PACKAGED_PRIMARY_LAYER_SETTLED_BEFORE_FRAME3 elapsed_ms={} remaining_ms={remaining_ms}",started.elapsed().as_millis());
                    println!("MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_CANDIDATE=normal,270 raw=1280x800 scale120=120 seam=800");
                } else {
                    println!("MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_CANDIDATE=normal,270 raw=1024x768 scale120=180");
                }
            } else {
                if status!=ModeReply::Idle {return Err("orientation restored but preview remained active".into());}
                if orientation_primary {
                    println!("MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=normal,270,normal raw=1280x800 scale120=120 seam=1280");
                } else {
                    println!("MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=normal,270,normal raw=1024x768 scale120=180");
                }
            }
            queue.dispatch_pending(&mut state)?;
            if state.fractions!=[120,180] || state.frame_done_count!=index ||
                state.output_enters!=[1,1] || state.output_enter_error {
                return Err("orientation shell stage changed original role or ordinary callback".into());
            }
            std::io::stdout().flush()?;
        }
        if let Some(kind)=active_geometry.filter(|_|index==2) {
            use melania_control::display_catalog::{request,CatalogCommand,CatalogReply,DisplayChoice,Orientation};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing authenticated active geometry endpoint")?);
            let right=state.original_membership_outputs[1].clone().ok_or("missing original returning display")?;
            let left=state.original_membership_outputs[0].clone().ok_or("missing original surviving display")?;
            let original_done=state.paired_done.iter().find(|(output,_,_,_)|output==&right)
                .ok_or("missing original right mode receipt")?.3;
            let deadline=Instant::now()+Duration::from_secs(8);
            let revision=loop{
                match request(&path,CatalogCommand::List)? {
                    CatalogReply::Catalog{revision,heads:2}=>break revision,
                    CatalogReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(40)),
                    _=>return Err("active geometry catalog has no original two-head cohort".into()),
                }
            };
            let mut selected=None;
            for head in 0..2u8 {
                let CatalogReply::Head{revision:r,connector,current,modes,orientations}
                    =request(&path,CatalogCommand::Head{revision,index:head})? else {
                    return Err("active geometry catalog lost an original head".into());
                };
                if r!=revision || current>=modes {return Err("active geometry stale head".into());}
                let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                    =request(&path,CatalogCommand::Mode{revision,connector,index:current})? else {
                    return Err("active geometry original mode missing".into());
                };
                if (r,id,index)!=(revision,connector,current) {
                    return Err("active geometry current mode identity changed".into());
                }
                if (width,height,refresh_millihz)!=(1024,768,74993) {continue;}
                let choice=if kind=="orientation" {
                    if orientations&Orientation::Degrees90.bit()==0 {return Err("active portrait mode unavailable".into());}
                    DisplayChoice{revision,connector,mode:current,orientation:Orientation::Degrees90}
                } else {
                    let mut mode=None;
                    for row in 0..modes {
                        let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                            =request(&path,CatalogCommand::Mode{revision,connector,index:row})? else {
                            return Err("active geometry raw mode row unavailable".into());
                        };
                        if (r,id,index)!=(revision,connector,row) {return Err("stale raw mode row".into());}
                        if (width,height,refresh_millihz)==(800,600,60317) {
                            if mode.replace(row).is_some() {return Err("ambiguous raw test mode".into());}
                        }
                    }
                    DisplayChoice{revision,connector,mode:mode.ok_or("exact 800x600@60317 mode unavailable")?,orientation:Orientation::Normal}
                };
                if selected.replace(choice).is_some() {return Err("ambiguous active secondary choice".into());}
            }
            let choice=selected.ok_or("active geometry right head absent")?;
            if request(&path,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
                request(&path,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
                return Err("active geometry admitted stale or duplicate transaction".into());
            }
            let wanted=if kind=="orientation" {(1024,768,74993)}else{(800,600,60317)};
            let transform=if kind=="orientation" {wl_output::Transform::_270}else{wl_output::Transform::Normal};
            let deadline=Instant::now()+Duration::from_secs(20);
            loop {
                queue.roundtrip(&mut state)?;
                if state.frame_done_count!=2 || state.fractions!=[120,120] || state.output_enters!=[1,1] ||
                    state.output_enter_error {return Err("active geometry altered original surface identities".into());}
                if state.paired_done.iter().any(|(output,mode,origin,done)|output==&right && *mode==wanted &&
                        *origin==(1280,0) && *done>original_done) &&
                    state.paired_transforms.iter().any(|(output,value)|output==&right && *value==transform) &&
                    state.paired_done.iter().any(|(output,mode,origin,_)|output==&left && *mode==(1280,800,74994) && *origin==(0,0)) {
                    println!("MELANIA_QEMU_PACKAGED_ACTIVE_GEOMETRY_WIRE={kind} connector={} width={} height={} refresh_millihz={} transform={}",
                        choice.connector,wanted.0,wanted.1,wanted.2,if kind=="orientation" {270}else{0});
                    std::io::stdout().flush()?;
                    break;
                }
                if Instant::now()>=deadline {return Err("active geometry candidate real wire receipt timed out".into());}
                thread::sleep(Duration::from_millis(40));
            }
        }
        if combined_rotated_scale && index==6 {
            use melania_control::display_catalog::{request_scale,ScaleChoice,ScaleCommand,ScaleReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing rotated-scale catalog endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(8);
            let (revision,connector,current120,mask)=loop {
                match request_scale(&path,ScaleCommand::Options)? {
                    ScaleReply::Options{revision,connector,current120,mask}=>break(revision,connector,current120,mask),
                    ScaleReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("rotated output did not expose a compatible scale catalog".into()),
                }
            };
            let options=melania_control::display_catalog::scale_options(mask).collect::<Vec<_>>();
            let choice=ScaleChoice{revision,connector,scale120:150};
            let right=state.original_membership_outputs[1].as_ref().ok_or("rotated-scale lost original output")?;
            if !state.paired_transforms.iter().any(|(output,angle)|output==right && *angle==wl_output::Transform::_270) ||
                state.fractions!=[120,180] || revision<=1 || current120!=180 || !options.contains(&150) ||
                request_scale(&path,ScaleCommand::Try(ScaleChoice{revision:1,..choice}))?!=ScaleReply::Rejected ||
                request_scale(&path,ScaleCommand::Try(ScaleChoice{connector:connector+100,..choice}))?!=ScaleReply::Rejected ||
                request_scale(&path,ScaleCommand::Try(choice))?!=ScaleReply::Queued ||
                request_scale(&path,ScaleCommand::Try(choice))?!=ScaleReply::Rejected {
                return Err("rotated-scale catalog failed exact stale/foreign/duplicate rejection".into());
            }
            println!("MELANIA_QEMU_PACKAGED_ROTATED_SCALE_SELECTED revision={revision} connector={connector} scale120=150");
        }
        if combined_rotated_scale && matches!(index,6|8) {
            use rustix::event::{poll,PollFd,PollFlags};
            let trial=index==6;
            let right=state.original_membership_outputs[1].clone().ok_or("rotated-scale lost original right output")?;
            let left=state.original_membership_outputs[0].clone().ok_or("rotated-scale lost spectator output")?;
            let deadline=Instant::now()+Duration::from_secs(25);
            let observed=|state:&Client| {
                let wire=if trial {state.right_scale_history.windows(2).any(|w|w==[180,150])}
                    else {state.right_scale_history.windows(3).any(|w|w==[180,150,180])};
                wire && state.fractions==[120,if trial {150}else{180}] &&
                state.paired_transforms.iter().any(|(output,angle)|output==&right && *angle==wl_output::Transform::_270) &&
                state.paired_transforms.iter().any(|(output,angle)|output==&left && *angle==wl_output::Transform::Normal) &&
                state.paired_done.iter().any(|(output,mode,origin,_)|output==&right && *mode==(1024,768,74993) && *origin==(1280,0)) &&
                state.paired_done.iter().any(|(output,mode,origin,_)|output==&left && *mode==(1280,800,74994) && *origin==(0,0))
            };
            while !observed(&state) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if observed(&state) {break;}
                if Instant::now()>=deadline {return Err("rotated-scale lost exact unchanged transform or selected scale".into());}
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT}else{PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {return Err("rotated-scale lost original clients".into());}
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            use melania_control::display_mode::{request,ModeCommand,ModeReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing rotated-scale preview endpoint")?);
            let deadline=Instant::now()+Duration::from_secs(12);
            loop {
                match request(&path,ModeCommand::Status)? {
                    ModeReply::Preview{generation,remaining_ms} if trial && generation==(1u64<<63)+4 &&
                        (1..=50000).contains(&remaining_ms)=>break,
                    ModeReply::Idle if !trial=>break,
                    ModeReply::Pending if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                    _=>return Err("rotated-scale policy not settled after exact wire".into()),
                }
            }
            if state.frame_done_count!=index || state.output_enters!=[1,1] || state.output_enter_error {
                return Err("rotated-scale altered original role or ordinary callback".into());
            }
            println!("MELANIA_QEMU_PACKAGED_ROTATED_SCALE_WIRE_{} transform=270 raw=1024x768@74993",
                if trial {"CANDIDATE=180,150"}else{"ROUNDTRIP=180,150,180"});
            std::io::stdout().flush()?;
        }
        if installed_mixed && active_geometry.is_none() && !installed_orientation && !installed_refresh && !installed_resolution && (index==2 || repeat_scale && index==6) && !installed_gui {
            if generic_x11_display && index==2 {
                println!("MELANIA_QEMU_PACKAGED_GENERIC_X11_WAITING=true");
                std::io::stdout().flush()?;
                wait_x11_stage("ready\n")?;
            }
            use melania_control::display_catalog::{request_scale,ScaleChoice,ScaleCommand,ScaleReply};
            let path=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
                .ok_or("missing authenticated installed scale selection endpoint")?);
            let (revision,connector,current120,offered120,mask)=if primary_scale {
                let deadline=Instant::now()+Duration::from_secs(8);
                loop {
                    match request_scale(&path,ScaleCommand::PrimaryOptions)? {
                        ScaleReply::Options{revision,connector,current120,mask}=>break (revision,connector,current120,150,mask),
                        ScaleReply::Rejected if Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                        _=>return Err("primary scale catalog did not expose settled shell geometry".into()),
                    }
                }
            } else {
                let ScaleReply::Ready{revision,connector,current120,offered120}=request_scale(&path,ScaleCommand::Query)? else {
                    return Err("installed scale catalog did not expose actual adjustable head".into());
                };
                let ScaleReply::Options{revision:catalog_revision,connector:catalog_connector,current120:catalog_current,mask}
                    =request_scale(&path,ScaleCommand::Options)? else {
                    return Err("installed scale endpoint lacks the multiple-choice catalog".into());
                };
                if (catalog_revision,catalog_connector,catalog_current)!=(revision,connector,current120) {
                    return Err("installed scale catalog changed during query".into());
                }
                (revision,connector,current120,offered120,mask)
            };
            let options=melania_control::display_catalog::scale_options(mask).collect::<Vec<_>>();
            let expected_current=if primary_scale || generic_display {120}else if repeat_keep && index==6 {150}else{180};
            if current120!=expected_current || (!primary_scale && !generic_display && !options.contains(&120)) ||
                (expected_current!=150 && !options.contains(&150)) ||
                (expected_current==150 && !options.contains(&180)) || options.contains(&current120) {
                return Err("installed scale catalog did not offer compatible distinct choices".into());
            }
            println!("MELANIA_QEMU_PACKAGED_SCALE_OPTIONS_VERIFIED={:?}",options);
            let selected_scale=if repeat_scale && index==6 {210}else{trial_scale};
            let choice=ScaleChoice{revision,connector,scale120:selected_scale};
            if repeat_scale && index==6 {
                let prior=previous_scale_choice.ok_or("repeated scale lost previous catalog")?;
                if revision<=prior.revision || connector!=prior.connector ||
                    request_scale(&path,ScaleCommand::Try(prior))?!=ScaleReply::Rejected ||
                    request_scale(&path,ScaleCommand::Try(ScaleChoice{revision:prior.revision,..choice}))?!=ScaleReply::Rejected {
                    return Err("repeated scale accepted a prior catalog revision".into());
                }
                println!("MELANIA_QEMU_PACKAGED_SCALE_STALE_PREVIOUS_TRANSACTION_REJECTED=true");
            }
            let expected_offer=if repeat_keep && index==6 {120}else{150};
            if offered120!=expected_offer || !options.contains(&selected_scale) ||
                request_scale(&path,ScaleCommand::Try(ScaleChoice{revision:revision+1,..choice}))?!=ScaleReply::Rejected ||
                request_scale(&path,ScaleCommand::Try(ScaleChoice{connector:connector+1,..choice}))?!=ScaleReply::Rejected ||
                request_scale(&path,ScaleCommand::Try(choice))?!=ScaleReply::Queued ||
                request_scale(&path,ScaleCommand::Try(choice))?!=ScaleReply::Rejected {
                return Err("installed scale catalog accepted a stale, foreign or duplicate selection".into());
            }
            previous_scale_choice=Some(choice);
            println!("MELANIA_QEMU_PACKAGED_SCALE_SELECTION_ACCEPTED revision={revision} connector={connector} scale120={selected_scale}");
        }
        if installed_mixed && active_geometry.is_none() && !installed_orientation && !installed_refresh && !installed_resolution && (index==2 || (index==4 && !installed_keep && !state.installed_withdrawal_active) || repeat_scale && matches!(index,6|8)) {
            // Draw fresh original-role frames 3 and 4 during the actual
            // confirmation interval, then hold the next commit for expiry.
            use rustix::event::{poll,PollFd,PollFlags};
            let trial=matches!(index,2|6);
            let requested=if repeat_scale && index>=6 {210}else{trial_scale};
            let baseline=if primary_scale || generic_display {120}else if repeat_keep && index>=6 {150}else{180};
            let deadline=Instant::now()+Duration::from_secs(if trial {if installed_gui {35}else{12}}else{70});
            let observed=|state:&Client| {
                let history=if primary_scale {&state.left_scale_history}else{&state.right_scale_history};
                let wire=if trial {history.windows(2).any(|w|w==[baseline,requested])}
                    else {history.windows(3).any(|w|w==[baseline,requested,baseline])};
                wire && (!primary_scale || state.original_membership_outputs[1].as_ref().is_some_and(|right|
                    state.paired_done.iter().any(|(output,mode,origin,_)|output==right &&
                        *mode==(1024,768,74993) && *origin==(if trial {1024}else{1280},0))))
            };
            while !observed(&state) {
                let write_pending=match queue.flush() {
                    Ok(())=>false,
                    Err(err) if installed_mixed_would_block(&err)=>true,
                    Err(err)=>return Err(err.into()),
                };
                queue.dispatch_pending(&mut state)?;
                if observed(&state) {break;}
                if Instant::now()>=deadline {
                    return Err(format!("installed scale wire events missing: {:?}",state.right_scale_history).into());
                }
                if let Some(guard)=queue.prepare_read() {
                    let socket=guard.connection_fd();
                    let interests=if write_pending {PollFlags::IN|PollFlags::OUT} else {PollFlags::IN};
                    let mut fds=[PollFd::new(&socket,interests)];
                    match poll(&mut fds,50) {
                        Ok(_)=>{},
                        Err(rustix::io::Errno::INTR)=>continue,
                        Err(err)=>return Err(err.into()),
                    }
                    let flags=fds[0].revents();
                    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                        return Err("scale publication lost the original client".into());
                    }
                    if flags.contains(PollFlags::IN) {
                        match guard.read() {
                            Ok(_)=>{},
                            Err(err) if installed_mixed_would_block(&err)=>{},
                            Err(err)=>return Err(err.into()),
                        }
                    }
                }
            }
            let expected=if primary_scale {[if trial {requested}else{baseline},180]}else{[120,if trial {requested}else{baseline}]};
            if state.fractions!=expected || state.frame_done_count!=index ||
                state.output_enters!=[1,1] || state.output_enter_error {
                return Err("scale publication altered original client roles or ordinary callbacks".into());
            }
            if primary_scale {println!("MELANIA_QEMU_PACKAGED_PRIMARY_SEAM={}",if trial {1024}else{1280});}
            if trial {
                println!("MELANIA_QEMU_PACKAGED_SCALE_WIRE_CANDIDATE={baseline},{requested}");
                if generic_x11_display {std::io::stdout().flush()?;wait_x11_stage("candidate-painted\n")?;}
                // Separate the two asynchronous stages in the disposable
                // primary-shell fixture: actual layer reconfiguration
                // and ordinary original-role rendering. The real compositor
                // returns Pending until BOTH fresh shell KMS receipts have
                // arrived. Wait for that independently verified condition
                // within the existing 16s shell recovery budget before
                // starting the unchanged ordinary frame-3 deadline.
                // This does not delay or extend the real 50s preview.
                if primary_scale {
                    use melania_control::display_mode::{request,ModeCommand,ModeReply};
                    let path=std::path::PathBuf::from(std::env::var_os(if installed_gui {
                        "MELANIA_QEMU_PACKAGED_GUI_SOCKET"
                    }else{"MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET"}).ok_or("missing primary layer settle endpoint")?);
                    let start=Instant::now();
                    let deadline=start+Duration::from_secs(16);
                    loop {
                        if Instant::now()>=deadline {
                            return Err("primary layer reflow did not settle before the ordinary frame test".into());
                        }
                        match request(&path,ModeCommand::Status)? {
                            ModeReply::Preview{generation,remaining_ms}
                                if generation==(1u64<<63)+2 && Instant::now()<deadline &&
                                    (1..=50000).contains(&remaining_ms)=>{
                                    println!("MELANIA_QEMU_PACKAGED_PRIMARY_LAYER_SETTLED_BEFORE_FRAME3 elapsed_ms={} remaining_ms={remaining_ms}",
                                        start.elapsed().as_millis());
                                    break;
                                },
                            ModeReply::Pending=>thread::sleep(Duration::from_millis(50)),
                            _=>return Err("primary layer reflow lost the exact live trial".into()),
                        }
                    }
                    queue.dispatch_pending(&mut state)?;
                    if state.frame_done_count!=index || state.fractions!=expected ||
                        state.output_enters!=[1,1] || state.output_enter_error {
                        return Err("primary reflow wait altered original client state".into());
                    }
                }
            } else {
                if let Some(path)=std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET")
                    .or_else(||std::env::var_os("MELANIA_QEMU_PACKAGED_GUI_SOCKET")) {
                    use melania_control::display_mode::{request,ModeCommand,ModeReply};
                    let deadline=Instant::now()+Duration::from_secs(12);
                    loop {
                        match request(std::path::Path::new(&path),ModeCommand::Status)? {
                            ModeReply::Idle=>break,
                            ModeReply::Pending if primary_scale && Instant::now()<deadline=>thread::sleep(Duration::from_millis(50)),
                            _=>return Err("Settings reported an active preview after real revert publication".into()),
                        }
                    }
                    if installed_gui && gui_decision.as_deref()==Some("expire") {
                        println!("MELANIA_QEMU_PACKAGED_GUI_EXPIRE_SETTLED=true");
                    } else {println!("MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_SETTLED=true");}
                }
                println!("MELANIA_QEMU_PACKAGED_SCALE_WIRE_ROUNDTRIP={baseline},{requested},{baseline}");
                if generic_x11_display {std::io::stdout().flush()?;wait_x11_stage("restored-painted\n")?;}
            }
            std::io::stdout().flush()?;
        }
        if let Some((candidate_pool,candidate_buffer))=live_candidate {
            candidate_buffer.destroy();
            candidate_pool.destroy();
        }
        if state.wake_input_probe && index==2 {
            connection.flush()?;
            let old_s3=if state.wake_s3_protocol {
                while state.s3_globals.is_empty() && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                let [(name,old_global)]=state.s3_globals.as_slice() else {
                    return Err("scoped DMA-BUF original global inventory is ambiguous".into());
                };
                if state.s3_error || !state.s3_removed.is_empty() {
                    return Err("scoped original DMA-BUF export retired too early".into());
                }
                let name=*name;
                let old_global=old_global.clone();
                if std::env::var("MELANIA_QEMU_S3_DMABUF_PRE_CLIENT").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
                    let pre=qemu_s3_transport::FixtureImage::for_pre_sleep_presentation()?;
                    let params=pre.stage_params(&old_global,&qh)?;
                    state.buffer_released=false;
                    qemu_s3_transport::FixtureImage::create(&params);
                    connection.flush()?;
                    while state.s3_events.is_empty() && !state.s3_error {
                        queue.blocking_dispatch(&mut state)?;
                    }
                    let Some((created,Some(buffer)))=state.s3_events.pop() else {
                        return Err("pre-S3 GPU client buffer creation was refused".into());
                    };
                    if state.s3_error || created!=params || state.frame_done_count!=2 || state.buffer_released {
                        return Err("pre-S3 DMA-BUF got unexpected Wayland events before attach".into());
                    }
                    state.s3_expected_buffer=Some(buffer.clone());
                    let _callback=surface.frame(&qh,PreSleepGpuCallback);
                    surface.attach(Some(&buffer),0,0);
                    surface.damage_buffer(0,0,W as i32,H as i32);
                    surface.commit();
                    let object=buffer.id().protocol_id();
                    println!("MELANIA_CLIENT_S3_PRE_DMA_COMMIT surface={} buffer={object}",surface.id().protocol_id());
                    connection.flush()?;
                    while (state.s3_pre_callbacks==0 || state.s3_releases==0) && !state.s3_error {
                        queue.blocking_dispatch(&mut state)?;
                    }
                    if state.s3_error || state.frame_done_count!=2 || state.s3_pre_callbacks!=1 || state.s3_releases!=1 {
                        return Err("pre-S3 DMA-BUF missing its exact callback or release".into());
                    }
                    println!("MELANIA_CLIENT_S3_PRE_DMA_ACK surface={} buffer={object}",surface.id().protocol_id());
                    state.s3_expected_buffer=None;
                    state.s3_releases=0;
                    buffer.destroy();
                    params.destroy();
                    connection.flush()?;
                }
                let image=qemu_s3_transport::FixtureImage::for_pre_sleep_stale_params()?;
                let params=image.stage_params(&old_global,&qh)?;
                queue.roundtrip(&mut state)?;
                println!("MELANIA_CLIENT_S3_PROTOCOL_OLD_PARAMS_STAGED surface={} registry={name}",
                    surface.id().protocol_id());
                std::io::stdout().flush()?;
                Some((name,image,params))
            } else {None};
            // Wait for real input at the retained window and submit a
            // fresh, conspicuously different image only in response to it.
            while state.wake_clicked_b!=2 || state.wake_f9_b!=2 {
                if state.wake_wrong_target || state.frame_done_count!=2 {
                    return Err("authenticated wake input reached the wrong window or frame".into());
                }
                queue.blocking_dispatch(&mut state)?;
            }
            if state.wake_wrong_target || state.frame_done_count!=2 ||
                state.second_surface.as_ref()!=Some(surface) {
                return Err("authenticated wake client observed incorrect event routing".into());
            }
            println!("MELANIA_QEMU_AUTHENTICATED_WAYLAND_WINDOW_B_INPUT=true");
            if wake_input_only {
                std::io::stdout().flush()?;
                return Ok(());
            }
            use melania_native::native_gbm_scanout::QEMU_AUTH_WAKE_STREAM_FRAMES;
            let redraw_count=if dual_wake_redraw {1} else {QEMU_AUTH_WAKE_STREAM_FRAMES};
            for step in 0..if old_s3.is_some() {0} else {redraw_count} {
                let path=format!("/run/melania-native-qemu/wake-redraw-{}-{step}.bgra",std::process::id());
                let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
                std::fs::remove_file(&path)?;
                let n=step as u8;
                let changed=[167-9*n,93+11*n,211-13*n,0].repeat(W*H);
                file.write_all(&changed)?;
                let redraw_pool=shm.create_pool(file.as_fd(),changed.len() as i32,&qh,());
                let redraw_buffer=redraw_pool.create_buffer(0,W as i32,H as i32,(W*4) as i32,
                    wl_shm::Format::Xrgb8888,&qh,());
                state.buffer_released=false;
                let _redraw_callback=surface.frame(&qh,());
                surface.attach(Some(&redraw_buffer),0,0);
                surface.damage_buffer(0,0,W as i32,H as i32);
                surface.commit();
                connection.flush()?;
                let expected_count=step+3;
                while !state.buffer_released || state.frame_done_count<expected_count {
                    queue.blocking_dispatch(&mut state)?;
                }
                if state.wake_wrong_target || state.frame_done_count!=expected_count {
                    return Err("scoped wake redraw did not get exactly one extra callback".into());
                }
                println!("MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK={}",step+1);
                std::io::stdout().flush()?;
                redraw_buffer.destroy();
                redraw_pool.destroy();
                if step+1<redraw_count {
                    thread::sleep(Duration::from_millis(80));
                }
            }
            if let Some((old_name,_old_image,old_params))=old_s3 {
                while state.s3_globals.len()<2 && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                let [(original,old_global),(name,fresh_global)]=state.s3_globals.as_slice() else {
                    return Err("scoped DMA-BUF fresh registry inventory is ambiguous".into());
                };
                if *original!=old_name || *name==old_name || state.s3_removed.as_slice()!=[old_name]
                    || state.s3_error || state.second_surface.as_ref()!=Some(surface)
                {
                    return Err("scoped DMA-BUF lost the original surface/registry retirement".into());
                }
                let name=*name;
                let old_global=old_global.clone();
                let fresh_global=fresh_global.clone();
                qemu_s3_transport::FixtureImage::create(&old_params);
                connection.flush()?;
                while state.s3_events.is_empty() && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                if state.s3_error || state.s3_events.pop()!=Some((old_params.clone(),None)) {
                    return Err("old params were not refused nonfatally on the same connection".into());
                }
                old_params.destroy();
                old_global.destroy();
                println!("MELANIA_CLIENT_S3_PROTOCOL_STALE_REFUSED surface={} registry={old_name}",
                    surface.id().protocol_id());
                let image=qemu_s3_transport::FixtureImage::for_authenticated_right_redraw()?;
                let fresh_params=image.stage_params(&fresh_global,&qh)?;
                state.buffer_released=false;
                qemu_s3_transport::FixtureImage::create(&fresh_params);
                connection.flush()?;
                while state.s3_events.is_empty() && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                let Some((params,Some(new_buffer)))=state.s3_events.pop() else {
                    return Err("fresh GPU buffer was not accepted as a protocol object".into());
                };
                if state.s3_error || params!=fresh_params || state.frame_done_count!=2 ||
                    state.buffer_released || state.second_surface.as_ref()!=Some(surface)
                {
                    return Err("unattached DMA-BUF got an unexpected frame callback or release".into());
                }
                println!("MELANIA_CLIENT_S3_PROTOCOL_FRESH_CREATED surface={} registry={name} buffer={}",
                    surface.id().protocol_id(),new_buffer.id().protocol_id());
                let buffer=new_buffer.id().protocol_id();
                state.s3_expected_buffer=Some(new_buffer.clone());
                state.s3_expected_callback=Some(surface.frame(&qh,()));
                surface.attach(Some(&new_buffer),0,0);
                surface.damage_buffer(0,0,W as i32,H as i32);
                surface.commit();
                println!("MELANIA_CLIENT_S3_DMA_COMMIT surface={} buffer={buffer}",surface.id().protocol_id());
                connection.flush()?;
                while (state.s3_callbacks==0 || state.s3_releases==0) && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                if state.s3_error || state.wake_wrong_target || state.frame_done_count!=3 ||
                    state.s3_callbacks!=1 || state.s3_releases!=1 {
                    return Err("scoped DMA-BUF did not receive exactly its own frame done and release".into());
                }
                println!("MELANIA_CLIENT_S3_DMA_ACK surface={} buffer={buffer}",surface.id().protocol_id());
                println!("MELANIA_QEMU_AUTHENTICATED_WAYLAND_REDRAW_CALLBACK=1");
                std::io::stdout().flush()?;
                new_buffer.destroy();
                fresh_params.destroy();
                fresh_global.destroy();
                connection.flush()?;
                // Do not race disconnection against the compositor on
                // the same dispatch as the fresh buffer destruction.
                while !state.s3_removed.contains(&name) && !state.s3_error {
                    queue.blocking_dispatch(&mut state)?;
                }
                if state.s3_error || state.s3_removed.as_slice()!=[old_name,name] ||
                    state.frame_done_count!=3 || state.s3_callbacks!=1 || state.s3_releases!=1
                {
                    return Err("scoped protocol teardown observed an unexpected frame done or release".into());
                }
                println!("MELANIA_CLIENT_S3_PROTOCOL_SCOPE_RETIRED surface={} registry={name}",
                    surface.id().protocol_id());
                std::io::stdout().flush()?;
            }
            return Ok(());
        }
        if vt_hold && index==2 {
            // Keep both xdg_toplevels alive and do not send a third commit
            // until the exact retained scene has reached the fresh CRTC.
            let gate=std::path::Path::new("/run/melania-native-qemu/prepared-vt-continue");
            let deadline=Instant::now()+Duration::from_secs(40);
            while !gate.is_file() {
                if Instant::now()>=deadline {
                    return Err("two-window VT replay did not release the commit barrier".into());
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
    }
    // Dedicated tab-stack QEMU scenario keeps both *real* XDG clients
    // mapped after 12 kernel-confirmed frames. It terminates only when a
    // QMP-injected physical USB F8 arrives following real KMS screenshot
    // acceptance. No compositor IPC or synthetic Wayland input is involved.
    if std::env::var("MELANIA_QEMU_LIVE_LOCK_HOLD_CLIENT").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        if !state.multihead_shm || state.frame_done_count!=12 || !first.is_alive() || !second.is_alive() {
            return Err("live lock client requires both original roles and twelve real callbacks".into());
        }
        println!("MELANIA_QEMU_LIVE_LOCK_CLIENT_HELD=true");
        std::io::stdout().flush()?;
        loop {
            match queue.roundtrip(&mut state) {
                Ok(_) if first.is_alive() && second.is_alive() && state.frame_done_count==12 &&
                    !state.live_lock_input_error=>thread::sleep(Duration::from_millis(30)),
                Err(_) if connection.protocol_error().is_none() && !state.live_lock_input_error &&
                    (!state.live_lock_input_probe || state.live_lock_key_edges==4) &&
                    (!state.live_lock_shortcut_probe || state.live_lock_meta_edges==2)=>{
                    println!("MELANIA_QEMU_LIVE_LOCK_CLIENT_SERVER_CLOSED=true");
                    return Ok(());
                }
                _=>return Err("unexpected protocol event during isolated live lock hold".into()),
            }
        }
    }
    if state.preview_withdrawal {
        if state.frame_done_count!=12 || state.withdrawal_wire_failed ||
            !first.is_alive() || !second.is_alive() {
            return Err("original survivor client did not keep both live roles".into());
        }
        println!("MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT_HELD=true");
        std::io::stdout().flush()?;
        // Never destroy an original role just to produce a teardown
        // signal. Wait for the guest to stop the compositor after its
        // independent receipt checks.
        loop {
            match queue.roundtrip(&mut state) {
                Ok(_) if !state.withdrawal_wire_failed && state.frame_done_count==12=>
                    thread::sleep(Duration::from_millis(30)),
                Err(error) if connection.protocol_error().is_none()=>{
                    println!("MELANIA_QEMU_PREVIEW_SURVIVOR_CLIENT_SERVER_CLOSED=true");
                    let _=error;
                    return Ok(());
                }
                _=>return Err("unexpected protocol event during guarded survivor shutdown".into()),
            }
        }
    }
    if state.tab_probe && !state.combined_probe {
        if managed_role_pixels || dynamic || state.alt_tab_probe {
            return Err("tab QEMU test requires stable normal XDG client pixels".into());
        }
        println!("MELANIA_QEMU_TAB_TWO_WAYLAND_SURFACES_READY=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(90);
        while !state.tab_guest_release {
            if Instant::now()>=deadline {
                return Err("QEMU USB tab input/screenshots/release timed out".into());
            }
            queue.roundtrip(&mut state)?;
        }
        if !state.tab_focus_b || !state.tab_focus_a {
            return Err("real wl_keyboard focus B then A not delivered by native tab stacks".into());
        }
        println!("MELANIA_QEMU_TAB_TWO_WL_KEYBOARD_ENTERS_PASS=true");
        std::io::stdout().flush()?;
    }
    // Stage136: two *genuine* XDG surfaces ACK their independent configure
    // serials and submit owned, exact-size wl_shm buffers in one group.
    // Never wait for A's frame callback before submitting B: atomic KMS
    // presentation is legal only after BOTH are ready.
    if state.combined_probe {
        if dynamic || managed_role_pixels || state.alt_tab_probe {
            return Err("combined tab-tiling requires ordinary real XDG clients".into());
        }
        // Earlier initial XDG configuration must not satisfy this proof.
        // Reset all receipts *before* announcing readiness to the QMP
        // injector, which then emits the genuine group-tiling keyboard chord.
        state.resize_requested_a=None;
        state.resize_requested_b=None;
        state.resize_acked_a=false;
        state.resize_acked_b=false;
        println!("MELANIA_QEMU_COMBINED_TAB_TWO_WAYLAND_SURFACES_READY=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(90);
        while !(state.resize_acked_a && state.resize_acked_b) {
            if Instant::now()>=deadline {
                return Err("combined tab-tiling both XDG ACKs timed out".into());
            }
            queue.roundtrip(&mut state)?;
        }
        let desired=(1280usize,800usize);
        if state.resize_requested_a!=Some(desired) ||
           state.resize_requested_b!=Some(desired) {
            return Err(format!("combined tab configure sizes: {:?}, {:?}",
                state.resize_requested_a,state.resize_requested_b).into());
        }
        println!("MELANIA_QEMU_COMBINED_TAB_TWO_REAL_XDG_ACKS=true");
        std::io::stdout().flush()?;
        let mut resources=Vec::new();
        for (id,surface,rgba) in [
            (1u8,&first,[78u8,191,217,0]),
            (2u8,&second,[121u8,222,34,0]),
        ] {
            let mut pixels=vec![0u8;desired.0*desired.1*4];
            for px in pixels.chunks_exact_mut(4) {px.copy_from_slice(&rgba);}
            let path=format!("/run/melania-native-qemu/combined-tab-resize-{id}.bgra");
            let mut file=OpenOptions::new().create_new(true)
                .read(true).write(true).open(path)?;
            file.write_all(&pixels)?;
            file.sync_all()?;
            let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&qh,());
            let buffer=pool.create_buffer(0,desired.0 as i32,desired.1 as i32,
                (desired.0*4) as i32,wl_shm::Format::Xrgb8888,&qh,());
            let _callback=surface.frame(&qh,());
            surface.attach(Some(&buffer),0,0);
            surface.damage_buffer(0,0,desired.0 as i32,desired.1 as i32);
            surface.commit();
            resources.push((pool,buffer));
        }
        connection.flush()?;
        // The frame callbacks arrive after the single real DRM batch
        // presentation, not after the first client's configure alone.
        let deadline=Instant::now()+Duration::from_secs(55);
        while state.frame_done_count<14 {
            if Instant::now()>=deadline {
                return Err("group XDG owned buffers did not share a real KMS ACK".into());
            }
            queue.roundtrip(&mut state)?;
        }
        println!("MELANIA_QEMU_COMBINED_TAB_TWO_OWNED_SHM_CALLBACKS=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(90);
        while !state.tab_guest_release {
            if Instant::now()>=deadline {
                return Err("QMP combined tab screenshots/keyboard not completed".into());
            }
            queue.roundtrip(&mut state)?;
        }
        if !state.tab_focus_b || !state.tab_focus_a {
            return Err("combined tab switching lacked real keyboard Enter B/A".into());
        }
        for (pool,buffer) in resources {
            buffer.destroy();
            pool.destroy();
        }
        println!("MELANIA_QEMU_COMBINED_TAB_TWO_REAL_KEYBOARD_ENTERS_PASS=true");
        std::io::stdout().flush()?;
    }
    // An independent Stage116 physical USB keyboard proves actual Smithay
    // wl_keyboard enter on B then A. The event itself comes only from QMP's
    // private virtual keyboard and the live libinput seat, never IPC.
    if state.alt_tab_probe {
        if managed_role_pixels || dynamic {
            return Err("Alt-Tab QEMU proof requires ordinary stable XDG client pixels".into());
        }
        println!("MELANIA_QEMU_ALT_TAB_TWO_WAYLAND_SURFACES_READY=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(70);
        while !state.saw_focus_a {
            if Instant::now()>=deadline {
                return Err("QEMU USB Alt+Tab did not switch real keyboard focus B then A".into());
            }
            queue.roundtrip(&mut state)?;
        }
        println!("MELANIA_NATIVE_ALT_TAB_TWO_REAL_KEYBOARD_ENTERS_PASS=true");
        std::io::stdout().flush()?;
        // Keep the genuine windows mapped for the host's independent QMP
        // CRTC screenshot after the compositor-only KMS frame 13 ACK.
        thread::sleep(Duration::from_secs(15));
        let deadline=Instant::now()+Duration::from_secs(40);
        while !state.saw_alt_f4_close_a {
            if Instant::now()>=deadline {
                return Err("real USB Alt+F4 did not deliver xdg_toplevel.close to focused A".into());
            }
            queue.roundtrip(&mut state)?;
        }
        println!("MELANIA_NATIVE_ALT_F4_REAL_XDG_CLOSE_PASS=true");
        std::io::stdout().flush()?;
    }
    // Stage130: genuine USB tablet motion, without any button press or
    // synthetic keyboard input, must deliver wl_keyboard::Enter(B) then (A).
    // QMP independently captures owned client pixels on the live CRTC12.
    if state.hover_focus_probe {
        if managed_role_pixels || dynamic {
            return Err("hover-focus proof requires two stable XDG client pixel owners".into());
        }
        println!("MELANIA_QEMU_HOVER_TWO_WAYLAND_SURFACES_READY=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(90);
        while !state.saw_focus_a {
            if Instant::now()>=deadline {
                return Err("real QEMU tablet hover did not enter B then A via wl_keyboard".into());
            }
            queue.roundtrip(&mut state)?;
        }
        println!("MELANIA_NATIVE_HOVER_FOCUS_TWO_REAL_KEYBOARD_ENTERS_PASS=true");
        std::io::stdout().flush()?;
    }
    // Optional Stage99 end-to-end experiment: keep both real xdg roles
    // connected, hide A via panel IPC and require a new DRM scanout with
    // its old pixels REMOVED. Then restore A with no new wl_shm commit and
    // require a second real scanout with its *retained* pixels visible.
    if std::env::var("MELANIA_QEMU_MANAGED_MINIMIZE_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM") {
        if !managed_role_pixels {
            return Err("minimize pixel probe requires real managed xdg roles".into());
        }
        let socket=std::env::var("MELANIA_CONTROL_SOCKET")
            .map_err(|_|"managed minimize probe missing panel IPC socket")?;
        if control_request(&socket,"MINIMIZE 1\n")?!="OK\nEND\n" {
            return Err("native compositor rejected real MINIMIZE 1".into());
        }
        let minimized=control_request(&socket,"LIST\n")?;
        if !minimized.lines().any(|line|line.starts_with("WINDOW\t1\t0\t1\t")) {
            return Err("minimized A not reported hidden by native compositor".into());
        }
        await_presented_frame(13)?;
        println!("MELANIA_NATIVE_MANAGED_MINIMIZE_CLIENT_KMS13_PASS=true");
        std::io::stdout().flush()?;
        if control_request(&socket,"ACTIVATE 1\n")?!="OK\nEND\n" {
            return Err("native compositor rejected ACTIVATE of minimized A".into());
        }
        let restored=control_request(&socket,"LIST\n")?;
        if !restored.lines().any(|line|line.starts_with("WINDOW\t1\t1\t0\t")) {
            return Err("restored A not active in native compositor".into());
        }
        await_presented_frame(14)?;
        // Explicitly complete the real xdg configure exchange while
        // the Wayland surface is still alive; the old wl_shm pixels are
        // compositor-owned, not fabricated by the test.
        queue.roundtrip(&mut state)?;
        first.commit();
        connection.flush()?;
        println!("MELANIA_NATIVE_MANAGED_MINIMIZE_CLIENT_KMS14_PASS=true");
        std::io::stdout().flush()?;
    }
    if direct_shm_only {
        if state.dmabuf_advertised {
            return Err("SHM-only GPU session advertised DMA-BUF during presentation".into());
        }
        println!("MELANIA_QEMU_DIRECT_SHM_CLIENT_NO_DMABUF=true");
        println!("MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true");
        if state.multihead_shm {
            println!("MELANIA_QEMU_XDG_SHM_MULTIHEAD_TWO_XDG_ROLES=true");
        }
        if state.multihead_mixed_scale {
            let expected=if generic_display {[120,120]}else if installed_orientation || installed_refresh || installed_resolution {[120,180]}else if installed_keep && primary_scale {[trial_scale,180]}
                else {[120,if installed_keep {trial_scale}else{180}]};
            if state.fractions!=expected {return Err("native multihead fractional preferences were not distinct".into());}
            if installed_orientation && installed_keep && !state.original_membership_outputs[1].as_ref().is_some_and(|right|
                state.paired_transforms.iter().any(|(output,angle)|output==right && *angle==wl_output::Transform::_270)) {
                return Err("retained orientation changed during later ordinary callbacks".into());
            }
            if installed_refresh && installed_keep && !state.original_membership_outputs[1].as_ref().is_some_and(|right|
                state.paired_done.iter().any(|(output,mode,origin,_)|output==right && (mode.0,mode.1)==(1024,768) &&
                    u32::try_from(mode.2).ok()==Some(installed_refresh_rate) && *origin==(1280,0))) {
                return Err("retained refresh changed during later ordinary callbacks".into());
            }
            if installed_resolution && installed_keep && !state.original_membership_outputs[1].as_ref().is_some_and(|right|
                state.paired_done.iter().any(|(output,mode,origin,_)|output==right &&
                    (u16::try_from(mode.0).ok(),u16::try_from(mode.1).ok(),u32::try_from(mode.2).ok())==
                    (Some(resolution_key.0),Some(resolution_key.1),Some(resolution_key.2)) && *origin==(1280,0))) {
                return Err("retained resolution changed during later ordinary callbacks".into());
            }
            println!("MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES={},{}",expected[0],expected[1]);
        }
    }
    if state.fractional_probe || state.multihead_pointer_probe || state.bound_absolute_probe {
        if state.fractional_probe {
            println!("MELANIA_QEMU_FRACTIONAL_SHM_VIEWPORT_PRESENTED=240x149:360x224 callbacks=12");
        }
        // Both independently painted toplevels remain alive for the host's
        // real USB-tablet motion and the client's actual protocol receipts.
        state.fractional_pointer_started=true;
        if state.bound_absolute_probe {
            println!("MELANIA_QEMU_BOUND_ABSOLUTE_READY=true");
        } else if state.multihead_pointer_probe {
            println!("MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_READY=true");
        } else {
            println!("MELANIA_QEMU_FRACTIONAL_SHM_POINTER_READY=true");
        }
        std::io::stdout().flush()?;
        let steps=if state.bound_absolute_probe {5} else {6};
        let deadline=Instant::now()+Duration::from_secs(40);
        while state.fractional_pointer_step<steps && !state.fractional_pointer_error &&
            Instant::now()<deadline {
            queue.roundtrip(&mut state)?;
            thread::sleep(Duration::from_millis(12));
        }
        if state.fractional_pointer_step!=steps || state.fractional_pointer_error ||
            state.fractional_pointer_focus.is_some() {
            return Err(format!("fractional pointer delivery did not match both viewports at step {}",
                state.fractional_pointer_step).into());
        }
        if state.bound_absolute_probe {
            println!("MELANIA_QEMU_BOUND_ABSOLUTE_LOGICAL_COORDS=true");
        } else if state.multihead_pointer_probe {
            println!("MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_LOGICAL_COORDS=true");
        } else {
            println!("MELANIA_QEMU_FRACTIONAL_SHM_POINTER_LOGICAL_COORDS=true");
        }
        std::io::stdout().flush()?;
    }
    println!("MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_12_FRAMES_PASS=true");
    if managed_role_pixels {
        if !state.resize_acked_a || state.resize_requested_a!=Some((W,H)) {
            return Err("final xdg unfullscreen restore configure was not ACKed".into());
        }
        println!("MELANIA_NATIVE_MANAGED_ROLE_12_KMS_FRAMES_PASS=true");
    }
    if dynamic {
        println!("MELANIA_NATIVE_DYNAMIC_TWO_SIZES_12_KMS_FRAMES_PASS=true");
        println!("MELANIA_NATIVE_DYNAMIC_PREMULTIPLIED_ARGB_CLIENT_PASS=true");
    }
    std::io::stdout().flush()?;
    if std::env::var("MELANIA_QEMU_DYNAMIC_POINTER_CLIENT").as_deref()==Ok("YES_QEMU_VM") {
        if !dynamic || !state.resize_acked_a || !state.resize_acked_b {
            return Err("real pointer proof requires two xdg resized clients".into());
        }
        // Keep both real Wayland surfaces connected until the QMP tablet
        // moves resized B and the actual virtual CRTC confirms frame13.
        let ack=std::path::Path::new("/run/melania-native-qemu/dynamic-pointer-frame13-acked");
        let deadline=Instant::now()+Duration::from_secs(24);
        while !ack.exists() {
            if Instant::now()>deadline {return Err("dynamic mouse KMS13 ACK absent".into());}
            thread::sleep(Duration::from_millis(25));
        }
        println!("MELANIA_NATIVE_DYNAMIC_POINTER_CLIENT_STAYED_ALIVE=true");
        std::io::stdout().flush()?;
    }
    let reopen=std::env::var("MELANIA_QEMU_CONTINUOUS_REOPEN_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    if reopen {
        // A true compositor-only update: B requests a frame callback, but
        // does NOT attach a new buffer. Destroying A must repaint its old
        // pixels away while keeping B's last real wl_shm pixels visible.
        let _survivor_callback=second.frame(&qh,());
        second.commit();
        first_top.destroy();
        first_xdg.destroy();
        first.destroy();
        connection.flush()?;
        let deadline=Instant::now()+Duration::from_secs(14);
        while state.frame_done_count<13 {
            queue.roundtrip(&mut state)?;
            if Instant::now()>=deadline {
                return Err("KMS close frame 13 never completed survivor callback".into());
            }
            thread::sleep(Duration::from_millis(12));
        }
        if state.frame_done_count!=13 {
            return Err("duplicate or premature continuous close frame callback".into());
        }
        println!("MELANIA_NATIVE_CONTINUOUS_CLOSE_FRAME13_ACKED=true");
        std::io::stdout().flush()?;

        // Create a DIFFERENT xdg_toplevel after the old A is gone. Smithay
        // must recycle stable slot 1 without moving the retained B window.
        state.xdg_acked=false;
        let reopened=compositor.create_surface(&qh,());
        let reopened_xdg=wm.get_xdg_surface(&reopened,&qh,3u8);
        let reopened_top=reopened_xdg.get_toplevel(&qh,3u8);
        reopened_top.set_title("Melania QEMU continuous reopened A".into());
        reopened.commit();
        for _ in 0..5 {
            queue.roundtrip(&mut state)?;
            if state.xdg_acked {break;}
        }
        if !state.xdg_acked {
            return Err("reopened client missing real xdg configure".into());
        }
        let mut pixels=vec![0u8;W*H*4];
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[160,80,190,0]);
        }
        let mut file=OpenOptions::new().create_new(true).read(true).write(true)
            .open("/run/melania-native-qemu/continuous-reopened-client14.bgra")?;
        file.write_all(&pixels)?;
        file.sync_all()?;
        let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&qh,());
        let buffer=pool.create_buffer(
            0,W as i32,H as i32,(W*4) as i32,wl_shm::Format::Xrgb8888,&qh,()
        );
        state.buffer_released=false;
        let _reopen_callback=reopened.frame(&qh,());
        reopened.attach(Some(&buffer),0,0);
        reopened.damage_buffer(0,0,W as i32,H as i32);
        reopened.commit();
        let deadline=Instant::now()+Duration::from_secs(14);
        while state.frame_done_count<14 || !state.buffer_released {
            queue.roundtrip(&mut state)?;
            if Instant::now()>=deadline {
                return Err("KMS reopen frame 14 never released real wl_shm client".into());
            }
            thread::sleep(Duration::from_millis(12));
        }
        if state.frame_done_count!=14 {
            return Err("duplicate or premature continuous reopened frame callback".into());
        }
        println!("MELANIA_NATIVE_CONTINUOUS_REOPEN_FRAME14_ACKED=true");
        println!("MELANIA_NATIVE_CONTINUOUS_REOPEN_14_FRAMES_PASS=true");
        std::io::stdout().flush()?;
        buffer.destroy();
        pool.destroy();
        reopened_top.destroy();
        reopened_xdg.destroy();
        reopened.destroy();
    } else {
        first_top.destroy();
        first_xdg.destroy();
        first.destroy();
    }
    second_top.destroy();
    second_xdg.destroy();
    second.destroy();
    wm.destroy();
    connection.flush()?;
    Ok(())
}
