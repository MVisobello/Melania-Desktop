//! Compile/runtime-test entry point for the isolated S3 DMA-BUF helpers.
//! No native seat is opened and no client acceleration is claimed here.
#[path = "qemu_s3_dmabuf/client_transport.rs"]
mod client_transport;
#[path = "qemu_s3_dmabuf/scoped_global.rs"]
mod scoped_global;

fn main() {
    eprintln!("Compile-only fixture; no standalone seat or graphics operation");
    std::process::exit(78);
}

#[cfg(test)]
mod tests {
    use super::*;
    use smithay::{
        backend::allocator::dmabuf::Dmabuf,
        reexports::wayland_server::{backend::ClientData, protocol::wl_buffer::WlBuffer, Display},
        wayland::{buffer::BufferHandler, dmabuf::{DmabufGlobal, DmabufHandler, DmabufState, ImportNotifier}},
    };
    use std::{os::{fd::AsFd, unix::net::UnixStream}, sync::Arc};
    use wayland_protocols::wp::linux_dmabuf::zv1::client::{
        zwp_linux_buffer_params_v1, zwp_linux_dmabuf_v1,
    };

    use wayland_client::{
        protocol::{wl_buffer, wl_callback, wl_registry},
        Connection, Dispatch, EventQueue, QueueHandle,
    };

    #[derive(Default)]
    struct ObservedGlobals {
        dma: Vec<u32>,
        removed: Vec<u32>,
        barrier_done: bool,
        params_failed: u32,
    }

    impl Dispatch<wl_registry::WlRegistry, ()> for ObservedGlobals {
        fn event(
            state: &mut Self, _: &wl_registry::WlRegistry, event: wl_registry::Event,
            _: &(), _: &Connection, _: &QueueHandle<Self>,
        ) {
            match event {
                wl_registry::Event::Global {name, interface, ..}
                    if interface == "zwp_linux_dmabuf_v1" => state.dma.push(name),
                wl_registry::Event::GlobalRemove {name} => state.removed.push(name),
                _ => {}
            }
        }
    }

    impl Dispatch<wl_callback::WlCallback, ()> for ObservedGlobals {
        fn event(
            state: &mut Self, _: &wl_callback::WlCallback, _: wl_callback::Event,
            _: &(), _: &Connection, _: &QueueHandle<Self>,
        ) {
            state.barrier_done = true;
        }
    }

    impl Dispatch<zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1, ()> for ObservedGlobals {
        fn event(
            _: &mut Self, _: &zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1,
            _: zwp_linux_dmabuf_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>,
        ) {}
    }

    impl Dispatch<wl_buffer::WlBuffer, ()> for ObservedGlobals {
        fn event(_: &mut Self, _: &wl_buffer::WlBuffer, _: wl_buffer::Event,
                 _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    }

    impl Dispatch<zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, ()> for ObservedGlobals {
        fn event(state: &mut Self, _: &zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1,
                 event: zwp_linux_buffer_params_v1::Event, _: &(), _: &Connection,
                 _: &QueueHandle<Self>) {
            match event {
                zwp_linux_buffer_params_v1::Event::Failed => state.params_failed += 1,
                _ => panic!("stale params must not create a buffer"),
            }
        }

        wayland_client::event_created_child!(ObservedGlobals,
            zwp_linux_buffer_params_v1::ZwpLinuxBufferParamsV1, [0 => (wl_buffer::WlBuffer, ())]);
    }

    struct WirePeer {
        connection: Connection,
        queue: EventQueue<ObservedGlobals>,
        observed: ObservedGlobals,
        registry: wl_registry::WlRegistry,
    }

    impl WirePeer {
        fn new(socket: UnixStream) -> Self {
            let connection = Connection::from_socket(socket).unwrap();
            let queue = connection.new_event_queue();
            let registry = connection.display().get_registry(&queue.handle(), ());
            Self {connection, queue, observed: ObservedGlobals::default(), registry}
        }

        fn barrier_start(&mut self) {
            self.observed.barrier_done = false;
            self.connection.display().sync(&self.queue.handle(), ());
            self.connection.flush().unwrap();
        }

