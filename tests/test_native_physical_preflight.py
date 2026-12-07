"""Regression coverage for the read-only local hardware probe boundary."""
import hashlib
import json
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

SCRIPT = (Path(__file__).resolve().parents[1] /
          "scripts/melania-native-physical-preflight.sh").read_text()
# Source only the exact helper boundary, not the physical VT / DRM probes.
HELPERS = SCRIPT.split('[[ "${MELANIA_NATIVE_PHYSICAL_ACK',1)[0].split("is_physical_detector_result() {",1)[1]
HELPERS = "is_physical_detector_result() {" + HELPERS


def run(shell, **environment):
    return subprocess.run(["bash", "-c", HELPERS + shell],
                          env={**os.environ, **environment}, text=True,
                          capture_output=True, check=False)


class NativePhysicalPreflight(unittest.TestCase):
    def test_entrypoint_requires_ack_and_rejects_non_tty_before_creating_report(self):
        script = Path(__file__).resolve().parents[1] / "scripts" / "melania-native-physical-preflight.sh"
        with tempfile.TemporaryDirectory() as tmp:
            report = Path(tmp) / "must-not-exist"
            environment = {
                "PATH": "/usr/bin:/bin", "HOME": tmp,
                "MELANIA_NATIVE_PHYSICAL_REPORT_DIR": str(report),
            }
            def invoke():
                return subprocess.run(
                    ["/usr/bin/bash", str(script)], input="", cwd=tmp,
                    env=environment, text=True, capture_output=True, check=False,
                )
            no_ack = invoke()
            self.assertEqual(no_ack.returncode, 78, no_ack.stderr)
            self.assertIn("explicit read-only hardware acknowledgement required", no_ack.stderr)
            environment["MELANIA_NATIVE_PHYSICAL_ACK"] = "READ_ONLY_HARDWARE_PREFLIGHT"
            not_local = invoke()
            self.assertEqual(not_local.returncode, 78, not_local.stderr)
            reason = "never sudo" if os.geteuid() == 0 else "dedicated /dev/ttyN required"
            self.assertIn(reason, not_local.stderr)
            self.assertIn("NATIVE_SESSION_READY=false", not_local.stderr)
            self.assertFalse(report.exists())

    def test_detector_fails_closed_in_virtual_unknown_and_error_states(self):
        for status, value, expected in ((1,"none",0),(0,"kvm",1),(0,"docker",1),(1,"",1),(127,"none",1)):
            with self.subTest(status=status,value=value):
                r=run('is_physical_detector_result "$STATUS" "$DETECTION"\n',
                      STATUS=str(status), DETECTION=value)
                self.assertEqual(r.returncode,expected,r.stderr)

    def test_console_requires_matching_local_control_active_and_session_vt(self):
        for device, control, active, session, expected in (
                ("/dev/tty2","tty2","tty2","2",0),
                ("/dev/tty12","tty12","tty12","",0),
                ("/dev/tty2","pts/0","tty2","2",1),
                ("/dev/tty2","?","tty2","2",1),
                ("/dev/tty2","tty2","tty7","2",1),
                ("/dev/tty2","tty2","tty2","7",1),
                ("/dev/tty2","tty2","","2",1),
                ("/dev/pts/2","pts/2","tty2","2",1),
                ("/dev/tty0","tty0","tty0","0",1)):
            with self.subTest(device=device,control=control,active=active,session=session):
                r=run('matches_active_console "$DEVICE" "$CONTROL" "$ACTIVE" "$SESSION"\n',
                      DEVICE=device, CONTROL=control, ACTIVE=active, SESSION=session)
                self.assertEqual(r.returncode,expected,r.stderr)

    def test_probe_revalidates_console_before_and_after_without_recording_a_false_pass(self):
        caller=SCRIPT.split("\nprobe() {",1)[1].split("\nprobe seat_enum",1)[0]
        before,after=caller.split('run_read_only_hardware_probe "$seconds"',1)
        self.assertIn("verify_active_console",before)
        self.assertLess(after.index("verify_active_console"),after.index("%s=PASS"))
        self.assertIn("%s=BLOCKED:active_console_changed",before)
        self.assertIn("%s=BLOCKED:active_console_changed",after)

    def test_read_only_probe_does_not_inherit_vt_graphics_or_display_switches(self):
        r=run('''
export MELANIA_NATIVE_PHYSICAL_VT_PROOF=1 MELANIA_NATIVE_QEMU_PRESENTATION_CLOCK=YES_DISPOSABLE_QEMU
export LD_LIBRARY_PATH=/not-a-real-driver WAYLAND_DISPLAY=wayland-7 DISPLAY=:3
run_read_only_hardware_probe 3 /usr/bin/python3 -c 'import json, os; print(json.dumps(dict(os.environ)))'
''', LIBSEAT_BACKEND="logind", XDG_RUNTIME_DIR="/temp-test-runtime", XDG_SESSION_ID="example", XDG_SEAT="seat0")
        self.assertEqual(r.returncode,0,r.stderr)
        env=json.loads(r.stdout)
        self.assertEqual(env["MELANIA_EXPERIMENTAL_SEAT"],"1")
        self.assertEqual(env["LIBSEAT_BACKEND"],"logind")
        self.assertEqual(env["XDG_RUNTIME_DIR"],"/temp-test-runtime")
        self.assertEqual(env["XDG_SESSION_ID"],"example")
        for key in ("MELANIA_NATIVE_PHYSICAL_VT_PROOF","MELANIA_NATIVE_QEMU_PRESENTATION_CLOCK",
                    "LD_LIBRARY_PATH","WAYLAND_DISPLAY","DISPLAY"):
            self.assertNotIn(key,env)
        r=run("run_read_only_hardware_probe 3 /usr/bin/true\n", LIBSEAT_BACKEND="unknown")
        self.assertEqual(r.returncode,78)

    def test_new_private_report_refuses_overwrite_and_hashes_binary_bytes(self):
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            (root/"payload with spaces").write_bytes(b"fixture")
            self.assertEqual(run('hardware_binary_hash "$HOME/payload with spaces"\n',HOME=tmp).stdout.strip(),
                             hashlib.sha256(b"fixture").hexdigest())
            r=run('prepare_private_report "$HOME/new"\n',HOME=tmp)
            self.assertEqual(r.returncode,0,r.stderr)
            created=root/"new"
            self.assertEqual(created.stat().st_mode & 0o777,0o700)
            (created/"manifest.txt").write_text("unchanged")
            self.assertNotEqual(run('prepare_private_report "$HOME/new"\n',HOME=tmp).returncode,0)
            self.assertEqual((created/"manifest.txt").read_text(),"unchanged")
            (root/"link").symlink_to(created)
            self.assertNotEqual(run('prepare_private_report "$HOME/link"\n',HOME=tmp).returncode,0)
            self.assertEqual(run("prepare_private_report ''\n",HOME=tmp).returncode,0)


if __name__ == "__main__":
    unittest.main()
