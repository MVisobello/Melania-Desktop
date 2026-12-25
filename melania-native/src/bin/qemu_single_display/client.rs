//! Exact one-output packaged VM workload. A real mapped XDG role submits
//! independently owned SHM buffers and receives the ordinary callback and
//! release for each. The root harness additionally requires actual KMS and
//! shell reflow receipts; this client never authorizes kernel modesets.
use super::{Connection,Dispatch,QueueHandle,Proxy,wl_registry,wl_compositor,wl_surface,wl_shm,
    wl_shm_pool,wl_buffer,wl_output,wl_callback,xdg_wm_base,xdg_surface,xdg_toplevel,
    fraction_manager,fraction,wp_viewport,wp_viewporter,installed_mixed_would_block};
use std::{error::Error,fs::OpenOptions,io::Write,os::{fd::AsFd,unix::fs::MetadataExt},
    path::Path,time::{Duration,Instant}};
use wayland_client::{EventQueue,WEnum};
use melania_control::{display_catalog::{self,ScaleChoice,ScaleCommand,ScaleReply},
    display_mode::{self,ModeCommand,ModeReply}};
type Result<T>=std::result::Result<T,Box<dyn Error>>;

#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
struct OutputBatch {
    mode:Option<(i32,i32,i32)>,
    origin:Option<(i32,i32)>,
    transform:Option<wl_output::Transform>,
    integer_scale:Option<i32>,
}

#[derive(Default)]
struct Single {
    comp:Option<wl_compositor::WlCompositor>,wm:Option<xdg_wm_base::XdgWmBase>,shm:Option<wl_shm::WlShm>,
    scale_manager:Option<fraction_manager::WpFractionalScaleManagerV1>,viewporter:Option<wp_viewporter::WpViewporter>,
    output:Option<(u32,wl_output::WlOutput)>,pending:OutputBatch,committed:OutputBatch,done:u32,
    surface:Option<wl_surface::WlSurface>,enters:u32,scale:u32,configured:bool,frame:u32,released:u32,
    failed:bool,
}

impl Dispatch<wl_registry::WlRegistry,()> for Single {
    fn event(s:&mut Self,r:&wl_registry::WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>) {
        match e {
            wl_registry::Event::Global{name,interface,version}=>match interface.as_str() {
                "wl_compositor"=>s.comp=Some(r.bind(name,version.min(4),q,())),
                "xdg_wm_base"=>s.wm=Some(r.bind(name,version.min(1),q,())),
                "wl_shm"=>s.shm=Some(r.bind(name,1,q,())),
                "wp_fractional_scale_manager_v1"=>s.scale_manager=Some(r.bind(name,1,q,())),
                "wp_viewporter"=>s.viewporter=Some(r.bind(name,1,q,())),
                "wl_output"=>{if s.output.is_some() || version<2 {s.failed=true;}
                    else{s.output=Some((name,r.bind(name,version.min(4),q,())));}},
                "zwp_linux_dmabuf_v1"=>s.failed=true,
                _=>{}
            },
            wl_registry::Event::GlobalRemove{name} if s.output.as_ref().is_some_and(|(id,_)|*id==name)=>s.failed=true,
            _=>{}
        }
    }
}
wayland_client::delegate_noop!(Single: ignore wl_compositor::WlCompositor);
wayland_client::delegate_noop!(Single: ignore wl_shm::WlShm);
wayland_client::delegate_noop!(Single: ignore wl_shm_pool::WlShmPool);
wayland_client::delegate_noop!(Single: ignore fraction_manager::WpFractionalScaleManagerV1);
wayland_client::delegate_noop!(Single: ignore wp_viewport::WpViewport);
wayland_client::delegate_noop!(Single: ignore wp_viewporter::WpViewporter);

