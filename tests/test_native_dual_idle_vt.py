from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
RECEIVER = (ROOT / "melania-native/src/bin/qemu-rust-kms-continuous.rs").read_text()
CLIENT = (ROOT / "melania-native/src/bin/qemu-continuous-two-windows.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()


class NativeDualIdleVt(unittest.TestCase):
    def test_bridge_validates_equal_live_roles_before_new_presenter_and_before_input(self):
        reopen = BRIDGE.split("if state.prepared_vt==PreparedVt::Reacquire", 1)[1]
        roles = "vt_live_shm_roles(&state,retained_slots,direct_shm_vt)?!=vt_clients"
        self.assertLess(reopen.index(roles), reopen.index("stage_embedded_kms"))
        self.assertLess(reopen.index("state.poll_continuous_kms()"), reopen.rindex(roles))
        self.assertLess(reopen.rindex(roles), reopen.index("resume_input_context.resume()"))
        self.assertIn("state.known_window_surfaces.get(id)", BRIDGE)
        self.assertIn("surface.is_alive() && state.multi_scene.position(id).is_some()", BRIDGE)

    def test_both_images_checked_after_real_kernel_scanout_in_each_epoch(self):
        self.assertLess(RECEIVER.index("verify_kernel_scanout("),
                        RECEIVER.index("MELANIA_RUST_DUAL_IDLE_VT_SHM_PAIR="))
        self.assertIn("old_pair<r && r<s && s<l && l<f && f<fresh_pair", GUEST)
        self.assertIn("fresh_pair<c && c<v && v<roles && roles<post", GUEST)
        self.assertIn("old_pairs==1 && fresh_pairs==1 && ack2==1 && ack3==1", GUEST)

    def test_fixture_holds_both_roles_and_verifies_each_client_callback(self):
        self.assertIn("vt_hold && index==2", CLIENT)
        self.assertIn('window=$window" "$dir/client.log") == 1', GUEST)
        self.assertIn("run_prepared_vt_probe dual-idle-loss", GUEST)
        self.assertIn("while !gate.is_file()", CLIENT)
