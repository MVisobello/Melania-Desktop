import copy
import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "native_comparison", Path(__file__).resolve().parents[1] / "scripts/compare-native-resources.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


def envelope(commit, cpu, memory, client):
    output = {"connector": "DP-1", "width": 1280, "height": 800, "refresh_millihz": 60000,
              "scale_120": 120, "orientation": "normal", "x": 0, "y": 0}
    samples = {}
    for group_index, state in enumerate(("idle", "active")):
        samples[state] = []
        for i in range(3):
            start = (1 + group_index * 100 + i * 10) * M.NS
            end = start + 5 * M.NS
            samples[state].append({
                "resources": {"pid": 1 + i, "workload": state, "clock": "CLOCK_MONOTONIC",
                              "start_ns": start, "end_ns": end, "seconds": 5,
                              "cpu_pct_of_one_core": cpu + i,
                              "memory_start": {"rss_kib": memory + i, "pss_kib": memory - 2},
                              "memory_end": {"rss_kib": memory + 2, "pss_kib": memory - 1},
                              "drm_engine_deltas": [{"device": "0000:01:00.0", "client": client,
                                                     "engine": "render", "busy_ns": M.NS}]},
                "scene_presentations_ns": {"DP-1": (
                    [start + n * 50_000_000 for n in range(100)] if state == "active" else [])},
            })
    return {"schema": 1, "commit": commit * 40,
            "context": {"environment": "qemu", "machine": "disposable VM", "kernel": "test",
                        "driver": "virtio", "backend": "DRM", "outputs": [output],
                        "workload_id": "controlled two-window replay", "seconds": 5,
                        "target_millihz": 20000},
            "samples": samples}


class NativeResourceComparison(unittest.TestCase):
    def setUp(self):
        self.before = envelope("1", 15, 22, "4")
        self.after = envelope("2", 12, 17, "8")

    def test_orders_matched_samples_and_rekeys_gpu_clients(self):
        self.after["samples"]["active"].reverse()
        result = M.compare(self.before, self.after)["samples_median"]
        self.assertEqual(result["idle"]["cpu_pct_of_one_core"],
                         {"before": 16, "after": 13, "change": -3})
        self.assertEqual(result["active"]["max_of_rss_endpoints_kib"]["change"], -5)
        self.assertEqual(result["active"]["pacing"]["DP-1"]["hz"]["after"], 20)
        self.assertEqual(
            result["active"]["gpu_engines"][0]["percent_engine_time_sum_per_process_clients"],
            {"before": 20, "after": 20, "change": 0})

    def test_unknown_gpu_and_memory_are_not_zero(self):
        active = self.after["samples"]["active"][0]["resources"]
        active["drm_engine_deltas"] = None
        active["memory_end"]["pss_kib"] = None
        result = M.compare(self.before, self.after)["samples_median"]
        self.assertIsNone(result["active"]["gpu_engines"])
        self.assertIsNone(result["active"]["max_of_pss_endpoints_kib"])
        self.assertEqual(result["idle"]["gpu_engines"][0][
            "percent_engine_time_sum_per_process_clients"]["after"], 20)

    def test_incompatible_gpu_client_count_is_not_comparable(self):
        rows = self.after["samples"]["idle"][0]["resources"]["drm_engine_deltas"]
        rows.append(dict(rows[0], client="9"))
        self.assertIsNone(M.compare(self.before, self.after)["samples_median"]["idle"]["gpu_engines"])

    def test_will_not_compare_vm_to_hardware_or_different_mode(self):
        for key, value in (("environment", "physical"), ("target_millihz", 30000)):
            other = copy.deepcopy(self.after)
            other["context"][key] = value
            with self.subTest(key=key), self.assertRaisesRegex(ValueError, "matching context"):
                M.compare(self.before, other)
        self.after["context"]["outputs"][0]["scale_120"] = 180
        with self.assertRaisesRegex(ValueError, "matching context"):
            M.compare(self.before, self.after)

    def test_dropped_frames_or_bursts_never_qualify_as_a_saving(self):
        frames = self.after["samples"]["active"][0]["scene_presentations_ns"]["DP-1"]
        frames[:] = frames[::2]
        with self.assertRaisesRegex(ValueError, "cadence missed"):
            M.compare(self.before, self.after)
        frames[:] = self.before["samples"]["active"][0]["scene_presentations_ns"]["DP-1"]
        frames[10:20] = [frames[9] + i for i in range(1, 11)]
        with self.assertRaisesRegex(ValueError, "late or bursty"):
            M.compare(self.before, self.after)

    def test_detects_median_p95_regression_without_losing_a_frame(self):
        for sample in self.after["samples"]["active"]:
            frames = sample["scene_presentations_ns"]["DP-1"]
            frames[1::2] = [t + 4_000_000 for t in frames[1::2]]
        with self.assertRaisesRegex(ValueError, "p95 regressed"):
            M.compare(self.before, self.after)

    def test_rejects_repeated_intervals_and_wrong_number_of_repeats(self):
        group = self.after["samples"]["active"]
        group[2] = copy.deepcopy(group[0])
        with self.assertRaisesRegex(ValueError, "overlapping"):
            M.compare(self.before, self.after)
        group.pop()
        with self.assertRaisesRegex(ValueError, "3–20"):
            M.compare(self.before, self.after)

    def test_partial_output_trace_and_false_idle_rejected(self):
        sample = self.after["samples"]["idle"][0]
        stamp = sample["resources"]["start_ns"]
        sample["scene_presentations_ns"]["DP-1"] = [stamp]
        with self.assertRaisesRegex(ValueError, "idle scene rendered"):
            M.compare(self.before, self.after)
        sample["scene_presentations_ns"] = {}
        with self.assertRaisesRegex(ValueError, "every measured output"):
            M.compare(self.before, self.after)
