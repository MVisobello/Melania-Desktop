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
        let display = Display::<TestDisplay>::new().unwrap();
        let mut dh = display.handle();
        let (original, _original_socket) = UnixStream::pair().unwrap();
        let (other, _other_socket) = UnixStream::pair().unwrap();
        let original = dh.insert_client(original, Arc::new(PeerData)).unwrap();
        let other = dh.insert_client(other, Arc::new(PeerData)).unwrap();
        let compare = scoped_global::filter_client(original.id());
        assert!(compare(&original));
        assert!(!compare(&other)); // Same process, UID and GID; distinct client ID.
        let mut state = TestDisplay(DmabufState::new());
        let global = state.0.create_global_with_filter::<TestDisplay, _>(
            &dh, scoped_global::fixture_formats(), compare);
        state.0.disable_global::<TestDisplay>(&dh, &global);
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
