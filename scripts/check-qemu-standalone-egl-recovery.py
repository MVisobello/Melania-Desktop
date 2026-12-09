#!/usr/bin/env python3
"""Independent whole-front and original SHM picture checks via QMP only."""
from __future__ import annotations

import argparse
import hashlib
import re
import runpy
import socket
import time
from pathlib import Path

MODES = ((1280, 800), (1024, 768))
SAMPLES = ((280, 220), (790, 280))
PHASES = (
    ("before-fault", b"B", (1, 2)),
    ("failed-before-reinit", b"F", (1, 2)),
    ("recovered-frame", b"R", (3, 2)),
    ("following-frame", b"N", (3, 4)),
)


def color(seq: int) -> bytes:
    return bytes((30 + seq * 17 % 200, 40 + seq * 31 % 190, 25 + seq * 43 % 210))


def raster(path: Path, head: int, seq: int) -> bytes:
    raw = path.read_bytes()
    header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", raw)
    width, height = MODES[head]
    if not header or tuple(map(int, header.groups())) != (width, height):
        raise ValueError(f"{path}: wrong head dimensions")
    pixels = raw[header.end():]
    if len(pixels) != width * height * 3:
        raise ValueError(f"{path}: incomplete or extended raster")
    x, y = SAMPLES[head]
    i = 3 * (y * width + x)
    if pixels[i:i + 3] != color(seq):
        raise ValueError(f"{path}: wrong original-client pixels {tuple(pixels[i:i+3])} at {(x,y)}")
    return pixels


def validate_transition(previous: tuple[bytes, bytes], current: tuple[bytes, bytes], phase: int) -> None:
    if phase == 1:
        if previous != current:
            raise ValueError("the failed draw changed a pinned front")
        return
    head = phase - 2
    if head not in (0, 1) or previous[1 - head] != current[1 - head]:
        raise ValueError("the unaffected head changed")
    old, new = color(head + 1), color(head + 3)
    transitions = sum(
        previous[head][i:i + 3] == old and current[head][i:i + 3] == new
        for i in range(0, len(current[head]), 3)
    )
    if transitions < 10_000:
        raise ValueError(f"head {head}: only {transitions} pixels changed to the exact new frame color")


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    for argument in ("serial", "qmp", "barrier", "report"):
        parser.add_argument("--" + argument, type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    parser.add_argument("--duplicate", action="store_true")
    args = parser.parse_args()
    helper = runpy.run_path(str(Path(__file__).with_name("inject-qemu-native-xwayland.py")))
    qmp, wait_marker = helper["qmp"], helper["wait_marker"]
    end = time.monotonic() + args.timeout
    with socket.socket(socket.AF_UNIX) as barrier:
        while True:
            try:
                barrier.connect(str(args.barrier))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= end:
                    raise
                time.sleep(.05)
        barrier.settimeout(1)
        previous = None
        phases = (*PHASES[:2], ("duplicate-terminal", b"D", (1, 2))) if args.duplicate else PHASES
        for index, (phase, token, frames) in enumerate(phases):
            wait_marker(args.serial, "MELANIA_QEMU_EGL_CAPTURE_READY=" + phase, end)
            paths = [args.report / f"egl-{phase}-head{head}.ppm" for head in range(2)]
            # A KMS flip receipt can precede the QEMU display refresh. Hold
            # this same front and retry capture only inside the fixed barrier.
            settle = time.monotonic() + .80
            while True:
                for head, path in enumerate(paths):
                    qmp(args.qmp, {"execute": "screendump", "arguments": {
                        "filename": str(path.resolve()), "format": "ppm", "device": "melania-display", "head": head,
                    }})
                try:
                    current = tuple(raster(path, head, frames[head]) for head, path in enumerate(paths))
                    break
                except ValueError:
                    if time.monotonic() >= settle:
                        raise
                    time.sleep(.04)
            if previous is not None:
                validate_transition(previous, current, 1 if args.duplicate else index)
            previous = current
            for head, path in enumerate(paths):
                sha256 = hashlib.sha256(path.read_bytes()).hexdigest()
                print(f"MELANIA_QEMU_EGL_QMP_RASTER phase={phase} head={head} sha256={sha256}", flush=True)
            barrier.sendall(token)
    result = "DUPLICATE" if args.duplicate else "RECOVERY"
    print(f"MELANIA_QEMU_STANDALONE_EGL_{result}_QMP_PASS=true", flush=True)


if __name__ == "__main__":
    main()
