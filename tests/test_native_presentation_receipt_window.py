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

    def test_fixed_idle_requires_the_exact_changing_sentinels_outside_capture(self):
        log = event(1, 200) + event(2, 400) + event(3, 900) + event(4, 5000)
        self.assertEqual(TRACE.extract_window(log, 1000, 4900, fixed_workload="idle"), [])
        late_open = event(1, 200) + event(2, 400) + event(3, 1001) + event(4, 5000)
        early_close = log[:-4] + event(4, 4899) + event(5, 5500)
        for invalid in (late_open, early_close):
            with self.assertRaisesRegex(ValueError, "changing sentinel"):
                TRACE.extract_window(invalid, 1000, 4900, fixed_workload="idle")

    def test_fixed_active_rejects_late_frame_even_if_another_frame_brackets(self):
        prefix = event(1, 100) + event(2, 200) + event(3, 900)
        frames = [line for seq in range(4, 28) for line in event(seq, 1000 + seq * 100)]
        good = prefix + frames + event(28, 4500) + event(29, 4700)
        self.assertEqual(len(TRACE.extract_window(good, 1000, 4000, fixed_workload="active")), 24)
        late = prefix + frames[:-4] + event(27, 4100) + event(28, 4500) + event(29, 4700)
        with self.assertRaisesRegex(ValueError, "exact measured scenes"):
            TRACE.extract_window(late, 1000, 4000, fixed_workload="active")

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