impl Dispatch<wl_output::WlOutput,()> for Single {
    fn event(s:&mut Self,o:&wl_output::WlOutput,e:wl_output::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
        if s.output.as_ref().is_none_or(|(_,original)|original!=o){s.failed=true;return;}
        match e {
            wl_output::Event::Geometry{x,y,transform,..}=>{
                s.pending.origin=Some((x,y));
                if let WEnum::Value(value)=transform{s.pending.transform=Some(value)}else{s.failed=true;}
            },
            wl_output::Event::Mode{flags,width,height,refresh} if matches!(flags,WEnum::Value(v) if v.contains(wl_output::Mode::Current))=>{
                s.pending.mode=Some((width,height,refresh));
            },
            wl_output::Event::Scale{factor}=>s.pending.integer_scale=Some(factor),
            wl_output::Event::Done=>{s.committed=s.pending;s.done+=1;},
            _=>{}
        }
    }
}
impl Dispatch<xdg_wm_base::XdgWmBase,()> for Single {
    fn event(_:&mut Self,wm:&xdg_wm_base::XdgWmBase,e:xdg_wm_base::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if let xdg_wm_base::Event::Ping{serial}=e{wm.pong(serial);}
    }
}
impl Dispatch<xdg_surface::XdgSurface,()> for Single {
    fn event(s:&mut Self,x:&xdg_surface::XdgSurface,e:xdg_surface::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if let xdg_surface::Event::Configure{serial}=e{x.ack_configure(serial);s.configured=true;}
    }
}
impl Dispatch<xdg_toplevel::XdgToplevel,()> for Single {
    fn event(s:&mut Self,_:&xdg_toplevel::XdgToplevel,e:xdg_toplevel::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if matches!(e,xdg_toplevel::Event::Close){s.failed=true;}
    }
}
impl Dispatch<wl_surface::WlSurface,()> for Single {
    fn event(s:&mut Self,surface:&wl_surface::WlSurface,e:wl_surface::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if s.surface.as_ref()!=Some(surface){s.failed=true;return;}
        match e {
            wl_surface::Event::Enter{output}=>{
                if s.output.as_ref().is_none_or(|(_,o)|o!=&output) || s.enters!=0{s.failed=true;}
                s.enters+=1;
            },
            wl_surface::Event::Leave{..}=>s.failed=true,
            _=>{}
        }
    }
}
impl Dispatch<fraction::WpFractionalScaleV1,()> for Single {
    fn event(s:&mut Self,_:&fraction::WpFractionalScaleV1,e:fraction::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        if let fraction::Event::PreferredScale{scale}=e{s.scale=scale;}
    }
}
impl Dispatch<wl_callback::WlCallback,u32> for Single {
    fn event(s:&mut Self,_:&wl_callback::WlCallback,e:wl_callback::Event,index:&u32,_:&Connection,_:&QueueHandle<Self>){
        if matches!(e,wl_callback::Event::Done{..}) {
            if s.frame+1!=*index || s.enters!=1{s.failed=true;} s.frame=*index;
        }
    }
}
impl Dispatch<wl_buffer::WlBuffer,u32> for Single {
    fn event(s:&mut Self,_:&wl_buffer::WlBuffer,e:wl_buffer::Event,index:&u32,_:&Connection,_:&QueueHandle<Self>){
        if matches!(e,wl_buffer::Event::Release) {
            if s.released+1!=*index{s.failed=true;} s.released=*index;
        }
    }
}

fn pump(q:&mut EventQueue<Single>,s:&mut Single)->Result<()> {
    use rustix::event::{poll,PollFd,PollFlags};
    let write_pending=match q.flush(){Ok(())=>false,Err(e) if installed_mixed_would_block(&e)=>true,Err(e)=>return Err(e.into())};
    q.dispatch_pending(s)?;
    if s.failed{return Err("single display lost original output, role or callback identity".into());}
    if let Some(guard)=q.prepare_read() {
        let socket=guard.connection_fd();
        let mut fds=[PollFd::new(&socket,if write_pending {PollFlags::IN|PollFlags::OUT}else{PollFlags::IN})];
        match poll(&mut fds,50){Ok(_)=>{},Err(rustix::io::Errno::INTR)=>return Ok(()),Err(e)=>return Err(e.into())}
        let flags=fds[0].revents();
        if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL){return Err("single display transport closed".into());}
        if flags.contains(PollFlags::IN) {
            match guard.read(){Ok(_)=>{},Err(e) if installed_mixed_would_block(&e)=>{},Err(e)=>return Err(e.into())}
        }
    }
    Ok(())
}
fn await_state(q:&mut EventQueue<Single>,s:&mut Single,mut check:impl FnMut(&Single)->Result<bool>)->Result<()> {
    let end=Instant::now()+Duration::from_secs(22);
    loop {if s.failed{return Err("single fixture identity failed".into());} if check(s)?{return Ok(());}
        if Instant::now()>=end{return Err(format!("single fixture boundary expired configured={} enters={} preferred={} frame={} release={} committed={:?}",s.configured,s.enters,s.scale,s.frame,s.released,s.committed).into());} pump(q,s)?;}
}

