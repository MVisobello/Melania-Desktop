"""Contract tests only; this does not execute QEMU or transfer clipboard bytes."""
import runpy
import unittest
from pathlib import Path

PROOF = runpy.run_path(str(Path(__file__).resolve().parents[1] /
                          "scripts/verify-qemu-x11-wake-clipboard.py"))
TOKEN = "0123456789ab" * 2 + "01234567"
PINS = {"WAYLAND": (22, 111), "X11": (33, 121)}


def bridge(phase, t, direction="-", source="-", target="-", owner=(0, 0), resource="-", mime="-"):
    req = PINS[target] if phase == "requested" else (0, 0)
    req_resource = "0x660" if phase == "requested" else "-"
    return (f"MELANIA_NATIVE_X11_WAKE_CLIP phase={phase} direction={direction} source={source} target={target} "
            f"owner_pid={owner[0]} owner_start={owner[1]} owner_resource={resource} "
            f"request_pid={req[0]} request_start={req[1]} request_resource={req_resource} mime={mime} mono_us={t}")


def client(role, phase, t, sender=None):
    pid, start = PINS[role]
    digest = PROOF["digest"](TOKEN, sender) if sender else "-"
    return f"MELANIA_QEMU_X11_WAKE_CLIP_CLIENT role={role} pid={pid} start={start} phase={phase} digest={digest} mono_us={t}"


class ProtectedClipboardTests(unittest.TestCase):
    def setUp(self):
        self.b = [
            "MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true",
            "MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=true",
            "MELANIA_NATIVE_X11_WAKE_CLIP_STALE_BOTH_CLEARED=true",
            bridge("open", 100),
            bridge("owner", 115, "W2X", "WAYLAND", "X11", PINS["WAYLAND"], "0x113"),
            bridge("requested", 135, "W2X", "WAYLAND", "X11", PINS["WAYLAND"], "0x113", "text/plain"),
            bridge("owner", 160, "X2W", "X11", "WAYLAND", PINS["X11"], "0x220"),
            bridge("requested", 175, "X2W", "X11", "WAYLAND", PINS["X11"], "0x220", "text/plain;charset=utf-8"),
            "MELANIA_NATIVE_X11_WAKE_CLIP_FINAL_SELECTIONS_EMPTY=true",
            bridge("revoked", 190),
            "MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
        ]
        self.logs = {
            "WAYLAND": [client("WAYLAND", "armed", 103), client("WAYLAND", "copy", 112, "WAYLAND"),
                        client("WAYLAND", "read_requested", 170), client("WAYLAND", "pasted", 180, "X11")],
            "X11": [client("X11", "armed", 120), client("X11", "read_requested", 127),
                    client("X11", "pasted", 140, "WAYLAND"), client("X11", "copy", 150, "X11")],
        }

    def check(self):
        PROOF["verify"](self.b, self.logs, PINS, TOKEN)

    def test_exact_two_transfers(self):
        self.check()

    def test_wrong_owner_and_repeated_or_wrong_mime_requests(self):
        for index, old, new in ((4, "owner_pid=22", "owner_pid=23"),
                                (7, "0x220", "0x221"),
                                (7, "request_pid=22", "request_pid=23"),
                                (7, "text/plain;charset=utf-8", "text/uri-list")):
            with self.subTest(index=index, new=new):
                line = self.b[index]
                self.b[index] = line.replace(old, new)
                with self.assertRaises(ValueError):
                    self.check()
                self.b[index] = line
        self.b.insert(5, self.b[4])
        with self.assertRaises(ValueError):
            self.check()

    def test_stale_data_wrong_identity_and_late_receipt(self):
        for replacement in (client("X11", "pasted", 140, "X11"),
                            client("X11", "pasted", 140, "WAYLAND").replace("start=121", "start=122"),
                            client("X11", "pasted", 999, "WAYLAND")):
            self.logs["X11"][2] = replacement
            with self.assertRaises(ValueError):
                self.check()

    def test_refuse_before_pam_and_post_deadline(self):
        self.b[0], self.b[3] = self.b[3], self.b[0]
        with self.assertRaises(ValueError):
            self.check()
        self.b[0], self.b[3] = self.b[3], self.b[0]
        self.b[-2] = bridge("revoked", 13_000_000)
        with self.assertRaises(ValueError):
            self.check()

    def test_scoped_real_usb_requires_all_ordered_gestures_and_no_fixture_mode(self):
        mark = PROOF["USB_PREFIX"]
        good = ["open", "MELANIA_NATIVE_X11_WAKE_CLIP_INPUT=real_usb"] + [
            f"{mark}{edge} sequence={i} slot={slot} evdev={key}"
            for i,(slot,key) in enumerate(PROOF["USB_STAGES"],1)
            for edge in ("WAIT","DELIVERED")
        ] + ["revoked"]
        def audit(lines):
            PROOF["verify_usb"](lines,lines.index("open"),lines.index("revoked"))
        audit(good)
        for altered in (
            good[:1]+["MELANIA_NATIVE_X11_WAKE_CLIP_INPUT=fixture_control"]+good[2:],
            good[:3]+good[4:],
            good[:3]+[good[3].replace("slot=1","slot=2")]+good[4:],
            good[:-2]+[good[-1],good[-2]],
            good[:1]+[good[3]]+good[1:],
        ):
            with self.assertRaises(ValueError):
                audit(altered)

    def test_qmp_driver_uses_real_clicks_and_ctrl_c_v_chords(self):
        from unittest.mock import patch
        wake = runpy.run_path(str(Path(__file__).resolve().parents[1] /
                                  "scripts/wake-qemu-native-sleep.py"))
        probe = wake["probe_x11_clipboard_usb"]
        serial = "\n".join(
            f"MELANIA_NATIVE_X11_WAKE_CLIP_USB_{edge} sequence={i} slot={slot} evdev={code}"
            for i,(slot,code,_) in enumerate(wake["X11_CLIP_USB_STAGES"],1)
            for edge in ("WAIT","DELIVERED")
        ) + "\n"
        calls = []
        def record(_,verb,body):
            self.assertEqual(verb,"input-send-event")
            calls.append(body["events"])
        with patch.object(Path,"read_text",return_value=serial), patch.dict(probe.__globals__,qmp=record):
            probe(Path("qmp"),Path("serial"))
        self.assertEqual(sum(call[0]["type"]=="abs" for call in calls),7)
        self.assertEqual(sum(call[0]["type"]=="btn" for call in calls),14)
        codes = [(item["data"]["key"]["data"],item["data"]["down"])
                 for call in calls for item in call if item["type"]=="key"]
        self.assertEqual(codes.count(("ctrl",True)),4)
        self.assertEqual(codes.count(("ctrl",False)),4)
        self.assertEqual(codes.count(("c",True)),2)
        self.assertEqual(codes.count(("v",True)),2)
