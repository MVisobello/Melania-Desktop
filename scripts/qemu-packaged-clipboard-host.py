#!/usr/bin/env python3
"""Exercise standard GTK clipboard clients on an installed QEMU preview.

Use the existing host QMP transport and actual display scanouts. Do not locate
clients by window titles, compositor slots, host desktop or fixed coordinates.
The standalone geometry portion is intentionally not claimed by this stage.
"""
import argparse
import runpy
import time
from pathlib import Path

X11 = bytes((214, 59, 36))
WAYLAND = bytes((31, 135, 204))
PALETTE = {"X11": X11, "WAYLAND": WAYLAND}
EXPECTED_MODES = ((1280, 800), (1024, 768))


def entries(heads, rgb):
    candidates = []
    for head, ((w, h), data) in enumerate(heads):
        if len(data) != 3 * w * h:
            raise ValueError("incomplete RGB scanout")
        # Require a full sample patch, not a few matching wallpaper pixels.
        for y in range(12, h - 12, 12):
            row = (y*w)*3
            for x in range(12, w - 12, 12):
                if data[row+3*x:row+3*x+3] != rgb:
                    continue
                if all(data[3*(v*w+x-8):3*(v*w+x+9)] == rgb*17
                       for v in range(y-8, y+9)):
                    candidates.append((head,x,y))
    return candidates


def safe_point(heads, label):
    points = entries(heads, PALETTE[label])
    if len(points) < 20:
        raise ValueError(f"{label} visible area too small")
    heads_with_color = set(p[0] for p in points)
    if len(heads_with_color) != 1:
        raise ValueError(f"{label} has ambiguous initial placement")
    head = points[0][0]
    mid_x = (min(p[1] for p in points) + max(p[1] for p in points))/2
    mid_y = (min(p[2] for p in points) + max(p[2] for p in points))/2
    return min(points, key=lambda p: (p[1]-mid_x)**2 + (p[2]-mid_y)**2)


def pointer_coords(heads, point):
    if tuple(size for size, _ in heads) != EXPECTED_MODES:
        raise ValueError("unexpected installed preview output dimensions")
    label,x,y = point
    if y >= min(s[0][1] for s in heads):
        raise ValueError("point outside safe common tablet height")
    x += sum(s[0][0] for s in heads[:label])
    return (x*32767//(sum(s[0][0] for s in heads)-1),
            y*32767//(max(s[0][1] for s in heads)-1))


def clipboard_roundtrip(capture, focus, press, wait, announce):
    def locate(label, stage):
        end = time.monotonic() + 15
        while True:
            heads = capture(stage)
            if tuple(size for size, _ in heads) != EXPECTED_MODES:
                raise ValueError("unexpected installed preview output dimensions")
            try:
                return pointer_coords(heads, safe_point(heads, label))
            except ValueError:
                if time.monotonic() >= end:
                    raise
                time.sleep(.2)

    focus(locate("X11", "before-x11-copy"))
    locate("WAYLAND", "before-x11-copy")
    announce("MELANIA_PACKAGED_CLIP_BOTH_VISIBLE=true")
    press("f6")
    wait("MELANIA_QEMU_CLIP_X11_COPY_REQUEST=true")
    wait("MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus(locate("WAYLAND", "before-wayland-paste"))
    press("f7")
    wait("MELANIA_QEMU_CLIP_WAYLAND_PEER_BYTES_VERIFIED=true")
    press("f6")
    wait("MELANIA_QEMU_CLIP_WAYLAND_COPY_REQUEST=true")
    wait("MELANIA_NATIVE_WAYLAND_PLAIN_CLIPBOARD_OFFER_READY=true")
    focus(locate("X11", "before-x11-paste"))
    press("f7")
    wait("MELANIA_QEMU_CLIP_X11_PEER_BYTES_VERIFIED=true")
    announce("MELANIA_PACKAGED_CLIP_NATIVE_BIDIRECTIONAL=true")
    press("f8")
    wait("MELANIA_QEMU_CLIP_X11_CLOSE_REQUEST=true")
    end = time.monotonic() + 15
    while True:
        heads = capture("x11-retired-wayland-survives")
        if tuple(size for size, _ in heads) != EXPECTED_MODES:
            raise ValueError("unexpected installed preview output dimensions")
        if not entries(heads, X11):
            survivor = pointer_coords(heads, safe_point(heads, "WAYLAND"))
            break
        if time.monotonic() >= end:
            raise TimeoutError("X11 window still visible after client exit")
        time.sleep(.2)
    announce("MELANIA_PACKAGED_CLIP_X11_GONE_WAYLAND_VISIBLE=true")
    focus(survivor)
    press("f8")
    wait("MELANIA_QEMU_CLIP_WAYLAND_CLOSE_REQUEST=true")


def main():
    p = argparse.ArgumentParser()
    for arg in ("qmp","serial","output","transport"):
        p.add_argument("--"+arg, required=True,type=Path)
    p.add_argument("--ready-timeout",type=float,default=120)
    args = p.parse_args()
    helper = runpy.run_path(str(args.transport))
    args.output.mkdir(parents=True,exist_ok=True)
    ready = time.monotonic()+args.ready_timeout
    for role in PALETTE:
        helper["wait_marker"](args.serial, f"MELANIA_QEMU_CLIP_{role}_CLIENT_READY=true", ready)

    def capture(stage):
        return [helper["dump"](args.qmp, (args.output/f"{stage}-{head}.ppm").resolve(), head)
                for head in range(2)]
    def focus(point):
        helper["qmp_input"](args.qmp,*(
            {"type":"abs","data":{"axis":ax,"value":n}}
            for ax,n in zip(("x","y"),point)))
        time.sleep(.12)
        for down in (True,False):
            helper["qmp_input"](args.qmp,{"type":"btn","data":{"down":down,"button":"left"}})
            time.sleep(.12)
    clipboard_roundtrip(capture,focus,lambda k: helper["press_key"](args.qmp,k,.12),
                        lambda s: helper["wait_marker"](args.serial,s,time.monotonic()+15),
                        lambda s: print(s,flush=True))


if __name__ == "__main__":
    main()
