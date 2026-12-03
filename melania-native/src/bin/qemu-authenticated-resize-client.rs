//! Disposable QEMU-only client: libinput press -> xdg_toplevel.resize ->
//! client-owned wl_shm or optional GBM DMA-BUF -> Wayland callback after KMS.
use std::{error::Error,fs::OpenOptions,io::Write,os::fd::{AsFd,OwnedFd},time::{Duration,Instant}};
use wayland_client::{
    Connection,Dispatch,QueueHandle,WEnum,
    protocol::{wl_registry,wl_compositor,wl_surface,wl_shm,wl_shm_pool,
              wl_buffer,wl_callback,wl_seat,wl_pointer},
};
use wayland_protocols::xdg::shell::client::{xdg_wm_base,xdg_surface,xdg_toplevel};

use wayland_protocols::wp::linux_dmabuf::zv1::client::{
    zwp_linux_dmabuf_v1,zwp_linux_buffer_params_v1,
};
use smithay::{
    backend::{
        allocator::{gbm::{GbmDevice,GbmAllocator,GbmBufferFlags},
            dmabuf::DmabufAllocator,Allocator,Fourcc,Modifier},
        drm::DrmDeviceFd,
        egl::{EGLContext,EGLDisplay},
        renderer::{gles::GlesRenderer,Bind,Color32F,Frame,Renderer},
    },
    utils::{DeviceFd,Rectangle,Transform},
};

const W:usize=360;
const H:usize=224;
type Result<T> = std::result::Result<T,Box<dyn Error>>;

