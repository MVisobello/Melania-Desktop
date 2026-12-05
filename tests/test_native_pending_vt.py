import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
CPU = (ROOT / "melania-native/src/bin/qemu-rust-kms-continuous.rs").read_text()
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()


class PendingVtTest(unittest.TestCase):
    def test_old_ack_is_held_after_real_kernel_scanout(self):
        present = CPU.split("let kernel_frame=melania_native::native_drm_flip", 1)[1]
        self.assertLess(present.index("MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED"),
                        present.index("MELANIA_RUST_PENDING_VT_ACK_HELD"))
        barrier = present.split("if hold_second_vt_ack && index==1", 1)[1].split(
            "if hold_for_drm_change", 1)[0]
        self.assertIn("MELANIA_RUST_PENDING_VT_ACK_CANCELED", barrier)
        self.assertNotIn("stream.write_all", barrier)
        self.assertIn("break;", barrier)

    def test_only_client_buffer_is_carried_to_fresh_epoch(self):
        revoke = BRIDGE.split("PreparedVt::Armed if pending_vt_loss", 1)[1].split(
            "SessionEvent::ActivateSession", 1)[0]
        self.assertIn("state.vt_pending_shm=clients.pop()", revoke)
        self.assertIn("state.continuous_presentation_token.take()", revoke)
        replay = BRIDGE.split("if state.prepared_vt==PreparedVt::Reacquire", 1)[1].split(
            "if state.native_x11_resize", 1)[0]
        ordered = ["new!=*old", "vt_pending_shm.take()", "continuous_client_ledger.stage",
                   "stage_embedded_kms(&owner,direct_shm_vt,&recovery,false,direct_shm_vt,None,None)", "arm_fresh_lease",
                   "state.poll_continuous_kms()", "u64::from(state.frame_callback_count)!=expected_callbacks",
                   "display.flush_clients()?"]
        offsets = [replay.index(marker) for marker in ordered]
        self.assertEqual(offsets, sorted(offsets))

    def test_guest_requires_one_fresh_ack_and_live_client(self):
        self.assertIn("a<k && k<h && h<t && t<x && x<d && d<f", GUEST)
        self.assertIn("ack2==1 && f<r && r<v && v<c", GUEST)
        self.assertIn("pending_vt_old_client_callback_not_held", GUEST)
        self.assertIn("pending_vt_client_callback_not_replayed_after_fresh_scanout", GUEST)


if __name__ == "__main__":
    unittest.main()
