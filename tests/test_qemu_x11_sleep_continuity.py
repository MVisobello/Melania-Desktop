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

class X11SleepContinuity(unittest.TestCase):
    def test_receipt_framing_keeps_invalid_boot_noise_without_repair(self):
        with tempfile.TemporaryDirectory() as work:
            evidence = Path(work) / "serial"
            bad_noise = b"kernel interrupted glyph: \xe2\x8f"
            raw = bad_noise + b"\nMELANIA_OK=true\r\n"
            evidence.write_bytes(raw)
            rows = list(PROOF.evidence_lines(evidence))
            self.assertEqual(rows[0].encode("utf-8", errors="surrogateescape"), bad_noise)
            self.assertEqual(rows[1], "MELANIA_OK=true")
            self.assertEqual(evidence.read_bytes(), raw)

    def test_receipt_framing_rejects_malformed_and_non_lf_markers(self):
        with tempfile.TemporaryDirectory() as work:
            evidence = Path(work) / "serial"
            for receipt in (b"MELANIA_OK=true", b"MELANIA_OK=tr\x00ue\n",
                            b"MELANIA_OK=true\xe2\n", b"MELANIA_OK=true\r\r\n"):
                with self.subTest(receipt=receipt):
                    evidence.write_bytes(receipt)
                    with self.assertRaisesRegex(ValueError, "malformed evidence marker"):
                        list(PROOF.evidence_lines(evidence))
            evidence.write_bytes(b"boot\vMELANIA_OK=true\n")
            self.assertNotIn("MELANIA_OK=true", list(PROOF.evidence_lines(evidence)))

    def test_qmp_requires_each_marker_once_and_in_order(self):
        qmp = list(PROOF.QMP_REQUIRED)
        PROOF.verify_qmp(qmp)
        for malformed in (qmp[:-1], qmp + [qmp[0]],
                          qmp[:1] + qmp[2:3] + qmp[1:2] + qmp[3:]):
            with self.assertRaises(ValueError):
                PROOF.verify_qmp(malformed)

    def test_offline_audit_rechecks_actual_gtk_roundtrip_against_bridge(self):
        serial = [
            line for phase in ("BEFORE", "AFTER")
            for line in (
                f"MELANIA_NATIVE_X11_SLEEP_{phase} gtk=41 gtk_start=91 xid=0x200001 xwayland=40 xwayland_start=90",
                f"MELANIA_QEMU_X11_CONTINUITY_{phase} role=X11 pid=41 start=91 xid=0x200001 size=280x180",
            )
        ]
        PROOF.verify_gtk_identity(serial)
        with self.assertRaises(ValueError):
            PROOF.verify_gtk_identity(serial[:-1] + [serial[-1].replace("start=91", "start=301")])
        with self.assertRaises(ValueError):
            PROOF.verify_gtk_identity(serial + [serial[-1]])
        with self.assertRaises(ValueError):
            PROOF.verify_gtk_identity(serial[:-1])

    def test_pre_auth_warmup_has_only_neutral_pixels_and_no_scanout_authority(self):
        wake = (ROOT / "melania-native/src/native_gbm_dual_wake.rs").read_text()
        warm = wake.split("fn warm_x11_black_replay_target(", 1)[1].split("fn render_black_cohort(", 1)[0]
        self.assertIn("let neutral=[0u8;16*16*4]", warm)
        self.assertEqual(warm.count("renderer.import_memory(&neutral"), 2)
        self.assertIn("frame.finish()?.wait()?", warm)
        for forbidden in ("replay.scene", "snapshot", "card:", "page_flip", "submit", "input"):
            with self.subTest(forbidden=forbidden):
                self.assertNotIn(forbidden, warm)
        self.assertLess(wake.index("let warm_outputs=warm_x11.then("),
                        wake.index("let mut still_protected="))
        before = wake.split("if let Some(outputs)=warm_outputs {", 1)[1].split("let wrong=Password", 1)[0]
        self.assertLess(before.index("still_protected()?"), before.index("warm_x11_black_replay_target("))
        self.assertIn("slots.iter().find(|&&fb|fb!=route.original_fb)", before)
        self.assertGreater(before.rindex("still_protected()?"), before.index("warm_x11_black_replay_target("))
        self.assertLess(wake.index("begin_confirmed_scene_replay"), wake.index("take_confirmed_scene_for_renderer"))
        self.assertLess(wake.index("take_confirmed_scene_for_renderer"), wake.index("rebuild_logical_scene_textures"))
        self.assertLess(wake.index("rebuild_logical_scene_textures"), wake.index("present_first_wake_frame"))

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

        # Extend the same ordering fixture with two independently routed
        # redraws. A missing teardown may not produce a passing receipt.
        insert = events.index("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true")
        right = "MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=49 crtc=48 old_fb=60 fb=59 vblank=1253"
        left = "MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=41 crtc=40 old_fb=58 fb=57 vblank=17385"
        joint = events[:insert] + [
            "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 connector=41 crtc=40 old_fb=57 fb=58",
            "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 connector=49 crtc=48 old_fb=59 fb=60",
            "MELANIA_NATIVE_SLEEP_DUAL_SCENE_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_DUAL_SCENE_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true",
            "MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true",
            right,
            "MELANIA_NATIVE_SLEEP_X11_REDRAW_1_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_X11_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=true",
            left,
            left.replace("DUAL_SLEEP_REDRAW_FLIP", "S3_DMA_KMS_FRONT_VERIFIED"),
            "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
            "MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1",
            "MELANIA_NATIVE_S3_DMA_SAME_PEER_PRESENTED=true",
            "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true",
        ] + events[insert:]
        before = joint.index("MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true")
        joint[before:before] = [
            "MELANIA_NATIVE_SLEEP_X11_PRESLEEP_AWAITING_QMP=true",
            "MELANIA_NATIVE_SLEEP_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true",
        ]
        tail = joint.index("MELANIA_QEMU_X11_SLEEP_ORIGINAL_GTK_IDENTITY_VERIFIED=true")
        joint.insert(tail, "MELANIA_QEMU_X11_RIGHT_ORIGINAL_GTK_F9_ROUNDTRIP=true")
        joint.insert(tail + 2, "MELANIA_QEMU_JOINT_ORIGINAL_NATIVE_AND_X11_CLIENTS_VERIFIED=true")
        joint_opts = dict(opts, require_dual_replay=True, require_dual_x11_replay=True,
                          require_dual_x11_redraw=True, require_joint_native_x11=True)
        self.assertTrue(wake.guest_receipt_complete(joint, **joint_opts))
        self.assertFalse(wake.guest_receipt_complete(joint[:-1], **joint_opts))
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(joint + [right], **joint_opts)
        with self.assertRaises(RuntimeError):
            wake.guest_receipt_complete(
                [line.replace("connector=41 crtc=40 old_fb=58 fb=57",
                              "connector=43 crtc=42 old_fb=58 fb=57") for line in joint], **joint_opts)
        self.assertFalse(wake.guest_receipt_complete(
            [left if line == right else right if line == left else line for line in joint], **joint_opts))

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
