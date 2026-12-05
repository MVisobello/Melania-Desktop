#!/usr/bin/env python3
"""Prove native 150% surface-local pointer coordinates using USB motion alone."""
from __future__ import annotations

import argparse
import runpy
import time
from pathlib import Path

# Reuse private QMP USB absolute motion, not guest or host compositor APIs.
move = runpy.run_path(str(Path(__file__).with_name("inject-qemu-hover-focus.py")))["move"]


def wait_marker(serial: Path, marker: str, deadline: float) -> None:
    while time.monotonic() < deadline:
        lines = serial.read_text(errors="replace").splitlines()
        if marker in lines:
            return
        if any(line.startswith(("MELANIA_QEMU_NATIVE_GUEST_EXIT=", "MELANIA_QEMU_NATIVE_FAIL="))
               for line in lines):
            raise RuntimeError(f"guest stopped before {marker}")
        time.sleep(0.08)
    raise TimeoutError(f"guest did not report {marker}")


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--qmp", type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    args = parser.parse_args()
    wait_marker(args.serial, "MELANIA_QEMU_FRACTIONAL_SHM_POINTER_READY=true",
                time.monotonic() + args.timeout)
    deadline = time.monotonic() + 30.0
    # Actual client origins (160,120) and (650,190); physical offsets
    # (90,56) and (150,112) must arrive as (60,37.25) and (100,74.5).
    # B enters after A leaves. The final movement outside both tests leave.
    for x, y, receipt in [
        (250, 176, 1),
        (310, 232, 2),
        (740, 246, 4),
        (800, 302, 5),
        (1110, 630, 6),
    ]:
        move(args.qmp, x, y)
        wait_marker(args.serial, f"MELANIA_QEMU_FRACTIONAL_SHM_POINTER_STEP={receipt}", deadline)
    print("MELANIA_QEMU_FRACTIONAL_QMP_POINTER_NO_CLICK=true", flush=True)


if __name__ == "__main__":
    main()
