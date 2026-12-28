//! Read-only activity observation without binding output-management controls.
//! Some outputs remain advertised when disabled; on affected compositors
//! wl_surface.leave is also omitted. A tiny, transparent, input-empty layer
//! requests one frame callback at a time, never an output configuration.
use std::{collections::{BTreeSet,HashMap},fs::File,io::Write,os::fd::{AsFd,FromRawFd},
    sync::{Arc,Mutex},time::{Duration,Instant}};
use wayland_client::{Connection,Dispatch,QueueHandle,Proxy,delegate_noop,backend::ObjectId,protocol::{
    wl_registry::{self,WlRegistry},wl_output::{self,WlOutput},wl_compositor::WlCompositor,
    wl_shm::{self,WlShm},wl_shm_pool::WlShmPool,wl_buffer::WlBuffer,
    wl_surface::WlSurface,wl_region::WlRegion,wl_callback::{self,WlCallback}
}};
use wayland_protocols_wlr::layer_shell::v1::client::{
    zwlr_layer_shell_v1::{self,ZwlrLayerShellV1},
    zwlr_layer_surface_v1::{self,ZwlrLayerSurfaceV1},
};

const INTERVAL:Duration=Duration::from_millis(650);
const GRACE:Duration=Duration::from_secs(3);
pub type ActiveOutputs=Arc<Mutex<Option<BTreeSet<String>>>>;
struct Probe {
    surface:WlSurface,layer:ZwlrLayerSurfaceV1,configured:bool,pending:Option<ObjectId>,
    last_frame:Option<Instant>
}
impl Drop for Probe {
    fn drop(&mut self){if self.layer.is_alive(){self.layer.destroy();}
        if self.surface.is_alive(){self.surface.destroy();}}
}
struct Output {output:WlOutput,name:Option<String>,probe:Option<Probe>,retry_at:Instant}
#[derive(Default)]
struct Observer {
    outputs:HashMap<u32,Output>, compositor:Option<WlCompositor>, shm:Option<WlShm>,
    shell:Option<ZwlrLayerShellV1>,buffer:Option<WlBuffer>
}
impl Dispatch<WlRegistry,()> for Observer {
    fn event(s:&mut Self,r:&WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>){
        match e {
            wl_registry::Event::Global{name,interface,version}=>match interface.as_str(){
                "wl_compositor"=>s.compositor=Some(r.bind(name,version.min(4),q,())),
                "wl_shm"=>s.shm=Some(r.bind(name,1,q,())),
                "zwlr_layer_shell_v1"=>s.shell=Some(r.bind(name,version.min(1),q,())),
                "wl_output" if version>=4&&s.outputs.len()<64=>{
                    let output=r.bind(name,4,q,name);
                    s.outputs.insert(name,Output{output,name:None,probe:None,retry_at:Instant::now()});
                }
                _=>{}
            },
            wl_registry::Event::GlobalRemove{name}=>{
                if let Some(output)=s.outputs.remove(&name){
                    drop(output.probe);
                    output.output.release();
                }
            },
            _=>{}
        }
    }
}
impl Dispatch<WlOutput,u32> for Observer {
    fn event(s:&mut Self,_:&WlOutput,e:wl_output::Event,id:&u32,_:&Connection,_:&QueueHandle<Self>){
        if let wl_output::Event::Name{name}=e {
            if !name.is_empty()&&name.len()<=128{if let Some(row)=s.outputs.get_mut(id){row.name=Some(name);}}
        }
    }
}
impl Dispatch<ZwlrLayerSurfaceV1,u32> for Observer{
    fn event(s:&mut Self,layer:&ZwlrLayerSurfaceV1,e:zwlr_layer_surface_v1::Event,id:&u32,_:&Connection,q:&QueueHandle<Self>){
        let Some(row)=s.outputs.get_mut(id)else{return;};
        let Some(probe)=row.probe.as_mut().filter(|probe|&probe.layer==layer)else{return;};
        match e {
            zwlr_layer_surface_v1::Event::Configure{serial,..}=>{
                layer.ack_configure(serial);
                if !probe.configured{
                    let Some(buffer)=s.buffer.as_ref()else{return;};
                    probe.surface.attach(Some(buffer),0,0);
                    probe.surface.damage(0,0,1,1);
                    probe.pending=Some(probe.surface.frame(q,*id).id());probe.configured=true;
                }
                probe.surface.commit();
            },
            zwlr_layer_surface_v1::Event::Closed=>{
                row.probe=None;row.retry_at=Instant::now()+GRACE;
            },
            _=>{}
        }
    }
}
impl Dispatch<WlCallback,u32> for Observer{
    fn event(s:&mut Self,callback:&WlCallback,e:wl_callback::Event,id:&u32,_:&Connection,_:&QueueHandle<Self>){
        if let wl_callback::Event::Done{..}=e{
            if let Some(probe)=s.outputs.get_mut(id).and_then(|row|row.probe.as_mut()){
                if probe.pending.as_ref()==Some(&callback.id()){probe.last_frame=Some(Instant::now());probe.pending=None;}
            }
        }
    }
}
delegate_noop!(Observer: ignore WlCompositor);
delegate_noop!(Observer: ignore WlShm);
delegate_noop!(Observer: ignore WlShmPool);
delegate_noop!(Observer: ignore WlBuffer);
delegate_noop!(Observer: ignore WlSurface);
delegate_noop!(Observer: ignore WlRegion);
delegate_noop!(Observer: ignore ZwlrLayerShellV1);

