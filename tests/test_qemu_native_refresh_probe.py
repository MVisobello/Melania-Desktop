"""Contract tests for the disposable read-only KMS refresh evidence probe."""
import importlib.util
import os
from pathlib import Path
import subprocess
import sys
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/qemu-native-refresh-probe.py"
spec = importlib.util.spec_from_file_location("qemu_refresh_probe", SCRIPT)
probe = importlib.util.module_from_spec(spec)
spec.loader.exec_module(probe)


def row(clock, hstart, hend, htotal, vstart, vend, vtotal):
    result = probe.Mode()
    result.clock = clock
    result.hdisplay, result.vdisplay = 1024, 768
    result.hsync_start, result.hsync_end, result.htotal = hstart, hend, htotal
    result.vsync_start, result.vsync_end, result.vtotal = vstart, vend, vtotal
    return result


class RefreshObservation(unittest.TestCase):
    def setUp(self):
        # QEMU preferred numerical timing and VESA established DMT timing.
        self.preferred = row(82290, 1280, 1310, 1382, 771, 774, 794)
        self.dmt = row(65000, 1048, 1184, 1344, 771, 777, 806)

    def test_exact_rates_do_not_use_the_rounded_mode_fields(self):
        self.preferred.vrefresh = self.dmt.vrefresh = 60
        self.assertEqual(probe.timing(self.preferred), 74993)
        self.assertEqual(probe.timing(self.dmt), 60004)
        for current, expected in ((self.preferred, 74993), (self.dmt, 60004)):
            modes = probe.select([self.preferred, self.dmt], current, expected)
            self.assertEqual(set(modes), {74993, 60004})

    def test_missing_or_ambiguous_offered_timing_is_not_a_pass(self):
        for offered in ([self.preferred], [self.dmt, self.dmt, self.preferred]):
            with self.subTest(count=len(offered)), self.assertRaisesRegex(ValueError, "unambiguous"):
                probe.select(offered, self.preferred, 74993)

    def test_wrong_live_rate_or_same_rate_but_different_sync_is_not_a_pass(self):
        with self.assertRaisesRegex(ValueError, "current CRTC"):
            probe.select([self.preferred, self.dmt], self.dmt, 74993)
        changed = row(65000, 1049, 1185, 1344, 771, 777, 806)
        self.assertEqual(probe.timing(changed), probe.timing(self.dmt))
        with self.assertRaisesRegex(ValueError, "current CRTC"):
            probe.select([self.preferred, self.dmt], changed, 60004)

    def test_refuses_unrequested_execution_before_touching_drm(self):
        env = dict(os.environ)
        env.pop(probe.OPT_IN, None)
        result = subprocess.run([sys.executable, SCRIPT, "--phase", "baseline"],
                                env=env, capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 1)
        self.assertIn("explicit root disposable-QEMU opt-in required", result.stderr)
        self.assertEqual(result.stdout, "")


if __name__ == "__main__":
    unittest.main()
