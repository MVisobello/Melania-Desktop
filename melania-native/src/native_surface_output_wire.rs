//! Wayland publication of confirmed output membership. No global is
//! registered here: the session must first be able to render the scale and
//! viewport it advertises.
use crate::output_scale::SurfaceOutputAssignment;
use smithay::{
    output::Output,
    reexports::wayland_server::{protocol::wl_surface::WlSurface,Resource},
    wayland::{compositor::with_states,fractional_scale::with_fractional_scale},
};
use std::collections::BTreeMap;

#[derive(Default)]
pub struct NativeSurfaceOutputs {
    confirmed:SurfaceOutputAssignment,
}

impl NativeSurfaceOutputs {
    pub fn confirmed(&self)->&SurfaceOutputAssignment {&self.confirmed}

    /// Must be called by the session on the event-loop thread *after* the
    /// scene generation and all its affected output receipts are confirmed.
    /// On hot-unplug keep the old Output object until leave has been sent.
    /// If there is no preferred head, preserve the last scale object value;
    /// there is no valid offscreen scale or synthetic output.
    pub fn publish_confirmed(
        &mut self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,
        next:SurfaceOutputAssignment,
    )->Result<(),&'static str> {
        self.validate_assignment(surface,outputs,&next)?;
        self.emit_assignment(surface,outputs,next);
        Ok(())
    }

    fn validate_assignment(
        &self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,next:&SurfaceOutputAssignment,
    )->Result<(),&'static str> {
        if !surface.is_alive() {return Err("cannot publish output assignment for a dead surface");}
        if next.entered.windows(2).any(|pair|pair[0]>=pair[1]) ||
            next.preferred.map_or(!next.entered.is_empty(),|(id,_)|!next.entered.contains(&id)) ||
            self.confirmed.entered.iter().chain(&next.entered).any(|id|!outputs.contains_key(id)) {
            return Err("output assignment does not match the live protocol inventory");
        }
        Ok(())
    }

    fn emit_assignment(
        &mut self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,next:SurfaceOutputAssignment,
    ) {
        for id in self.confirmed.entered.iter().filter(|id|!next.entered.contains(id)) {
            outputs[id].leave(surface);
        }
        for id in next.entered.iter().filter(|id|!self.confirmed.entered.contains(id)) {
            outputs[id].enter(surface);
        }
        if let Some((_,scale))=next.preferred {
            // Smithay deduplicates numeric hints, even when the surface
            // leaves both outputs and later reenters at the same scale.
            with_states(surface,|states|with_fractional_scale(states,|data|
                data.set_preferred_scale(f64::from(scale.numerator())/120.0)));
        }
        self.confirmed=next;
    }
}

