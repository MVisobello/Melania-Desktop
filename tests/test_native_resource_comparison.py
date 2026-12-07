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


def file_plan(directory):
    plan = manifest()
    for number, (workload, i) in enumerate((w, index) for w in ("idle", "active") for index in range(3)):
        pair = plan["pairs"][workload][i]
        arms = ("before", "after") if pair["order"] == "before-first" else ("after", "before")
        for index, arm in enumerate(arms):
            launch = 2*number+index
            domain = {"boot": "01234567-89ab-cdef-0123-456789abcdef", "pid": 42+launch,
                      "start_ticks": 4096+launch, "time_ns": 20019}
            start = (20 + 40*number + 20*index)*1_000_000_000
            end = start+10_020_000_000
            info = pair[arm]
            report = dict(info.pop("resources"), pid=domain["pid"],
                          window_monotonic_ns={"start": start, "end": end, "domain": domain})
            stamps = [start-1_000_000] + [start+x*1_000_000 for x in info.pop("present_ms")] + [end+1_000_000]
            header = "MELANIA_NATIVE_QEMU_CLOCK_DOMAIN " + " ".join(f"{k}={v}" for k, v in domain.items())
            lines = [header]
            for seq, t in enumerate(stamps, 1):
                lines.extend([f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={seq} generation={seq} connector=36 crtc=35 fb=49",
                              f"MELANIA_NATIVE_QEMU_SCENE_RECEIPT epoch=2 sequence={seq} generation={seq} monotonic_ns={t}",
                              f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={seq} generation={seq}"])
            info["resource_report"] = f"{number}-{arm}.json"
            info["receipt_log"] = f"{number}-{arm}.log"
            (directory / info["resource_report"]).write_text(json.dumps(report))
            (directory / info["receipt_log"]).write_text("\n".join(lines)+"\n")
    return plan


class ResourceComparisonTest(unittest.TestCase):
    def test_strict_files_derive_both_workloads_and_check_clock_order(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            files = file_plan(directory)
            merged = COMPARISON.verified_qemu_plan(files, directory)
            result = self.compare(merged)
            self.assertEqual(result["idle"]["pacing_failures"], [])
            self.assertEqual(result["active"]["cpu_pct_of_one_core"]["paired_delta_median"], -2)
            files["pairs"]["active"][0]["order"] = "after-first"
            with self.assertRaisesRegex(ValueError, "declared A/B order"):
                COMPARISON.verified_qemu_plan(files, directory)

    def test_strict_files_reject_wrong_trace_manual_offsets_and_reused_capture(self):
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            files = file_plan(directory)
            files["pairs"]["active"][0]["after"]["receipt_log"] = files["pairs"]["active"][0]["before"]["receipt_log"]
            with self.assertRaisesRegex(ValueError, "worker clock domain"):
                COMPARISON.verified_qemu_plan(files, directory)
            files = file_plan(directory)
            files["pairs"]["idle"][0]["before"]["present_ms"] = []
            with self.assertRaisesRegex(ValueError, "manually supplied"):
                COMPARISON.verified_qemu_plan(files, directory)
            files = file_plan(directory)
            files["pairs"]["idle"][1]["before"] = files["pairs"]["idle"][0]["before"].copy()
            with self.assertRaisesRegex(ValueError, "overlap or are reused"):
                COMPARISON.verified_qemu_plan(files, directory)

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
