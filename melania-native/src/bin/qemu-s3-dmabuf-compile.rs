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
    use std::{os::unix::net::UnixStream, sync::Arc};

    use wayland_client::{
        protocol::{wl_callback, wl_registry},
        Connection, Dispatch, EventQueue, QueueHandle,
    };

    #[derive(Default)]
    struct ObservedGlobals {
        dma: Vec<u32>,
        removed: Vec<u32>,
        barrier_done: bool,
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

    struct WirePeer {
        connection: Connection,
        queue: EventQueue<ObservedGlobals>,
        observed: ObservedGlobals,
        _registry: wl_registry::WlRegistry,
    }

    impl WirePeer {
        fn new(socket: UnixStream) -> Self {
            let connection = Connection::from_socket(socket).unwrap();
            let queue = connection.new_event_queue();
            let registry = connection.display().get_registry(&queue.handle(), ());
            Self {connection, queue, observed: ObservedGlobals::default(), _registry: registry}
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

    struct TestDisplay(DmabufState);
    smithay::delegate_dmabuf!(TestDisplay);

    impl BufferHandler for TestDisplay {
        fn buffer_destroyed(&mut self, _: &WlBuffer) {}
    }
    impl DmabufHandler for TestDisplay {
        fn dmabuf_state(&mut self) -> &mut DmabufState { &mut self.0 }
        fn dmabuf_imported(&mut self, _: &DmabufGlobal, _: Dmabuf, notifier: ImportNotifier) {
            notifier.failed(); // never import or claim rendering in this test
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
        let mut state = TestDisplay(DmabufState::new());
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
        assert!(foreign.observed.removed.is_empty());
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
