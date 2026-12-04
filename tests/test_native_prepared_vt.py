import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
HOST = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
CLIENT = (ROOT / "melania-native/src/bin/qemu-continuous-client.rs").read_text()


def ordered(source, *markers):
    pos = 0
    for marker in markers:
        pos = source.index(marker, pos) + len(marker)


class NativePreparedVtTest(unittest.TestCase):
    def test_prepare_gate_releases_old_lease_before_requesting_a_real_vt(self):
        ordered(BRIDGE.split("if prepare_vt.swap", 1)[1],
                "revoke_wayland_input_for_lost_seat", "resume_input_context.suspend()",
                "state.continuous_worker.take()", ".join()", "read_vt_route(&owner)",
                "owner.release()", "MELANIA_NATIVE_PREPARED_VT_ROLLBACK_RELEASED")
        entry = GUEST.split("# Stage105c:", 1)[1].split("# Stage48:", 1)[0]
        ordered(entry, "CONTINUOUS_CLIENT_ACKED=1", 'kill -USR1 "$server_pid"',
                "PREPARED_VT_ROLLBACK_RELEASED", "switch_prepared_vt 2",
                "PREPARED_VT_PAUSE_OBSERVED", "switch_prepared_vt 1",
                "PREPARED_VT_RETAINED_SCANOUT", ': > "$gate"',
                'wait "$client_pid"', "CONTINUOUS_CLIENT_ACKED=2")
        self.assertIn("MELANIA_QEMU_PREPARED_VT_SHM_ROUNDTRIP_PASS", HOST)

    def test_guest_client_uses_supported_budget_and_same_case_in_both_runs(self):
        fixture = GUEST.split("run_prepared_vt_probe() (", 1)[1].split(
            "MELANIA_QEMU_PREPARED_VT_SHM_ROUNDTRIP_PASS=true", 1)[0]
        self.assertIn("MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=12", fixture)
        self.assertNotRegex(fixture, r"CONTINUOUS_CLIENT_FRAMES=2\b")
        self.assertIn('if [[ "$1" == --prepared-vt-only ]]; then\n    run_prepared_vt_probe', GUEST)
        self.assertIn("\nrun_prepared_vt_probe\n\n# Stage48", GUEST)

    def test_fresh_scanout_is_required_before_input_thaw(self):
        ordered(BRIDGE.split("if state.prepared_vt==PreparedVt::Reacquire", 1)[1],
                "OwnedSeatCard::acquire", "read_vt_route(&owner)",
                "verify_restored_output_timings", "stage_embedded_kms",
                "arm_fresh_lease", "state.submit_continuous_frame()",
                "verify_live_presentation", "state.poll_continuous_kms()",
                "u64::from(state.frame_callback_count)!=expected_callbacks", "vt_live_shm_roles(&state,retained_slots,direct_shm_vt)?!=vt_clients",
                "resume_input_context.resume()", "PreparedVt::Complete")
        self.assertIn("if state.prepared_vt.blocks_input() {return;}", BRIDGE)
        self.assertIn("while !gate.is_file()", CLIENT)

    def test_udev_does_not_authorize_recovery(self):
        udev = BRIDGE.split("let reason=state.gpu_watch.observe(&change);", 1)[1]
        ordered(udev, "state.prepared_vt=PreparedVt::Failed",
                "state.native_presentation_guard.revoke()")


if __name__ == "__main__":
    unittest.main()
