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


def logical_heads(mixed: bool) -> tuple[tuple[int, int], tuple[int, int]]:
    return (MODES[0], (683, 512)) if mixed else MODES


def absolute_axes(head: int, point: tuple[int, int], mixed: bool) -> tuple[int, int]:
    logical = logical_heads(mixed)
    x, y = point
    w, h = sum(size[0] for size in logical), min(size[1] for size in logical)
    if not (0 <= x < logical[head][0] and 0 <= y < h):
        raise ValueError(f"point {point} falls outside logical head {head}")
    if head == 1:
        x += logical[0][0]
    return round(x * 32767 / (w - 1)), round(y * 32767 / (h - 1))


def scanout_sample(head: int, point: tuple[int, int], mixed: bool) -> tuple[int, int]:
    """The screenshot uses raw KMS pixels, unlike guest pointer input."""
    upright = logical_heads(mixed)[head]
    native = MODES[head]
    if any(not 0 <= t < bound for t, bound in zip(point, upright)):
        raise ValueError(f"point {point} falls outside screenshot head {head}")
    return tuple(value * pixels // extent for (value, pixels, extent) in zip(point, native, upright))


def position(socket: Path, head: int, point: tuple[int, int], mixed: bool = False) -> None:
    x, y = absolute_axes(head, point, mixed)
    events(socket, [
        {"type": "abs", "data": {"axis": "x", "value": x}},
        {"type": "abs", "data": {"axis": "y", "value": y}},
    ])
    time.sleep(0.15)


def left(socket: Path, down: bool) -> None:
    events(socket, [{"type": "btn", "data": {"button": "left", "down": down}}])
    time.sleep(0.15)


def click(socket: Path, head: int, point: tuple[int, int], mixed: bool = False) -> None:
    position(socket, head, point, mixed)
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
    parser.add_argument("--mixed-scale", action="store_true")
    args = parser.parse_args()
    ready = ("MELANIA_QEMU_NATIVE_XWAYLAND_MIXED_LAYOUT=1963x512" if args.mixed_scale
             else "MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_WINDOWS_READY=true")
    wait_marker(args.serial, ready, time.monotonic() + args.timeout)
    right_point = (520, 240) if args.mixed_scale else RIGHT_POINT

    def point_at(head: int, point: tuple[int, int]) -> None:
        position(args.qmp, head, point, args.mixed_scale)

    def click_at(head: int, point: tuple[int, int]) -> None:
        click(args.qmp, head, point, args.mixed_scale)

    def capture(name: str, head: int, point: tuple[int, int], rgb: tuple[int, int, int]) -> None:
        wait_head(args.qmp, args.output.with_name(name), head, scanout_sample(head, point, args.mixed_scale), rgb)

    capture("native-xwayland-head0.ppm", 0, LEFT_POINT, X11)
    capture("native-xwayland-head1.ppm", 1, right_point, WAYLAND)
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_DISTINCT_CRTC_COLORS=true", flush=True)

    def ack(mark: str) -> None:
        wait_marker(args.serial, mark, time.monotonic() + 20)

    def focus_then_key(head: int, point: tuple[int, int], slot: int, key: str) -> None:
        focus_marker=f"MELANIA_NATIVE_XWAYLAND_CLICK_FOCUS slot={slot} pending="
        # Captures precede the click, not the compositor's input receipt.
        before=args.serial.read_text(errors="replace").count(focus_marker)
        click_at(head,point)
        if args.mixed_scale:
            deadline=time.monotonic()+15
            while args.serial.read_text(errors="replace").count(focus_marker)<=before:
                if time.monotonic()>=deadline:
                    raise TimeoutError(f"no real click focus for slot {slot} before {key}")
                time.sleep(.10)
        press(args.qmp,key)

    focus_then_key(0,LEFT_POINT,1,"f6")
    ack("MELANIA_QEMU_CLIP_X11_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus_then_key(1,right_point,2,"f7")
    ack("MELANIA_QEMU_CLIP_WAYLAND_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f6")
    ack("MELANIA_QEMU_CLIP_WAYLAND_COPY_REQUEST=true")
    ack("MELANIA_NATIVE_WAYLAND_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus_then_key(0,LEFT_POINT,1,"f7")
    ack("MELANIA_QEMU_CLIP_X11_PEER_BYTES_VERIFIED=true")
    press(args.qmp, "f9")
    ack("MELANIA_QEMU_X11_MULTIHEAD_MOVE_ARMED=true")
    point_at(0, LEFT_POINT)
    left(args.qmp, True)
    ack("MELANIA_QEMU_X11_MULTIHEAD_MOVE_REQUEST=true")
    ack("MELANIA_NATIVE_X11_GRAB_GRANTED=1 kind=Move")
    # Keep the button held while sampling both actual outputs. The X11
    # origin moves to head 1. Leave both windows non-overlapping at
    # either density even after the X11 app grows by 80x40 logical units.
    moved_x = 30 if args.mixed_scale else 210
    point_at(1, (moved_x + 65, 175))
    native_x11 = (moved_x + 40, 178)
    capture("native-xwayland-head0-moved.ppm", 0, LEFT_POINT, BACKGROUND)
    capture("native-xwayland-head1-moved.ppm", 1, native_x11, X11)
    left(args.qmp, False)
    click_at(1, native_x11)
    press(args.qmp, "f10")
    ack("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_ARMED=true")
    point_at(1, (moved_x + 273, 293))
    left(args.qmp, True)
    ack("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_REQUEST=true")
    ack("MELANIA_NATIVE_X11_GRAB_GRANTED=1 kind=Resize(BottomRight)")
    # This pixel can only be red once the new client size is on head 1.
    grown = (moved_x + 320, 326)
    capture("native-xwayland-head1-before-resize.ppm", 1, grown, BACKGROUND)
    point_at(1, (moved_x + 353, 333))
    capture("native-xwayland-head1-resized.ppm", 1, grown, X11)
    capture("native-xwayland-head1-wayland-preserved.ppm", 1, right_point, WAYLAND)
    left(args.qmp, False)
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_REAL_MOVE_RESIZE=true", flush=True)
    click_at(1, native_x11)
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=1")
    capture("native-xwayland-head1-retired.ppm", 1, native_x11, BACKGROUND)
    capture("native-xwayland-head1-survivor.ppm", 1, right_point, WAYLAND)
    click_at(1, right_point)
    press(args.qmp, "f8")
    ack("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=2")
    print("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_CLIPBOARD_BIDIRECTIONAL=true", flush=True)
    if args.mixed_scale:
        print("MELANIA_QEMU_NATIVE_XWAYLAND_MIXED_INPUT_AND_SCANOUT=true", flush=True)


if __name__ == "__main__":
    main()
