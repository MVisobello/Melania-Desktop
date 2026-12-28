//! Read-only Wayland output-management observer. Some compositors keep a
//! connected but disabled wl_output in GTK's monitor list. Its geometry must
//! not contribute to panoramic rendering. No configuration request is made.
use std::{collections::{HashMap,BTreeSet},sync::{Arc,Mutex}};
use wayland_client::{Connection,Dispatch,Proxy,QueueHandle,backend::ObjectId,protocol::wl_registry::{self,WlRegistry}};
use wayland_protocols_wlr::output_management::v1::client::{
    zwlr_output_manager_v1::{self,ZwlrOutputManagerV1},
    zwlr_output_head_v1::{self,ZwlrOutputHeadV1},
    zwlr_output_mode_v1::{self,ZwlrOutputModeV1}
};
pub type ActiveOutputs=Arc<Mutex<Option<BTreeSet<String>>>>;
struct Head { name:Option<String>, enabled:Option<bool> }
struct Observer { heads:HashMap<ObjectId,Head>, snapshot:ActiveOutputs, manager:Option<ZwlrOutputManagerV1> }
impl Dispatch<WlRegistry,()> for Observer {
    fn event(state:&mut Self,registry:&WlRegistry,event:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>){
        if let wl_registry::Event::Global{name,interface,version}=event{
            if &interface=="zwlr_output_manager_v1"&&state.manager.is_none(){
                state.manager=Some(registry.bind(name,version.min(1),q,()));
            }
        }
    }
}
impl Dispatch<ZwlrOutputManagerV1,()> for Observer{
    wayland_client::event_created_child!(Observer,ZwlrOutputManagerV1,[
        zwlr_output_manager_v1::EVT_HEAD_OPCODE=>(ZwlrOutputHeadV1,())
    ]);
    fn event(state:&mut Self,_:&ZwlrOutputManagerV1,event:zwlr_output_manager_v1::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        match event{
            zwlr_output_manager_v1::Event::Head{head}=>{
                if state.heads.len()<64 {state.heads.insert(head.id(),Head{name:None,enabled:None});}
            },
            zwlr_output_manager_v1::Event::Done{..}=>{
                // Only complete atomic snapshots may exclude an output.
                let complete=state.heads.values().all(|head|head.name.is_some()&&head.enabled.is_some());
                if let Ok(mut snapshot)=state.snapshot.lock(){
                    *snapshot=complete.then(||state.heads.values().filter(|h|h.enabled==Some(true)).filter_map(|h|h.name.clone()).collect());
                }
            },
            zwlr_output_manager_v1::Event::Finished=>{state.manager=None;if let Ok(mut active)=state.snapshot.lock(){*active=None;}},
            _=>{}
        }
    }
}
impl Dispatch<ZwlrOutputHeadV1,()> for Observer{
    wayland_client::event_created_child!(Observer,ZwlrOutputHeadV1,[
        zwlr_output_head_v1::EVT_MODE_OPCODE=>(ZwlrOutputModeV1,())
    ]);
    fn event(state:&mut Self,head:&ZwlrOutputHeadV1,event:zwlr_output_head_v1::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
        match event{
            zwlr_output_head_v1::Event::Finished=>{state.heads.remove(&head.id());},
            zwlr_output_head_v1::Event::Name{name}=>{
                if name.len()<=128&&!name.is_empty(){if let Some(row)=state.heads.get_mut(&head.id()){row.name=Some(name);}}
            },
            zwlr_output_head_v1::Event::Enabled{enabled}=>{
                if let Some(row)=state.heads.get_mut(&head.id()){row.enabled=Some(enabled!=0);}
            },
            _=>{}
        }
    }
}
impl Dispatch<ZwlrOutputModeV1,()> for Observer{
    fn event(_:&mut Self,_:&ZwlrOutputModeV1,_:zwlr_output_mode_v1::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){}
}
pub fn start()->ActiveOutputs{
    let snapshot=Arc::new(Mutex::new(None));
    let target=snapshot.clone();
    std::thread::spawn(move || {
        let Ok(connection)=Connection::connect_to_env()else{return;};
        let mut queue=connection.new_event_queue::<Observer>();
        let _registry=connection.display().get_registry(&queue.handle(),());
        let mut state=Observer{heads:HashMap::new(),snapshot:target.clone(),manager:None};
        // Initial registry roundtrip is off the GTK thread. No output
        // manager support means normal GDK enumeration remains in use.
        if queue.roundtrip(&mut state).is_ok(){
            while state.manager.is_some() {
                if queue.blocking_dispatch(&mut state).is_err(){break;}
            }
        }
        if let Ok(mut active)=target.lock(){*active=None;}
    });
    snapshot
}
