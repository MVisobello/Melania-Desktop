#!/usr/bin/env python3
"""Prove surface-local coordinates on two native XDG heads with different scales."""
import argparse
import runpy
import time
from pathlib import Path

qmp = runpy.run_path(str(Path(__file__).with_name("inject-qemu-hover-focus.py")))["qmp"]
wait_marker = runpy.run_path(str(Path(__file__).with_name("inject-qemu-fractional-pointer.py")))["wait_marker"]
PREFIX = "MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_POINTER_"

# 1280x800 at 100%, then 1024x768 at 150% gives a 1963x512
# common desktop viewport in logical coordinates, not physical pixels.
WIDTH, HEIGHT = 1963, 512


def motion(path: Path, x: float, y: float) -> None:
    if not (0 <= x < WIDTH and 0 <= y < HEIGHT):
        raise ValueError("outside the acquired logical desktop")
    axes = [
        {"type": "abs", "data": {"axis": "x", "value": round(x * 32767 / (WIDTH - 1))}},
        {"type": "abs", "data": {"axis": "y", "value": round(y * 32767 / (HEIGHT - 1))}},
    ]
    qmp(path, {"execute": "input-send-event", "arguments": {"events": axes}})


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--qmp", type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    args = parser.parse_args()
    wait_marker(args.serial, PREFIX + "READY=true", time.monotonic() + args.timeout)
    deadline = time.monotonic() + 30.0
    # A at (160,120), B at (1597,190); both must receive (60,37.25)
    # then (100,74.5) locally. Crossing the seam generates A leave
    # and B enter, and the final move outside both generates B leave.
    for x, y, receipt in [
        (220, 157.25, 1),
        (260, 194.5, 2),
        (1657, 227.25, 4),
        (1697, 264.5, 5),
        (1220, 470, 6),
    ]:
        motion(args.qmp, x, y)
        wait_marker(args.serial, f"{PREFIX}STEP={receipt}", deadline)
    wait_marker(args.serial, PREFIX + "LOGICAL_COORDS=true", deadline)
    print(PREFIX + "QMP_NO_CLICK_PASS=true", flush=True)


if __name__ == "__main__":
    main()
