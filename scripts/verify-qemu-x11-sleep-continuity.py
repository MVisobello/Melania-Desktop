#!/usr/bin/env python3
"""Verify ordered same-X11-client receipts and independent QMP P6 captures."""
import argparse
from dataclasses import dataclass
from pathlib import Path
import re

OLD_RGB = bytes((214, 59, 36))
NEW_RGB = bytes((94, 201, 88))
CLIENT = r"MELANIA_QEMU_X11_CONTINUITY_{} role=X11 pid=([1-9][0-9]*) start=([1-9][0-9]*) xid=0x([1-9a-f][0-9a-f]*) size=([1-9][0-9]*)x([1-9][0-9]*)"
SERVER = r"MELANIA_QEMU_X11_SERVER_{} pid=([1-9][0-9]*) start=([1-9][0-9]*)"
ROUTE = r"connector=([1-9][0-9]*) crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*)"
BEFORE_PHYS = r"MELANIA_QEMU_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true"
MAX_PPM_BYTES = 4096 * 2160 * 3 + 128


def exactly_once(lines: list[str], pattern: str) -> tuple[int, re.Match]:
    occurrences = [(i, found) for i, line in enumerate(lines) if (found := re.fullmatch(pattern, line))]
    if len(occurrences) != 1:
        raise ValueError(f"expected exactly one receipt: {pattern}")
    return occurrences[0]


def verify_reports(serial: list[str], qmp: list[str]) -> tuple[int, int]:
    if any(line.startswith(("MELANIA_QEMU_X11_CONTINUITY_FAIL=",
                            "MELANIA_QEMU_SYSTEM_SLEEP_FAIL=",
                            "MELANIA_NATIVE_XWAYLAND_DISCONNECTED")) for line in serial):
        raise ValueError("fixture failure or XWayland disconnect")
    if any(line.startswith("MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=")
           and line != "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0" for line in serial):
        raise ValueError("failed guest")
    client_before = exactly_once(serial, CLIENT.format("BEFORE"))
    client_after = exactly_once(serial, CLIENT.format("AFTER"))
    server_before = exactly_once(serial, SERVER.format("BEFORE"))
    server_after = exactly_once(serial, SERVER.format("AFTER"))
    if client_before[1].groups() != client_after[1].groups():
        raise ValueError("same X11 client PID/starttime/XID/geometry not proven")
    if server_before[1].groups() != server_after[1].groups():
        raise ValueError("same XWayland server PID/starttime not proven")
    if client_before[1][1] == server_before[1][1]:
        raise ValueError("XWayland server and X11 application must be distinct")
    left = exactly_once(serial, "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 " + ROUTE)
    right = exactly_once(serial, "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 " + ROUTE)
    flip = exactly_once(serial, "MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP " + ROUTE + r" vblank=([0-9]+)")
    l, r, f = (tuple(map(int, item[1].groups())) for item in (left, right, flip))
    if (f[:4] != (r[0], r[1], r[3], r[2]) or f[0] == l[0] or f[1] == l[1] or
            len(set((*l[2:], *r[2:]))) != 4 or any(n > 0xFFFFFFFF for n in (*l, *r, *f))):
        raise ValueError("fresh frame did not flip the authenticated right route only")
    locked, accepted, blocked = (exactly_once(serial, f"MELANIA_NATIVE_DUAL_SLEEP_PAM_{phase}=true")[0]
                                 for phase in ("DENIED_WITH_BLACK_FRONTS", "ACCEPTED_WITH_BLACK_FRONTS",
                                               "INPUT_STILL_BLOCKED"))
    replay, input_receipt = (exactly_once(serial, mark)[0] for mark in (
        "MELANIA_NATIVE_SLEEP_DUAL_SCENE_QMP_CAPTURE_CONFIRMED=true",
        "MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true"))
    # The client emits AFTER synchronously from its F9 handler. Logging
    # relay scheduling may put it before or after the bridge's input receipt.
    if not (max(client_before[0], server_before[0]) <
            exactly_once(serial, "MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true")[0] <
            locked < accepted < blocked < left[0] < right[0] < replay <
            min(input_receipt, client_after[0], server_after[0]) <=
            max(input_receipt, client_after[0], server_after[0]) < flip[0] <
            exactly_once(serial, "MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true")[0] <
            exactly_once(serial, "MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true")[0] <
            exactly_once(serial, "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0")[0]):
        raise ValueError("identity, authentication, input, and capture receipts out of order")
    qmp_order = [exactly_once(qmp, mark)[0] for mark in (
        BEFORE_PHYS,
        "MELANIA_QEMU_ACPI_S3_SUSPENDED=true",
        "MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true",
        "MELANIA_QEMU_DUAL_PROTECTED_CRTC_QMP_ALL_BLACK=true",
        "MELANIA_QEMU_DUAL_REPLAY_CRTC_WINDOWS_VERIFIED=true",
        "MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true",
        "MELANIA_QEMU_DUAL_REDRAW_CRTC_WINDOWS_VERIFIED=true",
    )]
    if qmp_order != sorted(qmp_order):
        raise ValueError("independent QMP evidence out of order")
    return int(client_before[1][4]), int(client_before[1][5])


