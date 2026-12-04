from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()


class ReadinessWake(unittest.TestCase):
    def test_idle_uses_fd_readiness_without_dispatching_work_in_callback(self):
        hookup = BRIDGE.split("let idle_wake_probe", 1)[1].split("let mut idle_waits", 1)[0]
        self.assertIn("[listener.as_fd(),display.as_fd()]", hookup)
        self.assertIn("Mode::Edge", hookup)
        self.assertNotIn("dispatch_clients", hookup)
        self.assertIn("!direct_shm_only || prepared_vt_enabled", hookup)
        loop = BRIDGE.split("let idle_wait=idle_wake_probe", 1)[1]
        self.assertIn("continuous_inflight.is_none()", loop)
        self.assertIn("Duration::from_millis(250)", loop)
        self.assertIn("Duration::from_millis(12)", loop)
        self.assertLess(loop.index("verify_live_presentation"), loop.index("display.dispatch_clients"))

    def test_guest_requires_edges_and_real_kms(self):
        case = GUEST.split("run_direct_shm_only_probe()", 1)[1].split("run_shm_context_recovery_probe()", 1)[0]
        self.assertIn("MELANIA_NATIVE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU", case)
        self.assertIn("MELANIA_NATIVE_READY_WAKE_SAMPLE", case)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=", case)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true", case)
