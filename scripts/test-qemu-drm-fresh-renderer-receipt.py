from pathlib import Path
import runpy
import tempfile
import unittest

PATH = Path(__file__).parent
PRE = runpy.run_path(str(PATH / "test-qemu-drm-fresh-black-runner.py"))
H = PRE["HOST"]
INITIAL = PRE["INFLIGHT"]
CLOSE = PRE["BLACK"]["CLOSED"].decode()
DRIVER = "MELANIA_FRESH_RENDERER_DRIVER_HEX=6c6c766d70697065"
TESTED = "MELANIA_FRESH_RENDERER_TEST_ONLY_UNCHANGED=true"
NEW = ("MELANIA_FRESH_RENDERER_HELD previous_fb=54 card=card1 node_inode=533 connector=40 "
       "crtc=50 plane=30 fb=55 width=2 height=2")
ROLLBACK = "MELANIA_FRESH_RENDERER_BASELINE_RESTORED=true"


class Renderer(unittest.TestCase):
    def test_exact_fresh_backing_and_order(self):
        rows = [*INITIAL, DRIVER, TESTED, NEW]
        self.assertEqual(H["renderer_receipt"](None, rows), (2, 2))
        self.assertEqual(H["renderer_receipt"](None, [*rows, ROLLBACK, CLOSE], True), (2, 2))

    def test_reject_same_fb_wrong_predecessor_foreign_epoch_route_or_dimensions(self):
        for fault in [("fb=55", "fb=54"), ("previous_fb=54", "previous_fb=53"),
                      ("card1", "card0"), ("node_inode=533", "node_inode=534"),
                      ("crtc=50", "crtc=60"), ("width=2", "width=3")]:
            with self.assertRaises(ValueError):
                H["renderer_receipt"](None, [*INITIAL, DRIVER, TESTED, NEW.replace(*fault)])

    def test_reject_missing_duplicate_or_unordered_receipts_and_no_rollback(self):
        for suffix in [[TESTED, NEW], [DRIVER, NEW, TESTED], [DRIVER, TESTED, NEW, NEW],
                       [DRIVER, TESTED, NEW, CLOSE, ROLLBACK], [DRIVER, TESTED, NEW, CLOSE]]:
            with self.assertRaises(ValueError):
                H["renderer_receipt"](None, [*INITIAL, *suffix], CLOSE in suffix)

    def test_profile_requires_explicit_pinned_boot(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            self.assertFalse(H["renderer_enabled"](folder))
            profile = folder / "renderer-profile.txt"
            profile.write_bytes(b"YES_DISPOSABLE_QEMU\n")
            with self.assertRaises(ValueError):
                H["renderer_enabled"](folder)
            (folder / "direct-boot.sha256").write_text("missing-pair-will-be-refused-at-witness")
            with self.assertRaises((ValueError, FileNotFoundError)):
                H["renderer_enabled"](folder)
            (folder / "mesa-payload.sha256").write_text(
                f'{H["MESA_SHA"]}  mesa-additions.tar\n{H["MESA_PLAN_SHA"]}  mesa-plan.json\n')
            (folder / "mesa-host-preflight.txt").write_text("Validation mode: static + signed base ABI loader paths\n")
            self.assertTrue(H["renderer_enabled"](folder))
            profile.write_bytes(b"yes\n")
            with self.assertRaises(ValueError):
                H["renderer_enabled"](folder)


    def test_guest_payload_receipt_precedes_driver_custody_and_rejects_replay(self):
        custody = "MELANIA_QEMU_DRM_REBIND_PARENT phase=before dev=22 inode=2421"
        arm = H["CUSTODY"]["ARM"]
        valid = [arm, H["MESA_GUEST"], custody]
        H["verify_renderer_payload_guest"](valid)
        for rows in ([arm,custody,H["MESA_GUEST"]], valid + [H["MESA_GUEST"]], [arm,custody]):
            with self.assertRaises(ValueError):
                H["verify_renderer_payload_guest"](rows)


if __name__ == "__main__":
    unittest.main()
