#!/usr/bin/env python3
"""Extract a verified ordinary QEMU scene receipt window, using the guest monotonic clock."""

import argparse
import json
from pathlib import Path
import re


SCANOUT = re.compile(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=(\d+) generation=(\d+) "
                     r"connector=(\d+) crtc=(\d+) fb=(\d+)")
RECEIPT = re.compile(r"MELANIA_NATIVE_QEMU_SCENE_RECEIPT epoch=(\d+) sequence=(\d+) "
                     r"generation=(\d+) monotonic_ns=(\d+)")
ACK = re.compile(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=(\d+) generation=(\d+)")
DOMAIN = re.compile(r"MELANIA_NATIVE_QEMU_CLOCK_DOMAIN boot=([a-f0-9]{8}(?:-[a-f0-9]{4}){3}-[a-f0-9]{12}) "
                    r"pid=([1-9]\d*) start_ticks=([1-9]\d*) time_ns=([1-9]\d*)")


def expect(condition, message):
    if not condition:
        raise ValueError(message)


def extract_window(lines, start, end, *, expected_domain=None, fixed_workload=None):
    expect(type(start) is int and type(end) is int and 0 <= start < end,
           "the measurement lacks valid guest CLOCK_MONOTONIC bounds")
    epoch = previous = generation = timestamp = None
    scanouts = {}
    ready = False
    output = []
    first = None
    receipt_times = {}
    observed_sequences = []
    domain = None
    for line in lines:
        line = line.rstrip("\r\n")
        if line.startswith("MELANIA_NATIVE_QEMU_CLOCK_DOMAIN"):
            match = DOMAIN.fullmatch(line)
            expect(match is not None and domain is None and not scanouts and first is None,
                   "duplicate, late or invalid worker clock identity")
            boot, pid, start_ticks, namespace = match.groups()
            domain = {"boot": boot, "pid": int(pid), "start_ticks": int(start_ticks),
                      "time_ns": int(namespace)}
            continue
        if match := SCANOUT.fullmatch(line):
            seq, gen, connector, crtc, front = map(int, match.groups())
            expect(not ready and min(seq, gen, connector, crtc, front) > 0
                   and connector not in scanouts and all(s[2] != crtc for s in scanouts.values()),
                   "duplicate, out-of-order or invalid kernel scanout")
            scanouts[connector] = (seq, gen, crtc)
        elif match := RECEIPT.fullmatch(line):
            owner, seq, gen, ns = map(int, match.groups())
            expect(not ready and owner > 0 and ns > 0 and scanouts and
                   all(s[:2] == (seq, gen) for s in scanouts.values()),
                   "receipt has no matching scene scanout")
            expect(epoch is None or (owner == epoch and seq == previous + 1 and
                                     gen >= generation and ns > timestamp),
                   "receipt epoch, sequence, generation or monotonic order changed")
            epoch, previous, generation, timestamp = owner, seq, gen, ns
            first = ns if first is None else first
            ready = True
        elif match := ACK.fullmatch(line):
            expect(ready and (previous, generation) == tuple(map(int, match.groups())),
                   "missing or foreign worker scene receipt")
            if fixed_workload is not None and previous <= 28:
                receipt_times[previous] = timestamp
            if start <= timestamp < end:
                output.append((timestamp - start) / 1_000_000)
                if fixed_workload is not None:
                    observed_sequences.append(previous)
            ready = False
            scanouts.clear()
    expect(not ready and not scanouts, "trace ended before its scene was verified")
    if expected_domain is not None:
        expect(type(expected_domain) is dict and domain is not None and domain == expected_domain
               and all(type(expected_domain[key]) is int for key in ("pid", "start_ticks", "time_ns")),
               "resource sampler did not measure the trace's worker clock domain")
    # Require sentinels outside the window. An empty capture is evidence
    # of idle only when the exact same live worker brackets it.
    expect(first is not None and first < start and timestamp >= end,
           "live receipt trace does not cover both ends of the resource window")
    if fixed_workload is not None:
        expect(fixed_workload in ("idle", "active"), "unknown fixed workload")
        last_sentinel = 4 if fixed_workload == "idle" else 28
        expected = [] if fixed_workload == "idle" else list(range(4, 28))
        expect(0 < receipt_times.get(3, start) < start <= end <= receipt_times.get(last_sentinel, 0),
               f"changing sentinel failed to bracket the observed window: {receipt_times}")
        expect(observed_sequences == expected,
               f"expected exact measured scenes {expected}, observed {observed_sequences}")
    return output


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("guest_worker_log", type=Path)
    parser.add_argument("resource_report", type=Path)
    parser.add_argument("--fixed-workload", choices=("idle", "active"))
    args = parser.parse_args()
    try:
        report = json.loads(args.resource_report.read_text())["window_monotonic_ns"]
        if type(report["domain"]) is not dict:
            raise ValueError("resource report must bind a compositor and guest clock domain")
        with args.guest_worker_log.open() as trace:
            result = extract_window(trace, report["start"], report["end"],
                                    expected_domain=report["domain"], fixed_workload=args.fixed_workload)
    except (OSError, ValueError, TypeError, KeyError) as error:
        parser.exit(1, f"invalid receipt evidence: {error}\n")
    print(json.dumps(result))


if __name__ == "__main__":
    main()
