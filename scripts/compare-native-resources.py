#!/usr/bin/env python3
"""Compare matched native compositor samples without treating slower rendering as a gain."""
import argparse
from collections import Counter
import json
import math
from pathlib import Path
import re
from statistics import median

NS = 1_000_000_000
MIN_REPEATS = 3
MAX_REPEATS = 20
MAX_RECORD_BYTES = 16 * 1024 * 1024
CADENCE_TOLERANCE = 0.05
P95_DRIFT = 0.05


def require(condition, message):
    if not condition:
        raise ValueError(message)


def whole(value, minimum=0):
    return type(value) is int and value >= minimum


def number(value):
    return type(value) in (int, float) and math.isfinite(value) and value >= 0


def context_of(bundle):
    ctx = bundle["context"]
    require(set(ctx) == {"environment", "machine", "kernel", "driver", "backend",
                         "outputs", "workload_id", "seconds", "target_millihz"},
            "missing or unknown measurement context")
    require(ctx["environment"] in ("qemu", "physical"), "invalid test environment")
    require(all(isinstance(ctx[key], str) and ctx[key].strip()
                for key in ("machine", "kernel", "driver", "backend", "workload_id")),
            "complete machine, software and workload context is required")
    require(isinstance(ctx["outputs"], list) and 1 <= len(ctx["outputs"]) <= 8,
            "at least one and at most eight output routes are required")
    connectors = set()
    for output in ctx["outputs"]:
        require(set(output) == {"connector", "width", "height", "refresh_millihz",
                                "scale_120", "orientation", "x", "y"},
                "missing or unknown output attributes")
        require(isinstance(output["connector"], str) and output["connector"].strip() and
                output["connector"] not in connectors, "missing or duplicate output connector")
        connectors.add(output["connector"])
        require(all(whole(output[k], 1) for k in ("width", "height", "refresh_millihz", "scale_120"))
                and output["orientation"] in ("normal", "left", "right", "inverted")
                and type(output["x"]) is int and type(output["y"]) is int,
                "invalid output configuration")
    require(whole(ctx["seconds"], 5) and ctx["seconds"] <= 600, "duration must be 5–600 seconds")
    require(whole(ctx["target_millihz"], 1) and ctx["target_millihz"] <=
            min(output["refresh_millihz"] for output in ctx["outputs"]),
            "active frame target must not exceed any measured output refresh")
    return ctx


def gpu_rates(resources, seconds):
    rows = resources["drm_engine_deltas"]
    if not rows:
        return None
    rates, seen, inventory = {}, set(), Counter()
    for row in rows:
        key = tuple(row[name] for name in ("device", "engine", "client"))
        require(all(isinstance(part, str) and part for part in key) and key not in seen
                and whole(row["busy_ns"]), "invalid or duplicate DRM engine sample")
        seen.add(key)
        device_engine = key[:2]
        inventory[device_engine] += 1
        rates[device_engine] = rates.get(device_engine, 0) + row["busy_ns"] / (seconds * NS) * 100
    return rates, inventory


def percentile95(values):
    return sorted(values)[math.ceil(len(values) * 0.95) - 1]


def measure(sample, ctx, workload):
    resources = sample["resources"]
    require(resources["clock"] == "CLOCK_MONOTONIC" and resources["workload"] == workload,
            "resource sample clock or workload disagrees")
    start, end = resources["start_ns"], resources["end_ns"]
    require(whole(start, 1) and whole(end, start + 1), "invalid resource sample clock")
    seconds = (end - start) / NS
    require(number(resources["seconds"]) and abs(resources["seconds"] - seconds) < 1e-6 and
            abs(seconds - ctx["seconds"]) <= max(0.10, ctx["seconds"] * 0.02),
            "resource samples must use the same fixed window")
    cpu = resources["cpu_pct_of_one_core"]
    require(number(cpu), "invalid CPU reading")
    traces = sample["scene_presentations_ns"]
    require(set(traces) == {output["connector"] for output in ctx["outputs"]},
            "presentation trace must cover every measured output")
    pacing = {}
    for connector, frames in traces.items():
        require(isinstance(frames, list) and
                all(whole(stamp, start) and stamp < end for stamp in frames) and
                all(first < second for first, second in zip(frames, frames[1:])),
                "presentation times must be strictly increasing inside the measurement window")
        if workload == "idle":
            require(not frames, "idle scene rendered new content during the sample")
            continue
        target_hz = ctx["target_millihz"] / 1000
        period_ns = NS / target_hz
        count = len(frames)
        require(count >= 3 and abs(count - seconds * target_hz) <=
                max(1, seconds * target_hz * CADENCE_TOLERANCE),
                "active presentation cadence missed the fixed target")
        intervals = [b - a for a, b in zip(frames, frames[1:])]
        p95 = percentile95(intervals)
        worst_gap = max([frames[0] - start, end - frames[-1], *intervals])
        require(p95 <= period_ns * 1.20 and worst_gap <= period_ns * 2.0,
                "late or bursty frames cannot qualify for a resource comparison")
        pacing[connector] = (count / seconds, p95 / 1_000_000)

    def peak_endpoint(key):
        ends = [resources[e][key] for e in ("memory_start", "memory_end")]
        require(all(value is None or whole(value) for value in ends), "invalid memory reading")
        return max(ends) if None not in ends else None

    return {"cpu": cpu, "rss_endpoints": peak_endpoint("rss_kib"),
            "pss_endpoints": peak_endpoint("pss_kib"), "pacing": pacing,
            "gpu": gpu_rates(resources, seconds)}