#[derive(Default)]
struct State {
    compositor:Option<wl_compositor::WlCompositor>,
    shm:Option<wl_shm::WlShm>,
    wm:Option<xdg_wm_base::XdgWmBase>,
    seat:Option<wl_seat::WlSeat>,
    toplevel:Option<xdg_toplevel::XdgToplevel>,
    surface:Option<wl_surface::WlSurface>,
    initial_configure:bool,
    entered:bool,
    requested:bool,
    resized_size:Option<(usize,usize)>,
    resized_acked:bool,
    released:bool,
    final_configure_without_resizing:bool,
    final_acked:bool,
    buffer_released:bool,
    callbacks:u32,
    persistent:bool,
    dmabuf:Option<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1>,
    dmabuf_argb_linear:bool,
}
impl Dispatch<wl_registry::WlRegistry,()> for State {
    fn event(s:&mut Self,r:&wl_registry::WlRegistry,event:wl_registry::Event,
             _:&(),_:&Connection,q:&QueueHandle<Self>) {
        if let wl_registry::Event::Global{name,interface,version}=event {
            match interface.as_str() {
                "wl_compositor"=>s.compositor=Some(r.bind(name,version.min(4),q,())),
                "wl_shm"=>s.shm=Some(r.bind(name,version.min(1),q,())),
                "wl_seat"=>s.seat=Some(r.bind(name,version.min(7),q,())),
                "xdg_wm_base"=>s.wm=Some(r.bind(name,version.min(3),q,())),
                "zwp_linux_dmabuf_v1" if version>=3 &&
                    std::env::var_os("MELANIA_QEMU_PERSISTENT_DMA_RESIZE_TARGET").is_some() =>
                    s.dmabuf=Some(r.bind(name,3,q,())),
                _=>{}
            }
        }
    }
}
impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,()> for State {
    fn event(s:&mut Self,_:&zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
             event:zwp_linux_dmabuf_v1::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let zwp_linux_dmabuf_v1::Event::Modifier{format,modifier_hi,modifier_lo}=event {
            let modifier=(u64::from(modifier_hi)<<32)|u64::from(modifier_lo);
            if format==Fourcc::Argb8888 as u32 && modifier==u64::from(Modifier::Linear) {
                s.dmabuf_argb_linear=true;
            }
        }
    }
}
wayland_client::delegate_noop!(State: ignore zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1);
impl Dispatch<wl_seat::WlSeat,()> for State {
    fn event(_: &mut Self,_:&wl_seat::WlSeat,_:wl_seat::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_pointer::WlPointer,()> for State {
    fn event(s:&mut Self,_:&wl_pointer::WlPointer,event:wl_pointer::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        match event {
            wl_pointer::Event::Enter{surface,..}=>{
                s.entered=s.surface.as_ref()==Some(&surface);
            }
            wl_pointer::Event::Leave{..}=>s.entered=false,
            wl_pointer::Event::Button{serial,button,state,..} if button==0x110=>{
                if state==WEnum::Value(wl_pointer::ButtonState::Pressed) &&
                   s.entered && !s.requested && s.callbacks==1 {
                    if let (Some(top),Some(seat))=(&s.toplevel,&s.seat) {
                        top.resize(seat,serial,xdg_toplevel::ResizeEdge::TopLeft);
                        s.requested=true;
                        println!("MELANIA_NATIVE_AUTH_RESIZE_REQUEST_SENT=true");
                        let _=std::io::stdout().flush();
                    }
                }
                if state==WEnum::Value(wl_pointer::ButtonState::Released) && s.requested {
                    s.released=true;
                    println!("MELANIA_NATIVE_AUTH_RESIZE_REAL_RELEASE=true");
                    let _=std::io::stdout().flush();
                }
            }
            _=>{}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase,()> for State {
    fn event(_: &mut Self,wm:&xdg_wm_base::XdgWmBase,event:xdg_wm_base::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_wm_base::Event::Ping{serial}=event {wm.pong(serial);}
    }
}
impl Dispatch<xdg_surface::XdgSurface,()> for State {
    fn event(s:&mut Self,role:&xdg_surface::XdgSurface,event:xdg_surface::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_surface::Event::Configure{serial}=event {
            role.ack_configure(serial);
            s.initial_configure=true;
            if s.requested && s.resized_size.is_some() {s.resized_acked=true;}
            if (s.released || s.persistent) && s.final_configure_without_resizing {s.final_acked=true;}
        }
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel,()> for State {
    fn event(s:&mut Self,_:&xdg_toplevel::XdgToplevel,event:xdg_toplevel::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let xdg_toplevel::Event::Configure{width,height,states}=event {
            let resizing=states.chunks_exact(4).any(|bytes|
                u32::from_ne_bytes([bytes[0],bytes[1],bytes[2],bytes[3]]) ==
                    xdg_toplevel::State::Resizing as u32);
            if s.requested && resizing && width>0 && height>0 {
                s.resized_size=Some((width as usize,height as usize));
                s.resized_acked=false;
            } else if (s.released || s.persistent) && !resizing &&
                      s.resized_size==Some((width as usize,height as usize)) {
                s.final_configure_without_resizing=true;
            }
        }
    }
}
impl Dispatch<wl_compositor::WlCompositor,()> for State {
    fn event(_: &mut Self,_:&wl_compositor::WlCompositor,_:wl_compositor::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_surface::WlSurface,()> for State {
    fn event(_: &mut Self,_:&wl_surface::WlSurface,_:wl_surface::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_shm::WlShm,()> for State {
    fn event(_: &mut Self,_:&wl_shm::WlShm,_:wl_shm::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_shm_pool::WlShmPool,()> for State {
    fn event(_: &mut Self,_:&wl_shm_pool::WlShmPool,_:wl_shm_pool::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>){}
}
impl Dispatch<wl_buffer::WlBuffer,()> for State {
    fn event(s:&mut Self,_:&wl_buffer::WlBuffer,event:wl_buffer::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_buffer::Event::Release=event {s.buffer_released=true;}
    }
}
impl Dispatch<wl_callback::WlCallback,()> for State {
    fn event(s:&mut Self,_:&wl_callback::WlCallback,event:wl_callback::Event,
             _:&(),_:&Connection,_:&QueueHandle<Self>) {
        if let wl_callback::Event::Done{..}=event {s.callbacks=s.callbacks.saturating_add(1);}
    }
}
fn paint_frame(
    surface:&wl_surface::WlSurface,shm:&wl_shm::WlShm,
    queue:&mut wayland_client::EventQueue<State>,
    state:&mut State,size:(usize,usize),index:u32,
)->Result<()> {
    let (w,h)=size;
    if w<96 || h<72 || w>1280 || h>800 {
        return Err("invalid compositor-requested resize geometry".into());
    }
    let (r,g,b)=if index==1 {(180u8,44u8,62u8)} else {(46u8,175u8,219u8)};
    let mut pixels=vec![0u8;w*h*4];
    for pixel in pixels.chunks_exact_mut(4) {pixel.copy_from_slice(&[b,g,r,0]);}
    let path=format!("/run/melania-native-qemu/auth-resize-client-frame{index}.bgra");
    let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(path)?;
    file.write_all(&pixels)?;
    file.sync_all()?;
    let q=queue.handle();
    let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&q,());
    let buffer=pool.create_buffer(0,w as i32,h as i32,(w*4) as i32,
                                  wl_shm::Format::Xrgb8888,&q,());
    state.buffer_released=false;
    let _callback=surface.frame(&q,());
    surface.attach(Some(&buffer),0,0);
    surface.damage_buffer(0,0,w as i32,h as i32);
    surface.commit();
    let deadline=Instant::now()+Duration::from_secs(32);
    while !state.buffer_released || state.callbacks<index {
        if Instant::now()>=deadline {
            return Err(format!("no real KMS callback/release for resize frame {index}").into());
        }
        queue.roundtrip(state)?;
    }
    if state.callbacks!=index {return Err("duplicate Wayland frame callback".into());}
    buffer.destroy();
    pool.destroy();
    println!("MELANIA_NATIVE_AUTH_RESIZE_FRAME{index}_ACK=true");
    std::io::stdout().flush()?;
    Ok(())
}
fn paint_dmabuf_frame(
    surface:&wl_surface::WlSurface, queue:&mut wayland_client::EventQueue<State>,
    state:&mut State,size:(usize,usize),index:u32,
)->Result<()> {
    let (w,h)=(size.0 as i32,size.1 as i32);
    if !(96..=1280).contains(&w) || !(72..=800).contains(&h) {
        return Err("invalid compositor-requested DMA-BUF resize geometry".into());
    }
    let dmabuf=state.dmabuf.clone().ok_or("Wayland DMA-BUF global unavailable")?;
    if !state.dmabuf_argb_linear {
        return Err("Wayland compositor did not advertise ARGB8888 + LINEAR".into());
    }
    let card=OpenOptions::new().read(true).write(true).open("/dev/dri/card0")?;
    let gbm=GbmDevice::new(DrmDeviceFd::new(DeviceFd::from(OwnedFd::from(card))))?;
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
        let (r,g,b)=if index==1 {(180.0,44.0,62.0)} else {(46.0,175.0,219.0)};
        frame.clear(Color32F::new(r/255.0,g/255.0,b/255.0,1.0),&[Rectangle::from_size((w,h).into())])?;
        frame.finish()?.wait()?;
    }
    let q=queue.handle();
    let params=dmabuf.create_params(&q,());
    let mut planes=0;
    for ((fd,offset),stride) in image.handles().zip(image.offsets()).zip(image.strides()) {
        params.add(fd,planes,offset,stride,(modifier>>32) as u32,modifier as u32);
        planes+=1;
    }
    if planes!=1 {return Err("unexpected DMA-BUF resize plane count".into());}
    let buffer=params.create_immed(w,h,format as u32,zwp_linux_buffer_params_v1::Flags::empty(),&q,());
    state.buffer_released=false;
    let _callback=surface.frame(&q,());
    surface.attach(Some(&buffer),0,0);
    surface.damage_buffer(0,0,w,h);
    surface.commit();
    let deadline=Instant::now()+Duration::from_secs(32);
    while !state.buffer_released || state.callbacks<index {
        if Instant::now()>=deadline {return Err("no KMS callback/release for DMA-BUF resize".into());}
        queue.roundtrip(state)?;
    }
    if state.callbacks!=index {return Err("duplicate DMA-BUF resize callback".into());}
    buffer.destroy();
    params.destroy();
    println!("MELANIA_NATIVE_AUTH_RESIZE_FRAME{index}_ACK=true");
    std::io::stdout().flush()?;
    Ok(())
}

fn persistent_resize(
    surface:&wl_surface::WlSurface,shm:&wl_shm::WlShm,
    queue:&mut wayland_client::EventQueue<State>,state:&mut State,
    target:(usize,usize),dma:bool,
)->Result<()> {
    // A real tablet may deliver X and Y in separate input events. The
    // compositor serializes each configure until its matching KMS receipt;
    // repaint intermediate dimensions instead of waiting for both axes.
    let deadline=Instant::now()+Duration::from_secs(38);
    let mut last=(W,H);
    let mut index=1;
    while !state.released || !state.final_acked || last!=target {
        if Instant::now()>=deadline {
            return Err("persistent resize did not reach target geometry and release".into());
        }
        queue.roundtrip(state)?;
        if state.resized_acked {
            let size=state.resized_size.ok_or("resize ACK has no size")?;
            state.resized_acked=false;
            if size!=last {
                index+=1;
                if index>8 {return Err("unexpected number of persistent resize frames".into());}
                if dma {paint_dmabuf_frame(surface,queue,state,size,index)?;}
                else {paint_frame(surface,shm,queue,state,size,index)?;}
                last=size;
            }
        }
    }
    let transport=if dma {"DMA"} else {"SHM"};
    println!("MELANIA_QEMU_PERSISTENT_{transport}_RESIZE_CLIENT_PASS=true width={} height={}",last.0,last.1);
    std::io::stdout().flush()?;
    Ok(())
}

fn main()->Result<()> {
    if std::env::var("MELANIA_QEMU_AUTH_RESIZE_CLIENT").as_deref()!=Ok("YES_QEMU_VM") {
        return Err("authenticated resize client is disposable-QEMU only".into());
    }
    let connection=Connection::connect_to_env()?;
    let mut queue=connection.new_event_queue::<State>();
    let q=queue.handle();
    let _registry=connection.display().get_registry(&q,());
    let mut state=State::default();
    queue.roundtrip(&mut state)?;
    let compositor=state.compositor.take().ok_or("wl_compositor unavailable")?;
    let shm=state.shm.take().ok_or("wl_shm unavailable")?;
    let wm=state.wm.take().ok_or("xdg_wm_base unavailable")?;
    let seat=state.seat.clone().ok_or("real wl_seat unavailable")?;
    let _pointer=seat.get_pointer(&q,());
    let surface=compositor.create_surface(&q,());
    let role=wm.get_xdg_surface(&surface,&q,());
    let top=role.get_toplevel(&q,());
    top.set_title("Melania QEMU authenticated TopLeft resize".into());
    state.toplevel=Some(top.clone());
    state.surface=Some(surface.clone());
    surface.commit();
    for _ in 0..5 {
        queue.roundtrip(&mut state)?;
        if state.initial_configure {break;}
    }
    if !state.initial_configure {return Err("initial xdg configure missing".into());}
    let shm_target=std::env::var("MELANIA_QEMU_PERSISTENT_SHM_RESIZE_TARGET").ok();
    let dma_target=std::env::var("MELANIA_QEMU_PERSISTENT_DMA_RESIZE_TARGET").ok();
    if shm_target.is_some() && dma_target.is_some() {
        return Err("choose one persistent resize transport".into());
    }
    let dma=dma_target.is_some();
    if let Some(value)=shm_target.or(dma_target) {
        let (w,h)=value.split_once('x').ok_or("expected persistent resize target WIDTHxHEIGHT")?;
        let target=(w.parse::<usize>()?,h.parse::<usize>()?);
        if target.0<=W || target.1<=H || target.0>1280 || target.1>800 {
            return Err("persistent target must grow both axes and fit the output".into());
        }
        state.persistent=true;
        if dma {paint_dmabuf_frame(&surface,&mut queue,&mut state,(W,H),1)?;}
        else {paint_frame(&surface,&shm,&mut queue,&mut state,(W,H),1)?;}
        persistent_resize(&surface,&shm,&mut queue,&mut state,target,dma)?;
        top.destroy();
        role.destroy();
        surface.destroy();
        return Ok(());
    }
    paint_frame(&surface,&shm,&mut queue,&mut state,(W,H),1)?;
    let deadline=Instant::now()+Duration::from_secs(38);
    while !(state.resized_acked &&
             state.resized_size.is_some_and(|(w,h)|w<W && h<H)) {
        if Instant::now()>=deadline {
            return Err("real pointer-authenticated XDG configure absent".into());
        }
        queue.roundtrip(&mut state)?;
    }
    let size=state.resized_size.ok_or("resizing XDG toplevel geometry absent")?;
    if size.0>=W || size.1>=H {
        return Err("TopLeft resize did not shrink both dimensions".into());
    }
    println!("MELANIA_NATIVE_AUTH_RESIZE_CLIENT_CONFIGURE={}x{}",size.0,size.1);
    paint_frame(&surface,&shm,&mut queue,&mut state,size,2)?;
    let deadline=Instant::now()+Duration::from_secs(38);
    while !state.final_acked {
        if Instant::now()>=deadline {
            return Err("mouse release did not clear XDG Resizing state".into());
        }
        queue.roundtrip(&mut state)?;
    }
    println!("MELANIA_NATIVE_AUTH_RESIZE_FINAL_CONFIGURE_ACK=true");
    std::io::stdout().flush()?;
    top.destroy();
    role.destroy();
    surface.destroy();
    Ok(())
}
