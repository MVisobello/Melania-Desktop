import importlib.util
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/qemu-disposable-phase-deadline.py"
SPEC = importlib.util.spec_from_file_location("phase", SCRIPT)
PHASE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PHASE)


class PhaseWatchdog(unittest.TestCase):
    def invoke(self, contents, opt_in=True):
        with TemporaryDirectory() as temporary:
            tmp = Path(temporary)
            serial = tmp / "serial"
            serial.touch()
            executable = tmp / "qemu-system-x86_64"
            executable.write_text(f"#!/bin/sh\n{contents}\n", encoding="utf-8")
            executable.chmod(0o700)
            env = dict(os.environ)
            if opt_in:
                env["MELANIA_QEMU_NATIVE_VM"] = "YES_DISPOSABLE_QEMU"
            else:
                env.pop("MELANIA_QEMU_NATIVE_VM", None)
            return subprocess.run(
                [sys.executable, str(SCRIPT), "--serial", str(serial), "--boot", "1",
                 "--workload", "1", "--", str(executable), str(serial)],
                text=True, capture_output=True, env=env, timeout=5)

    def test_exact_complete_line_in_split_chunks(self):
        reader = PHASE.Readiness()
        reader.feed(b"log\r\n" + PHASE.READY[:17])
        reader.feed(PHASE.READY[17:] + b"\r")
        self.assertFalse(reader.ready)
        reader.feed(b"\n")
        self.assertTrue(reader.ready)

    def test_long_line_and_invalid_prefix_do_not_match(self):
        reader = PHASE.Readiness()
        for event in (b"x" * 1000, PHASE.READY + b"\n", b"prefix-" + PHASE.READY + b"\n",
                      PHASE.READY + b"-suffix\n"):
            reader.feed(event)
        self.assertFalse(reader.ready)

    def test_success_and_never_admitted(self):
        passed = self.invoke("printf 'MELANIA_QEMU_FOCUSED_WORKLOAD_START=true\\r\\n' > \"$1\"")
        self.assertEqual(passed.returncode, 0)
        self.assertIn("MELANIA_QEMU_HOST_PROVISIONED_MS=", passed.stdout)
        failed = self.invoke("exit 0")
        self.assertEqual(failed.returncode, 1)
        self.assertIn("MELANIA_QEMU_HOST_WORKLOAD_NEVER_STARTED=", failed.stderr)

    def test_both_deadlines_stop_the_child(self):
        provisioning = self.invoke("exec sleep 30")
        self.assertEqual(provisioning.returncode, 124)
        self.assertIn("MELANIA_QEMU_HOST_PHASE_TIMEOUT=provisioning", provisioning.stderr)
        workload = self.invoke("printf 'MELANIA_QEMU_FOCUSED_WORKLOAD_START=true\\n' > \"$1\"; exec sleep 30")
        self.assertEqual(workload.returncode, 124)
        self.assertIn("MELANIA_QEMU_HOST_PHASE_TIMEOUT=workload", workload.stderr)

    def test_opt_in_required(self):
        blocked = self.invoke("exit 99", opt_in=False)
        self.assertEqual(blocked.returncode, 78)


if __name__ == "__main__":
    unittest.main()
