#!/usr/bin/env python3
"""Read-only Linux process baseline for Melania's native compositor."""
import argparse
import json
import os
from pathlib import Path
import re
from statistics import median
import time

NANOSECONDS = 1_000_000_000
MEMORY_FIELDS = ("rss_kib", "pss_kib")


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
        counters = {key: value for key, value in fields.items()
                    if key.startswith("drm-engine-") and not key.startswith("drm-engine-capacity-")}
        if not counters:
            continue
        device, client = fields.get("drm-pdev"), fields.get("drm-client-id")
        # A partial set can look stable at both ends yet miss a busy client.
        # This collector only compares fully attributed time-based exports.
        if not device or not client:
            return {}
        for key, value in counters.items():
            match = re.fullmatch(r"(\d+) ns", value)
            if not match:
                return {}
            name = (device, client, key.removeprefix("drm-engine-"))
            measurements[name] = max(int(match[1]), measurements.get(name, 0))
    return measurements


def gpu_snapshot(proc):
    try:
        return engines(fd.read_text() for fd in (proc / "fdinfo").iterdir())
    except (FileNotFoundError, PermissionError):
        # A missing or unreadable descriptor could belong to a GPU client.
        # Keep CPU and RAM, but do not publish partial GPU deltas.
        return {}


def memory_snapshot(proc):
    memory = dict.fromkeys(MEMORY_FIELDS)
    try:
        memory.update(memories((proc / "smaps_rollup").read_text()))
    except (FileNotFoundError, PermissionError):
        # The kernel can omit smaps_rollup or restrict it; the process ID
        # is fenced separately. Neither condition measures zero memory.
        pass
    return memory


def verify_identity(proc, start):
    if process_ticks((proc / "stat").read_text())[0] != start:
        raise ValueError("process changed while sampling")


def verified_memory(proc, start):
    verify_identity(proc, start)
    memory = memory_snapshot(proc)
    verify_identity(proc, start)
    return memory


def snapshot(proc):
    stamp = time.monotonic_ns()
    start, ticks = process_ticks((proc / "stat").read_text())
    memory = memory_snapshot(proc)
    gpu = gpu_snapshot(proc)
    verify_identity(proc, start)
    return stamp, (start, ticks, memory, gpu)


