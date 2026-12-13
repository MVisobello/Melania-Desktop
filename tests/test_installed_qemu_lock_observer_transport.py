"""Private host-observer fixture framing, not authentication or QEMU evidence."""
import socket
import sys
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "scripts"))
from qemu_live_lock_graphical_credential import read_installed_guest_credential, wrong_for


class InstalledObserverTransport(unittest.TestCase):
    def assert_recovers_timeout(self, chunks, expected=None):
        observer, guest = socket.socketpair()
        with observer, guest:
            observer.settimeout(0.4)
            for data in chunks:
                guest.sendall(data)
            guest.shutdown(socket.SHUT_WR)
            if expected is None:
                with self.assertRaisesRegex(RuntimeError, "^invalid private installed-VM credential record$"):
                    read_installed_guest_credential(observer)
            else:
                got = read_installed_guest_credential(observer)
                self.assertEqual(got, expected)
                self.assertNotEqual(wrong_for(got), got)
                self.assertEqual(observer.recv(1), b"X")
            self.assertEqual(observer.gettimeout(), 0.4)

    def test_exact_record_leaves_following_phase_byte_untouched(self):
        value = b"12" * 12
        self.assert_recovers_timeout([value[:8], value[8:] + b"\nX"], value)

    def test_rejects_truncated_overlong_and_non_hex_records(self):
        for frame in (b"0" * 23 + b"\n", b"0" * 25 + b"\n", b"!" * 24 + b"\n"):
            with self.subTest(length=len(frame)):
                self.assert_recovers_timeout([frame])
