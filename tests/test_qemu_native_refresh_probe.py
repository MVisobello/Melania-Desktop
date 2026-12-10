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


class ScopedRefreshEvent(unittest.TestCase):
    def test_scoped_candidate_and_restore_require_their_exact_marker_order(self):
        scoped = "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_SCOPED_EVENT="
        tag = "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE="
        a, b = 2**63 + 1, 2**63 + 2
        apply = scoped + f"candidate cookie:{a}"
        restore = scoped + f"restored cookie:{b}"
        lines = [apply, tag+"candidate right:1:2:3", restore, tag+"restored right:1:2:3"]
        self.assertTrue(probe.validate_active_cookie(lines, "candidate", a))
        self.assertTrue(probe.validate_active_cookie(lines, "restored", b))
        self.assertFalse(probe.validate_active_cookie(lines, "restored", a))
        for malformed in (lines[1:], [lines[1],apply,*lines[2:]], [apply,*lines],
                          [*lines,scoped+f"other cookie:{b}"]):
            self.assertFalse(probe.validate_active_cookie(malformed, "candidate", a))
        self.assertFalse(probe.validate_active_cookie([lines[1]], "candidate", a))
        self.assertTrue(probe.validate_active_cookie([lines[1]], "candidate", (45 << 32) + 1))


    def test_native_writer_marker_must_name_the_same_crtc_in_order(self):
        scoped = "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_SCOPED_EVENT="
        tag = "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE="
        native = "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_NATIVE_WRITER="
        cookie = 2**63 + 1
        apply = scoped+f"candidate cookie:{cookie}"
        write = native+f"candidate cookie:{cookie} crtc:42 sequence:0"
        flip = tag+f"candidate right:43:42:53 left:36:35:52 cookie:{cookie}"
        self.assertTrue(probe.validate_active_cookie([apply,write,flip], "candidate", cookie))
        for lines in ([apply,write.replace("crtc:42","crtc:35"),flip],
                      [write,apply,flip], [apply,write,write,flip]):
            self.assertFalse(probe.validate_active_cookie(lines, "candidate", cookie))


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

    def test_dual_inventory_requires_independent_stable_routes(self):
        left = dict(connector=36, encoder=37, crtc=35, framebuffer=39, refresh_millihz=74994)
        right = dict(connector=43, encoder=42, crtc=41, framebuffer=44, refresh_millihz=60004)
        self.assertEqual(probe.stable_dual((left, right), (left, right)), (left, right))
        for field in ("connector", "encoder", "crtc", "framebuffer"):
            aliased = dict(right, **{field:left[field]})
            with self.assertRaisesRegex(ValueError, "distinct"):
                probe.stable_dual((left, aliased), (left, aliased))
        with self.assertRaisesRegex(ValueError, "changed"):
            probe.stable_dual((left, right), (left, dict(right, framebuffer=45)))

    def test_dual_secondary_proper_absence_is_not_an_observer_error(self):
        absent = probe.select_right([self.dmt], self.dmt, 60004)
        self.assertEqual(absent["result"], "absent_exact_pair")
        self.assertEqual(list(absent["offered"]), [60004])
        present = probe.select_right([self.dmt, self.preferred], self.dmt, 60004)
        self.assertEqual(present["result"], "eligible_exact_pair")
        self.assertEqual(set(present["offered"]), {74993,60004})
        self.assertEqual(probe.select_right([self.dmt,self.preferred], self.preferred, 74993),present)
        with self.assertRaisesRegex(ValueError, "original exact"):
            probe.select_right([self.preferred], self.preferred, 74993)
        with self.assertRaisesRegex(ValueError, "ambiguous"):
            probe.select_right([self.dmt, self.preferred, self.preferred], self.dmt, 60004)
        with self.assertRaisesRegex(ValueError, "current full timing"):
            probe.select_right([self.preferred], self.dmt, 60004)

    def test_dual_primary_timing_is_not_replaced_by_a_resolution_label(self):
        left = row(107300, 1600, 1638, 1728, 804, 808, 828)
        left.hdisplay, left.vdisplay = 1280, 800
        rate = probe.timing(left, (1280,800))
        self.assertEqual(probe.select_left([left], left, rate), {rate:probe.fingerprint(left)})
        with self.assertRaisesRegex(ValueError, "boot timing"):
            probe.select_left([left], left, rate - 1)
        with self.assertRaisesRegex(ValueError, "uniquely advertised"):
            probe.select_left([left, left], left, rate)

    def test_dual_probe_has_an_independent_opt_in(self):
        env = dict(os.environ)
        env.pop(probe.DUAL_OPT_IN, None)
        env[probe.OPT_IN] = "YES_DISPOSABLE_QEMU"
        result = subprocess.run([sys.executable, SCRIPT, "--dual-secondary-capability"],
                                env=env, capture_output=True, text=True, timeout=5)
        self.assertEqual(result.returncode, 1)
        self.assertIn("explicit stock dual-head inventory opt-in required", result.stderr)
        self.assertEqual(result.stdout, "")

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
