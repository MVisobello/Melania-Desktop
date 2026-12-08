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

    def test_identity_only_guest_receipt_rejects_replaced_server_or_input(self):
        path = ROOT / "scripts/wake-qemu-native-sleep.py"
        spec = importlib.util.spec_from_file_location("identity_only_guest_receipt", path)
        wake = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(wake)
        pinned = " gtk=41 gtk_start=91 xid=0x200001 xwayland=40 xwayland_start=90"
        events = [
            "MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true",
            "MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_HEAD_ARMED=true",
            "MELANIA_QEMU_PAM_PREFLIGHT_ACCEPT_AND_DENY=true",
            "MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_PASS=true",
            "MELANIA_NATIVE_X11_SLEEP_BEFORE" + pinned,
            "MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true",
            "MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2",
            "MELANIA_NATIVE_DUAL_SLEEP_PRIOR_DRM_RELEASE_VERIFIED=true",
            "MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
            "MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS=4163219210",
            "MELANIA_NATIVE_DUAL_SLEEP_RETAINED_SCENE_VERIFIED=2",
            "MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_COVERAGE=true",
            "MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_POST_CAPTURE_VERIFIED=true",
            "MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true",
            "MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true",
            "MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true",
            "MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true",
            "MELANIA_NATIVE_X11_SLEEP_AFTER" + pinned,
            "MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
            "MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_BASELINE_RESTORED=true",
            "MELANIA_QEMU_KERNEL_PM_RECEIPT=PM: suspend entry (deep)",
            "MELANIA_QEMU_KERNEL_PM_RECEIPT=PM: suspend exit",
            "MELANIA_QEMU_X11_SLEEP_ORIGINAL_GTK_IDENTITY_VERIFIED=true",
            "MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true",
            "MELANIA_NATIVE_SESSION_READY=false",
            "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0",
        ]
        opts = dict(require_dual_retained=True, require_dual_pam=True,
                    require_dual_x11_identity=True)
        self.assertTrue(wake.guest_receipt_complete(events, **opts))
        for bad in (events[:19]+[events[19].replace("start=90", "start=95")]+events[20:],
                    events+["MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true"],
                    events+["MELANIA_NATIVE_CONTROL_SOCKET_READY=/tmp/socket"],
                    events+[events[19]]):
            with self.assertRaises(RuntimeError):
                wake.guest_receipt_complete(bad, **opts)
        self.assertFalse(wake.guest_receipt_complete(events[:16]+events[17:], **opts))

    def test_pixel_replay_requires_two_complete_independent_original_images(self):
        from unittest.mock import patch
        wake_path = ROOT / "scripts/wake-qemu-native-sleep.py"
        spec = importlib.util.spec_from_file_location("x11_retained_replay", wake_path)
        wake = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(wake)
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            p0, p1 = (folder/f"original-{i}.ppm" for i in (0,1))
            s0, s1 = (folder/f"replay-{i}.ppm" for i in (0,1))
            serial = folder / "serial"
            serial.write_text("MELANIA_NATIVE_SLEEP_DUAL_SCENE_AWAITING_QMP=true\n")

            def image(head):
                w, h, x, y, color = ((1280,800,300,210,(31,135,204)),
                                      (1024,768,790,280,(214,59,36)))[head]
                data = bytearray(bytes((20,31,46))*(w*h))
                for dx, dy in ((0,0),(-70,-45),(70,45)):
                    start = 3*((y+dy)*w+x+dx)
                    data[start:start+3] = bytes(color)
                return f"P6\n{w} {h}\n255\n".encode() + data

            original = (image(0), image(1))
            p0.write_bytes(original[0])
            p1.write_bytes(original[1])
            for failure in (False, True):
                with self.subTest(failure=failure):
                    def screendump(qmp_path, command, args):
                        index = args["head"]
                        data = original[index]
                        if index==0 and failure:
                            data = data[:-1] + bytes((data[-1]^3,))
                        Path(args["filename"]).write_bytes(data)

                    def ack(data):
                        self.assertEqual(data, b"S")
                        with serial.open("a") as log:
                            log.write("MELANIA_NATIVE_SLEEP_DUAL_SCENE_QMP_CAPTURE_CONFIRMED=true\n")

                    with patch.object(wake, "qmp", side_effect=screendump), \
                         patch.object(Path, "is_socket", return_value=True), \
                         patch.object(wake.socket, "socket") as socket, \
                         patch.object(wake.time, "sleep"):
                        socket.return_value.__enter__.return_value.sendall.side_effect = ack
                        def capture():
                            wake.capture_protected_crtc(folder/"qmp", serial, folder/"barrier", s0,
                                                        second=s1, replay=True, x11_reference=(p0,p1))
                        if failure:
                            with self.assertRaisesRegex(ValueError, "independent pre-sleep"):
                                capture()
                            socket.assert_not_called()
                        else:
                            capture()
                            socket.assert_called_once()

class X11FreshKmsPixels(unittest.TestCase):
    def test_exact_green_only_inside_original_right_window(self):
        import runpy
        verify = runpy.run_path(str(ROOT / "scripts/wake-qemu-native-sleep.py"))["require_x11_fresh_right"]
        header = b"P6\n1024 768\n255\n"
        bg = bytes((20,31,46))
        red = bytes((214,59,36))
        green = bytes((94,201,88))
        def make_frame(color):
            row = bg * 1024
            region = bg * 650 + color * 280 + bg * 94
            return header + row * 190 + region * 180 + row * 398
        prior, fresh = make_frame(red), make_frame(green)
        verify(prior, fresh)
        for malformed in (prior, fresh[:-1], fresh[:-1] + b"\x00"):
            with self.assertRaises(ValueError):
                verify(prior, malformed)
