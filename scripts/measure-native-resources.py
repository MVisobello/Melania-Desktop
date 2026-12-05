#!/usr/bin/env python3
"""Read-only Linux process baseline for Melania's native compositor."""
import argparse
import json
import os
from pathlib import Path
import re
import time


def process_ticks(text):
    # The comm field can contain spaces and closing parentheses.
    fields = text.rsplit(")", 1)[1].split()
    return int(fields[19]), int(fields[11]) + int(fields[12])


def memories(text):
    matches = re.findall(r"^(Rss|Pss):\s+(\d+)\s+kB$", text, re.M)
    return {key.lower() + "_kib": int(value) for key, value in matches}


def engines(blobs):
    measurements = {}
    for text in blobs:
        fields = {}
        for line in text.splitlines():
            if ":" in line:
                key, value = line.split(":", 1)
                fields[key] = value.strip()
        device, client = fields.get("drm-pdev"), fields.get("drm-client-id")
        if not device or not client:
            # Without a device and per-file client ID aliases cannot safely
            # be deduplicated. Don't claim a usable GPU measurement.
            continue
        for key, value in fields.items():
            match = re.fullmatch(r"(\d+) ns", value)
            if key.startswith("drm-engine-") and match:
                name = (device, client, key.removeprefix("drm-engine-"))
                measurements[name] = max(int(match[1]), measurements.get(name, 0))
    return measurements


def snapshot(proc):
    stamp = time.monotonic_ns()
    start, ticks = process_ticks((proc / "stat").read_text())
    memory = {"rss_kib": None, "pss_kib": None}
    try:
        memory.update(memories((proc / "smaps_rollup").read_text()))
    except PermissionError:
        pass
    blobs = []
    try:
        for fd in (proc / "fdinfo").iterdir():
            try:
                blobs.append(fd.read_text())
            except (FileNotFoundError, PermissionError):
                continue
    except PermissionError:
        pass
    if process_ticks((proc / "stat").read_text())[0] != start:
        raise ValueError("process changed while sampling")
    return stamp, (start, ticks, memory, engines(blobs))


def result(first, last, seconds, hz):
    start, t0, memory0, gpu0 = first
    end, t1, memory1, gpu1 = last
    if start != end or t1 < t0 or seconds <= 0 or hz <= 0:
        raise ValueError("invalid or replaced process measurement")
    gpu = None
    if gpu0 and gpu0.keys() == gpu1.keys() and all(gpu1[k] >= v for k, v in gpu0.items()):
        gpu = [
            {"device": d, "client": c, "engine": e, "busy_ns": gpu1[(d, c, e)] - n}
            for (d, c, e), n in sorted(gpu0.items())
        ]
    return {"seconds": seconds, "cpu_pct_of_one_core": 100 * (t1 - t0) / hz / seconds,
            "memory_start": memory0, "memory_end": memory1, "drm_engine_deltas": gpu}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, help="already running compositor PID")
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--workload", choices=("idle", "active"), required=True)
    args = parser.parse_args()
    if args.pid <= 0 or not 1 <= args.seconds <= 600:
        parser.error("PID must be positive and duration must be in [1,600] seconds")
    try:
        proc = Path("/proc") / str(args.pid)
        started, first = snapshot(proc)
        time.sleep(args.seconds)
        stopped, last = snapshot(proc)
        report = result(first, last, (stopped - started) / 1_000_000_000, os.sysconf("SC_CLK_TCK"))
    except (OSError, ValueError, IndexError) as error:
        parser.exit(1, f"measurement unavailable: {error}\n")
    print(json.dumps({"pid": args.pid, "workload": args.workload,
                      "clock": "CLOCK_MONOTONIC", "start_ns": started, "end_ns": stopped,
                      **report}, indent=2))


if __name__ == "__main__":
    main()
