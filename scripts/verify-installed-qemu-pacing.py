#!/usr/bin/env python3
"""Verify userspace acceptance timing of real KMS receipts in the installed QEMU probe."""
import argparse
import json
from pathlib import Path
import re
from statistics import median

MARKER = "MELANIA_NATIVE_COPIED_ACK_TRACE"
TRACE = re.compile(MARKER + r" sequence=([1-9]\d*) generation=([1-9]\d*) monotonic_ns=([1-9]\d*)")
ACK = re.compile(r"MELANIA_NATIVE_CONTINUOUS_KMS_ACK=([1-9]\d*) generation=([1-9]\d*)")
IDLE = "MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE="


def verify(lines):
    marks, acks, samples = [], [], []
    for line in lines:
        if line.startswith(MARKER):
            match = TRACE.fullmatch(line)
            if match is None:
                raise ValueError("invalid or explicitly refused receipt trace")
            marks.append(tuple(map(int, match.groups())))
        elif line.startswith("MELANIA_NATIVE_CONTINUOUS_KMS_ACK="):
            match = ACK.fullmatch(line)
            if match is None:
                raise ValueError("malformed accepted KMS receipt")
            acks.append(tuple(map(int, match.groups())))
        elif line.startswith(IDLE):
            samples.append(json.loads(line[len(IDLE):]))
    if ([seq for seq, _, _ in marks] != list(range(1, 50)) or
            [mark[:2] for mark in marks] != acks):
        raise ValueError("timing does not match all 49 accepted KMS receipts")
    if len(samples) != 1:
        raise ValueError("expected one installed-process quiet sample")
    start = samples[0]["window_monotonic_ns"]["start"]
    if type(start) is not int or marks[-1][2] >= start:
        raise ValueError("final clearing receipt did not precede the quiet sample")
    stamps = [stamp for _, _, stamp in marks]
    gaps = [b - a for a, b in zip(stamps, stamps[1:])]
    if any(gap <= 0 for gap in gaps):
        raise ValueError("non-increasing receipt times")
    if gaps[23] < 15_000_000_000:
        raise ValueError("the known client pause is not present in the receipt clock")

    def summarize(values):
        return {"intervals": len(values), "median_ms": median(values) / 1e6,
                "max_ms": max(values) / 1e6}

    return {
        "measurement": "userspace receipt acceptance; not kernel scanout timestamps",
        "accepted_receipts": len(marks),
        "first_client_burst": summarize(gaps[:23]),
        "second_client_burst": summarize(gaps[24:47]),
        "intentional_pause_ms": gaps[23] / 1e6,
        "clearing_interval_ms": gaps[47] / 1e6,
    }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("guest_serial", type=Path)
    args = parser.parse_args()
    try:
        result = verify(args.guest_serial.read_text(errors="replace").split("\n"))
    except (OSError, ValueError, TypeError, KeyError) as error:
        parser.exit(1, f"invalid installed pacing evidence: {error}\n")
    print(json.dumps(result, indent=2, sort_keys=True))


if __name__ == "__main__":
    main()
