"""The full QEMU runner must publish actual wait outcomes even on failure."""
import pathlib
import re
import subprocess
import tempfile
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]


class ObserverExitEvidenceTests(unittest.TestCase):
    def test_every_wait_status_is_reported_and_failure_is_not_hidden(self):
        source = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
        waits = re.findall(r'^wait "\$(\w+)"\n(\w+)=\$\?$', source, re.M)
        names = [status for _, status in waits]
        self.assertTrue(names)
        self.assertEqual(len(names), len(set(names)))
        start = source.index("for observer_status in ")
        stop = source.index("\ndone\n", start) + len("\ndone\n")
        snippet = source[start:stop]
        assignments = "\n".join(
            f"{name}={7 if name == 'retained_drag_code' else 0}"
            for name in names
        )
        with tempfile.TemporaryDirectory() as report:
            run = subprocess.run(
                ["bash", "-eu", "-c", assignments + "\nreport=$1\n" + snippet,
                 "observer-test", report],
                check=True, text=True, capture_output=True,
            )
            evidence = (pathlib.Path(report) / "result.txt").read_text()
        expected = [
            f"MELANIA_QEMU_OBSERVER_EXIT={name} code={7 if name == 'retained_drag_code' else 0}"
            for name in names
        ]
        self.assertEqual(evidence.splitlines(), expected)
        self.assertEqual(run.stdout.splitlines(), expected)
        self.assertIn('"$retained_drag_code" -ne 0', source[stop:])
        self.assertIn("MELANIA_QEMU_NATIVE_RESULT=FAIL", source[stop:])


    def test_late_snap_and_layer_observers_share_the_bounded_vm_budget(self):
        source = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
        budget = int(re.search(r'timeout --signal=TERM --kill-after=10s (\d+)s', source)[1])
        for script, log in (
            ("inject-qemu-super-snap.py", "qmp-super-snap.log"),
            ("capture-qemu-real-layer-panel.py", "qmp-real-layer-panel.log"),
        ):
            with self.subTest(script=script):
                launch = re.search(
                    r'python3 "\$root/scripts/' + re.escape(script) +
                    r'"[^&]*?--timeout (\d+)[^&]*?' + re.escape(log), source,
                )
                self.assertIsNotNone(launch)
                self.assertEqual(int(launch[1]), budget)

    def test_failed_observer_plain_error_lines_are_included(self):
        source = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
        start = source.index('for observer_log in "$report"/qmp-*.log; do')
        end = source.index("\n  done", start) + len("\n  done")
        with tempfile.TemporaryDirectory() as report:
            folder = pathlib.Path(report)
            (folder/"qmp-popup.log").write_text(
                "MELANIA_QEMU_XDG_POPUP_REAL_CRTC_PIXELS=false: missing real pixels\n")
            (folder/"qmp-two-windows.log").write_text(
                "MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS_PIXELS_VERIFIED=false: wrong color\n")
            (folder/"qmp-success.log").write_text("MELANIA_QEMU_TEST=true\n")
            run = subprocess.run(
                ["bash", "-eu", "-c", "report=$1\n" + source[start:end],
                 "observer-test", report], check=True, text=True, capture_output=True)
        self.assertIn("MELANIA_QEMU_OBSERVER_ERROR_LOG=qmp-popup.log", run.stdout)
        self.assertIn("missing real pixels", run.stdout)
        self.assertIn("MELANIA_QEMU_OBSERVER_ERROR_LOG=qmp-two-windows.log", run.stdout)
        self.assertIn("wrong color", run.stdout)
        self.assertNotIn("qmp-success.log", run.stdout)


if __name__ == "__main__":
    unittest.main()
