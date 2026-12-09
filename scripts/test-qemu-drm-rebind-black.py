import runpy
from pathlib import Path
import unittest

CHECK = runpy.run_path(str(Path(__file__).with_name("check-qemu-drm-rebind-black.py")))
HELD = (b"MELANIA_FRESH_BLACK_HELD card=card1 node_inode=700 connector=34 crtc=50 "
        b"plane=30 fb=54 width=2 height=2")
BLACK = b"P6\n2 2\n255\n" + bytes(12)


class Fresh(unittest.TestCase):
    def test_exact_fresh_generation(self):
        self.assertEqual(CHECK["parse_held"](HELD, b"card1", 700), (2, 2))

    def test_old_descriptor_different_card_and_same_path_replacement(self):
        for card, inode in [(b"card0", 700), (b"card1", 699)]:
            with self.assertRaises(ValueError):
                CHECK["parse_held"](HELD, card, inode)

    def test_wrong_objects_and_terminal_newline_in_marker(self):
        for row in [HELD + b"\xe2", HELD.replace(b"plane=30", b"plane=50")]:
            with self.assertRaises(ValueError):
                CHECK["parse_held"](row, b"card1", 700)

    def test_exact_black_raster(self):
        CHECK["verify_ppm"](BLACK, 2, 2)
        for data in [BLACK[:-1], BLACK + b"\0", BLACK[:-1] + b"\xff", BLACK.replace(b"2 2", b"1 4")]:
            with self.assertRaises(ValueError):
                CHECK["verify_ppm"](data, 2, 2)

    def test_report_order(self):
        early, closed = CHECK["EARLY"], CHECK["CLOSED"]
        self.assertEqual(CHECK["held_receipt"](b"\n".join((early, HELD, closed, b"")), True), HELD)
        for rows in [(HELD, early, closed), (early, HELD, HELD, closed), (early, HELD)]:
            with self.assertRaises(ValueError):
                CHECK["held_receipt"](b"\n".join((*rows, b"")), True)


    def test_partial_marker_rejected(self):
        for row in [HELD, CHECK["CLOSED"]]:
            with self.assertRaises(ValueError):
                CHECK["held_receipt"](CHECK["EARLY"] + b"\n" + row, False)


if __name__ == "__main__":
    unittest.main()
