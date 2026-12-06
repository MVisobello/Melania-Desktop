#!/usr/bin/env python3
"""Check both real QEMU heads and focused XWayland/Wayland clipboard traffic."""
from __future__ import annotations

import argparse
import re
import runpy
import time
from pathlib import Path

helpers = runpy.run_path(str(Path(__file__).with_name("inject-qemu-native-xwayland.py")))
qmp, wait_marker = helpers["qmp"], helpers["wait_marker"]
events, press = helpers["events"], helpers["press"]

MODES = ((1280, 800), (1024, 768))
BACKGROUND = (20, 31, 46)
X11 = (214, 59, 36)
WAYLAND = (31, 135, 204)
LEFT_POINT, RIGHT_POINT = (225, 175), (710, 240)


def position(socket: Path, head: int, point: tuple[int, int]) -> None:
    x, y = point
    if head == 1:
        x += MODES[0][0]
    # The desktop's height is the shorter acquired output's height.
    w, h = sum(mode[0] for mode in MODES), min(mode[1] for mode in MODES)
    events(socket, [
        {"type": "abs", "data": {"axis": "x", "value": round(x * 32767 / (w - 1))}},
        {"type": "abs", "data": {"axis": "y", "value": round(y * 32767 / (h - 1))}},
    ])
    time.sleep(0.15)


def left(socket: Path, down: bool) -> None:
    events(socket, [{"type": "btn", "data": {"button": "left", "down": down}}])
    time.sleep(0.15)


def click(socket: Path, head: int, point: tuple[int, int]) -> None:
    position(socket, head, point)
    left(socket, True)
    left(socket, False)


def verify_head(socket: Path, output: Path, head: int, point: tuple[int, int],
                expect: tuple[int, int, int]) -> None:
    # QEMU requires a device ID when selecting an individual display head.
    # https://www.qemu.org/docs/master/interop/qemu-qmp-ref.html#command-screendump
    width, height = MODES[head]
    qmp(socket, {"execute": "screendump", "arguments": {
        "filename": str(output.resolve()), "format": "ppm", "device": "melania-display", "head": head,
    }})
    raw = output.read_bytes()
    header = re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s", raw)
    if not header or tuple(map(int, header.groups())) != (width, height):
        raise ValueError(f"head {head}: unexpected physical output mode")
    if len(raw) != header.end() + width * height * 3:
        raise ValueError(f"head {head}: incomplete physical output")
    for (x, y), expected in [(point, expect), ((30, 30), BACKGROUND)]:
        offset = header.end() + (y * width + x) * 3
        actual = raw[offset:offset + 3]
        if any(abs(a - b) > 8 for a, b in zip(actual, expected)):
            raise ValueError(f"head {head} pixel {(x, y)}: {tuple(actual)}, wanted {expected}")


def wait_head(socket: Path, output: Path, head: int, point: tuple[int, int],
              expect: tuple[int, int, int]) -> None:
    deadline = time.monotonic() + 15
    while True:
        try:
            verify_head(socket, output, head, point, expect)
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
    wait_marker(args.serial, "MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_WINDOWS_READY=true",
                time.monotonic() + args.timeout)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head0.ppm"), 0, LEFT_POINT, X11)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1.ppm"), 1, RIGHT_POINT, WAYLAND)
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_DISTINCT_CRTC_COLORS=true", flush=True)

    def ack(mark: str) -> None:
        wait_marker(args.serial, mark, time.monotonic() + 20)

    click(args.qmp, 0, LEFT_POINT)
    press(args.qmp, "f6")
    ack("MELANIA_QEMU_CLIP_X11_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=true")
    click(args.qmp, 1, RIGHT_POINT)
    press(args.qmp, "f7")
    ack("MELANIA_QEMU_CLIP_WAYLAND_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f6")
    ack("MELANIA_QEMU_CLIP_WAYLAND_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_WAYLAND_PLAIN_CLIPBOARD_OFFER_READY=true")
    click(args.qmp, 0, LEFT_POINT)
    press(args.qmp, "f7")
    ack("MELANIA_QEMU_CLIP_X11_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f9")
    ack("MELANIA_QEMU_X11_MULTIHEAD_MOVE_ARMED=true")
    position(args.qmp, 0, LEFT_POINT)
    left(args.qmp, True)
    ack("MELANIA_QEMU_X11_MULTIHEAD_MOVE_REQUEST=true")
    ack("MELANIA_NATIVE_X11_GRAB_GRANTED=1 kind=Move")
    # Keep the button held while sampling both actual outputs. The X11
    # origin moves from (160,120) to (1490,120), which is (210,120) on head 1.
    position(args.qmp, 1, (275, 175))
    native_x11 = (250, 178)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head0-moved.ppm"), 0, LEFT_POINT, BACKGROUND)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-moved.ppm"), 1, native_x11, X11)
    left(args.qmp, False)
    click(args.qmp, 1, native_x11)
    press(args.qmp, "f10")
    ack("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_ARMED=true")
    position(args.qmp, 1, (483, 293))
    left(args.qmp, True)
    ack("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_REQUEST=true")
    ack("MELANIA_NATIVE_X11_GRAB_GRANTED=1 kind=Resize(BottomRight)")
    # This pixel can only be red once the new client size is on head 1.
    grown = (530, 326)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-before-resize.ppm"), 1, grown, BACKGROUND)
    position(args.qmp, 1, (563, 333))
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-resized.ppm"), 1, grown, X11)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-wayland-preserved.ppm"), 1, RIGHT_POINT, WAYLAND)
    left(args.qmp, False)
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_REAL_MOVE_RESIZE=true", flush=True)
    click(args.qmp, 1, native_x11)
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1")
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-retired.ppm"), 1, native_x11, BACKGROUND)
    wait_head(args.qmp, args.output.with_name("native-xwayland-head1-survivor.ppm"), 1, RIGHT_POINT, WAYLAND)
    click(args.qmp, 1, RIGHT_POINT)
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=2")
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_CLIPBOARD_BIDIRECTIONAL=true", flush=True)


if __name__ == "__main__":
    main()