impl Observer{
    fn buffer(&mut self,q:&QueueHandle<Self>)->Option<()>{
        if self.buffer.is_some(){return Some(());}
        let shm=self.shm.as_ref()?;
        // Four zero bytes are one fully transparent ARGB pixel; the memory
        // fd is anonymous and no file is created in the user's directory.
        let fd=unsafe{libc::memfd_create(c"melania-wallpaper-pulse".as_ptr(),libc::MFD_CLOEXEC)};
        if fd<0{return None;}
        let mut file=unsafe{File::from_raw_fd(fd)};
        file.write_all(&[0;4]).ok()?;
        let pool=shm.create_pool(file.as_fd(),4,q,());
        self.buffer=Some(pool.create_buffer(0,1,1,4,wl_shm::Format::Argb8888,q,()));
        pool.destroy();
        Some(())
    }
    fn pulse(&mut self,q:&QueueHandle<Self>){
        let (Some(compositor),Some(shell),Some(_))=(&self.compositor,&self.shell,&self.buffer)else{return;};
        for (&id,row) in &mut self.outputs {
            if row.probe.is_none()&&row.name.is_some()&&Instant::now()>=row.retry_at{
                let surface=compositor.create_surface(q,());
                let region=compositor.create_region(q,());
                surface.set_input_region(Some(&region));region.destroy();
                let layer=shell.get_layer_surface(&surface,Some(&row.output),
                    zwlr_layer_shell_v1::Layer::Overlay,"melania-output-activity".into(),q,id);
                layer.set_size(1,1);
                layer.set_anchor(zwlr_layer_surface_v1::Anchor::Top|zwlr_layer_surface_v1::Anchor::Left);
                layer.set_exclusive_zone(-1);
                layer.set_keyboard_interactivity(zwlr_layer_surface_v1::KeyboardInteractivity::None);
                surface.commit();
                row.probe=Some(Probe{surface,layer,configured:false,pending:None,last_frame:None});
            }else if let Some(probe)=row.probe.as_mut(){
                if probe.configured&&probe.pending.is_none(){
                    probe.surface.damage(0,0,1,1);
                    probe.pending=Some(probe.surface.frame(q,id).id());
                    probe.surface.commit();
                }
            }
        }
    }
    fn active(&self)->Option<BTreeSet<String>>{
        let now=Instant::now();
        if self.outputs.is_empty()||self.outputs.values().any(|row|row.name.is_none()){return None;}
        let mut names=BTreeSet::new();
        // Only a fresh real frame counts. While no frame has arrived
        // anywhere the caller uses its normal GDK fallback.
        for row in self.outputs.values(){
            if let Some(probe)=row.probe.as_ref(){
                if probe.last_frame.is_some_and(|last|now.duration_since(last)<=GRACE){
                    names.insert(row.name.clone()?);
                }
            }
        }
        // Do not hide all wallpapers when the entire session is asleep or
        // the compositor lacks reliable frame delivery; retain GDK fallback.
        (!names.is_empty()).then_some(names)
    }
}
pub fn start()->ActiveOutputs{
    let snapshot=Arc::new(Mutex::new(None));
    let target=snapshot.clone();
    std::thread::spawn(move || {
        let Ok(connection)=Connection::connect_to_env()else{return;};
        let mut queue=connection.new_event_queue::<Observer>();
        let q=queue.handle();
        let _registry=connection.display().get_registry(&q,());
        let mut observer=Observer::default();
        if queue.roundtrip(&mut observer).is_ok()&&observer.buffer(&q).is_some(){
            while Arc::strong_count(&target)>1 {
                observer.pulse(&q);
                if queue.roundtrip(&mut observer).is_err(){break;}
                if let Ok(mut snapshot)=target.lock(){*snapshot=observer.active();}
                std::thread::sleep(INTERVAL);
            }
        }
        if let Ok(mut snapshot)=target.lock(){*snapshot=None;}
    });
    snapshot
}
