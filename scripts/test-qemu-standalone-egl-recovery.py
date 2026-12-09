#!/usr/bin/env python3
"""Offline negative and positive checks for the independent QMP oracle."""
import runpy
import tempfile
import unittest
from pathlib import Path

oracle = runpy.run_path(str(Path(__file__).with_name("check-qemu-standalone-egl-recovery.py")))
validate = oracle["validate_transition"]
rgb = oracle["color"]


class GraphicsRecoveryEvidence(unittest.TestCase):
    def setUp(self):
        self.before = (rgb(1) * 10_000, rgb(2) * 10_000)
        self.recovered = (rgb(3) * 10_000, self.before[1])
        self.following = (self.recovered[0], rgb(4) * 10_000)

    def test_exact_pinned_then_original_surface_frames(self):
        validate(self.before, self.before, 1)
        validate(self.before, self.recovered, 2)
        validate(self.recovered, self.following, 3)

    def test_rejects_early_frame_sibling_change_or_stale_replay(self):
        with self.assertRaisesRegex(ValueError, "pinned"):
            validate(self.before, self.recovered, 1)
        with self.assertRaisesRegex(ValueError, "unaffected"):
            validate(self.before, self.following, 2)
        with self.assertRaisesRegex(ValueError, "only 0 pixels"):
            validate(self.before, self.before, 2)
        with self.assertRaisesRegex(ValueError, "only 9999 pixels"):
            validate(self.before, (rgb(3) * 9999 + rgb(1), self.before[1]), 2)

    def test_duplicate_terminal_keeps_the_same_two_whole_rasters(self):
        validate(self.before, self.before, 1)
        validate(self.before, self.before, 1)
        with self.assertRaisesRegex(ValueError, "pinned"):
            validate(self.before, self.recovered, 1)
        with self.assertRaisesRegex(ValueError, "pinned"):
            validate(self.before, (self.before[0], self.following[1]), 1)

    def test_raster_rejects_wrong_role_mode_and_partial_ppm(self):
        with tempfile.TemporaryDirectory() as work:
            path = Path(work) / "head.ppm"
            pixels = rgb(1) * (1280 * 800)
            path.write_bytes(b"P6\n1280 800\n255\n" + pixels)
            self.assertEqual(oracle["raster"](path, 0, 1), pixels)
            for head, seq, message in [(0, 3, "original-client"), (1, 1, "wrong head")]:
                with self.assertRaisesRegex(ValueError, message):
                    oracle["raster"](path, head, seq)
            path.write_bytes(b"P6\n1280 800\n255\n" + pixels[:-3])
            with self.assertRaisesRegex(ValueError, "incomplete"):
                oracle["raster"](path, 0, 1)


if __name__ == "__main__":
    unittest.main()