fn paint(q:&mut EventQueue<Single>,s:&mut Single,shm:&wl_shm::WlShm,surface:&wl_surface::WlSurface,index:u32,raster_scale:u32)->Result<()>{
    let qh=q.handle();
    let (width,height)=(360*raster_scale/120,224*raster_scale/120);
    if !(120..=240).contains(&raster_scale) || width==0 || height==0 {return Err("invalid actual fractional preference".into());}
    let path=std::env::temp_dir().join(format!("melania-single-{}-{index}",std::process::id()));
    let mut file=OpenOptions::new().create_new(true).read(true).write(true).open(&path)?;
    std::fs::remove_file(path)?;
    let color=[index as u8*11,151,219,0];
    let pixels=color.repeat((width*height) as usize);
    file.write_all(&pixels)?;
    let pool=shm.create_pool(file.as_fd(),pixels.len() as i32,&qh,());
    let buffer=pool.create_buffer(0,width as i32,height as i32,(width*4) as i32,wl_shm::Format::Xrgb8888,&qh,index);
    let _callback=surface.frame(&qh,index);
    surface.attach(Some(&buffer),0,0);
    surface.damage_buffer(0,0,width as i32,height as i32);
    surface.commit();
    await_state(q,s,|s|Ok(s.frame==index && s.released==index && s.enters==1 && s.scale==raster_scale))?;
    buffer.destroy();pool.destroy();
    println!("MELANIA_QEMU_SINGLE_APP_CALLBACK={index} scale120={}",s.scale);
    Ok(())
}

fn wait_preview(q:&mut EventQueue<Single>,s:&mut Single,socket:&Path,scale:u32,mode:(i32,i32,i32),
    transform:wl_output::Transform,generation:Option<u64>)->Result<()> {
    await_state(q,s,|s|{
        let status=display_mode::request(socket,ModeCommand::Status)?;
        let policy=match (status,generation){
            (ModeReply::Preview{generation:g,remaining_ms},Some(expected))=>g==expected && (1..=50000).contains(&remaining_ms),
            (ModeReply::Idle,None)=>true,_=>false};
        Ok(policy && s.enters==1 && s.scale==scale && s.committed.mode==Some(mode) &&
            s.committed.transform==Some(transform) && s.committed.origin==Some((0,0)))
    })
}

