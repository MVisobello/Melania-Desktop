//! Separate-process, disposable QEMU ext-session-lock wire probe.
//! The headless baseline receives FINISHED and never LOCKED. A separately
//! opted-in KMS fixture awaits LOCKED, then exits without requesting unlock.
//! The external watchdog and independent scanout observer certify timing.
use std::{error::Error,fs::File,io::Write,os::fd::{AsFd,FromRawFd},time::{Duration,Instant}};
use wayland_client::{Connection,Dispatch,QueueHandle,delegate_noop,
    protocol::{wl_registry,wl_compositor,wl_surface,wl_output,wl_shm,wl_shm_pool,wl_buffer}};
use wayland_protocols::ext::session_lock::v1::client::{
    ext_session_lock_manager_v1 as manager,ext_session_lock_v1 as lock,
    ext_session_lock_surface_v1 as role,
};

#[derive(Default)]
struct State{
    manager:Option<manager::ExtSessionLockManagerV1>,
    compositor:Option<wl_compositor::WlCompositor>,
    output:Option<wl_output::WlOutput>,
    shm:Option<wl_shm::WlShm>,
    configured:Option<(u32,u32)>,finished:bool,locked:bool,released:bool,
}
impl Dispatch<wl_registry::WlRegistry,()> for State{
    fn event(s:&mut Self,r:&wl_registry::WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>){
        if let wl_registry::Event::Global{name,interface,version}=e{
            match interface.as_str(){
                "ext_session_lock_manager_v1"=>s.manager=Some(r.bind(name,1,q,())),
                "wl_compositor"=>s.compositor=Some(r.bind(name,version.min(4),q,())),
                "wl_output"=>s.output=Some(r.bind(name,version.min(2),q,())),
                "wl_shm"=>s.shm=Some(r.bind(name,1,q,())),
                _=>{}
            }
        }
    }
}
delegate_noop!(State: ignore manager::ExtSessionLockManagerV1);
delegate_noop!(State: ignore wl_compositor::WlCompositor);
delegate_noop!(State: ignore wl_surface::WlSurface);
delegate_noop!(State: ignore wl_output::WlOutput);
delegate_noop!(State: ignore wl_shm::WlShm);
delegate_noop!(State: ignore wl_shm_pool::WlShmPool);
impl Dispatch<wl_buffer::WlBuffer,()> for State{
    fn event(s:&mut Self,_:&wl_buffer::WlBuffer,e:wl_buffer::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if matches!(e,wl_buffer::Event::Release){s.released=true;}
    }
}
impl Dispatch<lock::ExtSessionLockV1,()> for State{
    fn event(s:&mut Self,_:&lock::ExtSessionLockV1,e:lock::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        match e{lock::Event::Locked=>s.locked=true,lock::Event::Finished=>s.finished=true,_=>{}}
    }
}
impl Dispatch<role::ExtSessionLockSurfaceV1,()> for State{
    fn event(s:&mut Self,r:&role::ExtSessionLockSurfaceV1,e:role::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if let role::Event::Configure{serial,width,height}=e{
            r.ack_configure(serial);s.configured=Some((width,height));
        }
    }
}
fn run()->Result<(),Box<dyn Error>>{
    if std::env::var("MELANIA_QEMU_LOCK_WIRE").as_deref()!=Ok("YES_QEMU_VM"){
        return Err("disposable QEMU opt-in missing".into());
    }
    let mode=std::env::args().nth(1).ok_or("missing mode")?;
    let kms_locker=mode=="kms-locker-exit";
    if kms_locker && std::env::var("MELANIA_QEMU_LOCK_WIRE_KMS").as_deref()!=Ok("YES_QEMU_VM"){
        return Err("disposable KMS lock opt-in missing".into());
    }
    if mode=="locker"||kms_locker{
        let path=std::env::args().nth(2).ok_or("missing socket-name file")?;
        let deadline=Instant::now()+Duration::from_secs(15);
        loop{
            if let Ok(name)=std::fs::read_to_string(&path){
                if !name.trim().is_empty(){std::env::set_var("WAYLAND_DISPLAY",name.trim());break;}
            }
            if Instant::now()>=deadline{return Err("socket name timeout".into());}
            std::thread::sleep(Duration::from_millis(50));
        }
    }else if mode!="intruder"{return Err("invalid mode".into());}
    let conn=Connection::connect_to_env()?;
    let mut queue=conn.new_event_queue();let q=queue.handle();
    let _registry=conn.display().get_registry(&q,());
    let mut s=State::default();queue.roundtrip(&mut s)?;queue.roundtrip(&mut s)?;
    if mode=="intruder"{
        if s.compositor.is_none()||s.manager.is_some(){return Err("privileged lock global leaked or registry missing".into());}
        println!("MELANIA_NATIVE_LOCK_WIRE_UNTRUSTED_HIDDEN=true");return Ok(());
    }
    let manager=s.manager.clone().ok_or("trusted lock manager missing")?;
    let output=s.output.clone().ok_or("output missing")?;
    let compositor=s.compositor.clone().ok_or("compositor missing")?;
    let shm=s.shm.clone().ok_or("shm missing")?;
    let request=manager.lock(&q,());
    let surface=compositor.create_surface(&q,());
    let lock_surface=request.get_lock_surface(&surface,&output,&q,());
    queue.roundtrip(&mut s)?;
    if s.configured!=Some((1280,800))||s.locked||s.finished{return Err("wrong pending lock configure".into());}
    println!("MELANIA_NATIVE_LOCK_WIRE_CLIENT_ACK=true");
    // Synthetic opaque XRGB black fixture, never a real client screenshot.
    let bytes=1280*800*4;
    let fd=unsafe{libc::memfd_create(c"melania-lock-wire-fixture".as_ptr(),libc::MFD_CLOEXEC)};
    if fd<0{return Err(std::io::Error::last_os_error().into());}
    let mut file=unsafe{File::from_raw_fd(fd)};
    file.write_all(&vec![0u8;bytes as usize])?;
    let pool=shm.create_pool(file.as_fd(),bytes,&q,());
    let buffer=pool.create_buffer(0,1280,800,1280*4,wl_shm::Format::Xrgb8888,&q,());
    surface.attach(Some(&buffer),0,0);surface.damage(0,0,1280,800);surface.commit();
    if kms_locker {
        let deadline=Instant::now()+Duration::from_secs(8);
        loop {
            queue.roundtrip(&mut s)?;
            if s.finished{return Err("KMS fixture received FINISHED instead of LOCKED".into());}
            if s.locked{break;}
            if Instant::now()>=deadline{return Err("missing KMS fixture LOCKED event".into());}
            std::thread::sleep(Duration::from_millis(20));
        }
        queue.roundtrip(&mut s)?;
        if s.finished{return Err("KMS fixture was immediately unlocked".into());}
        println!("MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true");
        std::io::stdout().flush()?;
        // Simulate process death: do not send a protocol destroy or unlock.
        std::process::exit(0);
    }
    for _ in 0..4{
        queue.roundtrip(&mut s)?;
        if s.locked{return Err("unsafe locked event without real KMS coverage".into());}
        if s.finished&&s.released{break;}
    }
    if !s.finished||!s.released{return Err("missing safe refusal or buffer release".into());}
    lock_surface.destroy();surface.destroy();buffer.destroy();pool.destroy();request.destroy();manager.destroy();
    queue.roundtrip(&mut s)?;
    println!("MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true");Ok(())
}
fn main(){if let Err(error)=run(){eprintln!("lock wire probe: {error}");std::process::exit(1);}}
