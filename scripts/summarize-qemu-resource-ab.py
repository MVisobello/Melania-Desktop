#!/usr/bin/env python3
"""Compare polling and real Wayland-FD readiness in one disposable QEMU guest."""
import argparse
import json
import math
from pathlib import Path
from statistics import median

ORDER = ("polling", "readiness", "readiness", "polling", "polling", "readiness")
MAX_RECORD_BYTES = 64 * 1024


def valid(condition, reason):
    if not condition:
        raise ValueError(reason)


def describe(groups):
    if any(v is None for group in groups for v in group):
        return None
    valid(all(type(v) in (float, int) and math.isfinite(v) and v >= 0
              for group in groups for v in group), "invalid resource metric")
    old, new = (median(item) for item in groups)
    return {
        label: {"median": med, "min": min(group), "max": max(group)}
        for label, med, group in zip(("polling", "readiness"), (old, new), groups)
    } | {"delta": new - old}


def keys(data):
    return tuple(data[key] for key in ("environment", "resolution", "seconds",
                                        "idle_seconds", "target_millihz", "refresh_millihz"))


def summarize(rows):
    valid(tuple(row["strategy"] for row in rows) == ORDER,
          "expected six counterbalanced samples in one guest")
    configuration = keys(rows[0])
    valid(all(keys(row) == configuration for row in rows), "guest configuration changed")
    environment, resolution, seconds, idle_seconds, target, refresh = configuration
    valid(environment == "qemu" and resolution == [1024, 768] and seconds == 20 and idle_seconds == 5
          and target == 2000 and refresh >= target, "unexpected guest workload")
    valid(all(set(row["samples"]) == {"idle", "active"} for row in rows),
          "both idle and active process samples are required")
    old_end = -1
    old_pids = set()
    phases = {}
    for row in rows:
        idle, active = (row["samples"][name] for name in ("idle", "active"))
        a, b = idle["resources"], active["resources"]
        valid(a["pid"] == b["pid"] and a["pid"] not in old_pids,
              "each comparison run must use a fresh compositor process")
        old_pids.add(a["pid"])
        valid(old_end <= a["start_ns"] < a["end_ns"] <= b["start_ns"] < b["end_ns"],
              "sample windows overlapped or were reused")
        old_end = b["end_ns"]
        valid(set(idle["scene_presentations_ns"]) == set(active["scene_presentations_ns"])
              and len(active["scene_presentations_ns"]) == 1, "unexpected display trace")
        valid(not next(iter(idle["scene_presentations_ns"].values())), "idle scene changed")
        times = next(iter(active["scene_presentations_ns"].values()))
        valid(39 <= len(times) <= 41 and all(b["start_ns"] <= t < b["end_ns"] for t in times),
              "active trace did not cover the sample window")
        intervals = [(after - before) / 1e6 for before, after in zip(times, times[1:])]
        valid(all(350 <= ms <= 650 for ms in intervals), "frame pacing missed the 2Hz target")
        for label, resource in (("idle", a), ("active", b)):
            duration = idle_seconds if label == "idle" else seconds
            valid(resource["clock"] == "CLOCK_MONOTONIC" and resource["workload"] == label
                  and duration <= (resource["end_ns"] - resource["start_ns"]) / 1e9 <= duration + 0.1,
                  "process clock or duration changed")
            row_metrics = {
                "cpu_pct_of_one_core": resource["cpu_pct_of_one_core"],
                "main_thread_voluntary_context_switches": resource["main_thread_voluntary_context_switches"],
                "rss_kib_final": resource["memory_end"]["rss_kib"],
                "pss_kib_final": resource["memory_end"]["pss_kib"],
            }
            if label == "active":
                row_metrics["actual_frames_per_second"] = len(times) / resource["seconds"]
                row_metrics["p95_scene_interval_ms"] = sorted(intervals)[math.ceil(len(intervals) * 0.95) - 1]
            phases.setdefault(label, {}).setdefault(row["strategy"], []).append(row_metrics)
    stats = {}
    for label, strategies in phases.items():
        stats[label] = {key: describe([[row[key] for row in strategies[strategy]]
                                      for strategy in ("polling", "readiness")])
                        for key in strategies["polling"][0]}
    active_stats = stats["active"]
    hz = active_stats["actual_frames_per_second"]
    p95 = active_stats["p95_scene_interval_ms"]
    valid(abs(hz["delta"]) <= hz["polling"]["median"] * 0.08 and
          p95["delta"] <= p95["polling"]["median"] * 0.08,
          "readiness changed actual frame delivery; resource comparison denied")
    return {"scope": "same-build_qemu_readiness_toggle", "configuration": {
                "outputs": 1, "resolution": resolution, "refresh_millihz": refresh,
                "seconds": seconds, "idle_seconds": idle_seconds, "target_millihz": target},
            "repetitions_per_strategy": 3,
            "gpu_utilization": None,  # VirtIO counter comparability is not established.
            "results": stats}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("jsonl", type=Path)
    args = parser.parse_args()
    try:
        with args.jsonl.open("rb") as source:
            data = source.read(MAX_RECORD_BYTES + 1)
        valid(len(data) <= MAX_RECORD_BYTES, "guest resource record exceeded the fixture budget")
        print(json.dumps(summarize([json.loads(line) for line in data.splitlines()]), indent=2))
    except (OSError, KeyError, TypeError, ValueError, OverflowError) as error:
        parser.exit(1, f"invalid QEMU readiness comparison: {error}\n")


if __name__ == "__main__":
    main()
