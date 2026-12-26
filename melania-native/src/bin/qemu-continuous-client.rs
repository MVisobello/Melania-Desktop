//! Stage 46: real Wayland wl_shm updates beyond the old sixth frame.
//! VM-only scenario; every buffer release and callback requires a KMS ACK.
use std::{error::Error,fs::OpenOptions,io::Write,os::fd::{AsFd,OwnedFd},thread,time::{Duration,Instant}};
use melania_native::native_frame_budget::frame_budget;
use wayland_client::{
    Connection,Dispatch,Proxy,QueueHandle,WEnum,
    protocol::{wl_registry,wl_compositor,wl_surface,wl_shm,wl_shm_pool,wl_buffer,wl_output,wl_callback,wl_seat,wl_pointer,wl_keyboard},
};
use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_dmabuf_v1,zwp_linux_buffer_params_v1,
};
use wayland_protocols::wp::linux_drm_syncobj::v1::client::{
    wp_linux_drm_syncobj_manager_v1,wp_linux_drm_syncobj_surface_v1,wp_linux_drm_syncobj_timeline_v1,
};
use melania_native::native_drm_timeline::KernelTimeline;
use smithay::{
    backend::{
        allocator::{
            gbm::{GbmDevice,GbmAllocator,GbmBufferFlags},
            dmabuf::DmabufAllocator,
            Allocator,Fourcc,Modifier,
        },
        drm::DrmDeviceFd,
        egl::{EGLContext,EGLDisplay},
        renderer::{gles::GlesRenderer,Bind,Color32F,Frame,Renderer},
    },
    utils::{DeviceFd,Rectangle,Transform},
};
use wayland_protocols::xdg::shell::client::{
    xdg_wm_base,xdg_surface,xdg_toplevel,
};

const W:usize=360;
const H:usize=224;

// Keep producer and callback validation on the same frame budget. These
// are disposable-VM fixtures, not a native-session readiness claim.
fn gpu_fixture_frame_count(persistent:bool,recovery_shm:bool,recovery_mixed:bool,finite:u32)->u32 {
    if recovery_shm || recovery_mixed {12} else if persistent {48} else {finite}
}

fn gpu_fixture_uses_shm(mixed_shm:bool,recovery_shm:bool,recovery_mixed:bool,gpu_index:u32)->bool {
    mixed_shm && (recovery_shm ||
        (recovery_mixed && matches!(gpu_index%4,0|3)) ||
        (!recovery_mixed && gpu_index%4==3))
}

// xdg_toplevel.configure is only a proposal until its own xdg_surface
// configure arrives. A different role must not consume this proposal.
fn accept_gpu_resize_configure<T:PartialEq>(target:Option<&T>,surface:&T,
    pending:&mut Option<(i32,i32)>)->Option<(i32,i32)> {
    if target==Some(surface) {pending.take()} else {None}
}

// Wayland nonblocking read/flush can legitimately return EAGAIN even
// after poll readiness. Only this typed transient error may retry.
fn scaled_wayland_would_block(error:&wayland_client::backend::WaylandError)->bool {
    matches!(error,wayland_client::backend::WaylandError::Io(e)
        if e.kind()==std::io::ErrorKind::WouldBlock)
}

#[cfg(test)]
mod gpu_fixture_tests {
    use super::{gpu_fixture_frame_count,gpu_fixture_uses_shm,accept_gpu_resize_configure};

    #[test]
    fn scaled_wayland_event_retry_is_only_would_block() {
        use std::io::{Error,ErrorKind};
        use wayland_client::backend::WaylandError;
        assert!(super::scaled_wayland_would_block(&WaylandError::Io(Error::from(ErrorKind::WouldBlock))));
        for kind in [ErrorKind::BrokenPipe,ErrorKind::ConnectionReset,ErrorKind::Interrupted,
            ErrorKind::TimedOut,ErrorKind::PermissionDenied] {
            assert!(!super::scaled_wayland_would_block(&WaylandError::Io(Error::from(kind))));
        }
    }

    #[test]
    fn resize_ack_only_consumes_the_target_roles_pending_dimensions() {
        let mut pending=Some((446,268));
        assert_eq!(accept_gpu_resize_configure(Some(&1),&2,&mut pending),None);
        assert_eq!(pending,Some((446,268)));
        assert_eq!(accept_gpu_resize_configure(None,&1,&mut pending),None);
        assert_eq!(pending,Some((446,268)));
        assert_eq!(accept_gpu_resize_configure(Some(&1),&1,&mut pending),Some((446,268)));
        assert_eq!(accept_gpu_resize_configure(Some(&1),&1,&mut pending),None);
        pending=Some((466,280));
        assert_eq!(accept_gpu_resize_configure(Some(&1),&1,&mut pending),Some((466,280)));
    }

    #[test]
    fn budgets_preserve_finite_persistent_and_recovery_contracts() {
        for finite in [1,2,12] {
            assert_eq!(gpu_fixture_frame_count(false,false,false,finite),finite);
        }
        assert_eq!(gpu_fixture_frame_count(true,false,false,12),48);
        assert_eq!(gpu_fixture_frame_count(true,true,false,12),12);
        assert_eq!(gpu_fixture_frame_count(true,false,true,12),12);
    }

    #[test]
    fn transport_schedule_preserves_dma_only_mixed_and_both_recovery_sequences() {
        let shm_indices=|mixed,all_shm,recovery,count| {
            (1..=count).filter(|&i|gpu_fixture_uses_shm(mixed,all_shm,recovery,i)).collect::<Vec<_>>()
        };
        assert!(shm_indices(false,false,false,48).is_empty());
        assert_eq!(shm_indices(true,false,false,48),vec![3,7,11,15,19,23,27,31,35,39,43,47]);
        assert_eq!(shm_indices(true,true,false,12),(1..=12).collect::<Vec<_>>());
        assert_eq!(shm_indices(true,false,true,12),vec![3,4,7,8,11,12]);
        // Recovery modes must never bypass the mixed transport gate.
        assert!(shm_indices(false,true,false,12).is_empty());
        assert!(shm_indices(false,false,true,12).is_empty());
    }
}


#[derive(Default)]
struct Client {
    compositor:Option<wl_compositor::WlCompositor>,
    wm:Option<xdg_wm_base::XdgWmBase>,
    shm:Option<wl_shm::WlShm>,
    dmabuf:Option<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    explicit_sync:Option<wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1>,
    dmabuf_formats:Vec<(u32,u64)>,
    output:Option<wl_output::WlOutput>,
    output_mode_received:bool,
    raw_output_witnesses:Vec<(u32,wl_output::WlOutput,Option<(i32,i32,i32)>,Option<(i32,i32,i32)>,u32)>,
    raw_output_invalid:bool,
    raw_kept_proxy:Option<wl_output::WlOutput>,
    raw_kept_connector:Option<u32>,
    raw_kept_primary_proxy:Option<wl_output::WlOutput>,
    raw_kept_primary_connector:Option<u32>,
    pending_kept_scale:Option<(u32,u32,u32)>,
    gpu_seat:Option<wl_seat::WlSeat>,
    gpu_keyboard_enters:Vec<wl_surface::WlSurface>,
    gpu_pointer_enters:Vec<(wl_surface::WlSurface,f64,f64)>,
    gpu_keyboard_focus:Option<wl_surface::WlSurface>,
    gpu_pointer_focus:Option<wl_surface::WlSurface>,
    gpu_buttons:Vec<(wl_surface::WlSurface,bool)>,
    gpu_keys:Vec<(wl_surface::WlSurface,u32,bool)>,
    gpu_move_target:Option<(wl_surface::WlSurface,xdg_toplevel::XdgToplevel)>,
    gpu_move_requested:bool,
    gpu_resize_requested:bool,
    gpu_resize_target:Option<xdg_surface::XdgSurface>,
    gpu_resize_pending_size:Option<(i32,i32)>,
    gpu_resize_size:Option<(i32,i32)>,
    gpu_resize_configured:bool,
    xdg_acked:bool,
    buffer_released:bool,
    frame_done_count:u32,
    // Only a real asynchronous Wayland params.create failure proves that
    // the server rejected an actual client-owned Y_INVERT DMA-BUF FD.
    invalid_invert_failed:bool,
    invalid_invert_created:bool,
}

