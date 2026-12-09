from pathlib import Path
import subprocess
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

    def test_packaged_readiness_requires_persistent_disposable_authentication(self):
        launcher=ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
        for mode in ("poll","ready"):
            result=subprocess.run(["bash",launcher],
                env={"PATH":"/usr/bin:/bin","MELANIA_QEMU_NATIVE_VM":"YES_DISPOSABLE_QEMU",
                     "MELANIA_QEMU_INSTALLED_NATIVE_READINESS":mode},
                text=True,capture_output=True,check=False)
            self.assertEqual(result.returncode,78)
            self.assertIn("requires the persistent disposable display-manager probe",result.stderr)
        guard=BRIDGE.split('Ok("AUTHENTICATED_PERSISTENT_QEMU")=>',1)[1].split('let readiness=',1)[0]
        self.assertIn('!persistent_kms || !integrated_kms || direct_gpu || client_dmabuf_probe',guard)
        self.assertIn('libc::geteuid()}==0',guard)
        self.assertIn('LIBSEAT_BACKEND',guard)
        self.assertIn('XDG_SESSION_ID',guard)

    def test_paired_arms_bind_executable_and_keep_actual_scanout_quiet(self):
        source=(ROOT / "scripts/qemu-native-login-session.sh").read_text()
        sample=source.index('login-measure.py" "$child" --seconds 12')
        self.assertLess(source.index('compositor_not_at_known_quiet_scanout'),sample)
        self.assertGreater(source.index('unsolicited_present_during_idle_sample'),sample)
        self.assertGreater(source.index('MELANIA_QEMU_DM_IDLE_BINARY_SHA256'),sample)
        self.assertIn('idle_executable_digest_changed',source)
        self.assertIn('poll_control_used_readiness',source)
        self.assertIn('no_authenticated_socket_readiness',source)

    def test_guest_requires_edges_and_real_kms(self):
        case = GUEST.split("run_direct_shm_only_probe()", 1)[1].split("run_shm_context_recovery_probe()", 1)[0]
        self.assertIn("MELANIA_NATIVE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU", case)
        self.assertIn("MELANIA_NATIVE_READY_WAKE_SAMPLE", case)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=", case)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true", case)