pub(super) fn run()->Result<()> {
    let marker=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    if !std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").is_ok_and(|s|s.trim()=="QEMU") ||
        !marker.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444){
        return Err("untrusted single-display disposable client witness".into());}
    let geometry=match std::fs::read_to_string(marker)?.as_str() {
        "mixed-scale-generic-display-single-revert\n"=>"scale",
        "mixed-scale-generic-display-single-orientation-revert\n"=>"orientation",
        "mixed-scale-generic-display-single-resolution-revert\n"=>"resolution",
        "mixed-scale-generic-display-single-refresh-revert\n"=>"refresh",
        _=>return Err("unknown single-display disposable geometry profile".into()),
    };
    let control=std::path::PathBuf::from(std::env::var_os("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET")
        .ok_or("single fixture missing installed control endpoint")?);
    let connection=Connection::connect_to_env()?;let mut q=connection.new_event_queue::<Single>();let qh=q.handle();
    let _registry=connection.display().get_registry(&qh,());
    let mut s=Single::default();
    await_state(&mut q,&mut s,|s|Ok(s.comp.is_some() && s.wm.is_some() && s.shm.is_some() &&
        s.scale_manager.is_some() && s.viewporter.is_some() && s.done>0 && s.committed.mode.is_some() &&
        s.committed.origin==Some((0,0)) && s.committed.transform==Some(wl_output::Transform::Normal) &&
        s.committed.integer_scale==Some(1)))?;
    let original=s.committed.mode.ok_or("single original raw mode missing")?;
    println!("MELANIA_QEMU_SINGLE_ORIGINAL_RAW={}x{}@{}",original.0,original.1,original.2);
    let comp=s.comp.clone().unwrap();let wm=s.wm.clone().unwrap();let shm=s.shm.clone().unwrap();
    let surface=comp.create_surface(&qh,());s.surface=Some(surface.clone());
    let x=wm.get_xdg_surface(&surface,&qh,());let top=x.get_toplevel(&qh,());top.set_title("Melania one-output KMS fixture".into());
    let _fraction=s.scale_manager.as_ref().unwrap().get_fractional_scale(&surface,&qh,());
    let viewport=s.viewporter.as_ref().unwrap().get_viewport(&surface,&qh,());viewport.set_destination(360,224);
    surface.set_buffer_scale(1);x.set_window_geometry(0,0,360,224);surface.commit();
    // Before mapping there is no verified surface/output membership; a
    // compositor may defer preferred_scale until the first real scanout.
    // Bootstrap using the actual original wl_output integer scale, not a
    // fabricated fractional event. paint() still requires actual enter,
    // preferred_scale, callback and release from that first presentation.
    await_state(&mut q,&mut s,|s|Ok(s.configured && s.enters==0 && (s.scale==0 || s.scale==120)))?;
    let initial=u32::try_from(s.committed.integer_scale.ok_or("missing original wl_output scale")?)?
        .checked_mul(120).ok_or("original wl_output scale overflow")?;
    println!("MELANIA_QEMU_SINGLE_BOOTSTRAP_INTEGER_SCALE={initial}");
    paint(&mut q,&mut s,&shm,&surface,1,initial)?;paint(&mut q,&mut s,&shm,&surface,2,initial)?;
    if geometry=="scale" {
    let mut selected=None;
    await_state(&mut q,&mut s,|_|{
        if let ScaleReply::Options{revision,connector,current120,mask}=display_catalog::request_scale(&control,ScaleCommand::Options)? {
            if current120!=120 || !display_catalog::scale_options(mask).any(|s|s==150){return Err("single scale catalog lacks 125%".into());}
            selected=Some(ScaleChoice{revision,connector,scale120:150});return Ok(true);
        }Ok(false)
    })?;
    let selected=selected.ok_or("no verified single scale choice")?;
    if display_catalog::request_scale(&control,ScaleCommand::Try(ScaleChoice{revision:selected.revision+1,..selected}))?!=ScaleReply::Rejected ||
        display_catalog::request_scale(&control,ScaleCommand::Try(selected))?!=ScaleReply::Queued ||
        display_catalog::request_scale(&control,ScaleCommand::Try(selected))?!=ScaleReply::Rejected{return Err("single scale stale or duplicate accepted".into());}
    let gen=(1u64<<63)+2;
    wait_preview(&mut q,&mut s,&control,150,original,wl_output::Transform::Normal,Some(gen))?;
    println!("MELANIA_QEMU_SINGLE_SCALE_CANDIDATE=150");
    paint(&mut q,&mut s,&shm,&surface,3,150)?;
    if display_mode::request(&control,ModeCommand::Revert(gen-1))?!=ModeReply::Rejected ||
        display_mode::request(&control,ModeCommand::Revert(gen))?!=ModeReply::Accepted ||
        display_mode::request(&control,ModeCommand::Revert(gen))?!=ModeReply::Rejected{return Err("single scale bad revert identity".into());}
    wait_preview(&mut q,&mut s,&control,120,original,wl_output::Transform::Normal,None)?;
    println!("MELANIA_QEMU_SINGLE_SCALE_ROUNDTRIP=120,150,120");
    } else {
        use melania_control::display_catalog::{request,CatalogCommand,CatalogReply,DisplayChoice,Orientation};
        let mut revision=None;
        await_state(&mut q,&mut s,|_|{
            match request(&control,CatalogCommand::List)? {
                CatalogReply::Catalog{revision:r,heads:1}=>{revision=Some(r);Ok(true)},
                CatalogReply::Rejected=>Ok(false),
                _=>Err("single geometry catalog did not expose one original head".into()),
            }
        })?;
        let revision=revision.ok_or("no verified single geometry catalog")?;
        let CatalogReply::Head{revision:r,connector,current,modes,orientations}
            =request(&control,CatalogCommand::Head{revision,index:0})? else {
            return Err("single geometry catalog lost original head".into());
        };
        if r!=revision || current>=modes{return Err("single geometry stale original catalog".into());}
        let mut choice=None;
        for row in 0..modes {
            let CatalogReply::Mode{revision:r,connector:id,index,width,height,refresh_millihz}
                =request(&control,CatalogCommand::Mode{revision,connector,index:row})? else {
                return Err("single geometry catalog lost actual mode".into());};
            if (r,id,index)!=(revision,connector,row){return Err("single geometry foreign mode".into());}
            let raw=(i32::try_from(width)?,i32::try_from(height)?,i32::try_from(refresh_millihz)?);
            if row==current && raw!=original{return Err("single geometry original raw mismatch".into());}
            if geometry=="orientation" && row==current {
                if orientations&Orientation::Degrees90.bit()==0{return Err("single portrait orientation unavailable".into());}
                choice=Some((DisplayChoice{revision,connector,mode:row,orientation:Orientation::Degrees90},original,wl_output::Transform::_270));
            } else if geometry=="resolution" && raw==(800,600,60317) && raw!=original {
                if choice.replace((DisplayChoice{revision,connector,mode:row,orientation:Orientation::Normal},raw,wl_output::Transform::Normal)).is_some(){
                    return Err("ambiguous single raw mode candidate".into());}
            } else if geometry=="refresh" && (raw.0,raw.1)==(original.0,original.1) && raw.2!=original.2 {
                if raw.2<=0{return Err("invalid actual same-size timing".into());}
                if choice.as_ref().is_none_or(|(_,old,_)|raw.2<old.2) {
                    choice=Some((DisplayChoice{revision,connector,mode:row,orientation:Orientation::Normal},raw,wl_output::Transform::Normal));
                }
            }
        }
        let (choice,wanted,transform)=choice.ok_or("single target geometry unavailable in real catalog")?;
        let before=s.done;
        if request(&control,CatalogCommand::Try(DisplayChoice{revision:revision+1,..choice}))?!=CatalogReply::Rejected ||
            request(&control,CatalogCommand::Try(choice))?!=CatalogReply::Queued ||
            request(&control,CatalogCommand::Try(choice))?!=CatalogReply::Rejected {
            return Err("single geometry stale or duplicate accepted".into());
        }
        let gen=(1u64<<63)+2;
        wait_preview(&mut q,&mut s,&control,120,wanted,transform,Some(gen))?;
        if s.done<=before {return Err("single geometry did not receive a new actual Wayland batch".into());}
        println!("MELANIA_QEMU_SINGLE_GEOMETRY_CANDIDATE={geometry} raw={}x{}@{} transform={}",wanted.0,wanted.1,wanted.2,if geometry=="orientation"{270}else{0});
        paint(&mut q,&mut s,&shm,&surface,3,120)?;
        let before=s.done;
        if display_mode::request(&control,ModeCommand::Revert(gen-1))?!=ModeReply::Rejected ||
            display_mode::request(&control,ModeCommand::Revert(gen))?!=ModeReply::Accepted ||
            display_mode::request(&control,ModeCommand::Revert(gen))?!=ModeReply::Rejected{return Err("single geometry stale restoration accepted".into());}
        wait_preview(&mut q,&mut s,&control,120,original,wl_output::Transform::Normal,None)?;
        if s.done<=before{return Err("single geometry restore did not receive a fresh Wayland batch".into());}
        println!("MELANIA_QEMU_SINGLE_GEOMETRY_ROUNDTRIP={geometry} raw={}x{}@{} transform=0",original.0,original.1,original.2);
    }
    for index in 4..=12 {paint(&mut q,&mut s,&shm,&surface,index,120)?;}
    if s.frame!=12 || s.released!=12 || s.enters!=1 || s.failed {return Err("single display retained role not proved".into());}
    println!("MELANIA_QEMU_SINGLE_CLIENT_PASS=true");
    Ok(())
}
