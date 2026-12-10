//! Private original-client Wayland wire; neither DRM authority nor a timer.
#[allow(dead_code,non_camel_case_types,unused_unsafe,unused_variables,unused_imports)]
pub mod client {
    use wayland_client;
    use wayland_client::protocol::*;
    pub mod __interfaces {
        use wayland_client::protocol::__interfaces::*;
        use wayland_client::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("protocol/melania-qemu-retained-observer-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_client_code!("protocol/melania-qemu-retained-observer-v1.xml");
}
#[allow(dead_code,non_camel_case_types,unused_unsafe,unused_variables,unused_imports)]
pub mod server {
    use wayland_server;
    use wayland_server::protocol::*;
    pub mod __interfaces {
        use wayland_server::protocol::__interfaces::*;
        use wayland_server::backend as wayland_backend;
        wayland_scanner::generate_interfaces!("protocol/melania-qemu-retained-observer-v1.xml");
    }
    use self::__interfaces::*;
    wayland_scanner::generate_server_code!("protocol/melania-qemu-retained-observer-v1.xml");
}

pub const fn split(cookie:u64)->(u32,u32) {((cookie>>32) as u32,cookie as u32)}
pub const fn join(high:u32,low:u32)->u64 {((high as u64)<<32)|(low as u64)}

#[derive(Debug,Default)]
pub struct ObservationOrder {
    pending:Option<(u64,i32)>,
    last_cookie:u64,
    last_done:u32,
    accepted:u8,
}

impl ObservationOrder {
    pub fn challenge(&mut self,cookie:u64,refresh:i32)->Result<(),&'static str>{
        let expected=match self.accepted {0=>74993,1=>60004,_=>0};
        if expected==0 || refresh!=expected || cookie<=self.last_cookie || self.pending.is_some() {
            return Err("retained wire challenge is not one ordered exact selected mode leg");
        }
        self.pending=Some((cookie,refresh));
        Ok(())
    }

    pub fn observe(&mut self,cookie:u64,refresh:i32,done:u32)->Result<(),&'static str>{
        if self.pending!=Some((cookie,refresh)) || done<=self.last_done {
            return Err("retained wire reported a stale or unexpected wl_output.done");
        }
        self.pending=None;
        self.last_cookie=cookie;
        self.last_done=done;
        self.accepted+=1;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn original_wire_order_rejects_replayed_done_wrong_rate_and_early_reverse(){
    let mut order=ObservationOrder::default();
    let candidate=(1u64<<40)|1;
    let reverse=candidate+1;
    assert_eq!(join(split(candidate).0,split(candidate).1),candidate);
    assert!(order.challenge(candidate,60004).is_err());
    order.challenge(candidate,74993).unwrap();
    assert!(order.challenge(reverse,60004).is_err());
    assert!(order.observe(candidate,60004,3).is_err());
    order.observe(candidate,74993,3).unwrap();
    order.challenge(reverse,60004).unwrap();
    assert!(order.observe(reverse,60004,3).is_err());
    order.observe(reverse,60004,4).unwrap();
    assert!(order.challenge(reverse+1,74993).is_err());
}

#[cfg(test)]
#[test]
fn original_wire_order_advertises_the_real_protocol_only_on_the_original_connection(){
    use self::{client::melania_qemu_retained_observer_v1 as c,
        server::melania_qemu_retained_observer_v1 as s};
    use wayland_client::{Connection,QueueHandle,protocol::wl_registry};
    use wayland_server::{backend::ClientId,Client,DataInit,Display,DisplayHandle,GlobalDispatch,New};
    use std::{os::unix::net::UnixStream,sync::Arc,time::{Duration,Instant}};

    struct Host;
    impl GlobalDispatch<s::MelaniaQemuRetainedObserverV1,ClientId> for Host {
        fn can_view(client:Client,expected:&ClientId)->bool{&client.id()==expected}
        fn bind(_:&mut Self,_:&DisplayHandle,client:&Client,object:New<s::MelaniaQemuRetainedObserverV1>,
            expected:&ClientId,init:&mut DataInit<'_,Self>){
            assert_eq!(&client.id(),expected);
            init.init(object,()).ready();
        }
    }
    impl wayland_server::Dispatch<s::MelaniaQemuRetainedObserverV1,()> for Host {
        fn request(_:&mut Self,_:&Client,_:&s::MelaniaQemuRetainedObserverV1,_:s::Request,
            _:&(),_:&DisplayHandle,_:&mut DataInit<'_,Self>){panic!("unexpected request");}
    }
    #[derive(Default)]
    struct App { bound:u8,ready:u8 }
    impl wayland_client::Dispatch<wl_registry::WlRegistry,()> for App {
        fn event(app:&mut Self,reg:&wl_registry::WlRegistry,event:wl_registry::Event,
            _:&(),_:&Connection,qh:&QueueHandle<Self>){
            if let wl_registry::Event::Global{name,interface,version}=event {
                if interface=="melania_qemu_retained_observer_v1" {
                    assert_eq!(version,1);
                    let _:c::MelaniaQemuRetainedObserverV1=reg.bind(name,1,qh,());
                    app.bound+=1;
                }
            }
        }
    }
    impl wayland_client::Dispatch<c::MelaniaQemuRetainedObserverV1,()> for App {
        fn event(app:&mut Self,_:&c::MelaniaQemuRetainedObserverV1,event:c::Event,
            _:&(),_:&Connection,_:&QueueHandle<Self>){
            assert!(matches!(event,c::Event::Ready));
            app.ready+=1;
        }
    }

    let (a,wa)=UnixStream::pair().unwrap();
    let (b,wb)=UnixStream::pair().unwrap();
    let mut display=Display::<Host>::new().unwrap();
    let mut handle=display.handle();
    let admitted=handle.insert_client(wa,Arc::new(())).unwrap();
    let other=handle.insert_client(wb,Arc::new(())).unwrap();
    assert_ne!(admitted.id(),other.id()); // both sockets belong to this same process
    handle.create_global::<Host,s::MelaniaQemuRetainedObserverV1,_>(1,admitted.id());
    let worker=std::thread::spawn(move||{
        let deadline=Instant::now()+Duration::from_secs(2);
        while Instant::now()<deadline {
            display.dispatch_clients(&mut Host).unwrap();
            display.flush_clients().unwrap();
            std::thread::sleep(Duration::from_millis(2));
        }
    });
    let connect=|sock|{
        let conn=Connection::from_socket(sock).unwrap();
        let mut queue=conn.new_event_queue::<App>();
        let _registry=conn.display().get_registry(&queue.handle(),());
        let mut app=App::default();
        for _ in 0..2 {queue.roundtrip(&mut app).unwrap();}
        (app.bound,app.ready)
    };
    assert_eq!(connect(a),(1,1));
    assert_eq!(connect(b),(0,0));
    worker.join().unwrap();
}
