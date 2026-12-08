"""Mutation tests for the ordinary KMS lock oracle; does not launch QEMU."""
import importlib.util
import tempfile
import unittest
from unittest.mock import patch
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "ordinary_lock", ROOT / "scripts/verify-qemu-native-ordinary-lock.py")
ORACLE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ORACLE)
OBSERVER_SPEC = importlib.util.spec_from_file_location(
    "ordinary_lock_observer", ROOT / "scripts/observe-qemu-native-ordinary-lock.py")
OBSERVER = importlib.util.module_from_spec(OBSERVER_SPEC)
OBSERVER_SPEC.loader.exec_module(OBSERVER)

NONCE = "7caf217aecc19d72b2473604138c5f6e"
RECEIPTS = (
    "DISPOSABLE_ORDINARY_LOCK=true",
    "VISIBLE connector=41 crtc=40 fb=50 width=2 height=2",
    "VISIBLE connector=49 crtc=48 fb=51 width=2 height=2",
    "LOCK_REQUEST locker=42 ordinary=43",
    "BLACK_FLIP connector=41 crtc=40 old_fb=50 fb=60",
    "BLACK_FLIP connector=49 crtc=48 old_fb=51 fb=61",
    f"PRECONFIRM_CHALLENGE nonce={NONCE}",
    f"PRECONFIRM_QMP_ACK nonce={NONCE}",
    "LOCKED_SENT locker=42",
    "LOCKED_RECEIVED locker=42",
    "LOCKER_DIED locker=42",
    "INPUT_INJECTED ordinary=43 key=1 click=1",
    "INPUT_BLOCKED ordinary=43 key=1 click=1",
    "AFTER_EXIT connector=49 crtc=48 fb=61",
    "AFTER_EXIT connector=41 crtc=40 fb=60",
    "POSTEXIT_QMP_ACK=true",
    "EXIT=0",
)


def preconfirm_serial():
    return [ORACLE.PREFIX + row for row in RECEIPTS[4:7]] + [
        "MELANIA_LOCK_PROBE_AWAITING_PRECONFIRM=true",
    ]