impl Dispatch<wl_registry::WlRegistry,()> for Client {
    fn event(state:&mut Self,registry:&wl_registry::WlRegistry,
             event:wl_registry::Event,_:&(),_:&Connection,qh:&QueueHandle<Self>) {
        if let wl_registry::Event::GlobalRemove{name}= &event {
            if state.raw_output_witnesses.iter().any(|(global,_,_,_,_)|global==name){
                state.raw_output_invalid=true;
            }
        }
        if let wl_registry::Event::Global{name,interface,version}=event {
            match interface.as_str() {
                "wl_compositor"=>state.compositor=Some(registry.bind(name,version.min(4),qh,())),
                "xdg_wm_base"=>state.wm=Some(registry.bind(name,version.min(3),qh,())),
                "wl_shm"=>state.shm=Some(registry.bind(name,version.min(1),qh,())),
                "wl_output"=>{
                    let output:wl_output::WlOutput=registry.bind(name,version.min(3),qh,());
                    if std::env::var("MELANIA_QEMU_PACKAGED_APP_KEPT_RAW_SLEEP").as_deref()==Ok("YES_DISPOSABLE_QEMU"){
                        if version<2 || state.raw_output_witnesses.len()>=2 ||
                            state.raw_output_witnesses.iter().any(|(global,_,_,_,_)|*global==name){
                            state.raw_output_invalid=true;
                        }else{state.raw_output_witnesses.push((name,output.clone(),None,None,0));}
                    }
                    state.output=Some(output);
                },
                "wl_seat" if matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),Ok("STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) ||
                    std::env::var("MELANIA_QEMU_PACKAGED_APP_CONTINUITY").as_deref()==Ok("YES_DISPOSABLE_QEMU") =>
                    state.gpu_seat=Some(registry.bind(name,version.min(5),qh,())),
                "zwp_linux_dmabuf_v1" if
                    std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF")
                        .as_deref()==Ok("YES_QEMU_VM") =>
                    state.dmabuf=Some(registry.bind(name,version.min(3),qh,())),
                "wp_linux_drm_syncobj_manager_v1" if std::env::var("MELANIA_QEMU_CLIENT_EXPLICIT_SYNC")
                    .as_deref()==Ok("YES_QEMU_VM") =>
                    state.explicit_sync=Some(registry.bind(name,1,qh,())),
                _=>{}
            }
        }
    }
}
wayland_client::delegate_noop!(Client: ignore wl_seat::WlSeat);
impl Dispatch<wl_keyboard::WlKeyboard,()> for Client {
    fn event(state:&mut Self,_:&wl_keyboard::WlKeyboard,event:wl_keyboard::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        match event {
            wl_keyboard::Event::Enter{surface,..}=>{
                state.gpu_keyboard_focus=Some(surface.clone());
                state.gpu_keyboard_enters.push(surface);
            },
            wl_keyboard::Event::Leave{..}=>state.gpu_keyboard_focus=None,
            wl_keyboard::Event::Key{key,state:edge,..}=>{
                if let Some(surface)=state.gpu_keyboard_focus.clone() {
                    state.gpu_keys.push((surface,key,edge==WEnum::Value(wl_keyboard::KeyState::Pressed)));
                }
            },
            _=>{},
        }
    }
}
impl Dispatch<wl_pointer::WlPointer,()> for Client {
    fn event(state:&mut Self,_:&wl_pointer::WlPointer,event:wl_pointer::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter{surface,surface_x,surface_y,..}=>{
                state.gpu_pointer_focus=Some(surface.clone());
                state.gpu_pointer_enters.push((surface,surface_x,surface_y));
            },
            wl_pointer::Event::Leave{..}=>state.gpu_pointer_focus=None,
            wl_pointer::Event::Button{serial,button:0x110,state:edge,..}=>{
                let pressed=edge==WEnum::Value(wl_pointer::ButtonState::Pressed);
                if let Some(surface)=state.gpu_pointer_focus.clone() {
                    state.gpu_buttons.push((surface.clone(),pressed));
                    if pressed && state.gpu_move_requested && !state.gpu_resize_requested &&
                        state.gpu_buttons.len()==7 && std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE") .as_deref().is_ok_and(|mode|matches!(mode,"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
                        if let (Some((target,top)),Some(seat))=(&state.gpu_move_target,&state.gpu_seat) {
                            if target==&surface {
                                top.resize(seat,serial,xdg_toplevel::ResizeEdge::BottomRight);
                                state.gpu_resize_requested=true;
                            }
                        }
                    }
                    if pressed && !state.gpu_move_requested {
                        if let (Some((target,top)),Some(seat))=(&state.gpu_move_target,&state.gpu_seat) {
                            if target==&surface {
                                top._move(seat,serial);
                                state.gpu_move_requested=true;
                            }
                        }
                    }
                }
            },
            _=>{},
        }
    }
}
wayland_client::delegate_noop!(Client: ignore wp_linux_drm_syncobj_manager_v1::WpLinuxDrmSyncobjManagerV1);
wayland_client::delegate_noop!(Client: ignore wp_linux_drm_syncobj_surface_v1::WpLinuxDrmSyncobjSurfaceV1);
wayland_client::delegate_noop!(Client: ignore wp_linux_drm_syncobj_timeline_v1::WpLinuxDrmSyncobjTimelineV1);
impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,()> for Client {
    fn event(state:&mut Self,_:&zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
             event:zwp_linux_dmabuf_v1::Event,_:&(),_:&Connection,
             _:&QueueHandle<Self>) {
        match event {
            zwp_linux_dmabuf_v1::Event::Modifier{format,modifier_hi,modifier_lo}=>{
                state.dmabuf_formats.push((
                    format,(u64::from(modifier_hi)<<32)|u64::from(modifier_lo),
                ));
            },
            zwp_linux_dmabuf_v1::Event::Format{..}=>{},
            _=>{},
        }
    }
}
impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,()> for Client {
    fn event(state:&mut Self,_:&zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
             event:zwp_linux_buffer_params_v1::Event,_:&(),_:&Connection,
             _:&QueueHandle<Self>) {
        match event {
            zwp_linux_buffer_params_v1::Event::Failed=>state.invalid_invert_failed=true,
            zwp_linux_buffer_params_v1::Event::Created{buffer}=>{
                // If the compositor incorrectly accepts the invalid buffer,
                // free it before returning a hard failure from the probe.
                state.invalid_invert_created=true;
                buffer.destroy();
            },
            _=>{}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase,()> for Client {
    fn event(_: &mut Self,wm:&xdg_wm_base::XdgWmBase,
             event:xdg_wm_base::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping{serial}=event {wm.pong(serial);}
    }
}
impl Dispatch<xdg_surface::XdgSurface,()> for Client {
    fn event(state:&mut Self,surface:&xdg_surface::XdgSurface,
             event:xdg_surface::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_surface::Event::Configure{serial}=event {
            surface.ack_configure(serial);
            state.xdg_acked=true;
            if state.gpu_resize_requested {
                if let Some(size)=accept_gpu_resize_configure(state.gpu_resize_target.as_ref(),surface,
                    &mut state.gpu_resize_pending_size) {
                    state.gpu_resize_size=Some(size);
                    state.gpu_resize_configured=true;
                }
            }
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel,()> for Client {
    fn event(state:&mut Self,top:&xdg_toplevel::XdgToplevel,event:xdg_toplevel::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){
        if state.gpu_resize_requested && state.gpu_move_target.as_ref().is_some_and(|(_,role)|role==top) {
            if let xdg_toplevel::Event::Configure{width,height,..}=event {
                state.gpu_resize_pending_size=(width>0 && height>0).then_some((width,height));
            }
        }
    }
}
impl Dispatch<wl_compositor::WlCompositor,()> for Client {
    fn event(_: &mut Self,_:&wl_compositor::WlCompositor,_:wl_compositor::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_surface::WlSurface,()> for Client {
    fn event(_: &mut Self,_:&wl_surface::WlSurface,_:wl_surface::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_output::WlOutput,()> for Client {
    fn event(state:&mut Self,output:&wl_output::WlOutput,event:wl_output::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        match event {
            wl_output::Event::Mode{width,height,refresh,flags}=>{
                if width==1280 && height==800 && refresh>0 {
                    state.output_mode_received=true;
                }
                if let Some((_,_,pending,_,_))=state.raw_output_witnesses.iter_mut().find(|(_,proxy,_,_,_)|proxy==output) {
                    if matches!(flags,WEnum::Value(v) if v.contains(wl_output::Mode::Current)) {
                        *pending=Some((width,height,refresh));
                    }
                }
            },
            wl_output::Event::Done=>{
                if let Some((_,_,pending,committed,done))=state.raw_output_witnesses.iter_mut().find(|(_,proxy,_,_,_)|proxy==output){
                    if let Some(mode)=pending.take(){*committed=Some(mode);}
                    *done=done.saturating_add(1);
                }
            },
            _=>{}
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
    fn event(state:&mut Self,_:&wl_callback::WlCallback,event:wl_callback::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_callback::Event::Done{callback_data}=event {
            state.frame_done_count=state.frame_done_count.saturating_add(1);
            println!("MELANIA_NATIVE_CLIENT_FRAME_CALLBACK_DONE={} at_ms={}",
                     state.frame_done_count,callback_data);
        }
    }
}
impl Dispatch<wl_buffer::WlBuffer,()> for Client {
    fn event(state: &mut Self,_:&wl_buffer::WlBuffer,event:wl_buffer::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_buffer::Event::Release=event {state.buffer_released=true;}
    }
}

/// The real second Wayland process allocates successive GPU/GBM buffers
/// and sends their actual kernel DMA-BUF FDs over zwp_linux_dmabuf_v1.
/// In the double-GPU disposable VM case, frame 2 uses a DIFFERENT buffer
/// and distinctive GPU-drawn content on the SAME XDG surface. Each buffer
/// must receive both the matching verified DRM/KMS frame callback and its
/// own wl_buffer.release before the client can submit another frame.
/// The separate negative role-less test never claims a KMS presentation.
fn exercise_real_client_dmabuf(
    state:&mut Client,queue:&mut wayland_client::EventQueue<Client>,
    qh:&QueueHandle<Client>,compositor:&wl_compositor::WlCompositor,
    xdg_surface:&wl_surface::WlSurface,
    extra_surfaces:&[wl_surface::WlSurface],
    shm:&wl_shm::WlShm,
)->Result<(),Box<dyn Error>> {
    let dmabuf=state.dmabuf.take()
        .ok_or("QEMU Smithay server did not advertise zwp_linux_dmabuf_v1")?;
    let modifier:u64=Modifier::Linear.into();
    let format=Fourcc::Argb8888;
    if !state.dmabuf_formats.contains(&(format as u32,modifier)) {
        return Err("QEMU Wayland compositor did not advertise ARGB8888+LINEAR".into());
    }
    let gpu_kms=std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    let double_gpu=std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU")
        .as_deref()==Ok("YES_QEMU_VM");
    if double_gpu && !gpu_kms {
        return Err("two DMA-BUF frames require the dedicated QEMU KMS experiment".into());
    }
    // The second independently allocated GPU frame must exercise a *real*
    // opaque XRGB client DMA-BUF. Fail closed if EGL/Wayland cannot negotiate
    // it; never fall back to ARGB or a synthetic image for this QEMU proof.
    if double_gpu &&
       !state.dmabuf_formats.contains(&(Fourcc::Xrgb8888 as u32,modifier)) {
        return Err("QEMU Wayland compositor did not advertise XRGB8888+LINEAR".into());
    }
    let multi_gpu=!extra_surfaces.is_empty();
    if multi_gpu && extra_surfaces.len()!=3 {return Err("GPU probe requires four XDG surfaces".into());}
    if multi_gpu && !double_gpu {return Err("retained GPU client needs both formats".into());}
    let persistent_gpu=std::env::var("MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT")
        .as_deref()==Ok("YES_QEMU_VM");
    if persistent_gpu && (!multi_gpu || !gpu_kms || !double_gpu ||
        std::env::var_os("MELANIA_QEMU_DIRECT_GPU_MOVE").is_some()) {
        return Err("persistent direct GPU client requires four retained roles without finite input fixture".into());
    }
    let mixed_shm=std::env::var("MELANIA_QEMU_MIXED_SHM_GPU_CLIENT").as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_QEMU_MIXED_SHM_GPU_CLIENT").is_some() &&
        (!mixed_shm || !persistent_gpu || !multi_gpu || !gpu_kms ||
         std::env::var_os("MELANIA_QEMU_CLIENT_EXPLICIT_SYNC").is_some()) {
        return Err("mixed SHM fixture requires persistent retained GPU client".into());
    }
    let recovery_shm=std::env::var("MELANIA_QEMU_SHM_RECOVERY_CLIENT").as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_QEMU_SHM_RECOVERY_CLIENT").is_some() &&
        (!recovery_shm || !mixed_shm || !persistent_gpu) {
        return Err("SHM recovery fixture requires persistent mixed-capable scene".into());
    }
    let gpu_frames:u32=if multi_gpu {12} else if double_gpu {2} else {1};
    let recovery_mixed=std::env::var("MELANIA_QEMU_MIXED_RECOVERY_CLIENT").as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_QEMU_MIXED_RECOVERY_CLIENT").is_some() &&
        (!recovery_mixed || recovery_shm || !mixed_shm || !persistent_gpu) {
        return Err("mixed recovery fixture requires persistent retained mixed client".into());
    }
    let gpu_frames=gpu_fixture_frame_count(persistent_gpu,recovery_shm,recovery_mixed,gpu_frames);

    // VirtIO's GBM allocator uses DRM_IOCTL_MODE_CREATE_DUMB on the
    // unprivileged primary device. It never acquires DRM_MASTER; only the
    // compositor's separate libseat-owned DRM FD can perform KMS modesets.
    let file=OpenOptions::new().read(true).write(true)
        .open("/dev/dri/card0")?;
    let card=DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
    let explicit=std::env::var("MELANIA_QEMU_CLIENT_EXPLICIT_SYNC").as_deref()==Ok("YES_QEMU_VM");
    let manager=if explicit {
        if !gpu_kms || !double_gpu {return Err("explicit sync needs two real GPU frames".into());}
        Some(state.explicit_sync.take().ok_or("missing explicit sync global")?)
    } else {None};
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING,
    ));
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let surface_sync=manager.as_ref().map(|manager|manager.get_surface(xdg_surface,qh,()));
    for gpu_index in 1..=gpu_frames {
        if persistent_gpu && gpu_index==25 {
            println!("MELANIA_QEMU_PERSISTENT_DIRECT_GPU_IDLE_AFTER_24=true");
            std::io::stdout().flush()?;
            thread::sleep(Duration::from_secs(15));
        }
        let fixture_index=if persistent_gpu {(gpu_index-1)%12} else {gpu_index-1};
        // Real fresh GBM BO and live FD for each independent frame.
        // Frame 1 keeps the original ARGB transparency probe; frame 2
        // is XRGB without alpha. Its undefined readback alpha must NOT
        // corrupt the visibly different (R,G,B)=(0.12,0.64,0.27) pixel.
        let frame_format=if gpu_index%2==1 {format} else {Fourcc::Xrgb8888};
        let (gpu_w,gpu_h)=if multi_gpu {
            melania_native::window_placement::retained_gpu_probe_size(u64::from(fixture_index))
                .ok_or("missing retained GPU fixture dimensions")?
        } else {(W as i32,H as i32)};
        // Two consecutive SHM commits drain the old context's import
        // retirement ledger. At frame four the scene contains two SHM
        // and two DMA windows; subsequent commits use the new renderer.
        if gpu_fixture_uses_shm(mixed_shm,recovery_shm,recovery_mixed,gpu_index) {
            let slot=melania_native::window_placement::RETAINED_GPU_PROBE_SLOTS[fixture_index as usize];
            let probe=if slot==1 {xdg_surface.clone()} else {extra_surfaces[(slot-2) as usize].clone()};
            let [r,g,b]=melania_native::window_placement::retained_gpu_probe_rgb(u64::from(fixture_index))
                .ok_or("missing mixed SHM fixture color")?;
            // Alternate genuine XRGB and premultiplied ARGB SHM sources.
            // Padded rows make this a real wl_shm import, not a synthetic GPU clear.
            let opaque=gpu_index%8==3;
            let stride=gpu_w.checked_mul(4).and_then(|w|w.checked_add(16)).ok_or("mixed SHM stride overflow")?;
            let mut pixels=vec![0u8;(stride*gpu_h) as usize];
            for y in 0..gpu_h as usize {
                let row=y*stride as usize;
                for x in 0..gpu_w as usize {
                    let i=row+x*4;
                    let alpha=if opaque {0} else if x<32 && y<24 {128} else {255};
                    let scale=if opaque {255} else {alpha};
                    pixels[i..i+4].copy_from_slice(&[
                        (u16::from(b)*u16::from(scale)/255) as u8,
                        (u16::from(g)*u16::from(scale)/255) as u8,
                        (u16::from(r)*u16::from(scale)/255) as u8,alpha,
                    ]);
                }
            }
            let path=format!("/run/melania-native-qemu/mixed-client-{}-{gpu_index}.bgra",std::process::id());
            let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
            file.write_all(&pixels)?;
            file.sync_all()?;
            let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,qh,());
            std::fs::remove_file(&path)?;
            let buffer=pool.create_buffer(0,gpu_w,gpu_h,stride,
                if opaque {wl_shm::Format::Xrgb8888} else {wl_shm::Format::Argb8888},qh,());
            state.buffer_released=false;
            let _callback=probe.frame(qh,());
            probe.attach(Some(&buffer),0,0);
            probe.damage_buffer(0,0,gpu_w,gpu_h);
            probe.commit();
            let deadline=Instant::now()+Duration::from_secs(10);
            while !state.buffer_released || state.frame_done_count!=gpu_index {
                queue.roundtrip(state)?;
                if Instant::now()>=deadline {
                    return Err("mixed retained SHM client missing GPU presentation or buffer release".into());
                }
                thread::sleep(Duration::from_millis(10));
            }
            println!("MELANIA_QEMU_MIXED_SHM_CLIENT_ACK={gpu_index}");
            println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED={gpu_index}");
            std::io::stdout().flush()?;
            buffer.destroy();
            pool.destroy();
            continue;
        }
        let mut image=allocator.create_buffer(
            gpu_w as u32,gpu_h as u32,frame_format,&[Modifier::Linear],
        )?;
        {
            let mut target=renderer.bind(&mut image)?;
            let mut frame=renderer.render(
                &mut target,(gpu_w,gpu_h).into(),Transform::Normal
            )?;
            let color=if multi_gpu {
                let [r,g,b]=melania_native::window_placement::retained_gpu_probe_rgb(u64::from(fixture_index))
                    .ok_or("missing retained GPU fixture color")?;
                Color32F::new(f32::from(r)/255.0,f32::from(g)/255.0,f32::from(b)/255.0,1.0)
            } else if gpu_index==1 {
                Color32F::new(0.33,0.18,0.73,1.0)
            } else {
                Color32F::new(0.12,0.64,0.27,1.0)
            };
            frame.clear(
                color,
                &[Rectangle::from_size((gpu_w,gpu_h).into())],
            )?;
            if gpu_index==1 {
                // Keep the original genuine premultiplied alpha patch and
                // top/bottom-origin control sample in the first GPU frame.
                frame.clear(
                    Color32F::new(0.165,0.09,0.365,0.5),
                    &[Rectangle::from_loc_and_size((20,20),(48,36))],
                )?;
            }
            if gpu_index==2 &&
                std::env::var("MELANIA_QEMU_CLIENT_DIRECT_ORIENTATION").as_deref()==Ok("YES_QEMU_VM") {
                // Prove the flipped opaque blit with an asymmetric GPU patch.
                frame.clear(Color32F::new(0.79,0.24,0.08,1.0),
                    &[Rectangle::from_loc_and_size((20,20),(48,36))])?;
            }
            // Wait for real GLES completion, not a fabricated client fence.
            frame.finish()?.wait()?;
        }
        let params=dmabuf.create_params(qh,());
        let mut plane_count=0usize;
        for ((fd,offset),stride) in image.handles().zip(image.offsets()).zip(image.strides()) {
            params.add(fd,plane_count as u32,offset,stride,
                       (modifier>>32) as u32,modifier as u32);
            plane_count+=1;
        }
        if plane_count!=1 {
            return Err("QEMU client GPU produced a non-packed DMA-BUF layout".into());
        }
        let imported=params.create_immed(
            gpu_w,gpu_h,frame_format as u32,
            zwp_linux_buffer_params_v1::Flags::empty(),qh,(),
        );
        let probe=if gpu_kms {
                if multi_gpu {
                    let slot=melania_native::window_placement::RETAINED_GPU_PROBE_SLOTS[fixture_index as usize];
                    if slot==1 {xdg_surface.clone()}
                    else {extra_surfaces[(slot-2) as usize].clone()}
                } else {xdg_surface.clone()}
            } else {compositor.create_surface(qh,())};
        if gpu_kms {
            // Each callback is tied to its own real wl_surface.commit,
            // never merely to successful import/zwp_linux_buffer creation.
            let _callback=probe.frame(qh,());
        }
        state.buffer_released=false;
        probe.attach(Some(&imported),0,0);
        probe.damage_buffer(0,0,gpu_w,gpu_h);
        // Deliberately withhold acquire even after the genuine GBM render.
        // A separate timeline per allocation proves actual release ownership.
        let sync=if let (Some(manager),Some(surface_sync))=(manager.as_ref(),surface_sync.as_ref()) {
            let acquire=KernelTimeline::create(&card)?;
            let release=KernelTimeline::create(&card)?;
            let acquire_fd=acquire.export_timeline()?;
            let release_fd=release.export_timeline()?;
            let acquire_obj=manager.import_timeline(acquire_fd.as_fd(),qh,());
            let release_obj=manager.import_timeline(release_fd.as_fd(),qh,());
            surface_sync.set_acquire_point(&acquire_obj,0,1);
            surface_sync.set_release_point(&release_obj,0,1);
            Some((acquire,release,acquire_obj,release_obj))
        } else {None};
        probe.commit();
        if let Some((acquire,release,_,_))=sync.as_ref() {
            let withheld=Instant::now()+Duration::from_millis(200);
            while Instant::now()<withheld {
                queue.roundtrip(state)?;
                if state.frame_done_count>=gpu_index || release.ready(1)? {
                    return Err("explicit commit presented/released before acquire".into());
                }
                thread::sleep(Duration::from_millis(10));
            }
            println!("MELANIA_QEMU_EXPLICIT_ACQUIRE_BLOCKED={gpu_index}");
            acquire.signal(1)?;
        }
        let deadline=Instant::now()+Duration::from_secs(10);
        while !state.buffer_released ||
              (gpu_kms && state.frame_done_count!=gpu_index) {
            queue.roundtrip(state)?;
            if let Some((_,release,_,_))=sync.as_ref() {
                // Only the kernel release point authorizes explicit reuse.
                state.buffer_released=release.ready(1)?;
            }
            if Instant::now()>=deadline {
                return Err("real client DMA-BUF missing verified GPU-to-KMS release or callback".into());
            }
        }
        if let Some((acquire,release,acquire_obj,release_obj))=sync {
            if !release.ready(1)? || state.frame_done_count!=gpu_index {
                return Err("explicit release missing verified callback".into());
            }
            println!("MELANIA_QEMU_EXPLICIT_RELEASE_VERIFIED={gpu_index}");
            acquire_obj.destroy();
            release_obj.destroy();
            queue.roundtrip(state)?;
            acquire.close()?;
            release.close()?;
        }
        if gpu_kms {
            if state.frame_done_count!=gpu_index {
                return Err("GPU DMA-BUF callback not paired with verified KMS ACK".into());
            }
            if gpu_index==1 {
                println!("MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME1_KMS_ACKED=true");
            } else if gpu_index==2 {
                println!("MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_FRAME2_KMS_ACKED=true");
                // Emitted only after the real wl_surface.frame callback
                // and wl_buffer.release paired with verified DRM ACK #2.
                println!("MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true");
            }
            if gpu_index==1 {
                println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=1");
            } else if gpu_index==2 {
                println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=2");
            } else {
                println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED={gpu_index}");
            }
        } else {
            if state.frame_done_count!=0 {
                return Err("client DMA-BUF received a fabricated KMS frame callback".into());
            }
            println!("MELANIA_QEMU_EXTERNAL_CLIENT_DMABUF_RELEASED_NO_KMS=true");
        }
        if persistent_gpu && gpu_index==25 {
            println!("MELANIA_QEMU_PERSISTENT_DIRECT_GPU_RESUMED=true");
        }
        std::io::stdout().flush()?;
        imported.destroy();
        if !gpu_kms {probe.destroy();}
        params.destroy();
        if gpu_index==1 &&
           std::env::var("MELANIA_QEMU_CLIENT_REJECT_Y_INVERT")
               .as_deref()==Ok("YES_QEMU_VM") {
            // Unlike create_immed(), params.create() reports rejection as a
            // genuine asynchronous Wayland 'failed' event (no client kill).
            // Send the actual rendered GBM allocation's FDs, not a mock.
            // No wl_surface.attach/commit/frame is permitted for this probe.
            let invalid=dmabuf.create_params(qh,());
            let mut planes=0usize;
            for ((fd,offset),stride) in
                image.handles().zip(image.offsets()).zip(image.strides()) {
                invalid.add(fd,planes as u32,offset,stride,
                            (modifier>>32) as u32,modifier as u32);
                planes+=1;
            }
            if planes!=1 {return Err("Y_INVERT GPU probe has no packed RGB plane".into());}
            state.invalid_invert_failed=false;
            state.invalid_invert_created=false;
            let old_callback_count=state.frame_done_count;
            invalid.create(W as i32,H as i32,format as u32,
                           zwp_linux_buffer_params_v1::Flags::YInvert);
            queue.roundtrip(state)?;
            if !state.invalid_invert_failed || state.invalid_invert_created {
                return Err("real Y_INVERT GBM DMA-BUF was not rejected by Wayland".into());
            }
            if state.frame_done_count!=old_callback_count {
                return Err("invalid Y_INVERT DMA-BUF triggered a fabricated KMS callback".into());
            }
            println!("MELANIA_QEMU_REAL_CLIENT_Y_INVERT_REJECTED=true");
            std::io::stdout().flush()?;
            invalid.destroy();
        }
        if gpu_index==1 &&
           std::env::var("MELANIA_QEMU_CLIENT_REJECT_SHORT_STRIDE")
               .as_deref()==Ok("YES_QEMU_VM") {
            // Independent *real* GPU allocation and Wayland protocol request:
            // the FD is valid but the client advertises a row pitch smaller
            // than its 360-pixel packed-RGB row. Smithay must not import it.
            // Use create(), not create_immed(), to observe actual failed.
            let invalid=dmabuf.create_params(qh,());
            let mut planes=0usize;
            for ((fd,offset),_stride) in
                image.handles().zip(image.offsets()).zip(image.strides()) {
                invalid.add(fd,planes as u32,offset,4,
                            (modifier>>32) as u32,modifier as u32);
                planes+=1;
            }
            if planes!=1 {return Err("short-stride GPU probe requires one RGB plane".into());}
            state.invalid_invert_failed=false;
            state.invalid_invert_created=false;
            let old_callback_count=state.frame_done_count;
            invalid.create(W as i32,H as i32,format as u32,
                           zwp_linux_buffer_params_v1::Flags::empty());
            queue.roundtrip(state)?;
            if !state.invalid_invert_failed || state.invalid_invert_created {
                return Err("real short-stride GBM DMA-BUF was not rejected by Wayland".into());
            }
            if state.frame_done_count!=old_callback_count {
                return Err("invalid short-stride DMA-BUF triggered a fabricated KMS callback".into());
            }
            println!("MELANIA_QEMU_REAL_CLIENT_SHORT_STRIDE_REJECTED=true");
            std::io::stdout().flush()?;
            invalid.destroy();
        }
        if gpu_index==1 &&
           std::env::var("MELANIA_QEMU_CLIENT_REJECT_OOB_OFFSET")
               .as_deref()==Ok("YES_QEMU_VM") {
            // Smithay validates a plane's offset against its real FD extent
            // at the protocol boundary, before DmabufHandler is invoked.
            // A protocol error DISCONNECTS this deliberately disposable
            // client; it cannot be followed by normal KMS frames on this
            // connection. The QEMU harness launches it separately.
            let invalid=dmabuf.create_params(qh,());
            let mut planes=0usize;
            for ((fd,_offset),stride) in
                image.handles().zip(image.offsets()).zip(image.strides()) {
                invalid.add(fd,planes as u32,1024*1024,stride,
                            (modifier>>32) as u32,modifier as u32);
                planes+=1;
            }
            if planes!=1 {return Err("out-of-bounds GPU probe requires one RGB plane".into());}
            let old_callback_count=state.frame_done_count;
            invalid.create(W as i32,H as i32,format as u32,
                           zwp_linux_buffer_params_v1::Flags::empty());
            let protocol_result=queue.roundtrip(state);
            let protocol_error=match protocol_result {
                Err(error)=>error.to_string(),
                Ok(_)=>return Err("invalid plane offset unexpectedly accepted by Smithay".into()),
            };
            if !protocol_error.contains("Invalid offset 1048576 for plane 0.") {
                return Err(format!("unexpected GPU protocol error: {protocol_error}").into());
            }
            if state.frame_done_count!=old_callback_count {
                return Err("invalid plane offset triggered a fabricated KMS callback".into());
            }
            println!("MELANIA_QEMU_REAL_CLIENT_OOB_OFFSET_PROTOCOL_REJECTED=true");
            std::io::stdout().flush()?;
            return Ok(());
        }
        // The BO and its associated import may only be reused/dropped
        // AFTER this exact client's KMS-verified wl_buffer.release.
    }
    if std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE") .as_deref().is_ok_and(|mode|matches!(mode,"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
        state.dmabuf=Some(dmabuf);
    } else {dmabuf.destroy();}
    if let Some(surface_sync)=surface_sync {surface_sync.destroy();}
    if let Some(manager)=manager {manager.destroy();}
    if explicit {queue.roundtrip(state)?;}
    Ok(())
}

fn submit_gpu_resize_buffer(state:&mut Client,queue:&mut wayland_client::EventQueue<Client>,
    qh:&QueueHandle<Client>,surface:&wl_surface::WlSurface,intermediate:bool)->Result<(),Box<dyn Error>> {
    let live=std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_RESIZE_QEMU_VM");
    let expected_buttons=if intermediate {7} else {8};
    let expected_callbacks=if live && !intermediate {14} else {13};
    let deadline=Instant::now()+Duration::from_secs(20);
    while !state.gpu_resize_configured || state.gpu_buttons.len()!=expected_buttons {
        queue.roundtrip(state)?;
        if Instant::now()>=deadline {return Err("GPU resize missing real configure/ACK or release".into());}
        thread::sleep(Duration::from_millis(10));
    }
    let (w,h)=state.gpu_resize_size.take().ok_or("missing GPU resize dimensions")?;
    state.gpu_resize_configured=false;
    let (expected_w,expected_h)=if intermediate {(446,268)} else {(466,280)};
    if (w-expected_w).abs()>3 || (h-expected_h).abs()>3 {return Err("unexpected GPU resize configure size".into());}
    let dmabuf=state.dmabuf.as_ref().cloned().ok_or("missing resize DMA-BUF global")?;
    let file=OpenOptions::new().read(true).write(true).open("/dev/dri/card0")?;
    let card=DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(file)));
    let gbm=GbmDevice::new(card)?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),GbmBufferFlags::RENDERING));
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let format=Fourcc::Argb8888;
    let modifier:u64=Modifier::Linear.into();
    let mut image=allocator.create_buffer(w as u32,h as u32,format,&[Modifier::Linear])?;
    {
        let mut target=renderer.bind(&mut image)?;
        let mut frame=renderer.render(&mut target,(w,h).into(),Transform::Normal)?;
        let color=if intermediate {Color32F::new(0.2,0.6,0.8,1.0)} else {Color32F::new(0.8,0.4,0.2,1.0)};
        frame.clear(color,&[Rectangle::from_size((w,h).into())])?;
        frame.finish()?.wait()?;
    }
    let params=dmabuf.create_params(qh,());
    let mut planes=0;
    for ((fd,offset),stride) in image.handles().zip(image.offsets()).zip(image.strides()) {
        params.add(fd,planes,offset,stride,(modifier>>32) as u32,modifier as u32);
        planes+=1;
    }
    if planes!=1 {return Err("unexpected GPU resize plane count".into());}
    let buffer=params.create_immed(w,h,format as u32,zwp_linux_buffer_params_v1::Flags::empty(),qh,());
    state.buffer_released=false;
    let _callback=surface.frame(qh,());
    surface.attach(Some(&buffer),0,0);
    surface.damage_buffer(0,0,w,h);
    surface.commit();
    let deadline=Instant::now()+Duration::from_secs(10);
    while !state.buffer_released || state.frame_done_count!=expected_callbacks {
        queue.roundtrip(state)?;
        if Instant::now()>=deadline {return Err("resize DMA-BUF missing verified callback/release".into());}
        thread::sleep(Duration::from_millis(10));
    }
    buffer.destroy();
    params.destroy();
    if intermediate {
        if state.gpu_buttons.len()!=7 {return Err("client received release before intermediate resize ACK".into());}
        println!("MELANIA_QEMU_GPU_XDG_LIVE_RESIZE_CLIENT_HELD_ACKED=true");
        std::io::stdout().flush()?;
    } else {
        state.dmabuf.take().ok_or("missing final resize global")?.destroy();
        println!("MELANIA_QEMU_GPU_XDG_RESIZE_CLIENT_ACKED=true");
    }
    Ok(())
}

/// Pin one real right-head output proxy and request a different actually
/// advertised raw mode through the same Settings IPC. A successful Keep
/// is not enough: require the actual committed wl_output batch and later
/// a fresh catalogue while retaining the same live app role.
fn installed_lock_keep_raw_before_sleep(state:&mut Client,queue:&mut wayland_client::EventQueue<Client>,
    surface:&wl_surface::WlSurface,path:&std::path::Path,index:u32,primary:bool)->Result<u64,Box<dyn Error>> {
    use melania_control::{display_catalog::{request as catalog,CatalogCommand,CatalogReply,DisplayChoice,Orientation},
        display_mode::{request,ModeCommand,ModeReply}};
    if index!=(if primary {4}else{3}) {return Err("unexpected kept raw fixture frame".into());}
    let original=if primary {(1280,800,74994)}else{(1024,768,74993)};
    let wanted=(800,600,60317);
    let original_proxy=state.raw_output_witnesses.iter()
        .filter(|(_,_,_,mode,_)|*mode==Some(original)).map(|(_,proxy,_,_,done)|(proxy.clone(),*done))
        .collect::<Vec<_>>();
    let [(proxy,old_done)]=original_proxy.as_slice() else{return Err("raw sleep lacks exact selected original wl_output".into());};
    if state.raw_output_invalid || state.raw_output_witnesses.len()!=2 {return Err("raw sleep original cohort is invalid".into());}
    let deadline=Instant::now()+Duration::from_secs(22);
    let revision=loop{
        match catalog(path,CatalogCommand::List)?{
            CatalogReply::Catalog{revision,heads:2}=>break revision,
            CatalogReply::Rejected if Instant::now()<deadline=>{},
            _=>return Err("raw sleep has no exact initial dual catalog".into()),
        }
        queue.roundtrip(state)?;
        thread::sleep(Duration::from_millis(40));
    };
    let mut selected=None;
    for index in 0..2 {
        let CatalogReply::Head{revision:r,connector,current,modes,orientations}
            =catalog(path,CatalogCommand::Head{revision,index})? else{return Err("raw sleep lost catalog head".into());};
        if r!=revision || current>=modes || orientations&Orientation::Normal.bit()==0{return Err("raw sleep invalid head row".into());}
        let mut current_raw=None;let mut target=None;
        for row in 0..modes {
            let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                =catalog(path,CatalogCommand::Mode{revision,connector,index:row})? else{return Err("raw sleep lost offered raw row".into());};
            if (r,id,index)!=(revision,connector,row){return Err("raw sleep foreign row".into());}
            let raw=(i32::try_from(width)?,i32::try_from(height)?,i32::try_from(refresh_millihz)?);
            if row==current{current_raw=Some(raw);}
            if raw==wanted {
                if target.replace(row).is_some(){return Err("raw sleep duplicate target".into());}
            }
        }
        if current_raw==Some(original) {
            let mode=target.ok_or("raw sleep target not advertised")?;
            if selected.replace(DisplayChoice{revision,connector,mode,orientation:Orientation::Normal}).is_some(){
                return Err("raw sleep ambiguous original connector".into());}
        }
    }
    let choice=selected.ok_or("raw sleep actual selected connector missing")?;
    if catalog(path,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
        catalog(path,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
        catalog(path,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
        return Err("raw sleep accepted stale or duplicate preview".into());
    }
    let generation=(1u64<<63)+if primary {4}else{2};
    loop {
        queue.roundtrip(state)?;
        if state.raw_output_invalid || state.raw_output_witnesses.len()!=2 ||
            state.frame_done_count!=index || !surface.is_alive(){return Err("raw sleep lost original app/output identity".into());}
        let actual=state.raw_output_witnesses.iter().find(|(_,p,_,_,_)|p==proxy)
            .ok_or("raw sleep lost selected original output")?;
        if actual.3==Some(wanted) && actual.4>*old_done &&
            matches!(request(path,ModeCommand::Status)?,ModeReply::Preview{generation:g,remaining_ms}
                if g==generation && (1..=50000).contains(&remaining_ms)) {
            break;
        }
        if Instant::now()>=deadline{return Err("raw sleep candidate did not publish actual geometry".into());}
        thread::sleep(Duration::from_millis(40));
    }
    if request(path,ModeCommand::Keep(generation))?!=ModeReply::Accepted{
        return Err("raw sleep actual Keep failed".into());}
    loop {
        queue.roundtrip(state)?;
        if state.raw_output_invalid || state.frame_done_count!=index || !surface.is_alive(){
            return Err("raw sleep Keep lost original app".into());}
        let status=request(path,ModeCommand::Status)?;
        if status==ModeReply::Idle {break;}
        if Instant::now()>=deadline{return Err("raw sleep Keep did not settle".into());}
        thread::sleep(Duration::from_millis(40));
    }
    if request(path,ModeCommand::Revert(generation))?!=ModeReply::Rejected{
        return Err("raw sleep accepted stale kept decision".into());}
    if primary {
        if state.raw_kept_proxy.as_ref()==Some(proxy) || state.raw_kept_connector==Some(choice.connector) ||
            state.raw_kept_primary_proxy.is_some() || state.raw_kept_primary_connector.is_some() {
            return Err("raw sleep primary selection is not independent of first kept monitor".into());
        }
        state.raw_kept_primary_proxy=Some(proxy.clone());state.raw_kept_primary_connector=Some(choice.connector);
    }else{
        state.raw_kept_proxy=Some(proxy.clone());state.raw_kept_connector=Some(choice.connector);
    }
    verify_installed_raw_kept_proxy(state)?;
    // The bridge deliberately invalidates its old ordinary frame boundary
    // after either Keep or Revert. A fresh catalogue is unavailable until
    // the *next* real app frame. Frame four proves the fresh catalogue.
    println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_DECISION_SETTLED frame={index} generation={generation}");
    std::io::stdout().flush()?;
    Ok(generation)
}

fn verify_installed_raw_kept_proxy(state:&Client)->Result<(),Box<dyn Error>> {
    let proxy=state.raw_kept_proxy.as_ref().ok_or("raw sleep lost initial kept output proxy")?;
    if state.raw_output_invalid || state.raw_output_witnesses.len()!=2 ||
        !state.raw_output_witnesses.iter().any(|(_,p,_,mode,_)|p==proxy && *mode==Some((800,600,60317))) ||
        !state.raw_output_witnesses.iter().any(|(_,p,_,mode,_)|p!=proxy &&
            if let Some(primary)=state.raw_kept_primary_proxy.as_ref() {
                p==primary && *mode==Some((800,600,60317))
            }else{*mode==Some((1280,800,74994))}) {
        return Err("raw sleep lost actual kept or original spectator wire mode".into());
    }
    Ok(())
}
fn verify_installed_raw_kept_wire(state:&Client,path:&std::path::Path)->Result<(),Box<dyn Error>> {
    use melania_control::display_catalog::{request,CatalogCommand,CatalogReply};
    verify_installed_raw_kept_proxy(state)?;
    let selected=state.raw_kept_connector.ok_or("raw sleep lost kept connector identity")?;
    if state.raw_kept_primary_connector==Some(selected) {return Err("raw sleep duplicate kept catalog identity".into());}
    let CatalogReply::Catalog{revision,heads:2}=request(path,CatalogCommand::List)? else{
        return Err("raw sleep lost fresh verified dual catalog".into());};
    let mut n=0;
    for index in 0..2 {
        let CatalogReply::Head{revision:r,connector,current,modes,..}
            =request(path,CatalogCommand::Head{revision,index})? else{return Err("raw sleep catalog head disappeared".into());};
        if r!=revision || current>=modes{return Err("raw sleep stale current catalog row".into());}
        if connector!=selected && state.raw_kept_primary_connector!=Some(connector){continue;}
        let CatalogReply::Mode{revision:r,connector:id,index:row,width,height,refresh_millihz}
            =request(path,CatalogCommand::Mode{revision,connector,index:current})? else{
            return Err("raw sleep lost fresh kept mode row".into());};
        if (r,id,row)!=(revision,connector,current) || (width,height,refresh_millihz)!=(800,600,60317) {
            return Err("raw sleep fresh catalogue raw timing differs from kept wire".into());
        }
        n+=1;
    }
    if n!=(if state.raw_kept_primary_connector.is_some(){2}else{1}){return Err("raw sleep fresh catalog lost exact selected connector set".into());}
    Ok(())
}

/// Exercise the actual same-session display IPC before and after the
/// independent physical-key/PAM lock witness; no compositor test callback.
fn installed_lock_display_roundtrip(state:&mut Client,queue:&mut wayland_client::EventQueue<Client>,
    surface:&wl_surface::WlSurface,path:&std::path::Path,index:u32,
    stale:Option<(melania_control::display_catalog::ScaleChoice,u64)>,
    leave_pending:bool,stale_confirmation:Option<u64>,kept_sleep:bool,
)->Result<u64,Box<dyn Error>> {
    use melania_control::display_catalog::{request_scale,scale_options,ScaleChoice,ScaleCommand,ScaleReply};
    use melania_control::display_mode::{request,ModeCommand,ModeReply};
    let (baseline,target)=if kept_sleep && index==9 {(150,180)}else{(120,150)};
    let deadline=Instant::now()+Duration::from_secs(12);
    let choice=loop {
        match request_scale(path,ScaleCommand::Options)? {
            ScaleReply::Options{revision,connector,current120,mask}
                if current120==baseline && scale_options(mask).any(|scale|scale==target)=>{
                break ScaleChoice{revision,connector,scale120:target};
            },
            ScaleReply::Rejected if Instant::now()<deadline=>{},
            _=>return Err("combined lock client did not receive the original live scale catalog".into()),
        }
        queue.roundtrip(state)?;
        thread::sleep(Duration::from_millis(40));
    };
    if let Some((old,_))=stale {
        if choice.connector!=old.connector || choice.revision<=old.revision ||
            request_scale(path,ScaleCommand::Try(old))?!=ScaleReply::Rejected {
            return Err("display wake accepted a stale pre-sleep catalog choice".into());
        }
        println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_WAKE_STALE_CATALOG_REJECTED old_revision={} new_revision={}",
            old.revision,choice.revision);
    }
    if request_scale(path,ScaleCommand::Try(choice))?!=ScaleReply::Queued {
        return Err("combined lock client could not request actual right-head preview".into());
    }
    let deadline=Instant::now()+Duration::from_secs(12);
    let generation=loop {
        match request(path,ModeCommand::Status)? {
            ModeReply::Preview{generation,remaining_ms} if (1..=50000).contains(&remaining_ms)=>break generation,
            ModeReply::Idle|ModeReply::Pending if Instant::now()<deadline=>{},
            _=>return Err("combined lock client did not observe actual preview".into()),
        }
        queue.roundtrip(state)?;
        thread::sleep(Duration::from_millis(40));
    };
    if let Some(old_generation)=stale.map(|(_,old)|old).or(stale_confirmation) {
        if generation<=old_generation ||
            request(path,ModeCommand::Keep(old_generation))?!=ModeReply::Rejected ||
            request(path,ModeCommand::Revert(old_generation))?!=ModeReply::Rejected {
            return Err("post-protection display admitted a stale confirmation".into());
        }
        if stale.is_some() {
            println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_WAKE_STALE_DECISION_REJECTED=true");
        } else {
            println!("MELANIA_QEMU_PACKAGED_APP_ACTIVE_LOCK_STALE_DECISION_REJECTED=true");
        }
    }
    if leave_pending {
        println!("MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ACTIVE_CANDIDATE frame={index} generation={generation} role={}",surface.id().protocol_id());
        std::io::stdout().flush()?;
        return Ok(generation);
    }
    let keeping=kept_sleep && index==3;
    let decision=if keeping {ModeCommand::Keep(generation)}else{ModeCommand::Revert(generation)};
    if request(path,decision)?!=ModeReply::Accepted {
        return Err("combined lock client could not decide actual preview".into());
    }
    let deadline=Instant::now()+Duration::from_secs(12);
    loop {
        queue.roundtrip(state)?;
        if state.frame_done_count!=index || !surface.is_alive() {
            return Err("display preview changed original lock client callback identity".into());
        }
        match request(path,ModeCommand::Status)? {
            ModeReply::Idle=>break,
            ModeReply::Preview{..}|ModeReply::Pending if Instant::now()<deadline=>{},
            _=>return Err("combined lock client did not observe verified revert".into()),
        }
        thread::sleep(Duration::from_millis(40));
    }
    if kept_sleep {
        let expected=if keeping {target}else{baseline};
        // The freshly settled actual geometry is valid, but the worker's
        // old frame cannot authorize a second catalogue request. Let the
        // original app provide its next normal frame; verify the exact
        // choice from that new acknowledged epoch at frame 4 or 10.
        if state.pending_kept_scale.replace((index,choice.connector,expected)).is_some(){
            return Err("overlapping kept-scale verification".into());
        }
    }
    println!("MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ROUNDTRIP frame={index} generation={generation} role={}",surface.id().protocol_id());
    std::io::stdout().flush()?;
    Ok(generation)
}

fn main()->Result<(),Box<dyn Error>> {
    if std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT").as_deref()!=Ok("YES_QEMU_VM") {
        return Err("QEMU continuous Wayland client opt-in required".into());
    }
    let connection=Connection::connect_to_env()?;
    let mut queue=connection.new_event_queue::<Client>();
    let qh=queue.handle();
    let _registry=connection.display().get_registry(&qh,());
    let mut state=Client::default();
    queue.roundtrip(&mut state)?;
    queue.roundtrip(&mut state)?;
    if !state.output_mode_received {
        return Err("continuous client did not see 1280x800 Wayland output".into());
    }
    // This fixture binds the actual seat, not an in-process focus observer.
    let _gpu_keyboard=state.gpu_seat.as_ref().map(|seat|seat.get_keyboard(&qh,()));
    let gpu_move_probe=matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),
        Ok("STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM"));
    let _gpu_pointer=if gpu_move_probe || std::env::var("MELANIA_QEMU_PACKAGED_APP_CONTINUITY")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        state.gpu_seat.as_ref().map(|seat|seat.get_pointer(&qh,()))
    } else {None};
    if matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),Ok("STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) &&
        (_gpu_keyboard.is_none() || _gpu_pointer.is_none()) {
        return Err("GPU focus probe missing real seat devices".into());
    }
    let compositor=state.compositor.take().ok_or("wl_compositor missing")?;
    let wm=state.wm.take().ok_or("xdg_wm_base missing")?;
    let shm=state.shm.take().ok_or("wl_shm missing")?;
    let surface=compositor.create_surface(&qh,());
    let xdg=wm.get_xdg_surface(&surface,&qh,());
    let toplevel=xdg.get_toplevel(&qh,());
    toplevel.set_title("Melania QEMU continuous real Wayland client".into());
    if gpu_move_probe {
        state.gpu_move_target=Some((surface.clone(),toplevel.clone()));
        state.gpu_resize_target=Some(xdg.clone());
    }
    surface.commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state)?;
        if state.xdg_acked {break;}
    }
    if !state.xdg_acked {return Err("continuous client xdg configure missing".into());}
    let multi_gpu=std::env::var("MELANIA_QEMU_DIRECT_GPU_MULTIWINDOW")
        .as_deref()==Ok("YES_QEMU_VM");
    let mut extra=Vec::new();
    if multi_gpu {
        if std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS")
            .as_deref()!=Ok("YES_QEMU_VM") {
            return Err("multiwindow GPU requires real KMS client mode".into());
        }
        for slot in 2..=4 {
            let s=compositor.create_surface(&qh,());
            let x=wm.get_xdg_surface(&s,&qh,());
            let t=x.get_toplevel(&qh,());
            t.set_title(format!("Melania retained GPU window {slot}"));
            state.xdg_acked=false;
            s.commit();
            for _ in 0..5 {
                queue.roundtrip(&mut state)?;
                if state.xdg_acked {break;}
            }
            if !state.xdg_acked {return Err("additional GPU toplevel configure missing".into());}
            extra.push((s,x,t));
        }
    }
    if std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF")
        .as_deref()==Ok("YES_QEMU_VM") {
        let extra_surfaces:Vec<_>=extra.iter().map(|(s,_,_)|s.clone()).collect();
        exercise_real_client_dmabuf(&mut state,&mut queue,&qh,&compositor,&surface,&extra_surfaces,&shm)?;
        if std::env::var("MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT").as_deref()==Ok("YES_QEMU_VM") {
            let recovery_shm=std::env::var("MELANIA_QEMU_SHM_RECOVERY_CLIENT").as_deref()==Ok("YES_QEMU_VM");
            let recovery_mixed=std::env::var("MELANIA_QEMU_MIXED_RECOVERY_CLIENT").as_deref()==Ok("YES_QEMU_VM");
            let expected=gpu_fixture_frame_count(true,recovery_shm,recovery_mixed,12);
            if state.frame_done_count!=expected {return Err("persistent GPU client did not complete expected real callbacks".into());}
            // Destroy four roles in one client flush. The compositor must
            // serialize four independent reserved GPU removal receipts.
            for (s,x,t) in extra {
                t.destroy(); x.destroy(); s.destroy();
            }
            toplevel.destroy(); xdg.destroy(); surface.destroy();
            wm.destroy();
            connection.flush()?;
            queue.roundtrip(&mut state)?;
            if state.frame_done_count!=expected {return Err("persistent GPU removal fabricated callbacks".into());}
            if recovery_shm {
                println!("MELANIA_QEMU_SHM_RECOVERY_CLIENT_12_ACKS=true");
            } else if recovery_mixed {
                println!("MELANIA_QEMU_MIXED_RECOVERY_CLIENT_12_ACKS=true");
            } else {
                println!("MELANIA_QEMU_PERSISTENT_DIRECT_GPU_CLIENT_48_ACKS=true");
            }
            return Ok(());
        }
        if multi_gpu {
            println!("MELANIA_QEMU_RETAINED_GPU_FOUR_WINDOW_CLIENT_12_ACKS=true");
            std::io::stdout().flush()?;
            // Destroy a real mapped XDG role, without attaching a replacement
            // buffer. Keep all other windows alive until the compositor's
            // post-KMS receipt for the GPU-only removal is visible.
            let (closed_s,closed_x,closed_t)=extra.remove(0);
            closed_t.destroy();
            closed_x.destroy();
            closed_s.destroy();
            connection.flush()?;
            let deadline=Instant::now()+Duration::from_secs(10);
            loop {
                queue.roundtrip(&mut state)?;
                if std::fs::read_to_string("/run/melania-native-qemu/retained-gpu-close-acked")
                    .is_ok_and(|receipt|receipt=="verified CRTC route and framebuffer ACK\n") {
                    break;
                }
                if Instant::now()>=deadline {return Err("closed GPU window missing real KMS receipt".into());}
                thread::sleep(Duration::from_millis(10));
            }
            if state.frame_done_count!=12 {return Err("GPU close fabricated a client frame callback".into());}
            println!("MELANIA_QEMU_RETAINED_GPU_REAL_XDG_CLOSE_ACKED=true");
            if matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),Ok("YES_QEMU_VM"|"LIVE_QEMU_VM"|"VISIBILITY_QEMU_VM"|"STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
                let deadline=Instant::now()+Duration::from_secs(20);
                loop {
                    queue.roundtrip(&mut state)?;
                    if std::fs::read_to_string("/run/melania-native-qemu/retained-gpu-move-acked")
                        .is_ok_and(|receipt|receipt=="verified CRTC route and framebuffer ACK\n") {break;}
                    if Instant::now()>=deadline {return Err("real GPU drag missing verified KMS receipt".into());}
                    thread::sleep(Duration::from_millis(10));
                }
                if state.frame_done_count!=12 {return Err("GPU drag fabricated callback".into());}
                println!("MELANIA_QEMU_RETAINED_GPU_REAL_DRAG_ACKED=true");
            }
            if matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),Ok("VISIBILITY_QEMU_VM"|"STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
                let deadline=Instant::now()+Duration::from_secs(20);
                loop {
                    queue.roundtrip(&mut state)?;
                    if std::fs::read_to_string("/run/melania-native-qemu/retained-gpu-visibility-acked")
                        .is_ok_and(|receipt|receipt=="verified CRTC route and framebuffer ACK\n") {break;}
                    if Instant::now()>=deadline {return Err("GPU visibility missing verified KMS receipt".into());}
                    thread::sleep(Duration::from_millis(10));
                }
                if state.frame_done_count!=12 {return Err("GPU visibility fabricated callback".into());}
                println!("MELANIA_QEMU_RETAINED_GPU_VISIBILITY_ACKED=true");
            }
            if matches!(std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref(),Ok("STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
                let deadline=Instant::now()+Duration::from_secs(20);
                loop {
                    queue.roundtrip(&mut state)?;
                    if std::fs::read_to_string("/run/melania-native-qemu/retained-gpu-raise-acked")
                        .is_ok_and(|receipt|receipt=="verified CRTC route and framebuffer ACK\n") &&
                        state.gpu_buttons.last()==Some(&(surface.clone(),false)) {break;}
                    if Instant::now()>=deadline {return Err("GPU raise missing verified KMS receipt or real button release".into());}
                    thread::sleep(Duration::from_millis(10));
                }
                if state.frame_done_count!=12 {return Err("GPU raise fabricated callback".into());}
                // The real USB clicks target D (already above A), then A.
                // Verify Wayland Enter events on both exact surface objects.
                // D is now extra[1] because B was destroyed earlier.
                let d=&extra.get(1).ok_or("GPU focus missing D")?.0;
                let keyboard_ok=state.gpu_keyboard_enters.windows(2)
                    .any(|w|&w[0]==d && w[1]==surface);
                let pointer_ok=state.gpu_pointer_enters.windows(2).any(|w|
                    &w[0].0==d && w[1].0==surface &&
                    (w[0].1-150.0).abs()<12.0 && (w[0].2-150.0).abs()<12.0 &&
                    (w[1].1-50.0).abs()<12.0 && (w[1].2-50.0).abs()<12.0);
                if !keyboard_ok || !pointer_ok {
                    return Err(format!("GPU focus missing real D to A seat enters; keyboard={keyboard_ok} pointer={pointer_ok}").into());
                }
                let buttons_ok=state.gpu_buttons==vec![(surface.clone(),true),(surface.clone(),false),
                    (d.clone(),true),(d.clone(),false),(surface.clone(),true),(surface.clone(),false)];
                // F8 (evdev 66) is sent to D before the final A raise.
                let keys_ok=state.gpu_keys==vec![(d.clone(),66,true),(d.clone(),66,false)];
                if !state.gpu_move_requested || !buttons_ok || !keys_ok {
                    return Err(format!("GPU input missing real client move/button/key pairs: move={} buttons={buttons_ok} keys={keys_ok}",state.gpu_move_requested).into());
                }
                println!("MELANIA_QEMU_RETAINED_GPU_CLIENT_INPUT_VERIFIED=true");
                println!("MELANIA_QEMU_RETAINED_GPU_WAYLAND_FOCUS_VERIFIED=true");
                println!("MELANIA_QEMU_RETAINED_GPU_RAISE_ACKED=true");
                if std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE") .as_deref().is_ok_and(|mode|matches!(mode,"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) {
                    std::io::stdout().flush()?;
                    if std::env::var("MELANIA_QEMU_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_RESIZE_QEMU_VM") {
                        submit_gpu_resize_buffer(&mut state,&mut queue,&qh,&surface,true)?;
                    }
                    submit_gpu_resize_buffer(&mut state,&mut queue,&qh,&surface,false)?;
                }
            }
            for (s,x,t) in extra {
                t.destroy();
                x.destroy();
                s.destroy();
            }
            toplevel.destroy();
            xdg.destroy();
            surface.destroy();
            wm.destroy();
            connection.flush()?;
            return Ok(());
        }
        if std::env::var("MELANIA_QEMU_CLIENT_REJECT_OOB_OFFSET")
            .as_deref()==Ok("YES_QEMU_VM") {
            // This isolated negative client has already received the genuine
            // Smithay protocol disconnect. Never submit normal frames here.
            return Ok(());
        }
    }
    let total=frame_budget(
        std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES").ok().as_deref(),12
    )? as u32;
    let vt_pause_after=match std::env::var("MELANIA_QEMU_PREPARED_VT_CLIENT").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok(mode @ ("YES_DISPOSABLE_QEMU"|"PENDING_LOSS_DISPOSABLE_QEMU")) if total==12 &&
            std::env::var_os("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF").is_none()=>
            Some(if mode=="PENDING_LOSS_DISPOSABLE_QEMU" {2} else {1}),
        _=>return Err("VT client proof requires bounded twelve-frame SHM mode".into()),
    };
    // Only the Stage110 disposable-QEMU proof deliberately suspends client
    // commits and resumes afterwards. No callback may be synthesized in the
    // idle interval, and all resumed commits still require a real KMS ACK.
    let pause_after=std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_IDLE_AFTER").ok();
    let pause_for_gpu=match pause_after.as_deref() {
        None=>false,
        Some("24") if total==48 &&
            std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT").as_deref()==Ok("YES_QEMU_VM")=>
            true,
        Some(_)=>return Err("GPU Wayland idle-resume proof requires exactly 48 QEMU client frames".into()),
    };
    // A real desktop must survive a second wl_surface.commit with pixels
    // equal to the preceding already-presented frame. This opt-in is valid
    // only in the persistent 48-frame GPU experiment with its 15s idle gap.
    let replay_same=match std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_IDENTICAL_AFTER").ok().as_deref() {
        None=>false,
        Some("24") if pause_for_gpu=>true,
        Some(_)=>return Err("identical Wayland replay requires persistent QEMU GPU idle proof".into()),
    };
    let gpu_first=std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    if gpu_first && (
        std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF")
            .as_deref()!=Ok("YES_QEMU_VM") || total!=12
    ) {
        return Err("GPU client scanout proof requires exact 12-frame QEMU DMA-BUF mode".into());
    }
    let gpu_second=std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU")
        .as_deref()==Ok("YES_QEMU_VM");
    let installed_continuity=match std::env::var("MELANIA_QEMU_PACKAGED_APP_CONTINUITY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if total==12 && _gpu_keyboard.is_some() && !gpu_move_probe && !gpu_first &&
            !gpu_second && !pause_for_gpu && vt_pause_after.is_none() &&
            std::env::var_os("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF").is_none()=>true,
        _=>return Err("installed continuity requires the bounded twelve-frame keyboard and SHM witness".into()),
    };
    let installed_lock_display=match std::env::var_os("MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_SOCKET") {
        None=>None,
        Some(path) if installed_continuity
            && ["sys_vendor","product_name"].iter().any(|field|
                std::fs::read_to_string(format!("/sys/class/dmi/id/{field}")).is_ok_and(|value|
                    ["QEMU","Bochs","KVM"].iter().any(|name|value.contains(name))))=>Some(std::path::PathBuf::from(path)),
        _=>return Err("combined display and lock requires the isolated original SHM continuity fixture".into()),
    };
    let installed_lock_active=match std::env::var("MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ACTIVE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_lock_display.is_some() &&
            std::env::var_os("MELANIA_QEMU_PACKAGED_APP_WAKE_POINTER").is_none()=>true,
        _=>return Err("active preview lock requires isolated non-sleep display continuity".into()),
    };
    let installed_wake_pointer=match std::env::var("MELANIA_QEMU_PACKAGED_APP_WAKE_POINTER").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_continuity && _gpu_pointer.is_some()=>true,
        _=>return Err("wake pointer requires the original installed Wayland continuity client".into()),
    };
    let installed_kept_sleep=match std::env::var("MELANIA_QEMU_PACKAGED_APP_KEPT_SLEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_wake_pointer && installed_lock_display.is_some() && !installed_lock_active &&
            std::fs::read_to_string("/mnt/melania-native-package/packaged-preview-mixed-scale").ok().as_deref()==Some("mixed-scale-generic-display-kept-lock-s3-revert\n")=>true,
        _=>return Err("kept software wake requires the isolated S3 profile".into()),
    };
    let installed_kept_raw_sleep=match std::env::var("MELANIA_QEMU_PACKAGED_APP_KEPT_RAW_SLEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_wake_pointer && installed_lock_display.is_some() && !installed_lock_active && !installed_kept_sleep &&
            matches!(std::fs::read_to_string("/mnt/melania-native-package/packaged-preview-mixed-scale").ok().as_deref(),
                Some("mixed-scale-generic-display-kept-raw-lock-s3-revert\n"|"mixed-scale-generic-display-kept-raw-both-lock-s3-revert\n"))=>true,
        _=>return Err("kept raw wake requires explicit single raw protected S3 profile".into()),
    };
    let installed_kept_raw_both_sleep=installed_kept_raw_sleep &&
        std::fs::read_to_string("/mnt/melania-native-package/packaged-preview-mixed-scale").ok().as_deref()==
            Some("mixed-scale-generic-display-kept-raw-both-lock-s3-revert\n");
    let installed_integer_scale=match std::env::var("MELANIA_QEMU_PACKAGED_APP_INTEGER_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>1usize,
        Ok("2") if total==12 && !installed_continuity && !gpu_first && !gpu_second &&
            !pause_for_gpu && !gpu_move_probe && vt_pause_after.is_none() &&
            std::env::var("MELANIA_QEMU_CONTINUOUS_CLIENT").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var_os("MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF").is_none()=>2,
        _=>return Err("integer scale proof requires ordinary disposable packaged SHM client".into()),
    };
    let (raster_w,raster_h)=(W*installed_integer_scale,H*installed_integer_scale);
    if installed_integer_scale==2 {
        surface.set_buffer_scale(2);
        println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_SCALE=2");
    }
    let installed_x11_sleep=match std::env::var("MELANIA_QEMU_PACKAGED_APP_X11_SLEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if installed_continuity && installed_lock_display.is_some() && installed_wake_pointer=>true,
        _=>return Err("X11 protected wake witness requires the exact display sleep client".into()),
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
    let mut display_first_generation=None;
    let mut display_sleep_choice=None;
    for index in 1..=total {
        // Preserve 1..=total for normal sessions. The two-buffer QEMU
        // probe presents GPU frames 1 and 2 with independent actual KMS
        // ACKs, then falls back to ten genuine wl_shm client updates.
        if gpu_first && index==1 {continue;}
        if gpu_second && index==2 {continue;}
        // Only the opt-in frame 25 repeats frame 24 exactly; all other
        // frames change the client's *real* owned wl_shm buffer.
        let color_index=if replay_same && index==25 {24} else {index};
        let mut pixels=vec![0u8;raster_w*raster_h*4];
        let red=(30+(color_index*17)%200) as u8;
        let green=(40+(color_index*31)%190) as u8;
        let blue=(25+(color_index*43)%210) as u8;
        for pixel in pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&[blue,green,red,0]);
        }
        // Each Wayland client invocation must use its own wl_shm backing file.
        // The guest runs sequential legacy and in-process KMS clients in the
        // same /run directory; create_new with a fixed name fails on the
        // second run even if the previous compositor exited cleanly.
        let path=format!("/run/melania-native-qemu/continuous-client-{}-{index}.bgra",
                         std::process::id());
        let mut file=OpenOptions::new().create_new(true).read(true).write(true)
            .open(&path)?;
        file.write_all(&pixels)?;
        file.sync_all()?;
        let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&qh,());
        // The wl_shm pool retains the FD; the pathname is not needed by
        // either process. Unlink immediately to avoid stale files between
        // consecutive QEMU scenarios and on client disconnect.
        std::fs::remove_file(&path)?;
        let buffer=pool.create_buffer(
            0,raster_w as i32,raster_h as i32,(raster_w*4) as i32,wl_shm::Format::Xrgb8888,&qh,()
        );
        state.buffer_released=false;
        let _callback=surface.frame(&qh,());
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,raster_w as i32,raster_h as i32);
        let frame_start=Instant::now();
        surface.commit();
        if installed_integer_scale==2 {
            println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_COMMITTED={index}");
            std::io::stdout().flush()?;
        }
        let deadline=frame_start+Duration::from_secs(if vt_pause_after==Some(2) && index==2 {45} else {10});
        let mut read_backpressure=0u32;
        let mut write_backpressure=0u32;
        while !state.buffer_released || state.frame_done_count<index {
            if installed_integer_scale==2 {
                // A synchronous roundtrip can block behind a GPU fence
                // and never return to check the individual frame deadline.
                // Drive this disposable proof from actual Wayland events.
                use rustix::event::{poll,PollFd,PollFlags};
                let step=(||->Result<(),Box<dyn Error>>{
                    let write_pending=match queue.flush() {
                        Ok(())=>false,
                        Err(err) if scaled_wayland_would_block(&err)=>{
                            write_backpressure=write_backpressure.saturating_add(1);true
                        },
                        Err(err)=>return Err(err.into()),
                    };
                    queue.dispatch_pending(&mut state)?;
                    if state.buffer_released && state.frame_done_count>=index {return Ok(());}
                    if let Some(guard)=queue.prepare_read() {
                        let socket=guard.connection_fd();
                        let interests=if write_pending {PollFlags::IN|PollFlags::OUT} else {PollFlags::IN};
                        let mut fds=[PollFd::new(&socket,interests)];
                        let remaining=deadline.saturating_duration_since(Instant::now()).as_millis().min(50);
                        match poll(&mut fds,i32::try_from(remaining)?) {
                            Ok(_)=>{},
                            Err(rustix::io::Errno::INTR)=>return Ok(()),
                            Err(err)=>return Err(err.into()),
                        }
                        let flags=fds[0].revents();
                        if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                            return Err("scaled Wayland event source lost".into());
                        }
                        if flags.contains(PollFlags::IN) {
                            match guard.read() {
                                Ok(_)=>{},
                                Err(err) if scaled_wayland_would_block(&err)=>{
                                    read_backpressure=read_backpressure.saturating_add(1);
                                },
                                Err(err)=>return Err(err.into()),
                            }
                        }
                        // A writable event causes the next loop to flush
                        // again. The original monotonic deadline never resets.
                    }
                    queue.dispatch_pending(&mut state)?;
                    Ok(())
                })();
                if let Err(error)=step {
                    println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_ROUNDTRIP_FAILED={index} callbacks={} released={}",state.frame_done_count,state.buffer_released);
                    std::io::stdout().flush()?;
                    return Err(error);
                }
            } else {
                queue.roundtrip(&mut state)?;
            }
            if Instant::now()>=deadline {
                if installed_integer_scale==2 {
                    println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_DEADLINE={index} callbacks={} released={}",state.frame_done_count,state.buffer_released);
                    std::io::stdout().flush()?;
                }
                return Err(format!("continuous client frame {index} missing KMS callback").into());
            }
            if installed_integer_scale!=2 {thread::sleep(Duration::from_millis(12));}
        }
        if installed_integer_scale==2 {
            println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_WALL_MS={index} elapsed_ms={}",frame_start.elapsed().as_millis());
            println!("MELANIA_QEMU_PACKAGED_APP_INTEGER_BACKPRESSURE={index} read={read_backpressure} write={write_backpressure}");
        }
        if state.frame_done_count!=index {
            return Err("continuous client received duplicate frame callback".into());
        }
        println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED={index}");
        if replay_same && index==25 {
            println!("MELANIA_NATIVE_GPU_WAYLAND_IDENTICAL_CLIENT_FRAME25_ACKED=true");
        }
        std::io::stdout().flush()?;
        buffer.destroy();
        pool.destroy();
        if installed_x11_sleep && index==2 {
            println!("MELANIA_QEMU_PACKAGED_GENERIC_X11_WAITING=true");
            std::io::stdout().flush()?;
            wait_x11_stage("ready\n")?;
        }
        if let Some((origin,connector,expected))=state.pending_kept_scale.take() {
            use melania_control::display_catalog::{request_scale,ScaleCommand,ScaleReply};
            let path=installed_lock_display.as_ref().ok_or("kept sleep lost actual display endpoint")?;
            if !installed_kept_sleep || index!=origin+1 || !matches!(origin,3|9){
                return Err("kept sleep lacked the exact next fresh ordinary frame".into());
            }
            let deadline=Instant::now()+Duration::from_secs(10);
            loop {
                match request_scale(path,ScaleCommand::Options)? {
                    ScaleReply::Options{connector:seen,current120,..} if seen==connector && current120==expected=>break,
                    ScaleReply::Rejected if Instant::now()<deadline=>{},
                    other=>return Err(format!("fresh kept-scale catalogue did not preserve chosen connector/scale: {other:?}").into()),
                }
                queue.roundtrip(&mut state)?;
                if state.frame_done_count!=index || !surface.is_alive(){return Err("kept sleep lost original app".into());}
                thread::sleep(Duration::from_millis(40));
            }
            println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_SCALE frame={origin} scale120={expected} role={}",surface.id().protocol_id());
            std::io::stdout().flush()?;
        }
        if installed_kept_raw_sleep && (matches!(index,4|10) || installed_kept_raw_both_sleep && index==5) {
            use melania_control::display_catalog::{request,CatalogCommand,CatalogReply};
            let path=installed_lock_display.as_ref().ok_or("raw sleep lost actual display endpoint")?;
            let deadline=Instant::now()+Duration::from_secs(10);
            loop {
                match request(path,CatalogCommand::List)? {
                    CatalogReply::Catalog{heads:2,..}=>break,
                    CatalogReply::Rejected if Instant::now()<deadline=>{},
                    other=>return Err(format!("fresh kept raw catalog unavailable after original ordinary frame: {other:?}").into()),
                }
                queue.roundtrip(&mut state)?;
                if state.frame_done_count!=index || !surface.is_alive(){return Err("kept raw sleep lost original role".into());}
                thread::sleep(Duration::from_millis(40));
            }
            verify_installed_raw_kept_wire(&state,path)?;
            if index==4 {
                println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW frame=3 connector={} raw=800x600@60317 role={}",
                    state.raw_kept_connector.ok_or("missing original kept connector")?,surface.id().protocol_id());
                std::io::stdout().flush()?;
                if installed_kept_raw_both_sleep {
                    // Frame four established a fresh catalogue after the
                    // first Keep; change the *other* exact original proxy.
                    display_first_generation=Some(installed_lock_keep_raw_before_sleep(&mut state,&mut queue,&surface,path,index,true)?);
                }
            }else if index==5 && installed_kept_raw_both_sleep {
                println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_PRIMARY frame=4 connector={} raw=800x600@60317 role={}",
                    state.raw_kept_primary_connector.ok_or("missing original primary kept connector")?,surface.id().protocol_id());
                std::io::stdout().flush()?;
            }
        }
        if let Some(path)=installed_lock_display.as_ref().filter(|_|matches!(index,3|9)) {
            let stale=if index==9 && installed_wake_pointer {
                Some((display_sleep_choice.take().ok_or("missing actual pre-sleep catalog")?,
                    display_first_generation.ok_or("missing actual pre-sleep confirmation generation")?))
            } else {None};
            let prior_confirmation=if index==9 && installed_lock_active {display_first_generation}else{None};
            if installed_kept_raw_sleep && index==9 {
                verify_installed_raw_kept_wire(&state,path)?;
                println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_AFTER_WAKE=true");
                if installed_kept_raw_both_sleep {println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_BOTH_AFTER_WAKE=true");}
            }
            let generation=if installed_kept_raw_sleep && index==3 {
                installed_lock_keep_raw_before_sleep(&mut state,&mut queue,&surface,path,index,false)?
            } else {
                installed_lock_display_roundtrip(&mut state,&mut queue,&surface,path,index,stale,
                    installed_lock_active && index==3,prior_confirmation,installed_kept_sleep)?
            };
            if installed_kept_raw_sleep && index==9 {verify_installed_raw_kept_proxy(&state)?;}
            if index==3 {display_first_generation=Some(generation);}
            if installed_x11_sleep {
                println!("MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_DISPLAY_SETTLED frame={index}");
                std::io::stdout().flush()?;
                wait_x11_stage(if index==3 {"presleep-painted\n"} else {"postdisplay-painted\n"})?;
            }
        }
        if installed_continuity && index==6 {
            if let Some(path)=installed_lock_display.as_ref().filter(|_|installed_lock_active) {
                use melania_control::display_mode::{request,ModeCommand,ModeReply};
                match request(path,ModeCommand::Status)? {
                    ModeReply::Preview{generation,remaining_ms}
                        if Some(generation)==display_first_generation && (15000..=50000).contains(&remaining_ms)=>{
                        println!("MELANIA_QEMU_PACKAGED_APP_ACTIVE_LOCK_READY generation={generation} remaining_ms={remaining_ms}");
                    },
                    _=>return Err("lock fixture did not hold an actual still-confirmable display preview".into()),
                }
            }
            if let Some(path)=installed_lock_display.as_ref().filter(|_|installed_wake_pointer) {
                use melania_control::display_catalog::{request_scale,scale_options,ScaleChoice,ScaleCommand,ScaleReply};
                let deadline=Instant::now()+Duration::from_secs(8);
                display_sleep_choice=Some(loop {
                    match request_scale(path,ScaleCommand::Options)? {
                        ScaleReply::Options{revision,connector,current120,mask}
                            if current120==(if installed_kept_sleep{150}else{120}) &&
                                scale_options(mask).any(|scale|scale==(if installed_kept_sleep{180}else{150}))=>{
                            println!("MELANIA_QEMU_PACKAGED_APP_DISPLAY_SLEEP_CATALOG revision={revision} connector={connector}");
                            break ScaleChoice{revision,connector,scale120:if installed_kept_sleep{180}else{150}};
                        },
                        ScaleReply::Rejected if Instant::now()<deadline=>{},
                        _=>return Err("display sleep did not pin the original live catalog".into()),
                    }
                    queue.roundtrip(&mut state)?;
                    if state.frame_done_count!=6 || !surface.is_alive() {return Err("display sleep lost original callback or role".into());}
                    thread::sleep(Duration::from_millis(40));
                });
            }
            // The driver must exercise lock or suspend and validate its
            // protected frames before it injects a real F9 press/release.
            // Neither this marker nor the keystroke authorizes resume.
            // Keep the original process, connection, surface and XDG role.
            state.gpu_keys.clear();
            println!("MELANIA_QEMU_PACKAGED_APP_HELD_AFTER_6=true");
            std::io::stdout().flush()?;
            // The external runner sends F8 only while protected, and must
            // independently verify both the protected and restored scanouts.
            // A delivered F8 fails this witness even if F9 later succeeds.
            const F8_EVDEV_KEY:u32=66;
            const F9_EVDEV_KEY:u32=67;
            let deadline=Instant::now()+Duration::from_secs(90);
            let mut pressed=false;
            let mut baseline_down=false;
            let mut baseline_seen=false;
            let mut pointer_enter_seen=false;
            let mut keyboard_enter_seen=false;
            let mut click_seen=false;
            let mut continuation_key_seen=false;
            'input: loop {
                queue.roundtrip(&mut state)?;
                if !pointer_enter_seen && state.gpu_pointer_focus.as_ref()==Some(&surface) {
                    pointer_enter_seen=true;
                    println!("MELANIA_QEMU_PACKAGED_APP_POINTER_ENTER=true");
                }
                if !keyboard_enter_seen && state.gpu_keyboard_focus.as_ref()==Some(&surface) {
                    keyboard_enter_seen=true;
                    println!("MELANIA_QEMU_PACKAGED_APP_KEYBOARD_ENTER=true");
                }
                if !click_seen && state.gpu_buttons.iter().any(|(target,down)|target==&surface && *down) {
                    click_seen=true;
                    println!("MELANIA_QEMU_PACKAGED_APP_LEFT_PRESS=true");
                }
                if Instant::now()>=deadline {
                    return Err("original packaged app never received the expected continuation input".into());
                }
                for (target,key,down) in state.gpu_keys.drain(..) {
                    if key==F8_EVDEV_KEY {
                        return Err("original packaged app received input while protected".into());
                    }
                    if key==65 {
                        if target!=surface || baseline_seen || down==baseline_down {
                            return Err("unexpected baseline key or Wayland role".into());
                        }
                        baseline_down=down;
                        if !down {
                            baseline_seen=true;
                            println!("MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F7=true");
                            std::io::stdout().flush()?;
                        }
                    }
                    if key==F9_EVDEV_KEY {
                        if !baseline_seen {return Err("missing original focus before lock".into());}
                        if target!=surface || down==pressed {
                            return Err("unexpected continuation key or Wayland role".into());
                        }
                        if continuation_key_seen {
                            return Err("duplicate continuation key after wake".into());
                        }
                        if !down {
                            continuation_key_seen=true;
                            state.gpu_pointer_enters.clear();
                            state.gpu_buttons.clear();
                            println!("MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true");
                            std::io::stdout().flush()?;
                            if !installed_wake_pointer {break 'input;}
                        }
                        pressed=down;
                    }
                }
                if continuation_key_seen && installed_wake_pointer &&
                    state.gpu_pointer_enters.iter().any(|(target,_,_)|target==&surface) &&
                    state.gpu_buttons.as_slice()==[(surface.clone(),true),(surface.clone(),false)]
                {
                    println!("MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_WAKE_POINTER=true");
                    std::io::stdout().flush()?;
                    break 'input;
                }
                thread::sleep(Duration::from_millis(12));
            }
            if installed_x11_sleep {
                println!("MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_WAKE_READY=true");
                std::io::stdout().flush()?;
                wait_x11_stage("wake-painted\n")?;
            }
        }
        if vt_pause_after==Some(index) {
            // Keep the SAME connection, wl_surface and xdg role across the
            // complete real kernel VT trip. Do not send a new client commit
            // until the retained first frame has been scanned out again.
            let gate=std::path::Path::new("/run/melania-native-qemu/prepared-vt-continue");
            let deadline=Instant::now()+Duration::from_secs(40);
            while !gate.is_file() {
                if Instant::now()>=deadline {
                    return Err("prepared VT retained scanout receipt never arrived".into());
                }
                thread::sleep(Duration::from_millis(25));
            }
        }
        if pause_for_gpu && index==24 {
            println!("MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true");
            std::io::stdout().flush()?;
            // 15s exceeds the historical 12s DRM socket deadline. The
            // compositor MUST remain healthy and accept frame 25 afterward.
            thread::sleep(Duration::from_secs(15));
            println!("MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true");
            std::io::stdout().flush()?;
        }
    }
    if total==12 {
        println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_12_FRAMES_PASS=true");
    } else {
        println!("MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS={total}");
    }
    std::io::stdout().flush()?;
    toplevel.destroy();
    xdg.destroy();
    surface.destroy();
    wm.destroy();
    connection.flush()?;
    Ok(())
}
