"""Receipt parsing tests; real QEMU S3 is required separately in CI."""
import importlib.util
import unittest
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
    "[  208.479016] PM: suspend entry (deep)",
    "[  208.689440] PM: suspend exit",
    "MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true",
    "MELANIA_NATIVE_SESSION_READY=false",
    "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0",
]


class GuestReceiptTests(unittest.TestCase):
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

    def test_rejects_repeated_reordered_and_failed_receipts(self):
        for lines in (
            RECEIPT + RECEIPT,
            RECEIPT[:2] + [RECEIPT[3], RECEIPT[2]] + RECEIPT[4:],
            RECEIPT + ["MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=1"],
            RECEIPT + ["[  237.909] Kernel panic - not syncing"],
        ):
            with self.subTest(lines=lines), self.assertRaises(RuntimeError):
                wake.guest_receipt_complete(lines)