        fn consume_after_server_flush(&mut self) {
            self.queue.prepare_read().unwrap().read().unwrap();
            self.queue.dispatch_pending(&mut self.observed).unwrap();
            assert!(self.observed.barrier_done);
        }
    }


    #[derive(Debug)]
    struct PeerData;
    impl ClientData for PeerData {}

    struct TestDisplay(
        DmabufState,
        Vec<(DmabufGlobal, smithay::reexports::wayland_server::backend::ClientId)>,
    );
    smithay::delegate_dmabuf!(TestDisplay);

    impl BufferHandler for TestDisplay {
        fn buffer_destroyed(&mut self, _: &WlBuffer) {}
    }
    impl DmabufHandler for TestDisplay {
        fn dmabuf_state(&mut self) -> &mut DmabufState { &mut self.0 }
        fn dmabuf_imported(&mut self, global: &DmabufGlobal, _: Dmabuf, notifier: ImportNotifier) {
            self.1.push((global.clone(), notifier.client().expect("same live peer must be visible").id()));
            notifier.failed(); // deliberately no GPU import in this transport test
        }
    }

    #[test]
    fn smithay_filtered_global_uses_connection_not_local_process_identity() {
        let mut display = Display::<TestDisplay>::new().unwrap();
        let mut dh = display.handle();
        let (original, original_socket) = UnixStream::pair().unwrap();
        let (other, other_socket) = UnixStream::pair().unwrap();
        let original = dh.insert_client(original, Arc::new(PeerData)).unwrap();
        let other = dh.insert_client(other, Arc::new(PeerData)).unwrap();
        let compare = scoped_global::filter_client(original.id());
        assert!(compare(&original));
        assert!(!compare(&other)); // Same process, UID and GID; distinct client ID.
        let mut state = TestDisplay(DmabufState::new(), Vec::new());
        let global = state.0.create_global_with_filter::<TestDisplay, _>(
            &dh, scoped_global::fixture_formats(), compare);
        let mut authorised = WirePeer::new(original_socket);
        let mut foreign = WirePeer::new(other_socket);
        authorised.barrier_start();
        foreign.barrier_start();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        authorised.consume_after_server_flush();
        foreign.consume_after_server_flush();
        assert_eq!(authorised.observed.dma.len(), 1);
        assert!(foreign.observed.dma.is_empty());
        state.0.disable_global::<TestDisplay>(&dh, &global);
        authorised.barrier_start();
        foreign.barrier_start();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        authorised.consume_after_server_flush();
        foreign.consume_after_server_flush();
        assert_eq!(authorised.observed.removed, authorised.observed.dma);
        // The Wayland backend may broadcast a bare removal name to a
        // registry which never saw that name advertised. A numeric
        // removal is neither disclosure of format/feedback nor permission.
        assert!(foreign.observed.dma.is_empty());
        assert!(foreign.observed.removed.iter().all(|n| authorised.observed.dma.contains(n)));
        state.0.destroy_global::<TestDisplay>(&dh, global);
    }

    #[test]
    fn unrelated_client_cannot_bind_by_guessing_an_existing_global_name() {
        let mut display = Display::<TestDisplay>::new().unwrap();
        let mut dh = display.handle();
        let (original, original_socket) = UnixStream::pair().unwrap();
        let (other, other_socket) = UnixStream::pair().unwrap();
        let original = dh.insert_client(original, Arc::new(PeerData)).unwrap();
        dh.insert_client(other, Arc::new(PeerData)).unwrap();
        let mut state = TestDisplay(DmabufState::new(), Vec::new());
        let global = state.0.create_global_with_filter::<TestDisplay, _>(
            &dh, scoped_global::fixture_formats(), scoped_global::filter_client(original.id()));
        let mut authorised = WirePeer::new(original_socket);
        let mut foreign = WirePeer::new(other_socket);
        authorised.barrier_start();
        foreign.barrier_start();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        authorised.consume_after_server_flush();
        foreign.consume_after_server_flush();
        let name = authorised.observed.dma[0];
        assert!(foreign.observed.dma.is_empty());
        let _good: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 =
            authorised.registry.bind(name, 3, &authorised.queue.handle(), ());
        let _bad: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 =
            foreign.registry.bind(name, 3, &foreign.queue.handle(), ());
        authorised.barrier_start();
        foreign.barrier_start();
        display.dispatch_clients(&mut state).unwrap();
        display.flush_clients().unwrap();
        authorised.consume_after_server_flush();
        let _ = foreign.queue.prepare_read().unwrap().read();
        let _ = foreign.queue.dispatch_pending(&mut foreign.observed);
        assert!(foreign.connection.protocol_error().is_some(), "unrelated bind was not rejected by Wayland");
        assert!(!foreign.observed.barrier_done);
        state.0.disable_global::<TestDisplay>(&dh, &global);
        state.0.destroy_global::<TestDisplay>(&dh, global);
    }

