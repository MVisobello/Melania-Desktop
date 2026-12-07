"""A mixed-DPI XWayland probe must distinguish input and raw screenshot domains."""
from pathlib import Path
import runpy
import unittest

PROBE = runpy.run_path(str(Path(__file__).resolve().parents[1] /
                           "scripts/inject-qemu-native-xwayland-multihead.py"))


class MixedXWaylandGeometry(unittest.TestCase):
    def test_right_screen_fractional_input_keeps_the_acquired_raw_mode_distinct(self):
        absolute = PROBE["absolute_axes"]
        pixels = PROBE["scanout_sample"]
        # The keyboard helper clicks at logical x=1800 on the stitched
        # desktop, while the independent readback is right-CRTC x=779.
        self.assertEqual(absolute(1, (520, 240), True),
                         (round(1800 * 32767 / 1962), round(240 * 32767 / 511)))
        self.assertEqual(pixels(1, (520, 240), True), (779, 360))
        self.assertEqual(pixels(1, (710, 240), False), (710, 240))
        self.assertEqual(pixels(0, (225, 175), True), (225, 175))
        with self.assertRaises(ValueError):
            absolute(1, (710, 240), True)
        with self.assertRaises(ValueError):
            pixels(1, (683, 512), True)

    def test_move_and_resize_proofs_have_nonoverlapping_wayland_survivor(self):
        start, original_width, grown_width, survivor_left = 30, 280, 360, 397
        exposed_pixel = (start + 320, 326)
        self.assertGreater(exposed_pixel[0], start + original_width)
        self.assertLess(exposed_pixel[0], start + grown_width)
        self.assertLess(start + grown_width, survivor_left)
        self.assertEqual(PROBE["scanout_sample"](1, exposed_pixel, True), (524, 489))


if __name__ == "__main__":
    unittest.main()
