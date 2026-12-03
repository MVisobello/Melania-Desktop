#!/usr/bin/env python3
"""QEMU VT smoke contract + simulated recovery paths, no host GPU/VM required."""
import contextlib
import importlib.util
import io
from pathlib import Path
import subprocess
import sys
import unittest
from unittest import mock

ROOT = Path(__file__).resolve().parents[1]
GUEST = ROOT / "scripts/melania-vt-guest.py"
RUNNER = ROOT / "scripts/run-qemu-vt-smoke.sh"
WORKFLOW = ROOT / ".github/workflows/qemu-vt-smoke.yml"
spec = importlib.util.spec_from_file_location("melania_guest_vt", GUEST)
guest = importlib.util.module_from_spec(spec)
spec.loader.exec_module(guest)


class QemuVtSmokeTests(unittest.TestCase):
    def _native_run(self, transcripts):
        child = mock.MagicMock()
        child.__enter__.return_value = child
        child.poll.return_value = None
        child.wait.return_value = 0
        with mock.patch.object(guest, "dmi_is_qemu", return_value=True), \
             mock.patch.object(guest.os, "geteuid", return_value=0), \
             mock.patch.object(guest.os, "open", return_value=23), \
             mock.patch.object(guest.os, "close"), \
             mock.patch.object(guest.os, "pread", side_effect=transcripts), \
             mock.patch.object(guest, "active_vt", return_value=1), \
             mock.patch.object(guest, "open", mock.mock_open(), create=True), \
             mock.patch.object(guest.tempfile, "TemporaryFile", mock.mock_open()), \
             mock.patch.object(guest.subprocess, "Popen", return_value=child) as spawn, \
             mock.patch.object(guest, "switch_vt") as switch, \
             mock.patch.object(guest.time, "monotonic",
                               side_effect=[0, 0, 20, 20, 40, 40]), \
             contextlib.redirect_stdout(io.StringIO()) as output:
            try:
                guest.native_vt_roundtrip("/mnt/melania-native/melania-native")
            except RuntimeError as error:
                return switch.call_args_list, output.getvalue(), error
            self.assertEqual(spawn.call_args.kwargs["env"]["MELANIA_NATIVE_QEMU_VT_PROOF"],
                             "YES_DISPOSABLE_QEMU")
            return switch.call_args_list, output.getvalue(), None

    def test_native_roundtrip_requires_fresh_gpu_receipt_after_actual_switch_back(self):
        calls, log, error = self._native_run([
            b"MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=1 frames=2\n",
            b"MELANIA_NATIVE_VT_READONLY_PAUSED=true\n",
            b"MELANIA_NATIVE_QEMU_VT_RESUME_GBM_VERIFIED=true\n", b"",
        ])
        self.assertIsNone(error)
        self.assertEqual(calls, [mock.call(23, 2), mock.call(23, 1)])
        self.assertIn("MELANIA_QEMU_NATIVE_VT_GBM_ROUNDTRIP_PASS=true", log)

    def test_native_roundtrip_restores_original_vt_if_pause_receipt_is_missing(self):
        # The second poll sees an expired deadline and must still restore VT1.
        calls, log, error = self._native_run([
            b"MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT=1 frames=2\n",
            b"wrong receipt\n", b"",
        ])
        self.assertIn("MELANIA_NATIVE_VT_READONLY_PAUSED=true", str(error))
        self.assertEqual(calls, [mock.call(23, 2), mock.call(23, 1)])
        self.assertNotIn("MELANIA_QEMU_NATIVE_VT_GBM_ROUNDTRIP_PASS=true", log)

    def test_guest_roundtrip_uses_real_vt_ioctls_and_restores_original(self):
        vt = [1]
        calls = []

        def fake_ioctl(fd, cmd, arg, mutate_flag=False):
            calls.append(cmd)
            if cmd == guest.VT_GETSTATE:
                arg[:2] = vt[0].to_bytes(2, "little")
            elif cmd == guest.VT_ACTIVATE:
                vt[0] = arg
            elif cmd == guest.VT_WAITACTIVE:
                self.assertEqual(vt[0], arg)
            else:
                self.fail("Unknown tty ioctl")

        output = io.StringIO()
        with mock.patch.object(guest, "dmi_is_qemu", return_value=True), \
             mock.patch.object(guest, "virtual_vga_present", return_value=True), \
             mock.patch.object(guest, "drm_card_present", return_value=False), \
             mock.patch.object(guest.os, "open", return_value=23), \
             mock.patch.object(guest.os, "close"), \
             mock.patch.object(guest.fcntl, "ioctl", side_effect=fake_ioctl), \
             mock.patch.object(guest.time, "sleep"), \
             contextlib.redirect_stdout(output):
            guest.main()
        self.assertEqual(vt[0], 1)
        self.assertEqual(calls.count(guest.VT_ACTIVATE), 2)
        self.assertIn("MELANIA_QEMU_VT_SWITCH=true", output.getvalue())
        self.assertIn("MELANIA_QEMU_VT_RESTORED=1", output.getvalue())
        self.assertIn("MELANIA_QEMU_VT_PASS=true", output.getvalue())

    def test_restoration_attempted_when_first_switch_raises(self):
        calls = []
        with mock.patch.object(guest, "dmi_is_qemu", return_value=True), \
             mock.patch.object(guest, "virtual_vga_present", return_value=True), \
             mock.patch.object(guest, "drm_card_present", return_value=False), \
             mock.patch.object(guest.os, "open", return_value=12), \
             mock.patch.object(guest.os, "close"), \
             mock.patch.object(guest, "active_vt", return_value=1), \
             mock.patch.object(guest, "switch_vt") as switch:
            def switch_side_effect(fd, target):
                calls.append(target)
                if target == 2:
                    raise RuntimeError("GPU/VT unavailable")
            switch.side_effect = switch_side_effect
            with self.assertRaisesRegex(RuntimeError, "unavailable"):
                guest.main()
        self.assertEqual(calls, [2, 1])

    def test_qemu_without_drm_driver_still_reports_vga_separately(self):
        self.assertIn("MELANIA_QEMU_VGA_ENUMERATED=true", GUEST.read_text())
        self.assertIn("MELANIA_QEMU_DRM_ENUMERATED=", GUEST.read_text())
        self.assertIn("MELANIA_QEMU_VGA_ENUMERATED=true", RUNNER.read_text())
        self.assertIn("MELANIA_NATIVE_KMS_ROLLBACK_TESTED=false", RUNNER.read_text())

    def test_virtio_drm_mode_requires_a_real_card_without_vm_kms_writes(self):
        script = RUNNER.read_text()
        guest_script = GUEST.read_text()
        self.assertIn("YES_VIRTIO_GPU", script)
        self.assertIn('vga_device="virtio"', script)
        self.assertIn('guest_require_drm="1"', script)
        self.assertIn('MELANIA_QEMU_DRM_ENUMERATED=true', script)
        self.assertIn('MELANIA_QEMU_GUEST_REQUIRE_DRM', guest_script)
        self.assertIn('["modprobe", "virtio_gpu"]', guest_script)
        self.assertIn("VirtIO GPU kernel DRM driver did not expose", guest_script)
        self.assertIn("MELANIA_QEMU_DRM_KMS_TESTED=false", guest_script)
        self.assertIn("MELANIA_NATIVE_KMS_ROLLBACK_TESTED=false", script)

    def test_virtio_drm_missing_card_must_fail_before_console_ioctl(self):
        with mock.patch.object(guest, "dmi_is_qemu", return_value=True), \
             mock.patch.object(guest, "virtual_vga_present", return_value=True), \
             mock.patch.object(guest, "drm_card_present", return_value=False), \
             mock.patch.object(guest.subprocess, "run") as probe, \
             mock.patch.object(guest.time, "sleep"), \
             mock.patch.object(guest.os, "open") as opened, \
             mock.patch.dict(guest.os.environ, {"MELANIA_QEMU_GUEST_REQUIRE_DRM": "1"}), \
             contextlib.redirect_stdout(io.StringIO()):
            probe.return_value.returncode = 1
            probe.return_value.stderr = "missing"
            with self.assertRaisesRegex(RuntimeError, "did not expose"):
                guest.main()
            opened.assert_not_called()

    def test_guest_refuses_non_qemu_before_touching_console(self):
        with mock.patch.object(guest, "dmi_is_qemu", return_value=False), \
             mock.patch.object(guest.os, "open") as opened:
            with self.assertRaisesRegex(RuntimeError, "QEMU DMI"):
                guest.main()
            opened.assert_not_called()

    def test_host_script_requires_opt_in_before_touching_vm(self):
        env = {"PATH": "/usr/bin:/bin"}
        result = subprocess.run(["bash", str(RUNNER)], env=env,
                                text=True, capture_output=True)
        self.assertEqual(result.returncode, 78, result.stderr)
        self.assertIn("MELANIA_QEMU_HOST_BLOCKED", result.stderr)

    def test_isolated_vm_checksums_timeout_and_explicit_non_kms_result(self):
        script = RUNNER.read_text()
        workflow = WORKFLOW.read_text()
        for term in ("MELANIA_QEMU_TTY_SMOKE", "YES_DISPOSABLE_QEMU",
                     "qemu-system-x86_64", "accel=tcg", "-display none",
                     '-vga "$vga_device"', "sha256sum -c verify.sha256",
                     "timeout --signal=TERM", "MELANIA_QEMU_TTY_RESULT=PASS",
                     "MELANIA_NATIVE_KMS_ROLLBACK_TESTED=false"):
            self.assertIn(term, script)
        self.assertIn("cloud-images.ubuntu.com/noble/current", script)
        self.assertIn("if: always()", workflow)
        self.assertIn("qemu-vt-evidence", workflow)
        self.assertNotIn("accel=kvm", script)
        self.assertNotIn("vfio", script)


if __name__ == "__main__":
    unittest.main()
