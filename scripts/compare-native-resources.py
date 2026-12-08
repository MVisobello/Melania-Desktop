#!/usr/bin/env python3
"""Compare paired native compositor reports without hiding missing data or dropped frames."""

import argparse
import copy
import importlib.util
import json
import math
from pathlib import Path
import re
from statistics import median


def number(value, lower=0):
    return type(value) in (float, int) and math.isfinite(value) and value >= lower


def require(condition, message):
    if not condition:
        raise ValueError(message)


def summary(before, after):
    return {"before_median": median(before), "after_median": median(after),
            "paired_delta_median": median(a - b for b, a in zip(before, after)),
            "paired_deltas": [a - b for b, a in zip(before, after)]}


def gpu(report):
    rows = report.get("drm_engine_deltas")
    if not rows:
        return None
    clients = set()
    devices = {}
    for row in rows:
        device, client, engine = (row[k] for k in ("device", "client", "engine"))
        busy = row["busy_ns"]
        require(all(isinstance(x, str) and x for x in (device, client, engine)),
                "invalid DRM counter identity")
        require(type(busy) is int and busy >= 0 and (device, client, engine) not in clients,
                "negative or duplicate DRM engine counter")
        clients.add((device, client, engine))
        total, count = devices.get((device, engine), (0, 0))
        devices[device, engine] = total + busy, count + 1
    return devices