    #[test]
    fn disabled_global_bound_old_params_fail_without_losing_original_connection() {
        let mut display = Display::<TestDisplay>::new().unwrap();
        let mut dh = display.handle();
        let (original, client_socket) = UnixStream::pair().unwrap();
        let original = dh.insert_client(original, Arc::new(PeerData)).unwrap();
        let mut state = TestDisplay(DmabufState::new(), Vec::new());
        let global = state.0.create_global_with_filter::<TestDisplay, _>(
            &dh, scoped_global::fixture_formats(), scoped_global::filter_client(original.id()));
        let mut owner = WirePeer::new(client_socket);
        fn roundtrip(owner: &mut WirePeer, display: &mut Display<TestDisplay>, state: &mut TestDisplay) {
            owner.barrier_start();
            display.dispatch_clients(state).unwrap();
            display.flush_clients().unwrap();
            owner.consume_after_server_flush();
        }
        roundtrip(&mut owner, &mut display, &mut state);
        let name = owner.observed.dma[0];
        let bound: zwp_linux_dmabuf_v1::ZwpLinuxDmabufV1 =
            owner.registry.bind(name, 3, &owner.queue.handle(), ());
        let params = bound.create_params(&owner.queue.handle(), ());
        // This anonymous regular test file is only for well-formed planes
        // metadata on the wire. The fake importer must never claim a GPU
        // import or allocate a wl_buffer from this backing.
        let path = std::env::temp_dir().join(format!("melania-s3-stale-{}", std::process::id()));
        let file = std::fs::OpenOptions::new().read(true).write(true).create_new(true).open(&path).unwrap();
        std::fs::remove_file(path).unwrap();
        file.set_len(360 * 224 * 4).unwrap();
        params.add(file.as_fd(), 0, 0, 360 * 4, 0, 0);
        roundtrip(&mut owner, &mut display, &mut state);
        assert!(state.1.is_empty());
        state.0.disable_global::<TestDisplay>(&dh, &global);
        roundtrip(&mut owner, &mut display, &mut state);
        assert_eq!(owner.observed.removed, [name]);
        client_transport::FixtureImage::create(&params);
        roundtrip(&mut owner, &mut display, &mut state);
        assert_eq!(owner.observed.params_failed, 1);
        assert_eq!(state.1, [(global.clone(), original.id())]);
        assert!(owner.connection.protocol_error().is_none());
        params.destroy();
        bound.destroy();
        roundtrip(&mut owner, &mut display, &mut state);
        state.0.destroy_global::<TestDisplay>(&dh, global);
    }

    #[test]
    fn graphics_client_refuses_allocation_without_explicit_fixture_opt_in() {
        // CI scrubs the fixture environment and has no access to a physical
        // seat. This test never attempts to open the GPU.
        assert_ne!(std::env::var("MELANIA_QEMU_S3_DMABUF_CLIENT").as_deref(), Ok("YES_DISPOSABLE_QEMU"));
        assert!(matches!(client_transport::FixtureImage::for_authenticated_right_redraw(),
            Err(error) if error.to_string().contains("explicit disposable QEMU")));
    }
}
