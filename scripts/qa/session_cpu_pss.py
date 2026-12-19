#!/usr/bin/env python3
"""Read CPU and proportional memory for explicitly selected session processes."""
import argparse
import json
import os
import statistics
import time
from pathlib import Path


def parse_stat(text):
    # comm can contain whitespace and ')' characters, unlike trailing fields.
    header, sep, body = text.rpartition(")")
    if not sep or " (" not in header:
        raise ValueError("invalid proc stat header")
    fields = body.split()
    if len(fields) < 20:
        raise ValueError("short proc stat")
    return int(fields[19]), int(fields[11]) + int(fields[12])


def parse_pss(text):
    rows = [line.split() for line in text.splitlines() if line.startswith("Pss:")]
    if len(rows) != 1 or len(rows[0]) != 3 or rows[0][2] != "kB":
        raise ValueError("missing or malformed PSS in smaps_rollup")
    return int(rows[0][1])


def read_process(root, pid):
    path = root / str(pid)
    start, ticks = parse_stat((path / "stat").read_text())
    try:
        pss = parse_pss((path / "smaps_rollup").read_text())
    except (PermissionError, FileNotFoundError, ProcessLookupError, ValueError):
        pss = None
    end, _ = parse_stat((path / "stat").read_text())
    if end != start:
        raise ValueError(f"PID {pid} changed during a sample")
    return start, ticks, pss


def summarize(series, ticks_per_second):
    if len(series) < 2:
        raise ValueError("at least two samples required")
    t0, first = series[0]
    t1, last = series[-1]
    elapsed = t1 - t0
    if elapsed <= 0 or ticks_per_second <= 0:
        raise ValueError("invalid clock interval")
    pids = sorted(first)
    if not pids or any(sorted(sample) != pids for _, sample in series):
        raise ValueError("process set changed")
    result = {}
    for pid in pids:
        rows = [sample[pid] for _, sample in series]
        if len({r[0] for r in rows}) != 1 or any(b[1] < a[1] for a, b in zip(rows, rows[1:])):
            raise ValueError(f"PID {pid} restarted or tick counter regressed")
        pss = [r[2] for r in rows if r[2] is not None]
        result[str(pid)] = {
            "cpu_percent_of_one_core": 100 * (last[pid][1] - first[pid][1]) / (ticks_per_second * elapsed),
            "pss_samples": len(pss),
            "pss_kib_median": statistics.median(pss) if pss else None,
            "pss_kib_peak": max(pss) if pss else None,
        }
    totals = [sum(sample[pid][2] for pid in pids) for _, sample in series
              if all(sample[pid][2] is not None for pid in pids)]
    return {
        "elapsed_seconds": elapsed,
        "samples": len(series),
        "processes": result,
        "cpu_percent_of_one_core_total": sum(v["cpu_percent_of_one_core"] for v in result.values()),
        "pss_complete_samples": len(totals),
        "pss_kib_total_median": statistics.median(totals) if totals else None,
        "pss_kib_total_peak": max(totals) if totals else None,
        "gpu": "not measured by this command",
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", action="append", type=int, required=True)
    parser.add_argument("--seconds", type=int, default=60)
    parser.add_argument("--interval", type=int, default=5)
    options = parser.parse_args()
    pids = options.pid
    if not 1 <= len(pids) <= 24 or len(set(pids)) != len(pids) or min(pids) < 1:
        parser.error("provide 1–24 distinct positive PIDs")
    if not 1 <= options.interval <= options.seconds <= 900:
        parser.error("require 1 <= interval <= seconds <= 900")
    start = time.monotonic()
    offsets = list(range(0, options.seconds, options.interval)) + [options.seconds]
    series = []
    try:
        for offset in offsets:
            time.sleep(max(0, start + offset - time.monotonic()))
            t0 = time.monotonic()
            sample = {pid: read_process(Path("/proc"), pid) for pid in pids}
            t1 = time.monotonic()
            series.append(((t0 + t1) / 2, sample))
        result = summarize(series, os.sysconf("SC_CLK_TCK"))
    except (OSError, ValueError) as exc:
        parser.exit(1, f"Sample invalid: {exc}\n")
    print(json.dumps(result, indent=2, allow_nan=False))


if __name__ == "__main__":
    main()
