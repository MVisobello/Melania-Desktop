#!/usr/bin/env python3
"""Check real DRM pixels and transfer clipboard bytes with virtual USB input."""
from __future__ import annotations

import argparse
import re
import runpy
import time
from pathlib import Path

# Reuse the same verified QMP input and screen path, not host desktop input.
helpers = runpy.run_path(str(Path(__file__).with_name("inject-qemu-hover-focus.py")))
qmp, move = helpers["qmp"], helpers["move"]


def wait_marker(serial: Path, marker: str, deadline: float) -> None:
    while time.monotonic() < deadline:
        lines = serial.read_text(errors="replace").splitlines()
        if marker in lines:
            return
        if any(s.startswith(("MELANIA_QEMU_NATIVE_GUEST_EXIT=", "MELANIA_QEMU_NATIVE_FAIL="))
               for s in lines):
            raise RuntimeError(f"guest stopped before {marker}")
        time.sleep(0.10)
    raise TimeoutError(f"missing VM receipt: {marker}")


def events(socket: Path, payload: list[dict]) -> None:
    qmp(socket, {"execute": "input-send-event", "arguments": {"events": payload}})


def focus(socket: Path, x: int, y: int) -> None:
    move(socket, x, y)
    # QEMU synchronizes each QMP input batch to one HID report. Distinct
    # batches (with a dwell) let the guest observe both USB transitions.
    time.sleep(0.10)
    for down in (True, False):
        events(socket, [{"type": "btn", "data": {"button": "left", "down": down}}])
        time.sleep(0.20)


def press(socket: Path, code: str) -> None:
    for down in (True, False):
        events(socket, [{"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": code}}}])
        time.sleep(0.15)


def verify_frame(socket: Path, output: Path, probes: dict[tuple[int, int], tuple[int, int, int]]) -> None:
    qmp(socket, {"execute": "screendump", "arguments": {
        "filename": str(output.resolve()), "format": "ppm"}})
    raw = output.read_bytes()
    m = re.match(rb"P6\s+1280\s+800\s+255\s", raw)
    if not m or len(raw) != m.end() + 1280 * 800 * 3:
        raise ValueError("unexpected physical output size or incomplete screenshot")
    for (x, y), expected in probes.items():
        i = m.end() + (y * 1280 + x) * 3
        actual = raw[i:i + 3]
        if any(abs(a - b) > 8 for a, b in zip(actual, expected)):
            raise ValueError(f"live output pixel {(x, y)}: {tuple(actual)}, wanted {expected}")


def wait_frame(socket: Path, output: Path, probes: dict[tuple[int, int], tuple[int, int, int]]) -> None:
    # The X11 and Wayland clients can commit a different number of initial
    # frames. An aggregate ACK wakes this observer, but it does not prove
    # both clients are visible. Require the exact live pixels instead.
    deadline = time.monotonic() + 15
    while True:
        try:
            verify_frame(socket, output, probes)
            return
        except ValueError:
            if time.monotonic() >= deadline:
                raise
            time.sleep(0.20)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--qmp", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    args = parser.parse_args()
    boot_deadline = time.monotonic() + args.timeout
    wait_marker(args.serial, "MELANIA_QEMU_NATIVE_XWAYLAND_TWO_WINDOWS_READY=true", boot_deadline)
    x11, wayland = (225, 175), (710, 240)
    bg, x11_rgb, wayland_rgb = (27, 33, 58), (214, 59, 36), (31, 135, 204)
    wait_frame(args.qmp, args.output, {(30, 30): bg, x11: x11_rgb, wayland: wayland_rgb})
    print("MELANIA_QEMU_NATIVE_XWAYLAND_TWO_REAL_CRTC_COLORS=true", flush=True)

    def ack(mark: str) -> None:
        wait_marker(args.serial, mark, time.monotonic() + 20)

    focus(args.qmp, *x11)
    press(args.qmp, "f6")
    ack("MELANIA_QEMU_CLIP_X11_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus(args.qmp, *wayland)
    press(args.qmp, "f7")
    ack("MELANIA_QEMU_CLIP_WAYLAND_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f6")
    ack("MELANIA_QEMU_CLIP_WAYLAND_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_WAYLAND_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus(args.qmp, *x11)
    press(args.qmp, "f7")
    ack("MELANIA_QEMU_CLIP_X11_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1")
    wait_frame(args.qmp, args.output.with_name("native-xwayland-retired.ppm"),
                 {x11: bg, wayland: wayland_rgb})
    focus(args.qmp, *wayland)
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=2")
    print("MELANIA_QEMU_NATIVE_XWAYLAND_CLIPBOARD_BIDIRECTIONAL=true", flush=True)


if __name__ == "__main__":
    main()
