import hashlib
from pathlib import Path
import runpy
import tempfile
import unittest

HOST = runpy.run_path(str(Path(__file__).with_name("run-qemu-drm-fresh-black-host.py")))
BLACK = HOST["BLACK"]
BASE = HOST["CUSTODY"]

GENERATION = ("MELANIA_QEMU_DRM_REBIND_GENERATION phase=after primary=card1 "
              "render=renderD129 primary_inode=520 render_inode=521 fd_dev=6 fd_inode=540 fd_rdev=57985")
PRIMARY = "MELANIA_FRESH_BLACK_PRIMARY card=card1 node_inode=533 sysfs_inode=520 vt=8"
HELD = "MELANIA_FRESH_BLACK_HELD card=card1 node_inode=533 connector=40 crtc=50 plane=30 fb=54 width=2 height=2"
INFLIGHT = [GENERATION, BASE["RESULT"], PRIMARY, BLACK["EARLY"].decode(), HELD]
END = [*INFLIGHT, BLACK["CLOSED"].decode(), HOST["YS"], "MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0"]


class Runner(unittest.TestCase):
    def test_exact_custody_and_held_pair(self):
        self.assertEqual(HOST["raster_receipt"](None, INFLIGHT), (2, 2))

    def test_drm_generations_and_inode_not_interchangeable(self):
        for bad in (PRIMARY.replace("sysfs_inode=520", "sysfs_inode=521"),
                    PRIMARY.replace("card1", "card0"),
                    PRIMARY.replace("node_inode=533", "node_inode=520")):
            with self.assertRaises(ValueError):
                HOST["raster_receipt"](None, [*INFLIGHT[:2], bad, *INFLIGHT[3:]])

    def test_nothing_after_or_before_held_success_out_of_order(self):
        for timeline in [
            [*INFLIGHT[:3], HELD, INFLIGHT[3]], [*INFLIGHT, HELD],
            [*INFLIGHT, BLACK["CLOSED"].decode()],
        ]:
            with self.assertRaises(ValueError):
                HOST["raster_receipt"](None, timeline)

    def test_full_ppm_and_rollback_receipt(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            data = b"P6\n2 2\n255\n" + bytes(12)
            ppm = folder / "fresh-black.ppm"
            ppm.write_bytes(data)
            self.assertEqual(HOST["raster_receipt"](folder, END, True), hashlib.sha256(data).hexdigest())
            for incomplete in [END[:-2] + END[-1:], END[:-3] + END[-2:]]:
                with self.assertRaises(ValueError):
                    HOST["raster_receipt"](folder, incomplete, True)
            ppm.write_bytes(data[:-1] + b"\x01")
            with self.assertRaises(ValueError):
                HOST["raster_receipt"](folder, END, True)


if __name__ == "__main__":
    unittest.main()