class OrdinaryLockReceipts(unittest.TestCase):
    def setUp(self):
        tmp = tempfile.TemporaryDirectory()
        self.addCleanup(tmp.cleanup)
        self.report = Path(tmp.name)
        self.write(RECEIPTS)
        for connector in (41, 49):
            for phase in ("visible", "preconfirm", "after-exit"):
                self.picture(phase, connector, bytes([15 if phase == "visible" else 0]) * 12)

    def write(self, records):
        (self.report / "ordinary-lock-receipts.log").write_text(
            "".join(ORACLE.PREFIX + record + "\n" for record in records))

    def picture(self, phase, connector, pixels):
        (self.report / f"ordinary-lock-{phase}-{connector}.ppm").write_bytes(
            b"P6\n2 2\n255\n" + pixels)

    def test_exact_two_head_sequence(self):
        ORACLE.verify(self.report, 2)

    def test_static_or_replayed_ack_is_rejected(self):
        for ack in ("PRECONFIRM_QMP_ACK=true", "PRECONFIRM_QMP_ACK nonce=" + "a" * 32):
            self.write(RECEIPTS[:7] + (ack,) + RECEIPTS[8:])
            with self.assertRaises(ValueError):
                ORACLE.verify(self.report, 2)

    def test_host_rejects_malformed_duplicate_late_or_already_acked_challenge(self):
        rows = preconfirm_serial()
        self.assertEqual(OBSERVER.preconfirm_challenge(rows, 2), bytes.fromhex(NONCE))
        for bad in (rows[:2] + [rows[-1], rows[-2]], rows[:-1] + rows[-2:],
                    rows[:2] + [rows[2].replace(NONCE, "0" * 32), rows[3]]):
            with self.assertRaises(ValueError):
                OBSERVER.preconfirm_challenge(bad, 2)
        for ack in ("PRECONFIRM_QMP_ACK=true", RECEIPTS[7]):
            with self.assertRaises(RuntimeError):
                OBSERVER.preconfirm_challenge(rows + [ORACLE.PREFIX + ack], 2)

    def test_host_echoes_exact_nonce_only_after_both_real_capture_requests(self):
        serial = self.report / "serial.log"
        serial.write_text("\n".join(preconfirm_serial()) + "\n")
        events = []
        for connector in (41, 49):
            (self.report / f"ordinary-lock-preconfirm-{connector}.ppm").unlink()

        def mock_qmp(qmp, verb, args):
            self.assertEqual(verb, "screendump")
            events.append(args["head"])
            Path(args["filename"]).write_bytes(b"P6\n2 2\n255\n" + bytes(12))

        with patch.object(OBSERVER, "QMP", side_effect=mock_qmp), \
                patch.object(OBSERVER.socket, "socket") as barrier:
            wire = barrier.return_value.__enter__.return_value
            wire.sendall.side_effect = events.append
            OBSERVER.capture(self.report / "qmp", self.report / "barrier", serial,
                             self.report, "PRECONFIRM", {41: (0, 2, 2), 49: (1, 2, 2)})
            self.assertEqual(events, [0, 1, b"P" + bytes.fromhex(NONCE)])

    def test_challenge_replaced_while_qmp_captures_is_not_echoed(self):
        serial = self.report / "serial.log"
        rows = preconfirm_serial()
        serial.write_text("\n".join(rows) + "\n")
        for connector in (41, 49):
            (self.report / f"ordinary-lock-preconfirm-{connector}.ppm").unlink()

        def mock_qmp(qmp, verb, args):
            Path(args["filename"]).write_bytes(b"P6\n2 2\n255\n" + bytes(12))
            if args["head"] == 1:
                serial.write_text("\n".join(line.replace(NONCE, "4" * 32) for line in rows) + "\n")

        with patch.object(OBSERVER, "QMP", side_effect=mock_qmp), \
                patch.object(OBSERVER.socket, "socket") as barrier:
            with self.assertRaisesRegex(RuntimeError, "changed during capture"):
                OBSERVER.capture(self.report / "qmp", self.report / "barrier", serial,
                                 self.report, "PRECONFIRM", {41: (0, 2, 2), 49: (1, 2, 2)})
            barrier.assert_not_called()

    def test_each_receipt_is_required(self):
        for i in range(len(RECEIPTS)):
            with self.subTest(missing=RECEIPTS[i]):
                self.write(RECEIPTS[:i] + RECEIPTS[i+1:])
                with self.assertRaises((ValueError, OSError)):
                    ORACLE.verify(self.report, 2)

    def test_duplicate_trailing_and_premature_locked_are_rejected(self):
        early = list(RECEIPTS)
        early[7], early[8] = early[8], early[7]
        for rows in (early, RECEIPTS + (RECEIPTS[8],), RECEIPTS[:10] + RECEIPTS[9:]):
            self.write(rows)
            with self.assertRaises(ValueError):
                ORACLE.verify(self.report, 2)

    def test_wrong_route_or_reused_framebuffer_is_rejected(self):
        for i, forged in (
            (4, "BLACK_FLIP connector=41 crtc=48 old_fb=50 fb=60"),
            (4, "BLACK_FLIP connector=41 crtc=40 old_fb=50 fb=51"),
            (13, "AFTER_EXIT connector=49 crtc=48 fb=60"),
            (13, "AFTER_EXIT connector=41 crtc=40 fb=60"),
            (12, "INPUT_BLOCKED ordinary=42 key=1 click=1"),
            (10, "LOCKER_DIED locker=43"),
        ):
            with self.subTest(forged=forged):
                self.write(RECEIPTS[:i] + (forged,) + RECEIPTS[i+1:])
                with self.assertRaises(ValueError):
                    ORACLE.verify(self.report, 2)

    def test_results_cannot_hide_a_lit_pixel_or_an_already_black_desktop(self):
        cases = [
            ("visible", 41, bytes(12)),
            ("preconfirm", 41, bytes(11) + b"\0\1"),
            ("preconfirm", 49, bytes(11) + b"\1"),
            ("after-exit", 41, b"\1" + bytes(11)),
            ("after-exit", 49, b"\1" + bytes(11)),
        ]
        for phase, connector, forged in cases:
            with self.subTest(phase=phase, connector=connector):
                self.picture(phase, connector, forged)
                with self.assertRaises(ValueError):
                    ORACLE.verify(self.report, 2)
                self.picture(phase, connector, bytes([15 if phase == "visible" else 0]) * 12)


    def test_host_map_requires_every_named_connector(self):
        lines = [ORACLE.PREFIX + row for row in RECEIPTS[1:3]]
        self.assertEqual(OBSERVER.output_routes(lines, {41: 0, 49: 1}),
                         {41: (0, 2, 2), 49: (1, 2, 2)})
        self.assertRaises(ValueError, OBSERVER.output_routes, lines, {41: 0, 50: 1})

    def test_observer_will_not_ack_if_locked_is_already_reported(self):
        serial = self.report / "serial.log"
        serial.write_text("\n".join(preconfirm_serial() + [ORACLE.PREFIX + RECEIPTS[8]]) + "\n")
        for connector in (41, 49):
            (self.report / f"ordinary-lock-preconfirm-{connector}.ppm").unlink()

        def mock_qmp(qmp, verb, args):
            self.assertEqual(verb, "screendump")
            self.assertEqual(args["device"], "ordinary-lock-gpu")
            Path(args["filename"]).write_bytes(b"P6\n2 2\n255\n" + bytes(12))

        with patch.object(OBSERVER, "QMP", side_effect=mock_qmp), \
                patch.object(OBSERVER.socket, "socket") as barrier:
            with self.assertRaisesRegex(RuntimeError, "before independent"):
                OBSERVER.capture(self.report / "qmp", self.report / "barrier", serial,
                                 self.report, "PRECONFIRM", {41: (0, 2, 2), 49: (1, 2, 2)})
            barrier.assert_not_called()


if __name__ == "__main__":
    unittest.main()