def paired(before, after):
    if any(v is None for v in before + after):
        return None
    old, new = round(median(before), 5), round(median(after), 5)
    return {"before": old, "after": new, "change": round(new - old, 5)}


def compare(before, after):
    require(before["schema"] == after["schema"] == 1, "unsupported record schema")
    require(all(isinstance(row["commit"], str) and re.fullmatch(r"[a-f0-9]{40}", row["commit"])
                for row in (before, after)) and before["commit"] != after["commit"],
            "two distinct complete Git commits are required")
    ctx = context_of(before)
    require(ctx == context_of(after), "the two runs do not have matching context")
    require(all(set(row["samples"]) == {"idle", "active"} for row in (before, after)),
            "both idle and active groups are required")
    for row in (before, after):
        for workload in ("idle", "active"):
            repeats = row["samples"][workload]
            require(isinstance(repeats, list) and MIN_REPEATS <= len(repeats) <= MAX_REPEATS,
                    "use equal groups of 3–20 independent repetitions")
        blocks = sorted((s["resources"]["start_ns"], s["resources"]["end_ns"])
                        for state in ("idle", "active") for s in row["samples"][state])
        require(all(whole(start, 1) and whole(end, start + 1) for start, end in blocks) and
                all(previous[1] <= current[0] for previous, current in zip(blocks, blocks[1:])),
                "repeating or overlapping measurement windows are not independent")

    output = {}
    for workload in ("idle", "active"):
        groups = [row["samples"][workload] for row in (before, after)]
        require(len(groups[0]) == len(groups[1]), "use equal groups of 3–20 independent repetitions")
        samples = [[measure(s, ctx, workload) for s in group] for group in groups]
        pacing = {}
        if workload == "active":
            for key in samples[0][0]["pacing"]:
                hz = paired(*[[s["pacing"][key][0] for s in group] for group in samples])
                p95 = paired(*[[s["pacing"][key][1] for s in group] for group in samples])
                require(abs(hz["change"]) <= hz["before"] * CADENCE_TOLERANCE and
                        p95["after"] <= p95["before"] * (1 + P95_DRIFT),
                        "presentation cadence or p95 regressed; comparison rejected")
                pacing[key] = {"hz": hz, "p95_frame_interval_ms": p95}

        gpu = [s["gpu"] for group in samples for s in group]
        if all(row is not None and row[1] == gpu[0][1] for row in gpu):
            engines = [{"device": device, "engine": engine,
                        "percent_engine_time_sum_per_process_clients": paired(
                            *[[s["gpu"][0][device, engine] for s in group] for group in samples])}
                       for device, engine in sorted(gpu[0][0])]
        else:
            engines = None
        output[workload] = {
            "repetitions_per_commit": len(groups[0]),
            "cpu_pct_of_one_core": paired(*[[s["cpu"] for s in group] for group in samples]),
            "max_of_rss_endpoints_kib": paired(*[[s["rss_endpoints"] for s in group] for group in samples]),
            "max_of_pss_endpoints_kib": paired(*[[s["pss_endpoints"] for s in group] for group in samples]),
            "gpu_engines": engines,
            "pacing": pacing,
        }
    return {"before_commit": before["commit"], "after_commit": after["commit"],
            "context": ctx, "samples_median": output}


def load(path):
    with path.open("rb") as source:
        data = source.read(MAX_RECORD_BYTES + 1)
    require(len(data) <= MAX_RECORD_BYTES, "record exceeds size limit")
    return json.loads(data)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("before", type=Path)
    parser.add_argument("after", type=Path)
    args = parser.parse_args()
    try:
        report = compare(load(args.before), load(args.after))
    except (OSError, KeyError, TypeError, ValueError, OverflowError) as error:
        parser.exit(1, f"invalid benchmark comparison: {error}\n")
    print(json.dumps(report, indent=2))


if __name__ == "__main__":
    main()