/// Validate every affected surface before emitting any leave/enter event.
/// The caller supplies the complete confirmed scene on the Wayland thread,
/// after the surviving renderer receipt, with the old Output still alive.
/// On success the caller can then remove the retired wl_output global.
/// On failure it must keep that global and all old surface assignments.
pub fn publish_confirmed_withdrawal(
    retiring:u32,outputs:&BTreeMap<u32,Output>,
    updates:&mut [(&WlSurface,&mut NativeSurfaceOutputs,SurfaceOutputAssignment)],
)->Result<(),&'static str> {
    if !outputs.contains_key(&retiring) {return Err("withdrawn protocol output is not registered");}
    let mut seen=Vec::with_capacity(updates.len());
    for (surface,routing,next) in updates.iter() {
        let id=surface.id();
        if seen.contains(&id) || next.entered.contains(&retiring) {
            return Err("duplicate surface or retiring output in confirmed withdrawal");
        }
        seen.push(id);
        routing.validate_assignment(surface,outputs,next)?;
    }
    for (surface,routing,next) in updates.iter_mut() {
        routing.emit_assignment(surface,outputs,std::mem::take(next));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
    use smithay::output::{Mode,PhysicalProperties,Scale,Subpixel};
    use smithay::reexports::wayland_server::{
        backend::ClientData,protocol::wl_buffer,Client,Display,
    };
    use smithay::wayland::{
        buffer::BufferHandler,
        compositor::{BufferAssignment,CompositorClientState,CompositorHandler,CompositorState,SurfaceAttributes},
        fractional_scale::{FractionalScaleHandler,FractionalScaleManagerState},
        output::{OutputHandler,OutputManagerState},
        shm::{with_buffer_contents,ShmHandler,ShmState},
        viewporter::{ViewportCachedState,ViewporterState},
    };
    use std::{io::Write,os::{fd::AsFd,unix::net::UnixStream},
        sync::{mpsc,Arc},thread,time::{Duration,Instant}};
    use wayland_client::{Connection,Dispatch,QueueHandle,delegate_noop,
        protocol::{wl_buffer as client_buffer,wl_compositor,wl_output,wl_registry,
            wl_shm,wl_shm_pool,wl_surface}};
    use wayland_protocols::wp::{
        fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as manager,wp_fractional_scale_v1 as scale},
        viewporter::client::{wp_viewport,wp_viewporter},
    };

    #[derive(Default)]
    struct ClientState(CompositorClientState);
    impl ClientData for ClientState {}

    type ViewportCommit=((i32,i32),Option<(i32,i32)>,i32,bool);

    struct Server {
        compositor:CompositorState,
        _manager:FractionalScaleManagerState,
        _viewporter:ViewporterState,
        shm:ShmState,
        surface:Option<WlSurface>,
        commits:Vec<ViewportCommit>,
    }
    impl CompositorHandler for Server {
        fn compositor_state(&mut self)->&mut CompositorState {&mut self.compositor}
        fn client_compositor_state<'a>(&self,client:&'a Client)->&'a CompositorClientState {
            &client.get_data::<ClientState>().expect("private client").0
        }
        fn new_surface(&mut self,surface:&WlSurface) {self.surface=Some(surface.clone());}
        fn commit(&mut self,surface:&WlSurface) {
            let (buffer,buffer_scale,viewport)=with_states(surface,|states| {
                let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                let attrs=attrs.current();
                (attrs.buffer.take(),attrs.buffer_scale,viewport)
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=buffer {
                let px=with_buffer_contents(&buffer,|_,_,meta|(meta.width,meta.height))
                    .expect("real SHM buffer");
                self.commits.push((px,viewport.dst.map(|dst|(dst.w,dst.h)),
                    buffer_scale,viewport.src.is_none()));
                buffer.release();
            }
        }
    }
    impl BufferHandler for Server {
        fn buffer_destroyed(&mut self,_:&wl_buffer::WlBuffer) {}
    }
    impl ShmHandler for Server {
        fn shm_state(&self)->&ShmState {&self.shm}
    }
    impl FractionalScaleHandler for Server {}
    impl OutputHandler for Server {}
    smithay::delegate_compositor!(Server);
    smithay::delegate_output!(Server);
    smithay::delegate_fractional_scale!(Server);
    smithay::delegate_viewporter!(Server);
    smithay::delegate_shm!(Server);

    #[derive(Default)]
    struct WireClient {
        compositor:Option<wl_compositor::WlCompositor>,
        manager:Option<manager::WpFractionalScaleManagerV1>,
        viewporter:Option<wp_viewporter::WpViewporter>,
        shm:Option<wl_shm::WlShm>,
        outputs:Vec<(wl_output::WlOutput,Option<u32>,u32)>,
        events:Vec<WireEvent>,
        releases:usize,
    }
    #[derive(Debug,PartialEq,Eq)]
    enum WireEvent{Enter(u32),Leave(u32),Preferred(u32),Removed(u32)}
    impl Dispatch<wl_registry::WlRegistry,()> for WireClient {
        fn event(s:&mut Self,r:&wl_registry::WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>) {
            if let wl_registry::Event::Global{name,interface,version}=e {
                match interface.as_str() {
                    "wl_compositor"=>s.compositor=Some(r.bind(name,version.min(4),q,())),
                    "wp_fractional_scale_manager_v1"=>s.manager=Some(r.bind(name,1,q,())),
                    "wp_viewporter"=>s.viewporter=Some(r.bind(name,1,q,())),
                    "wl_shm"=>s.shm=Some(r.bind(name,1,q,())),
                    "wl_output"=>s.outputs.push((r.bind(name,version.min(4),q,()),None,name)),
                    _=>{},
                }
            } else if let wl_registry::Event::GlobalRemove{name}=e {
                if let Some((_,Some(id),_))=s.outputs.iter().find(|(_,_,global)|*global==name) {
                    s.events.push(WireEvent::Removed(*id));
                }
            }
        }
    }
    delegate_noop!(WireClient: ignore wl_compositor::WlCompositor);
    impl Dispatch<wl_output::WlOutput,()> for WireClient {
        fn event(s:&mut Self,o:&wl_output::WlOutput,e:wl_output::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if let wl_output::Event::Name{name}=e {
                let id=name.strip_prefix("MELANIA-SCALE-").unwrap().parse().unwrap();
                s.outputs.iter_mut().find(|(output,_,_)|output==o).unwrap().1=Some(id);
            }
        }
    }
    delegate_noop!(WireClient: ignore wl_shm::WlShm);
    delegate_noop!(WireClient: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(WireClient: ignore manager::WpFractionalScaleManagerV1);
    delegate_noop!(WireClient: ignore wp_viewporter::WpViewporter);
    delegate_noop!(WireClient: ignore wp_viewport::WpViewport);
    impl Dispatch<client_buffer::WlBuffer,()> for WireClient {
        fn event(s:&mut Self,_:&client_buffer::WlBuffer,e:client_buffer::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if matches!(e,client_buffer::Event::Release) {s.releases+=1;}
        }
    }
    impl Dispatch<wl_surface::WlSurface,()> for WireClient {
        fn event(s:&mut Self,_:&wl_surface::WlSurface,e:wl_surface::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            let id=|output:&wl_output::WlOutput|
                s.outputs.iter().find(|(o,_,_)|o==output).and_then(|(_,id,_)|*id)
                    .expect("known output name");
            let event=match e {
                wl_surface::Event::Enter{output}=>WireEvent::Enter(id(&output)),
                wl_surface::Event::Leave{output}=>WireEvent::Leave(id(&output)),
                _=>return,
            };
            s.events.push(event);
        }
    }
    impl Dispatch<scale::WpFractionalScaleV1,()> for WireClient {
        fn event(s:&mut Self,_:&scale::WpFractionalScaleV1,e:scale::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if let scale::Event::PreferredScale{scale}=e {s.events.push(WireEvent::Preferred(scale));}
        }
    }

    enum Command{Move(i32),Withdraw,Reconnect,ReportCommits,Stop}

    // Wire test, not a graphics test. The enclosing native KMS fixture
    // separately proves that these two scales can be drawn and presented.
    #[test]
    fn native_fractional_scale_wire_switches_outputs_and_commits_shm_viewport() {
        let (socket,client_socket)=UnixStream::pair().unwrap();
        let (commands,rx)=mpsc::channel();
        let (response,replies)=mpsc::channel();
        let start=thread::spawn(move || {
            let mut display=Display::<Server>::new().unwrap();
            let mut handle=display.handle();
            let _output_manager=OutputManagerState::new_with_xdg_output::<Server>(&handle);
            let mut state=Server {
                compositor:CompositorState::new::<Server>(&handle),
                _manager:FractionalScaleManagerState::new::<Server>(&handle),
                _viewporter:ViewporterState::new::<Server>(&handle),
                shm:ShmState::new::<Server>(&handle,Vec::new()),
                surface:None,commits:Vec::new(),
            };
            let mut outputs=BTreeMap::new();
            let mut globals=BTreeMap::new();
            let mut geometry=Vec::new();
            let make_output=|id:u32,x:i32,w:i32,h:i32,units:u32| {
                let output=Output::new(format!("MELANIA-SCALE-{id}"),PhysicalProperties{
                    size:(0,0).into(),subpixel:Subpixel::Unknown,
                    make:"Melania".into(),model:"Wayland test output".into(),
                });
                let mode=Mode{size:(w,h).into(),refresh:60_000};
                output.change_current_state(Some(mode),None,Some(Scale::Fractional(f64::from(units)/120.0)),Some((x,0).into()));
                output.set_preferred(mode);
                (output,ScaledOutput{id,logical_x:x,logical_y:0,
                    physical_width:w as u32,physical_height:h as u32,
                    scale:OutputScale120::new(units).unwrap()})
            };
            for (id,x,w,h,units) in [(1,0,800,600,120),(2,800,1200,900,180)] {
                let (output,rect)=make_output(id,x,w,h,units);
                globals.insert(id,output.create_global::<Server>(&handle));
                outputs.insert(id,output);
                geometry.push(rect);
            }
            let mut layout=ScaledDesktopLayout::default();
            layout.reconfigure(geometry).unwrap();
            let mut routing=NativeSurfaceOutputs::default();
            handle.insert_client(socket,Arc::new(ClientState::default())).unwrap();
            let deadline=Instant::now()+Duration::from_secs(8);
            while Instant::now()<deadline {
                display.dispatch_clients(&mut state).unwrap();
                match rx.try_recv() {
                    Ok(Command::Move(x))=>{
                        let next=layout.surface_output_assignment(x,10,160,100,
                            routing.confirmed().preferred.map(|(id,_)|id));
                        routing.publish_confirmed(state.surface.as_ref().unwrap(),&outputs,next).unwrap();
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::Withdraw)=>{
                        let surface=state.surface.as_ref().unwrap();
                        let rejected=routing.confirmed().clone();
                        assert!(publish_confirmed_withdrawal(2,&outputs,&mut [
                            (surface,&mut routing,rejected)
                        ]).is_err());
                        assert_eq!(routing.confirmed().entered,vec![2]);
                        layout.reconfigure(vec![make_output(1,0,800,600,120).1]).unwrap();
                        let next=layout.surface_output_assignment(640,10,160,100,None);
                        publish_confirmed_withdrawal(2,&outputs,&mut [
                            (surface,&mut routing,next)
                        ]).unwrap();
                        // Same socket and surface; remove only after the
                        // original wl_output object has emitted leave.
                        handle.remove_global::<Server>(globals.remove(&2).unwrap());
                        outputs.remove(&2).unwrap();
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::Reconnect)=>{
                        let (output,right)=make_output(2,800,1200,900,180);
                        globals.insert(2,output.create_global::<Server>(&handle));
                        outputs.insert(2,output);
                        layout.reconfigure(vec![make_output(1,0,800,600,120).1,right]).unwrap();
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::ReportCommits)=>{response.send(state.commits.clone()).unwrap();},
                    Ok(Command::Stop)|Err(mpsc::TryRecvError::Disconnected)=>return,
                    Err(mpsc::TryRecvError::Empty)=>{},
                }
                display.flush_clients().unwrap();
                thread::sleep(Duration::from_millis(2));
            }
            panic!("native fractional-scale test server timed out");
        });
        let conn=Connection::from_socket(client_socket).unwrap();
        let mut queue=conn.new_event_queue();
        let q=queue.handle();
        let _registry=conn.display().get_registry(&q,());
        let mut client=WireClient::default();
        queue.roundtrip(&mut client).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(client.outputs.len(),2);
        let surface=client.compositor.as_ref().unwrap().create_surface(&q,());
        let _scale=client.manager.as_ref().unwrap().get_fractional_scale(&surface,&q,());
        let viewport=client.viewporter.as_ref().unwrap().get_viewport(&surface,&q,());
        queue.roundtrip(&mut client).unwrap();
        assert!(client.events.is_empty());
        use WireEvent::{Enter,Leave,Preferred};
        for (x,wanted) in [
            (100,vec![Enter(1),Preferred(120)]),
            (720,vec![Enter(2)]), // exact 80/80 tie: keep the current scale
            (810,vec![Leave(1),Preferred(180)]),
            (1700,vec![Leave(2)]), // offscreen, no fake scale
            (810,vec![Enter(2)]), // no duplicate fractional-scale event
        ] {
            commands.send(Command::Move(x)).unwrap();
            replies.recv_timeout(Duration::from_secs(2)).unwrap();
            queue.roundtrip(&mut client).unwrap();
            assert_eq!(std::mem::take(&mut client.events),wanted);
        }

        // Send a real Wayland SHM buffer and a distinct logical destination.
        // Match the received 150% recommendation; leave buffer_scale=1.
        let (w,h)=(240,150);
        let bytes=w*h*4;
        let mut file=std::fs::File::from(
            smithay::reexports::rustix::fs::memfd_create(c"melania-scale-test",
                smithay::reexports::rustix::fs::MemfdFlags::CLOEXEC).unwrap());
        file.write_all(&vec![0u8;bytes as usize]).unwrap();
        let pool=client.shm.as_ref().unwrap().create_pool(file.as_fd(),bytes,&q,());
        let buffer=pool.create_buffer(0,w,h,w*4,wl_shm::Format::Xrgb8888,&q,());
        viewport.set_destination(160,100);
        surface.set_buffer_scale(1);
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,w,h);
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        commands.send(Command::ReportCommits).unwrap();
        assert_eq!(replies.recv_timeout(Duration::from_secs(2)).unwrap(),
            vec![((240,150),Some((160,100)),1,true)]);
        assert_eq!(client.releases,1);
        commands.send(Command::Withdraw).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(std::mem::take(&mut client.events),
            vec![Leave(2),Enter(1),Preferred(120),WireEvent::Removed(2)]);
        commands.send(Command::Reconnect).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(client.events.is_empty());
        assert_eq!(client.outputs.len(),3);
        assert_ne!(client.outputs[1].0,client.outputs[2].0);
        commands.send(Command::Move(810)).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(std::mem::take(&mut client.events),vec![Leave(1),Enter(2),Preferred(180)]);
        // The socket has not reconnected: the original SHM objects and
        // surface can commit again after the new output global arrives.
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,w,h);
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        commands.send(Command::ReportCommits).unwrap();
        assert_eq!(replies.recv_timeout(Duration::from_secs(2)).unwrap().len(),2);
        assert_eq!(client.releases,2);
        commands.send(Command::Stop).unwrap();
        start.join().unwrap();
    }
}
