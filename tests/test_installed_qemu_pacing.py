import importlib.util
import json
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location(
    "pacing", Path(__file__).resolve().parents[1] / "scripts/verify-installed-qemu-pacing.py")
pacing = importlib.util.module_from_spec(spec)
spec.loader.exec_module(pacing)


def trace():
    acks = [f"MELANIA_NATIVE_CONTINUOUS_KMS_ACK={i} generation={i}" for i in range(1, 50)]
    stamps = [i * 20_000_000 + (15_000_000_000 if i > 24 else 0) for i in range(1, 50)]
    marks = [f"{pacing.MARKER} sequence={i} generation={i} monotonic_ns={n}"
             for i, n in enumerate(stamps, 1)]
    idle = pacing.IDLE + json.dumps({"window_monotonic_ns": {"start": stamps[-1] + 1}})
    return acks + [idle] + marks


class InstalledPacing(unittest.TestCase):
    def test_exact_bursts_leave_pause_and_clearing_out(self):
        result = pacing.verify(trace())
        self.assertEqual(result["first_client_burst"], {"intervals": 23, "median_ms": 20, "max_ms": 20})
        self.assertEqual(result["second_client_burst"], result["first_client_burst"])
        self.assertEqual(result["intentional_pause_ms"], 15020)
        self.assertEqual(result["clearing_interval_ms"], 20)

    def test_missing_duplicate_unmatched_and_invalid_receipts_rejected(self):
        data = trace()
        bad = [data[:-1], data + data[-1:], data[:1] + data[2:],
               data + [pacing.MARKER + "_INVALID=true"],
               data[:-1] + [data[-1].replace("generation=49", "generation=50")]]
        for case in bad:
            with self.subTest(case=case[-1]), self.assertRaises(ValueError):
                pacing.verify(case)

    def test_synthetic_spacing_and_nonquiet_final_receipt_rejected(self):
        data = trace()
        no_pause = data[:50] + [line.rsplit("=", 1)[0] + "=" + str(i * 16_000_000)
                                for i, line in enumerate(data[50:], 1)]
        with self.assertRaisesRegex(ValueError, "known client pause"):
            pacing.verify(no_pause)
        data[49] = pacing.IDLE + json.dumps({"window_monotonic_ns": {"start": 10}})
        with self.assertRaisesRegex(ValueError, "clearing receipt"):
            pacing.verify(data)
