"""The readiness comparison must not conflate GPU trace or fewer frames with a gain."""
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("resource_ab", ROOT / "scripts/summarize-qemu-resource-ab.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)

NS = 1_000_000_000


def rows():
    rows = []
    for i, strategy in enumerate(M.ORDER):
        samples = {}
        for state, offset in (("idle", 1), ("active", 8)):
            start = (i * 40 + offset) * NS
            duration = 20 if state == "active" else 5
            samples[state] = {
                "resources": {"pid": i + 101, "start_ns": start, "end_ns": start + duration * NS,
                              "workload": state, "clock": "CLOCK_MONOTONIC", "seconds": duration,
                              "main_thread_voluntary_context_switches": 430 if strategy == "polling" else 23,
                              "cpu_pct_of_one_core": 2.2, "memory_end": {"rss_kib": 1000, "pss_kib": None}},
                "scene_presentations_ns": {"35": [start + 100_000_000 + n * 500_000_000 for n in range(40)]
                                          if state == "active" else []}}
        rows.append({"strategy": strategy, "samples": samples, "environment": "qemu", "seconds": 20, "idle_seconds": 5,
                     "resolution": [1024, 768], "target_millihz": 2000, "refresh_millihz": 74993})
    return rows


class NativeQemuReadinessComparison(unittest.TestCase):
    def test_both_strategies_preflight_same_active_and_candidate_kms_modes(self):
        presenter = (ROOT / "melania-native/src/native_gbm_scanout.rs").read_text()
        guest = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
        self.assertIn("direct_shm_only && (ready_wake_diagnostic || scene_timeline.is_some())", presenter)
        self.assertIn("direct_SHM_missing_real_atomic_target_test", guest)
        self.assertIn("direct_SHM_missing_distinct_atomic_mode_test", guest)

    def test_idle_wake_deltas_and_unavailable_metrics(self):
        report = M.summarize(rows())
        self.assertEqual(report["repetitions_per_strategy"], 3)
        self.assertEqual(report["results"]["idle"]["main_thread_voluntary_context_switches"]["delta"], -407)
        self.assertIsNone(report["results"]["idle"]["pss_kib_final"])
        self.assertIsNone(report["gpu_utilization"])

    def test_rejects_repeated_runs_or_changed_refresh(self):
        data = rows()
        data[1] = data[2]
        with self.assertRaisesRegex(ValueError, "fresh compositor"):
            M.summarize(data)
        data = rows()
        data[1]["refresh_millihz"] = 60004
        with self.assertRaisesRegex(ValueError, "configuration changed"):
            M.summarize(data)

    def test_tolerates_a_boundary_frame_but_rejects_a_pacing_regression(self):
        data = rows()
        for row in data:
            if row["strategy"] == "readiness":
                row["samples"]["active"]["scene_presentations_ns"]["35"].pop()
        self.assertEqual(M.summarize(data)["results"]["active"]["actual_frames_per_second"]["delta"],
                         39/20 - 40/20)
        data = rows()
        for row in data:
            if row["strategy"] == "readiness":
                times = row["samples"]["active"]["scene_presentations_ns"]["35"]
                times[1::2] = [t + 55_000_000 for t in times[1::2]]
        with self.assertRaisesRegex(ValueError, "changed actual frame delivery"):
            M.summarize(data)
