"""Offline behavior and fixture checks for paired native resource comparison."""

import importlib.util
import json
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest


SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "compare-native-resources.py"
SPEC = importlib.util.spec_from_file_location("compare_native_resources", SCRIPT)
COMPARISON = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(COMPARISON)


def manifest():
    env = dict(kind="qemu", backend="native", kernel="test-kernel", driver="virtio-test",
               outputs="test outputs", idle_scene="fixed windows", active_workload="20 framed changes")
    builds = {"before": "1" * 40, "after": "2" * 40}
    pairs = {}
    for workload in ("idle", "active"):
        rows = []
        for i in range(3):
            row = {"id": f"{workload}-{i}", "order": "before-first" if i % 2 == 0 else "after-first"}
            for arm, cpu, memory, gpu, client in (("before", 12 + i, 100, 1000, "4"),
                                                    ("after", 10 + i, 90, 800, "9")):
                row[arm] = {
                    "source_sha": builds[arm],
                    "present_ms": [] if workload == "idle" else list(range(250, 10_000, 500)),
                    "resources": {
                        "seconds": 10.02, "cpu_pct_of_one_core": cpu, "workload": workload,
                        "memory_window": {"requested_interval_seconds": 2, "missed_interior_samples": 0,
                            "samples": [{"elapsed_ms": t, "rss_kib": memory + j, "pss_kib": memory - 20 + j}
                                        for j, t in enumerate([0, 2001, 4001, 6002, 8003, 10020])]},
                        "drm_engine_deltas": [{"device": "0000:01:00.0", "client": client, "engine": "render",
                                               "busy_ns": gpu}],
                    },
                }
            rows.append(row)
        pairs[workload] = rows
    return dict(version=1, environment=env, builds=builds, seconds=10, memory_interval_seconds=2,
                active_expected_frames=20, pairs=pairs)


class ResourceComparisonTest(unittest.TestCase):
    def compare(self, plan=None):
        return COMPARISON.compare(manifest() if plan is None else plan)["workloads"]

    def test_paired_statistics_use_actual_intervals_but_not_drm_client_ids(self):
        r = self.compare()
        self.assertEqual(r["active"]["cpu_pct_of_one_core"]["paired_delta_median"], -2)
        self.assertEqual(r["active"]["memory"]["pss_kib"]["max_sampled"]["before_median"], 85)
        self.assertEqual(r["active"]["memory"]["rss_kib"]["window_median"]["paired_delta_median"], -10)
        self.assertAlmostEqual(r["active"]["gpu_engine_ns_per_second"][0]["paired_delta_median"], -200/10.02)
        self.assertEqual(r["idle"]["pacing_failures"], [])

    def test_rejects_resource_savings_with_dropped_or_delayed_frames(self):
        plan = manifest()
        plan["pairs"]["active"][0]["after"]["present_ms"].pop()
        plan["pairs"]["active"][1]["after"]["present_ms"][0] = 0
        plan["pairs"]["idle"][1]["after"]["present_ms"] = [900]
        report = self.compare(plan)
        self.assertEqual(report["active"]["pacing_failures"], ["active-0", "active-1"])
        self.assertIsNone(report["active"]["cpu_pct_of_one_core"])
        self.assertIsNone(report["idle"]["memory"])

    def test_shared_missing_frames_do_not_satisfy_expected_workload(self):
        plan = manifest()
        plan["active_expected_frames"] = 21
        self.assertEqual(len(self.compare(plan)["active"]["pacing_failures"]), 3)

    def test_unavailable_gpu_and_incomplete_memory_stay_unknown(self):
        plan = manifest()
        a = plan["pairs"]["active"][0]["after"]["resources"]
        a["memory_window"]["missed_interior_samples"] = 1
        a["drm_engine_deltas"] = None
        report = self.compare(plan)["active"]
        self.assertIsNone(report["memory"]["rss_kib"])
        self.assertIsNone(report["gpu_engine_ns_per_second"])
        self.assertIsNotNone(report["cpu_pct_of_one_core"])

    def test_changing_driver_counter_inventory_is_not_compared(self):
        plan = manifest()
        a = plan["pairs"]["active"][0]["after"]["resources"]
        a["drm_engine_deltas"].append(dict(device="0000:01:00.0", engine="render", client="3", busy_ns=1))
        self.assertIsNone(self.compare(plan)["active"]["gpu_engine_ns_per_second"])

    def test_refuses_foreign_workload_malformed_window_and_duplicate_receipts(self):
        plan = manifest()
        plan["pairs"]["idle"][0]["after"]["resources"]["workload"] = "active"
        with self.assertRaisesRegex(ValueError, "capture duration"):
            self.compare(plan)
        plan = manifest()
        plan["pairs"]["active"][0]["after"]["present_ms"][0] = 750
        with self.assertRaisesRegex(ValueError, "duplicate presentation"):
            self.compare(plan)
        plan = manifest()
        plan["pairs"]["active"][0]["after"]["resources"]["memory_window"]["samples"][1]["elapsed_ms"] = 1
        self.assertIsNone(self.compare(plan)["active"]["memory"]["pss_kib"])

    def test_cli_signals_pacing_failure_without_publishing_savings(self):
        plan = manifest()
        plan["pairs"]["active"][0]["after"]["present_ms"][0] = 0
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp) / "manifest.json"
            path.write_text(json.dumps(plan))
            r = subprocess.run([sys.executable, str(SCRIPT), str(path)], text=True,
                               stdout=subprocess.PIPE, stderr=subprocess.PIPE, check=False)
        self.assertEqual(r.returncode, 2, r.stderr)
        self.assertIsNone(json.loads(r.stdout)["workloads"]["active"]["cpu_pct_of_one_core"])


if __name__ == "__main__":
    unittest.main()
