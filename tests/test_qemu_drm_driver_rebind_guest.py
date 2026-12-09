"""No live sysfs/netlink/DRM access; tests framing, sequence and guard."""
from pathlib import Path
import runpy
import socket
import struct
import subprocess
import sys
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "scripts/qemu-drm-driver-rebind-guest.py"
M = runpy.run_path(str(SCRIPT))
PARENT = "/devices/pci0000:00/0000:00:05.0"
PRIMARY = PARENT + "/drm/card0"
RENDER = PARENT + "/drm/renderD128"
CREDS = [(socket.SOL_SOCKET, socket.SCM_CREDENTIALS, struct.pack("3i", 0, 0, 0))]


class GuestWitness(unittest.TestCase):
    def test_exact_dedicated_smbios_vendor_and_product_required(self):
        verify = M["verify_dmi"]
        correct_vendor, correct_product = "QEMU\n", "Melania-Rebind-QEMU-Disposable\n"
        verify(correct_vendor, correct_product)
        for vendor, product in (
            (correct_vendor, "Standard PC (Q35 + ICH9, 2009)\n"),
            ("Bochs\n", correct_product),
            ("QEMU-compatible\n", correct_product),
            (correct_vendor, "prefix-" + correct_product),
            (correct_vendor, correct_product.rstrip("\n")),
        ):
            with self.subTest(vendor=vendor, product=product):
                with self.assertRaisesRegex(ValueError, "exact disposable rebind SMBIOS"):
                    verify(vendor, product)

    def test_exact_kernel_framing_and_negative_senders(self):
        data = (f"remove@{PRIMARY}\0ACTION=remove\0DEVPATH={PRIMARY}\0SUBSYSTEM=drm\0SEQNUM=19\0").encode()
        parse = M["parse_event"]
        self.assertEqual(parse(data, (0, 1), 0, CREDS), (19, "drm", "remove", PRIMARY))
        for payload, address, flags, creds in (
            (data, (71, 1), 0, CREDS),
            (data, (0, 2), 0, CREDS),
            (data, (0, 1), socket.MSG_TRUNC, CREDS),
            (data, (0, 1), socket.MSG_CTRUNC, CREDS),
            (data, (0, 1), 0, []),
            (data[:-1], (0, 1), 0, CREDS),
            (data + b"ACTION=add\0", (0, 1), 0, CREDS),
            (data + b"SYNTH_UUID=0\0", (0, 1), 0, CREDS),
            (data.replace(b"remove@", b"add@"), (0, 1), 0, CREDS),
        ):
            with self.subTest(payload=payload, addr=address, flags=flags, creds=creds):
                with self.assertRaises((ValueError, KeyError)):
                    parse(payload, address, flags, creds)

    def test_actual_child_event_cohort_precedes_pci_driver_phase(self):
        rows = [("drm", "remove", PRIMARY), ("drm", "remove", RENDER), ("pci", "unbind", PARENT)]
        verify = M["verify_events"]
        verify(rows, "unbind", PRIMARY, RENDER)
        verify([("drm", "add", PRIMARY), ("drm", "add", RENDER), ("pci", "bind", PARENT)], "bind", PRIMARY, RENDER)
        for events in (
            rows[1:],
            [rows[2], *rows[:2]],
            [*rows, rows[1]],
            [*rows, ("pci", "remove", PARENT)],
            [*rows, ("pci", "add", PARENT)],
            [*rows, ("drm", "add", PRIMARY)],
            [*rows, ("drm", "remove", PARENT + "/drm/card1")],
        ):
            with self.subTest(events=events):
                with self.assertRaises(ValueError):
                    verify(events, "unbind", PRIMARY, RENDER)

    def test_unflagged_real_entry_fails_before_looking_up_any_device(self):
        proc = subprocess.run([sys.executable, str(SCRIPT)], capture_output=True, check=False)
        self.assertEqual(proc.returncode, 1)
        self.assertIn(b"explicit isolated launch opt-in required", proc.stderr)