def memory(report, key, cadence, target_seconds):
    window = report.get("memory_window")
    if not isinstance(window, dict):
        return None
    if window.get("requested_interval_seconds") != cadence or window.get("missed_interior_samples") != 0:
        return None
    rows = window.get("samples", [])
    expected = 1 + (target_seconds - 1) // cadence + 1
    if len(rows) != expected:
        return None
    stamps = [r.get("elapsed_ms") for r in rows]
    if not all(type(t) is int and t >= 0 for t in stamps):
        return None
    if stamps[0] != 0 or abs(stamps[-1] - report["seconds"] * 1000) > 1:
        return None
    scale = cadence * 1000
    if not all(t // scale == i for i, t in enumerate(stamps[1:-1], 1)):
        return None
    values = [r.get(key) for r in rows]
    if not all(type(value) is int and value >= 0 for value in values):
        return None
    return median(values), max(values)


def presentation(stamps, seconds, workload):
    require(isinstance(stamps, list), "presentation receipts must be a list")
    require(all(number(t) and t <= seconds * 1000 for t in stamps),
            "presentation receipt falls outside the measured interval")
    require(all(a < b for a, b in zip(stamps, stamps[1:])), "unordered or duplicate presentation receipt")
    if workload == "idle":
        # The idle measurement begins after the same scene has settled.
        return {"count": len(stamps), "fps": None, "p95_gap_ms": None, "max_gap_ms": None}
    if len(stamps) < 20:
        return {"count": len(stamps), "fps": len(stamps) / seconds,
                "p95_gap_ms": None, "max_gap_ms": None}
    gaps = sorted(b - a for a, b in zip(stamps, stamps[1:]))
    return {"count": len(stamps), "fps": len(stamps) / seconds,
            "p95_gap_ms": gaps[math.ceil(0.95 * len(gaps)) - 1],
            "max_gap_ms": max(gaps[-1], stamps[0], seconds * 1000 - stamps[-1])}


def check_plan(plan):
    require(plan["version"] == 1, "unsupported paired-report format")
    labels = plan["environment"]
    require(labels.get("kind") in ("qemu", "physical"), "label the environment qemu or physical")
    require(all(isinstance(labels.get(k), str) and labels[k].strip() for k in
                ("backend", "kernel", "driver", "outputs", "idle_scene", "active_workload")),
            "environment lacks backend, kernel, driver, outputs, scene or workload")
    builds = plan["builds"]
    require(all(isinstance(builds.get(k), str) and re.fullmatch(r"[a-f0-9]{40}", builds[k])
                for k in ("before", "after")) and builds["before"] != builds["after"],
            "supply two distinct full source commit IDs")
    duration, cadence = plan["seconds"], plan["memory_interval_seconds"]
    require(type(duration) is int and 10 <= duration <= 600 and type(cadence) is int
            and 1 <= cadence <= min(60, duration - 1), "invalid duration or memory cadence")
    expected_frames = plan["active_expected_frames"]
    require(type(expected_frames) is int and 20 <= expected_frames <= duration * 480,
            "set the repeatable workload's expected number of presentations")
    return labels, builds, duration, cadence, expected_frames


def compare(plan):
    labels, builds, duration, cadence, expected_frames = check_plan(plan)
    result = {}
    seen = set()
    for workload in ("idle", "active"):
        rows = plan["pairs"][workload]
        require(3 <= len(rows) <= 30, "use at least three paired captures for each workload")
        require({row["order"] for row in rows} == {"before-first", "after-first"},
                "alternate which build runs first to expose order effects")
        checked = []
        pacing_failures = []
        for row in rows:
            captures = []
            key = row["id"]
            require(isinstance(key, str) and key and key not in seen, "empty or duplicate pair ID")
            seen.add(key)
            for label in ("before", "after"):
                item = row[label]
                require(item["source_sha"] == builds[label], "capture source does not match the paired build")
                report = item["resources"]
                secs, cpu = report["seconds"], report["cpu_pct_of_one_core"]
                require(report["workload"] == workload and number(secs, 1)
                        and number(cpu) and abs(secs - duration) <= min(0.25, 0.02 * duration),
                        "capture duration, workload, or CPU reading does not match the plan")
                captures.append((report, presentation(item["present_ms"], secs, workload), gpu(report)))
            (b, pb, gb), (a, pa, ga) = captures
            if workload == "idle":
                pace_ok = pb["count"] == pa["count"] == 0
            else:
                pace_ok = (pa["count"] == pb["count"] == expected_frames and pa["fps"] >= 0.98 * pb["fps"]
                           and pa["p95_gap_ms"] <= pb["p95_gap_ms"] + max(5, 0.05 * pb["p95_gap_ms"])
                           and pa["max_gap_ms"] <= pb["max_gap_ms"] + max(10, 0.10 * pb["max_gap_ms"]))
            if not pace_ok:
                pacing_failures.append(key)
            checked.append((b, a, gb, ga))
            row_metrics = {"id": key, "before": pb, "after": pa, "passes": pace_ok}
            result.setdefault(workload, {}).setdefault("presentation_pairs", []).append(row_metrics)
        metrics = result[workload]
        metrics["pacing_failures"] = pacing_failures
        if pacing_failures:
            metrics.update({"cpu_pct_of_one_core": None, "memory": None, "gpu_engine_ns_per_second": None,
                            "withheld": "resource comparison would hide changed presentation workload"})
            continue
        metrics["cpu_pct_of_one_core"] = summary(
            [b["cpu_pct_of_one_core"] for b, _, _, _ in checked],
            [a["cpu_pct_of_one_core"] for _, a, _, _ in checked])
        metrics["memory"] = {}
        for key in ("rss_kib", "pss_kib"):
            samples = [(memory(b, key, cadence, duration), memory(a, key, cadence, duration))
                       for b, a, _, _ in checked]
            metrics["memory"][key] = ({
                "window_median": summary([b[0] for b, _ in samples], [a[0] for _, a in samples]),
                "max_sampled": summary([b[1] for b, _ in samples], [a[1] for _, a in samples]),
            } if all(b is not None and a is not None for b, a in samples) else None)
        first_gpu = checked[0][2]
        metrics["gpu_engine_ns_per_second"] = None
        if first_gpu and all(g is not None and g.keys() == first_gpu.keys() and
                             all(g[k][1] == first_gpu[k][1] for k in g)
                             for _, _, gb, ga in checked for g in (gb, ga)):
            metrics["gpu_engine_ns_per_second"] = [
                {"device": k[0], "engine": k[1], "measured_clients": first_gpu[k][1],
                 **summary([gb[k][0] / b["seconds"] for b, _, gb, _ in checked],
                           [ga[k][0] / a["seconds"] for _, a, _, ga in checked])}
                for k in sorted(first_gpu)
            ]
    return {"environment": labels, "builds": builds, "target_seconds": duration,
            "active_expected_frames": expected_frames, "memory_interval_seconds": cadence, "workloads": result,
            "scope": "caller-labelled process counters, not proof of hardware identity or system power"}


def verified_qemu_plan(plan, base):
    """Derive presentation timings from exact guest receipts, never a hand-edited list."""
    plan = copy.deepcopy(plan)
    labels, _, duration, cadence, expected_frames = check_plan(plan)
    require(labels["kind"] == "qemu", "verified receipt manifests require the isolated QEMU fixture")
    contract = plan.get("receipt_contract")
    require(contract is None or
            (contract == "mixed-shm-30s-v2" and (duration, cadence, expected_frames) == (30, 2, 24)),
            "unknown or inconsistent fixed QEMU receipt contract")
    spec = importlib.util.spec_from_file_location(
        "extract_native_receipt_window", Path(__file__).with_name("extract-native-receipt-window.py"))
    require(spec is not None and spec.loader is not None, "guest receipt verifier is unavailable")
    extractor = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(extractor)
    base = base.resolve(strict=True)
    windows, worker_builds = {}, {}

    def evidence_path(name):
        require(isinstance(name, str) and name and not Path(name).is_absolute(),
                "capture evidence requires a relative path")
        path = (base / name).resolve(strict=True)
        require(path.is_relative_to(base) and path.is_file(), "capture evidence is outside its manifest directory")
        return path

    for workload in ("idle", "active"):
        rows = plan["pairs"][workload]
        require(3 <= len(rows) <= 30, "use at least three paired captures for each workload")
        for pair in rows:
            captures = {}
            for arm in ("before", "after"):
                item = pair[arm]
                require("present_ms" not in item and "resources" not in item,
                        "verified input cannot substitute manually supplied receipts or resource counters")
                path = evidence_path(item["resource_report"])
                trace_path = evidence_path(item["receipt_log"])
                report = json.loads(path.read_text())
                window = report["window_monotonic_ns"]
                domain, start, end = (window[key] for key in ("domain", "start", "end"))
                require(type(domain) is dict and type(start) is int and type(end) is int and 0 <= start < end,
                        "capture has no bound monotonic report")
                require(type(report.get("pid")) is int and report["pid"] == domain["pid"]
                        and number(report.get("seconds")) and abs(report["seconds"] - (end-start)/1e9) <= 1e-6,
                        "resource report does not match its sampler clock window")
                with trace_path.open() as trace:
                    offsets = extractor.extract_window(trace, start, end, expected_domain=domain,
                                                       fixed_workload=workload if contract else None)
                clock = domain["boot"], domain["time_ns"]
                worker = domain["pid"], domain["start_ticks"]
                captures[arm] = clock, worker, start, end
                sha = item["source_sha"]
                require(worker_builds.setdefault((clock, worker), sha) == sha,
                        "one compositor lifetime cannot represent both builds")
                previous = windows.setdefault(clock, [])
                require(all(end <= a or b <= start for a, b in previous),
                        "capture windows from the same clock overlap or are reused")
                previous.append((start, end))
                item["resources"], item["present_ms"] = report, offsets
            before, after = captures["before"], captures["after"]
            require(before[0] == after[0], "the two builds must be measured in the same guest clock domain")
            require(before[1] != after[1], "the paired build measurements need separate compositor processes")
            require((pair["order"] == "before-first" and before[3] <= after[2])
                    or (pair["order"] == "after-first" and after[3] <= before[2]),
                    "declared A/B order disagrees with the verified capture windows")
    return plan


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("manifest", type=Path)
    parser.add_argument("--verified-qemu-traces", action="store_true",
                        help="join original resource reports and kernel-backed guest receipt files")
    args = parser.parse_args()
    try:
        plan = json.loads(args.manifest.read_text())
        if args.verified_qemu_traces:
            plan = verified_qemu_plan(plan, args.manifest.resolve().parent)
        report = compare(plan)
        if args.verified_qemu_traces:
            report["presentation_evidence"] = "bound guest worker receipts; actual source binaries still require immutable build provenance"
    except (KeyError, OSError, TypeError, ValueError, IndexError, AttributeError, OverflowError) as error:
        parser.exit(1, f"invalid benchmark: {error}\n")
    print(json.dumps(report, indent=2, allow_nan=False))
    return 2 if any(w["pacing_failures"] for w in report["workloads"].values()) else 0


if __name__ == "__main__":
    raise SystemExit(main())
