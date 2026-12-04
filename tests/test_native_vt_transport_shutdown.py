"""Fail-closed compositor VT pause must interrupt real KMS frame transport.

This static contract supplements existing Rust socket-pair shutdown tests.
It does not claim a physical VT switch or production DRM re-acquisition.
"""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
WORKER=(ROOT/"melania-native/src/continuous_kms_stream.rs").read_text()
GUARD=(ROOT/"melania-native/src/native_presentation_guard.rs").read_text()

class NativeVtTransportShutdown(unittest.TestCase):
    def test_pause_stops_kms_transport_before_input_suspend(self):
        start=BRIDGE.index("SessionEvent::PauseSession=>{")
        end=BRIDGE.index("SessionEvent::ActivateSession=>{",start)
        pause=BRIDGE[start:end]
        for expected in (
            "state.native_presentation_guard.revoke();",
            "state.continuous_worker.take();",
            "state.continuous_inflight.take();",
            "state.continuous_presentation_token.take();",
            "state.continuous_pending=None;",
            "context.suspend();",
        ):
            self.assertIn(expected,pause)
        self.assertLess(pause.index("state.native_presentation_guard.revoke();"),
                        pause.index("state.continuous_worker.take();"))
        self.assertLess(pause.index("state.continuous_worker.take();"),
                        pause.index("context.suspend();"))

    def test_failed_libinput_resume_cannot_reuse_old_dma_frame(self):
        start=BRIDGE.index("if context.resume().is_err()")
        end=BRIDGE.index("return;",start)
        recovery=BRIDGE[start:end]
        self.assertIn("state.native_presentation_guard.revoke();",recovery)
        self.assertIn("state.continuous_worker.take();",recovery)
        self.assertIn("state.continuous_inflight.take();",recovery)
        self.assertIn("state.continuous_presentation_token.take();",recovery)
        self.assertIn("state.lifecycle.on_session(SessionEvent::PauseSession);",recovery)
        self.assertIn("state.continuous_redraw.set_seat_active(false);",recovery)

    def test_sigterm_pumps_real_seat_events_before_accepting_a_final_ack(self):
        shutdown = BRIDGE.split("if persistent_kms && shutdown_flag.load(Ordering::Relaxed) {", 1)[1]
        quiesce = shutdown.split("MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT", 1)[0]
        self.assertNotIn("display.dispatch_clients", quiesce)
        self.assertNotIn("listener.accept", quiesce)
        ordered = (
            "state.persistent_shutdown_requested=true;",
            "events.dispatch(Some(Duration::ZERO), &mut state)?;",
            "verify_live_presentation(&mut state, integrated_drm.as_ref())?;",
            "if state.continuous_inflight.is_none()",
            "state.poll_continuous_kms()?",
        )
        offsets = [quiesce.index(marker) for marker in ordered]
        self.assertEqual(offsets, sorted(offsets))
        lease = BRIDGE.split("fn verify_live_presentation(", 1)[1].split("pub fn run()", 1)[0]
        self.assertIn("state.native_presentation_guard.permanently_revoked()", lease)
        self.assertIn("owner.live_fd()", lease)
        self.assertIn("revoke_client_dmabuf_gpu(state)", lease)
        input_handler = BRIDGE.split("fn handle_input(", 1)[1].split("match event", 1)[0]
        self.assertIn("if state.persistent_stop_pending() {return;}", input_handler)

    def test_signal_closes_work_admission_before_the_outer_drain_phase(self):
        stop = BRIDGE.split("fn persistent_stop_pending(", 1)[1].split(
            "fn try_submit_continuous_frame(", 1)[0]
        self.assertIn("self.persistent_shutdown_signal.load", stop)
        self.assertIn("persistent_shutdown_signal:Arc::clone(&shutdown_flag)", BRIDGE)
        self.assertIn("signal_hook::flag::register(signal,shutdown_flag.clone())", BRIDGE)
        submit = BRIDGE.split("fn try_submit_continuous_frame(", 1)[1].split(
            "fn poll_continuous_kms(", 1)[0]
        self.assertLess(submit.index("self.persistent_stop_pending()"),
                        submit.index("self.continuous_redraw.next_frame()"))
        dispatch = BRIDGE.split("events.dispatch(Some(Duration::from_millis(12)),&mut state)?;", 1)[1]
        self.assertLess(dispatch.index("if state.persistent_stop_pending() {break;}"),
                        dispatch.index("listener.accept()?"))
        clients = dispatch.split("display.dispatch_clients(&mut state)?;", 1)[1]
        self.assertLess(clients.index("if state.persistent_stop_pending() {break;}"),
                        clients.index("state.poll_explicit_acquires()?"))

    def test_stopped_worker_has_no_live_socket_or_stale_callback(self):
        self.assertIn("impl Drop for ContinuousKmsWorker",WORKER)
        self.assertIn("self.shutdown.shutdown(Shutdown::Both)",WORKER)
        self.assertIn("worker.join()",WORKER)
        self.assertIn("self.sender.take();",WORKER)
        self.assertIn("Err(TrySendError::Disconnected(job))",WORKER)
        self.assertIn("pub fn permanently_revoked(&self)->bool",GUARD)
        self.assertIn("if state.native_presentation_guard.permanently_revoked()",BRIDGE)
        self.assertIn("if integrated_kms && run_result.is_err()",BRIDGE)
        start=BRIDGE.index("if integrated_kms && run_result.is_err()")
        cleanup=BRIDGE[start:]
        self.assertLess(cleanup.index("state.continuous_worker.take()"),
                        cleanup.index("join.join()"))
        self.assertLess(cleanup.index("join.join()"),
                        cleanup.index("owner.release()"))
        self.assertIn("MELANIA_NATIVE_SESSION_READY=false",BRIDGE)

if __name__ == "__main__":
    unittest.main()