@dataclass(frozen=True)
class Ppm:
    width: int
    height: int
    pixels: bytes


def read_ppm(path: Path) -> Ppm:
    if path.stat().st_size > MAX_PPM_BYTES:
        raise ValueError(f"oversized capture: {path.name}")
    data = path.read_bytes()
    header = re.match(rb"P6\n([1-9][0-9]{0,3}) ([1-9][0-9]{0,3})\n255\n", data)
    if header is None:
        raise ValueError(f"bad QMP PPM header: {path.name}")
    w, h = map(int, header.groups())
    pixels = data[header.end():]
    if w > 4096 or h > 2160 or len(pixels) != w*h*3:
        raise ValueError(f"bad QMP PPM dimensions: {path.name}")
    return Ppm(w, h, pixels)


def verify_captures(report: Path, rect: tuple[int, int, int, int],
                    x11_size: tuple[int, int]) -> None:
    def get(label: str) -> tuple[Ppm, Ppm]:
        return tuple(read_ppm(report / f"{label}-{idx}.ppm") for idx in (0, 1))

    before = get("x11-presleep")
    protected = get("dual-protected-wake")
    restored = get("dual-scene-wake")
    redraw = get("dual-redraw-wake")
    for idx, baseline in enumerate(before):
        if any((frame[idx].width, frame[idx].height) != (baseline.width, baseline.height)
               for frame in (protected, restored, redraw)):
            raise ValueError("capture geometry changed")
        if any(protected[idx].pixels):
            raise ValueError("protected front not black")
    if before != restored:
        raise ValueError("original captured two-head scene did not replay")
    if redraw[0] != restored[0]:
        raise ValueError("surviving left output changed during X11 redraw")
    x, y, w, h = rect
    right = restored[1]
    if (min(x, y) < 0 or min(w, h) < 5 or (w, h) != x11_size or
            x+w > right.width or y+h > right.height):
        raise ValueError("X11 rectangle does not match the retained window and right front")
    # Require the known GTK paint at several interior points. Changes outside
    # the pinned X11 rectangle would be collateral damage, not X11 continuity.
    after = redraw[1]
    for dx, dy in ((w//2, h//2), (w//4, h//4), (3*w//4, h//4),
                   (w//4, 3*h//4), (3*w//4, 3*h//4)):
        at = ((y+dy)*right.width + x+dx)*3
        if right.pixels[at:at+3] != OLD_RGB or after.pixels[at:at+3] != NEW_RGB:
            raise ValueError("original GTK colors not demonstrated at same X11 window")
    row_bytes = right.width*3
    for row in range(right.height):
        start = row*row_bytes
        if y <= row < y+h:
            ranges = ((start, start+x*3), (start+(x+w)*3, start+row_bytes))
        else:
            ranges = ((start, start+row_bytes),)
        for a, b in ranges:
            if right.pixels[a:b] != after.pixels[a:b]:
                raise ValueError("right output changed outside the retained GTK/X11 rectangle")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--x11-rect", type=int, nargs=4, required=True)
    args = parser.parse_args()
    try:
        log = (args.report / "serial.normalized.log").read_text().splitlines()
        qmp = (args.report / "qmp-wake.log").read_text().splitlines()
        verify_captures(args.report, tuple(args.x11_rect), verify_reports(log, qmp))
    except (OSError, ValueError) as error:
        parser.exit(1, f"X11 continuity failed: {error}\n")
    print("MELANIA_QEMU_X11_S3_SAME_CLIENT_DRAW_PASS=true")


if __name__ == "__main__":
    main()
