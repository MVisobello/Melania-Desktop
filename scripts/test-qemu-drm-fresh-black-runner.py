import hashlib
from pathlib import Path
import runpy
import tempfile
import unittest

HOST = runpy.run_path(str(Path(__file__).with_name("run-qemu-drm-fresh-black-host.py")))
BLACK = HOST["BLACK"]
BASE = HOST["CUSTODY"]
GUEST = runpy.run_path(str(Path(__file__).with_name("qemu-drm-fresh-black-guest.py")))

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


    def test_guest_requires_exact_readonly_no_fbdev_conditions(self):
        boot = GUEST["BOOT_ARGS"] + b"\n"
        kernel = GUEST["KERNEL"]
        check = GUEST["check_no_fbdev"]
        check(kernel, boot, b"N\n", ["fbcon"])
        for args in [(kernel, boot, b"Y\n", []), (kernel, boot, b"N\n", ["fb0"]),
                     (kernel, boot + b"extra", b"N\n", []),
                     ("6.8.0-148-generic", boot, b"N\n", []),
                     (kernel, boot.replace(b"=0", b"=0 drm_kms_helper.fbdev_emulation=1"), b"N\n", [])]:
            with self.assertRaises(RuntimeError):
                check(*args)

    def test_boot_witness_is_ordered_before_the_new_lease_and_host_capture(self):
        before = f'{HOST["BOOT_PREFIX"]} phase=before kernel=6.8.0-147-generic fbdev=N framebuffers=0'
        after = before.replace("phase=before", "phase=after")
        parent = "MELANIA_QEMU_DRM_REBIND_PARENT phase=before dev=22 inode=2421"
        sequence = [BASE["ARM"], before, parent, *INFLIGHT[:2], after, *INFLIGHT[2:]]
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            (folder / "direct-boot.sha256").write_text(f'{"a"*64}  direct-vmlinuz\n{"b"*64}  direct-initrd\n')
            (folder / "direct-boot-cmdline.txt").write_bytes(HOST["BOOT_CMDLINE"])
            self.assertEqual(HOST["raster_receipt"](folder, sequence), (2, 2))
            for invalid in [sequence[:1] + sequence[2:], sequence[:1] + [after] + sequence[2:5] + [before] + sequence[6:],
                            sequence + ["MELANIA_QEMU_DRM_REBIND_KERNEL seq=2712 subsystem=graphics action=add path=/x/graphics/fb0"]]:
                with self.assertRaises(ValueError):
                    HOST["raster_receipt"](folder, invalid)


if __name__ == "__main__":
    unittest.main()
