"""Receipt parsing tests; real QEMU S3 is required separately in CI."""
import importlib.util
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

spec = importlib.util.spec_from_file_location(
    "wake_qemu_native_sleep",
    Path(__file__).resolve().parents[1] / "scripts" / "wake-qemu-native-sleep.py",
)
wake = importlib.util.module_from_spec(spec)
spec.loader.exec_module(wake)


RECEIPT = [
    "MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true",
    "MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS=4163219210",
    "MELANIA_QEMU_KERNEL_PM_RECEIPT=[  208.479016] PM: suspend entry (deep)",
    "MELANIA_QEMU_KERNEL_PM_RECEIPT=[  208.689440] PM: suspend exit",
    "MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true",
    "MELANIA_NATIVE_SESSION_READY=false",
    "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0",
]


class GuestReceiptTests(unittest.TestCase):
    def test_dual_capture_requires_independent_black_heads_before_acknowledging(self):
        for fault in (None, "colored", "wrong-size", "truncated"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                serial = root / "serial"
                serial.write_text("MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_AWAITING_QMP=true\n")
                captures = []
                first, second = root / "first.ppm", root / "second.ppm"

                def screendump(qmp_path, command, args):
                    index = args["head"]
                    path = Path(args["filename"])
                    self.assertEqual((command, args["device"]), ("screendump", "sleep-gpu"))
                    self.assertEqual(path, (first, second)[index])
                    captures.append(index)
                    size = (1280, 800) if index == 0 or fault == "wrong-size" else (1024, 768)
                    w, h = size
                    data = f"P6\n{w} {h}\n255\n".encode() + bytes(w * h * 3)
                    if index == 1 and fault == "colored":
                        data = data[:-1] + b"\x01"
                    if index == 1 and fault == "truncated":
                        data = data[:-1]
                    path.write_bytes(data)

                def ack(data):
                    self.assertEqual(captures, [0, 1])
                    self.assertEqual(data, b"D")
                    with serial.open("a") as out:
                        out.write("MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_QMP_CAPTURE_CONFIRMED=true\n")

                with patch.object(wake, "qmp", side_effect=screendump), \
                     patch.object(Path, "is_socket", return_value=True), \
                     patch.object(wake.socket, "socket") as socket, \
                     patch.object(wake.time, "sleep"):
                    socket.return_value.__enter__.return_value.sendall.side_effect = ack
                    def capture():
                        wake.capture_protected_crtc(root / "qmp", serial, root / "barrier", first,
                                                    second=second)
                    if fault is None:
                        capture()
                        socket.assert_called_once()
                    else:
                        with self.assertRaises(ValueError):
                            capture()
                        socket.assert_not_called()
                        self.assertEqual(captures, [0, 1] * 10)

    def test_dual_replay_captures_distinct_retained_color_on_each_head(self):
        for head, (w, h, x, y, color) in enumerate((
            (1280, 800, 340, 232, (47, 71, 68)),
            (1024, 768, 838, 302, (64, 102, 111)),
        )):
            with self.subTest(head=head):
                header = f"P6\n{w} {h}\n255\n".encode()
                rgb = bytearray(bytes((27, 33, 58)) * (w * h))
                with self.assertRaises(ValueError):
                    wake.require_dual_replay_ppm(header + rgb, head)
                for dx, dy in ((0, 0), (-100, -70), (100, 70)):
                    offset = 3 * ((y + dy) * w + x + dx)
                    rgb[offset:offset+3] = bytes(color)
                wake.require_dual_replay_ppm(header + rgb, head)
                with self.assertRaises(ValueError):
                    wake.require_dual_replay_ppm(header + rgb, 1-head)

    def test_dual_redraw_captures_fresh_right_and_exact_unchanged_left_before_ack(self):
        def image(head, rgb):
            width, height, x, y = ((1280, 800, 340, 232), (1024, 768, 838, 302))[head]
            pixels = bytearray(bytes((27, 33, 58)) * (width * height))
            for dx, dy in ((0, 0), (-100, -70), (100, 70)):
                offset = 3 * ((y + dy) * width + x + dx)
                pixels[offset:offset+3] = bytes(rgb)
            return f"P6\n{width} {height}\n255\n".encode() + pixels

        left = image(0, (47, 71, 68))
        original_right = image(1, (64, 102, 111))
        fresh_right = image(1, (211, 93, 167))
        with self.assertRaises(ValueError):
            wake.require_dual_replay_ppm(original_right, 1, redraw=True)
        for fault in (None, "left-elsewhere", "right-stale"):
            with self.subTest(fault=fault), tempfile.TemporaryDirectory() as work:
                root = Path(work)
                serial, old_left = root / "serial", root / "previous-left"
                awaiting = "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_AWAITING_QMP=true\n"
                serial.write_text(awaiting)
                old_left.write_bytes(left)
                frames = [left, fresh_right]
                if fault == "left-elsewhere":
                    frames[0] = left[:-1] + bytes([left[-1] ^ 16])
                if fault == "right-stale":
                    frames[1] = original_right
                heads = []
                def dump(path, kind, arguments):
                    self.assertEqual(kind, "screendump")
                    heads.append(arguments["head"])
                    Path(arguments["filename"]).write_bytes(frames[arguments["head"]])
                def ack(data):
                    self.assertEqual(data, b"T")
                    self.assertEqual(heads, [0, 1])
                    serial.write_text(awaiting + "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true\n")
                with patch.object(wake, "qmp", side_effect=dump), \
                     patch.object(Path, "is_socket", return_value=True), \
                     patch.object(wake.socket, "socket") as socket, \
                     patch.object(wake.time, "sleep"):
                    socket.return_value.__enter__.return_value.sendall.side_effect = ack
                    def capture():
                        wake.capture_protected_crtc(root / "qmp", serial, root / "barrier", root / "left",
                            second=root / "right", replay=True, unchanged_left=old_left)
                    if fault is None:
                        capture()
                        socket.assert_called_once()
                    else:
                        with self.assertRaises(ValueError):
                            capture()
                        socket.assert_not_called()

    def test_requires_full_receipt(self):
        for i in range(len(RECEIPT)):
            self.assertFalse(wake.guest_receipt_complete(RECEIPT[:i]))
        self.assertTrue(wake.guest_receipt_complete(RECEIPT))

    def test_missing_deep_sleep_or_minimum_gap_is_not_success(self):
        self.assertFalse(wake.guest_receipt_complete(
            [x.replace("(deep)", "(s2idle)") for x in RECEIPT]
        ))
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete([x.replace("4163219210", "999999999") for x in RECEIPT])

    def test_live_kernel_trace_cannot_replace_or_duplicate_the_verified_readout(self):
        live = [line.split("=", 1)[1] for line in RECEIPT[2:4]]
        self.assertTrue(wake.guest_receipt_complete(RECEIPT[:1] + live + RECEIPT[1:]))
        self.assertFalse(wake.guest_receipt_complete(RECEIPT[:1] + live + RECEIPT[1:2] + RECEIPT[4:]))
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(RECEIPT[:4] + RECEIPT[2:4] + RECEIPT[4:])

    def test_logind_mode_requires_ordered_delay_and_signals(self):
        logind = [
            "MELANIA_NATIVE_LOGIND_DELAY_HELD=true",
            "MELANIA_NATIVE_LOGIND_PREPARE=true",
            "MELANIA_NATIVE_LOGIND_DELAY_RELEASED=true",
            "MELANIA_NATIVE_LOGIND_RESUME=true",
        ]
        self.assertFalse(wake.guest_receipt_complete(RECEIPT, require_logind=True))
        self.assertTrue(wake.guest_receipt_complete(RECEIPT[:1] + logind + RECEIPT[1:], True))
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(RECEIPT[:1] + list(reversed(logind)) + RECEIPT[1:], True)

    def test_bridge_requires_real_rollback_and_stays_revoked_after_wake(self):
        bridge = [
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=1",
            "MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true",
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2",
            "MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true",
            "MELANIA_NATIVE_SLEEP_RESTORED_ROUTE_WITH_DRM_MASTER=true",
            "MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true",
            "MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2",
            "MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
            "MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS=4000000000",
            "MELANIA_NATIVE_SLEEP_FRESH_PROTECTED_LEASE=true",
            "MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=1 connector=36",
            "MELANIA_NATIVE_SLEEP_PROTECTED_FLIP_RECEIPT connector=36 crtc=39 old_fb=40 fb=41 vblank=0",
            "MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=2 connector=36",
            "MELANIA_NATIVE_SLEEP_PROTECTED_RECEIPT_CONSUMED=true",
            "MELANIA_NATIVE_SLEEP_PROTECTED_COVERAGE_WITHOUT_UNLOCK=true",
            "MELANIA_NATIVE_SLEEP_PROTECTED_RETAINED_SHM_MATCHED=2",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_CONSOLE_RESTORED=true",
            "MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
        ]
        lines = (RECEIPT[:1] + bridge + RECEIPT[2:4] +
                 ["MELANIA_QEMU_SLEEP_TWO_CLIENT_CALLBACKS_VERIFIED=true"] + RECEIPT[4:])
        self.assertTrue(wake.guest_receipt_complete(lines, require_bridge=True))
        self.assertFalse(wake.guest_receipt_complete(RECEIPT, require_bridge=True))
        for marker in bridge:
            self.assertFalse(wake.guest_receipt_complete(
                [line for line in lines if line != marker], require_bridge=True
            ))
        reordered = list(lines)
        reordered[5], reordered[6] = reordered[6], reordered[5]
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(reordered, require_bridge=True)

        wrong_connector = [line.replace("ACK=2 connector=36", "ACK=2 connector=37") for line in lines]
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(wrong_connector, require_bridge=True)
        for old, new in (("old_fb=40", "old_fb=41"),
                         ("crtc=39", "crtc=4294967296"),
                         ("vblank=0", "vblank=4294967296"),
                         ("RECEIPT connector=36", "RECEIPT connector=37")):
            with self.subTest(new=new), self.assertRaises(RuntimeError):
                wake.guest_receipt_complete(
                    [line.replace(old, new) for line in lines], require_bridge=True)


    def test_authenticated_receipt_requires_both_observer_barriers(self):
        bridge = [
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=1",
            "MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true",
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2",
            "MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true",
            "MELANIA_NATIVE_SLEEP_RESTORED_ROUTE_WITH_DRM_MASTER=true",
            "MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true",
            "MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2",
            "MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
            "MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS=4000000000",
            "MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=1 connector=36",
            "MELANIA_NATIVE_SLEEP_PROTECTED_FLIP_RECEIPT connector=36 crtc=39 old_fb=40 fb=41 vblank=0",
            "MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=2 connector=36",
            "MELANIA_NATIVE_SLEEP_PROTECTED_RECEIPT_CONSUMED=true",
            "MELANIA_NATIVE_SLEEP_PROTECTED_COVERAGE_WITHOUT_UNLOCK=true",
            "MELANIA_NATIVE_SLEEP_AUTH_PROTECTED_READY=true",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_SLEEP_AUTH_SCENE_PRESENTED=true",
            "MELANIA_NATIVE_SLEEP_AUTH_SCENE_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_AUTH_SCENE_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_SLEEP_BLACKOUT_CONSOLE_RESTORED=true",
            "MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
        ]
        lines = (RECEIPT[:1] + bridge + RECEIPT[2:4] +
                 ["MELANIA_QEMU_SLEEP_TWO_CLIENT_CALLBACKS_VERIFIED=true"] + RECEIPT[4:])
        self.assertTrue(wake.guest_receipt_complete(lines, require_bridge=True, require_authenticated=True))
        self.assertFalse(wake.guest_receipt_complete(lines, require_bridge=True))
        for marker in bridge[14:20]:
            self.assertFalse(wake.guest_receipt_complete(
                [line for line in lines if line != marker], require_bridge=True,
                require_authenticated=True,
            ))
        i = lines.index("MELANIA_NATIVE_SLEEP_AUTH_SCENE_PRESENTED=true")
        lines[i-1], lines[i] = lines[i], lines[i-1]
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(lines, require_bridge=True, require_authenticated=True)

    def test_usb_probe_waits_for_guest_ready_and_sends_fresh_key_and_click(self):
        with tempfile.TemporaryDirectory() as work:
            serial = Path(work) / "serial"
            serial.write_text("MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true\n")
            events = []

            def qmp_fake(path, request, arguments):
                self.assertEqual(request, "input-send-event")
                events.extend(arguments["events"])
                if len(events) == 6:
                    with serial.open("a") as out:
                        out.write("MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true\n")

            with patch.object(wake, "qmp", qmp_fake):
                wake.probe_authenticated_usb(Path(work) / "qmp", serial)
            self.assertEqual([x["type"] for x in events], ["abs","abs","btn","btn","key","key"])
            self.assertEqual([x["data"]["down"] for x in (events[2],events[3],events[4],events[5])],
                             [True,False,True,False])
            serial.write_text("MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=1\n")
            with patch.object(wake, "qmp") as qmp_not_ready, self.assertRaises(RuntimeError):
                wake.probe_authenticated_usb(Path(work) / "qmp", serial)
            qmp_not_ready.assert_not_called()

    def test_authenticated_ppm_requires_both_window_samples_and_background(self):
        header = b"P6\n1280 800\n255\n"
        pixels = bytearray(1280*800*3)
        samples = ((340,232,(47,71,68)), (830,302,(64,102,111)), (20,20,(27,33,58)))
        for x,y,rgb in samples:
            i=3*(1280*y+x)
            pixels[i:i+3] = bytes(rgb)
        wake.require_authenticated_ppm(header + pixels)
        for x,y,_ in samples:
            bad = bytearray(pixels)
            i=3*(1280*y+x)
            bad[i:i+3] = bytes(3)
            with self.assertRaises(ValueError):
                wake.require_authenticated_ppm(header + bad)

    def test_redraw_rejects_stale_front_and_requires_unchanged_other_window(self):
        header = b"P6\n1280 800\n255\n"
        pixels = bytearray(1280*800*3)
        for x,y,rgb in ((340,232,(47,71,68)), (830,302,(64,102,111)), (20,20,(27,33,58))):
            i = 3*(1280*y+x)
            pixels[i:i+3] = bytes(rgb)
        with self.assertRaises(ValueError):
            wake.require_authenticated_ppm(header + pixels, redraw_frame=1)
        i = 3*(1280*302+830)
        pixels[i:i+3] = bytes((211,93,167))
        wake.require_authenticated_ppm(header + pixels, redraw_frame=1)
        with self.assertRaises(ValueError):
            wake.require_authenticated_ppm(header + pixels)
        i = 3*(1280*232+340)
        pixels[i:i+3] = bytes((211,93,167))
        with self.assertRaises(ValueError):
            wake.require_authenticated_ppm(header + pixels, redraw_frame=1)

    def test_authenticated_stream_rejects_stale_front_and_uploads(self):
        lines = []
        for n in range(1, 9):
            old, new = (46,48) if n % 2 else (48,46)
            lines += [
                f"MELANIA_NATIVE_SLEEP_AUTH_REDRAW_FLIP frame={n} connector=41 crtc=40 old_fb={old} fb={new} vblank={400+3*n}",
                f"MELANIA_NATIVE_SLEEP_AUTH_REDRAW_UPLOAD frame={n} slot=2 bytes=322560 reused=1",
                f"MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE={n}",
            ]
        wake.require_authenticated_stream("\n".join(lines))
        mutations = [
            [*lines[:3], lines[3].replace("old_fb=48 fb=46", "old_fb=46 fb=48"), *lines[4:]],
            [lines[2], lines[0], lines[1], *lines[3:]],
            [*lines[:6], lines[6].replace("vblank=409", "vblank=406"), *lines[7:]],
            [lines[0], lines[1].replace("bytes=322560 reused=1", "bytes=645120 reused=0"), *lines[2:]],
            [lines[0], lines[1].replace("slot=2","slot=1"), *lines[2:]],
            [lines[0], *lines[2:]],
            lines[:-3],
        ]
        for invalid in mutations:
            with self.assertRaises(ValueError):
                wake.require_authenticated_stream("\n".join(invalid))

    def test_protected_ppm_must_be_full_size_and_all_visible_pixels_black(self):
        image = b"P6\n1280 800\n255\n" + bytes(1280 * 800 * 3)
        wake.require_all_black_ppm(image)
        with self.assertRaises(ValueError):
            wake.require_all_black_ppm(image[:-1])
        with self.assertRaises(ValueError):
            wake.require_all_black_ppm(image[:-1] + b"\x01")

    def test_rejects_repeated_reordered_and_failed_receipts(self):
        for lines in (
            RECEIPT + RECEIPT,
            RECEIPT[:2] + [RECEIPT[3], RECEIPT[2]] + RECEIPT[4:],
            RECEIPT + ["MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=1"],
            RECEIPT + ["[  237.909] Kernel panic - not syncing"],
        ):
            with self.subTest(lines=lines), self.assertRaises(RuntimeError):
                wake.guest_receipt_complete(lines)
