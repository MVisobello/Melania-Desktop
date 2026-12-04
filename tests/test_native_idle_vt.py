import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
FOCUSED = (ROOT / "scripts/run-qemu-direct-gpu-focused.sh").read_text()


class IdleVtTest(unittest.TestCase):
    def test_only_real_idle_pause_is_recoverable(self):
        transition = BRIDGE.split("PreparedVt::Armed if idle_vt_loss", 1)[1]
        self.assertIn("state.continuous_inflight.is_none()", transition.split("PreparedVt::IdleRevoked", 1)[0])
        self.assertIn("state.continuous_client_ledger.waiting_len()==0", transition.split("PreparedVt::IdleRevoked", 1)[0])
        retire = BRIDGE.split("if state.prepared_vt==PreparedVt::IdleRevoked", 1)[1]
        self.assertLess(retire.index("Err(EmbeddedKmsFailure::DrmMasterRevoked)"), retire.index("owner.release()?;"))
        self.assertIn("Ok(())=>return Err", retire.split("owner.release()?;", 1)[0])
        reopen = retire.split("if state.prepared_vt==PreparedVt::Reacquire", 1)[1].split(
            "PreparedVt::FirstScanout", 1)[0]
        self.assertLess(reopen.index("if (idle_vt_loss || pending_vt_loss) && new!=*old"), reopen.index("stage_embedded_kms"))

    def test_idle_vt_uses_same_runtime_client_without_prepare_signal(self):
        trial = GUEST.split("run_prepared_vt_probe() (", 1)[1].split("root_required_inside_disposable_guest", 1)[0]
        self.assertIn('local vt_mode="${1:-prepared}" opt_in', trial)
        self.assertIn('if [[ "$vt_mode" == prepared ]]; then\n    kill -USR1 "$server_pid"', trial)
        self.assertIn("a<s && s<l && l<f", trial)
        self.assertIn("MELANIA_QEMU_IDLE_VT_SHM_ROUNDTRIP_PASS=true", FOCUSED)
        self.assertIn('--idle-vt-only', GUEST)
        self.assertIn("run_prepared_vt_probe idle-loss", GUEST)


if __name__ == "__main__":
    unittest.main()
