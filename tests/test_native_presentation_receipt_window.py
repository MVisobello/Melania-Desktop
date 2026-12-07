import importlib.util
from pathlib import Path
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "extract-native-receipt-window.py"
SPEC = importlib.util.spec_from_file_location("extract_native_receipt_window", SCRIPT)
TRACE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(TRACE)


def event(seq, ns, *, epoch=2, heads=(36, 43), gen=5):
    return [*(f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={seq} generation={gen} "
               f"connector={head} crtc={head-1} fb={50+i}" for i, head in enumerate(heads)),
            f"MELANIA_NATIVE_QEMU_SCENE_RECEIPT epoch={epoch} sequence={seq} generation={gen} monotonic_ns={ns}",
            f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={seq} generation={gen}"]


class ReceiptWindow(unittest.TestCase):
    def test_disallows_mixing_guest_or_process_clock_domains(self):
        domain = {"boot": "01234567-89ab-cdef-0123-456789abcdef", "pid": 42,
                  "start_ticks": 4096, "time_ns": 20019}
        header = "MELANIA_NATIVE_QEMU_CLOCK_DOMAIN " + " ".join(f"{k}={v}" for k, v in domain.items())
        events = event(1, 1000) + event(2, 3000)
        self.assertEqual(TRACE.extract_window([header] + events, 1500, 2500,
                                               expected_domain=domain), [])
        for field in ("pid", "start_ticks", "time_ns", "boot"):
            wrong = {**domain, field: "another" if field == "boot" else domain[field] + 1}
            with self.subTest(field=field), self.assertRaisesRegex(ValueError, "worker clock domain"):
                TRACE.extract_window([header] + events, 1500, 2500, expected_domain=wrong)
        for log in (events, [header, header] + events, events + [header],
                    [header.replace("pid=42", "pid=0")] + events):
            with self.subTest(log=log), self.assertRaises(ValueError):
                TRACE.extract_window(log, 1500, 2500, expected_domain=domain)

    def test_idle_requires_both_brackets(self):
        self.assertEqual(TRACE.extract_window(event(1, 1000) + event(2, 3000), 1500, 2500), [])
        with self.assertRaisesRegex(ValueError, "both ends"):
            TRACE.extract_window(event(1, 1000), 1500, 2500)
        with self.assertRaisesRegex(ValueError, "both ends"):
            TRACE.extract_window(event(2, 3000), 1500, 2500)

    def test_counts_a_scene_once_after_all_its_kernel_proofs(self):
        log = event(1, 1000) + event(2, 2000) + event(3, 3000, heads=(43,)) + event(4, 4000)
        self.assertEqual(TRACE.extract_window(log, 1500, 4000), [0.0005, 0.0015])

    def test_rejects_bad_epoch_missing_ack_and_ambiguous_routes(self):
        cases = [
            event(1, 1000) + event(2, 3000, epoch=3),
            event(1, 1000) + event(3, 3000),
            event(1, 1000)[:-1] + event(2, 3000),
            event(1, 1000) + event(2, 3000, heads=(36, 36)),
            event(1, 1000) + event(2, 3000, heads=()),
            event(1, 1000) + event(2, 3000)[:-1],
            event(1, 1000) + event(2, 3000, gen=4),
        ]
        for log in cases:
            with self.subTest(log=log):
                with self.assertRaises(ValueError):
                    TRACE.extract_window(log, 1500, 2500)


if __name__ == "__main__":
    unittest.main()
