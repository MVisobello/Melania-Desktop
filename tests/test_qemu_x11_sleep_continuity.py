"""Model the verifier's evidence contract; never claim an S3 or GTK run."""
import importlib.util
from pathlib import Path
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/verify-qemu-x11-sleep-continuity.py"
SPEC = importlib.util.spec_from_file_location("verify_qemu_x11_sleep_continuity", SCRIPT)
PROOF = importlib.util.module_from_spec(SPEC)
sys.modules[SPEC.name] = PROOF
SPEC.loader.exec_module(PROOF)

SERIAL = [
    "MELANIA_QEMU_X11_CONTINUITY_BEFORE role=X11 pid=41 start=91 xid=0x200001 size=8x8",
    "MELANIA_QEMU_X11_SERVER_BEFORE pid=40 start=90",
    "MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
    "MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true",
    "MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true",
    "MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true",
    "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 connector=41 crtc=40 old_fb=57 fb=58",
    "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 connector=49 crtc=48 old_fb=59 fb=60",
    "MELANIA_NATIVE_SLEEP_DUAL_SCENE_QMP_CAPTURE_CONFIRMED=true",
    "MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true",
    "MELANIA_QEMU_X11_CONTINUITY_AFTER role=X11 pid=41 start=91 xid=0x200001 size=8x8",
    "MELANIA_QEMU_X11_SERVER_AFTER pid=40 start=90",
    "MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=49 crtc=48 old_fb=60 fb=59 vblank=109",
    "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
    "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true",
    "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0",
]
QMP = [
    PROOF.BEFORE_PHYS,
    "MELANIA_QEMU_ACPI_S3_SUSPENDED=true",
    "MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true",
    "MELANIA_QEMU_DUAL_PROTECTED_CRTC_QMP_ALL_BLACK=true",
    "MELANIA_QEMU_DUAL_REPLAY_CRTC_WINDOWS_VERIFIED=true",
    "MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true",
    "MELANIA_QEMU_DUAL_REDRAW_CRTC_WINDOWS_VERIFIED=true",
]


class X11SleepContinuity(unittest.TestCase):
    def test_exact_identity_and_protected_receipt_order(self):
        self.assertEqual(PROOF.verify_reports(SERIAL, QMP), (8, 8))
        for index, old, new in ((10, "pid=41", "pid=97"), (10, "start=91", "start=92"),
                                (10, "0x200001", "0x200002"), (10, "role=X11", "role=WAYLAND"),
                                (11, "start=90", "start=92"), (12, "crtc=48", "crtc=40")):
            with self.subTest(index=index, old=old):
                changed = SERIAL.copy()
                changed[index] = changed[index].replace(old, new)
                with self.assertRaises(ValueError):
                    PROOF.verify_reports(changed, QMP)
        with self.assertRaises(ValueError):
            PROOF.verify_reports(SERIAL[:4]+SERIAL[5:], QMP)
        with self.assertRaises(ValueError):
            PROOF.verify_reports(SERIAL+[SERIAL[10]], QMP)
        with self.assertRaises(ValueError):
            PROOF.verify_reports(SERIAL, QMP[:1]+QMP[2:3]+QMP[1:2]+QMP[3:])

    def test_real_capture_format_and_color_comparison(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            rect = (2, 2, 8, 8)
            header = b"P6\n16 12\n255\n"
            left = bytes((12, 13, 14)) * (16 * 12)
            background = bytes((17, 18, 19)) * (16 * 12)

            def paint(color):
                return b"".join(color if 2 <= x < 10 and 2 <= y < 10 else
                                background[0:3] for y in range(12) for x in range(16))

            for key, frames in {
                "x11-presleep": (left, paint(PROOF.OLD_RGB)),
                "dual-protected-wake": (bytes(len(left)), bytes(len(left))),
                "dual-scene-wake": (left, paint(PROOF.OLD_RGB)),
                "dual-redraw-wake": (left, paint(PROOF.NEW_RGB)),
            }.items():
                for index, frame in enumerate(frames):
                    (folder / f"{key}-{index}.ppm").write_bytes(header + frame)
            PROOF.verify_captures(folder, rect, (8, 8))
            for key, bad in (
                ("dual-redraw-wake-0", header + background),
                ("dual-redraw-wake-1", header + paint(PROOF.OLD_RGB)),
                ("dual-redraw-wake-1", header + b"\x00" + paint(PROOF.NEW_RGB)[1:]),
                ("dual-protected-wake-1", header + left),
                ("dual-redraw-wake-1", b"P3\n16 12\n255\n" + paint(PROOF.NEW_RGB)),
            ):
                with self.subTest(key=key):
                    path = folder / f"{key}.ppm"
                    old = path.read_bytes()
                    path.write_bytes(bad)
                    with self.assertRaises(ValueError):
                        PROOF.verify_captures(folder, rect, (8, 8))
                    path.write_bytes(old)

    def test_fixture_uses_original_gdk_x11_connection_under_test_only_flag(self):
        fixture = (ROOT / "scripts/melania-qemu-clipboard-gtk.c").read_text()
        self.assertIn('#ifdef MELANIA_QEMU_X11_SLEEP_TEST', fixture)
        self.assertIn('gdk_x11_display_get_xdisplay(display)', fixture)
        self.assertIn('gdk_x11_surface_get_xid(surface)', fixture)
        self.assertIn('XGetWindowAttributes(xdisplay, xid, &attr)', fixture)
        self.assertNotIn('XOpenDisplay(', fixture)
        self.assertIn('gtk_widget_queue_draw(p->sleep_canvas)', fixture)
        self.assertIn('!p.x11 || p.allow_geometry || strcmp(sleep, "YES_DISPOSABLE_QEMU")', fixture)