def collect_memory(started, duration, interval, read, *, clock=time.monotonic_ns, sleep=time.sleep):
    """Sample interior absolute ticks. Never fill gaps with back-to-back reads."""
    if not 0 < interval < duration:
        raise ValueError("memory sampling interval must fit the measurement window")
    end = started + duration
    last_tick = (duration - 1) // interval
    tick = 1
    missed = 0
    samples = []
    while tick <= last_tick:
        stamp = clock()
        target = started + tick * interval
        if stamp < target:
            sleep((target - stamp) / NANOSECONDS)
            continue
        if stamp >= end:
            missed += last_tick - tick + 1
            break
        # If the sampler was descheduled for whole ticks, record only the
        # most recent tick actually reached and count all older ones lost.
        reached = (stamp - started) // interval
        missed += reached - tick
        samples.append((stamp - started, read()))
        tick = reached + 1
        # A long /proc read can reach a tick that we cannot safely sample
        # without an immediate second scan of the same memory state.
        settled = clock()
        skip_to = min(last_tick + 1, (settled - started) // interval + 1)
        if skip_to > tick:
            missed += skip_to - tick
            tick = skip_to
    delay = end - clock()
    if delay > 0:
        sleep(delay / NANOSECONDS)
    return samples, missed


def memory_report(interval, offsets, missed):
    summary = {}
    for key in MEMORY_FIELDS:
        values = [sample[key] for _, sample in offsets if sample.get(key) is not None]
        summary[key] = ({"observed": len(values), "min": min(values), "median": median(values),
                         "max_sampled": max(values)} if values else None)
    return {"requested_interval_seconds": interval, "missed_interior_samples": missed,
            "samples": [{"elapsed_ms": elapsed // 1_000_000, **sample} for elapsed, sample in offsets],
            "summary": summary}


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


def clock_domain(proc, pid, start_ticks):
    boot_path = Path("/proc/sys/kernel/random/boot_id")
    boot_id = boot_path.read_text().strip()
    if not re.fullmatch(r"[a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}", boot_id):
        raise ValueError("invalid guest boot identity")
    current = os.readlink("/proc/self/ns/time")
    worker = os.readlink(proc / "ns/time")
    match = re.fullmatch(r"time:\[([1-9]\d*)\]", worker)
    if not match or current != worker or type(start_ticks) is not int or start_ticks <= 0:
        raise ValueError("collector and compositor do not share the same monotonic clock domain")
    return {"boot": boot_id, "pid": pid, "start_ticks": start_ticks,
            "time_ns": int(match[1])}


def wait_scheduled_start(target, *, clock=time.monotonic_ns, sleep=time.sleep):
    # A caller cannot turn the sampler into a long-lived background timer.
    if type(target) is not int or not 0 < target-clock() <= 20*NANOSECONDS:
        raise ValueError("scheduled sample start must be within the next 20 seconds")
    while (now := clock()) < target:
        sleep((target-now)/NANOSECONDS)
    if now-target > 100_000_000:
        raise ValueError("scheduled sample start was missed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("pid", type=int, help="already running compositor PID")
    parser.add_argument("--seconds", type=int, default=30)
    parser.add_argument("--workload", choices=("idle", "active"), required=True)
    parser.add_argument("--memory-interval", type=int, help="sample RSS/PSS every N seconds (opt-in)")
    parser.add_argument("--clock-window", action="store_true",
                        help="report CLOCK_MONOTONIC bounds to align independent presentation receipts")
    parser.add_argument("--start-monotonic-ns", type=int,
                        help="scheduled start inside a validated shared clock domain (opt-in)")
    args = parser.parse_args()
    if args.start_monotonic_ns is not None and not args.clock_window:
        parser.error("--start-monotonic-ns requires --clock-window")
    if args.pid <= 0 or not 1 <= args.seconds <= 600:
        parser.error("PID must be positive and duration must be in [1,600] seconds")
    if args.memory_interval is not None and not 1 <= args.memory_interval <= min(60, args.seconds - 1):
        parser.error("--memory-interval must be in [1,60] and less than --seconds")
    try:
        proc = Path("/proc") / str(args.pid)
        # Bind the clock and PID before/after; type and start time are
        # independently checked by the existing snapshot routine.
        domain = domain_unavailable = None
        if args.clock_window:
            start_ticks, _ = process_ticks((proc / "stat").read_text())
            try:
                domain = clock_domain(proc, args.pid, start_ticks)
            except FileNotFoundError:
                # The bounds remain useful diagnostics. The strict trace
                # join does not accept a missing process/clock identity.
                domain_unavailable = "Linux boot identity or time namespace is unavailable"
        if args.start_monotonic_ns is not None:
            if domain is None:
                raise ValueError("scheduled sample requires the worker clock identity")
            wait_scheduled_start(args.start_monotonic_ns)
        started, first = snapshot(proc)
        if args.start_monotonic_ns is not None and not 0 <= started-args.start_monotonic_ns <= 100_000_000:
            raise ValueError("first process snapshot missed the scheduled sample start")
        if args.clock_window and first[0] != start_ticks:
            raise ValueError("compositor was replaced before the monotonic sample")
        if args.memory_interval is None:
            time.sleep(args.seconds)
        else:
            samples, missed = collect_memory(started, args.seconds * NANOSECONDS,
                args.memory_interval * NANOSECONDS, lambda: verified_memory(proc, first[0]))
        stopped, last = snapshot(proc)
        elapsed = stopped - started
        report = result(first, last, elapsed / NANOSECONDS, os.sysconf("SC_CLK_TCK"))
        if args.clock_window:
            if domain is not None and clock_domain(proc, args.pid, last[0]) != domain:
                raise ValueError("clock domain changed during the measurement")
            report["window_monotonic_ns"] = {"start": started, "end": stopped, "domain": domain}
            if domain_unavailable:
                report["clock_domain_unavailable"] = domain_unavailable
        if args.memory_interval is not None:
            window = [(0, first[2]), *samples, (elapsed, last[2])]
            report["memory_window"] = memory_report(args.memory_interval, window, missed)
    except (OSError, ValueError, IndexError) as error:
        parser.exit(1, f"measurement unavailable: {error}\n")
    print(json.dumps({"pid": args.pid, "workload": args.workload, **report}, indent=2))


if __name__ == "__main__":
    main()
