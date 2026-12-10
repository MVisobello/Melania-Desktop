"""Pure fixture tests; no QEMU, root, device or remote access."""
import hashlib
from pathlib import Path
import tempfile
from types import SimpleNamespace
import unittest

from test_qemu_native_terminal_root_witness import script

watch=script("watch-qemu-installed-private-lock")
root=script("qemu-native-terminal-root-supervisor")
READY=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_BLACK_CAPTURE_READY=17 pid=123 reader=0000000000000001 cookie=0000000000000002\n"


class WireOptics(unittest.TestCase):
    def test_exact_root_phase_rejects_duplicates_fallback_and_foreign_marks(self):
        self.assertEqual(watch.exact_marker(READY),(b"17",b"123",b"0000000000000001",b"0000000000000002"))
        self.assertIsNone(watch.exact_marker(b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LOCKED=17\n"))
        for bad in [READY+READY, READY.replace(b"0000000000000002",b"0000000000000001"),
                READY+b"MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_RETURN=fault\n",
                READY+b"MELANIA_QEMU_DM_GREETD_DUAL_THEN_LABWC_PASS=true\n",
                READY+b"MELANIA_NATIVE_WAYLAND_SOCKET_READY=/tmp/forbidden\n",
                READY+b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_QUARANTINED=true\n"]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                watch.exact_marker(bad)

    def test_root_requires_actual_same_wire_callback_followed_by_hold(self):
        pin=SimpleNamespace(session="17",pid=123)
        ack=b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LOCKED=17 pid=123 reader=0000000000000001 cookie=0000000000000002\n"
        held=b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LIVE_BLACK_HELD=true\n"
        self.assertFalse(root.private_wire_held(ack,pin,1,2))
        self.assertTrue(root.private_wire_held(ack+held,pin,1,2))
        for bad in [held+ack, ack+ack+held, ack.replace(b"pid=123",b"pid=124")+held,
                ack+held+b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURNED_BOOT=17\n"]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                root.private_wire_held(bad,pin,1,2)

    def test_full_ppm_bytes_are_exact_including_last_channel(self):
        with tempfile.TemporaryDirectory() as loc:
            path=Path(loc)/"head.ppm"
            pixels=b"P6\n4 2\n255\n"+bytes(24)
            path.write_bytes(pixels)
            self.assertEqual(watch.verify_black(path,(4,2)),hashlib.sha256(pixels).hexdigest())
            for bad in [pixels+b"\0",pixels[:-1],pixels[:-1]+b"\x01",pixels.replace(b"4 2",b"2 4")]:
                path.write_bytes(bad)
                with self.assertRaises(ValueError): watch.verify_black(path,(4,2))
