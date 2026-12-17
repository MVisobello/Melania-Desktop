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


def bounds(heads, role):
    samples = entries(heads, PALETTE[role])
    if len(samples) < 20 or len({p[0] for p in samples}) != 1:
        return None
    h = samples[0][0]
    return (h, min(p[1] for p in samples), min(p[2] for p in samples),
            max(p[1] for p in samples), max(p[2] for p in samples))


def close_rect(a, b, tolerance=12):
    return a[0] == b[0] and all(abs(x-y) <= tolerance for x,y in zip(a[1:], b[1:]))


def geometry_roundtrip(capture, drag, press, wait, announce):
    before = capture("geometry-before")
    original, wayland = bounds(before, "X11"), bounds(before, "WAYLAND")
    if original is None or wayland is None:
        raise ValueError("Both original client surfaces must be visible")
    h,x0,y0,x1,y1 = original
    x,y = x0+24,y0+24
    other = 1-h
    dw,dh = before[other][0]
    width,height = x1-x0,y1-y0
    # Leave room to resize on the target output; avoid the Wayland rectangle.
    def available(a,b):
        if a+width+110 >= dw or b+height+95 >= min(dh,768):
            return False
        k,l,t,r,z = wayland
        return k != other or a+width+110 < l or a-20 > r or b+height+95 < t or b-20 > z
    position = next(((a,b) for a,b in [(720,330),(520,380),(340,360),(80,340),(670,95),(100,90)]
                     if available(a,b)), None)
    if position is None:
        raise ValueError("No unobscured target for geometry proof")
    nx,ny = position
    press("f9")
    wait("MELANIA_QEMU_X11_MULTIHEAD_MOVE_ARMED=true")
    drag(before,(h,x,y),(other,nx+24,ny+24),"MOVE")

    def observe(stage, accepts):
        end=time.monotonic()+18
        while time.monotonic()<end:
            heads=capture(stage)
            if tuple(size for size,_ in heads)!=EXPECTED_MODES:
                raise ValueError("unexpected output dimensions during geometry")
            g,b=bounds(heads,"X11"),bounds(heads,"WAYLAND")
            if g is not None and b is not None and close_rect(b,wayland) and accepts(g):
                return heads,g
            time.sleep(.2)
        raise TimeoutError(f"{stage}: last X11={g}, Wayland={b}; original X11={original}, Wayland={wayland}")

    heads,moved=observe("geometry-moved",lambda q: close_rect(q,(other,nx,ny,nx+width,ny+height),24))
    announce("MELANIA_PACKAGED_CLIP_MOVE_VERIFIED_ON_BOTH_HEADS=true")
    focus_at=(other,moved[3]-12,moved[4]-12)
    press("f10")
    wait("MELANIA_QEMU_X11_MULTIHEAD_RESIZE_ARMED=true")
    drag(heads,focus_at,(other,focus_at[1]+84,focus_at[2]+60),"RESIZE")
    observe("geometry-resized",lambda q: close_rect(q,(other,moved[1],moved[2],moved[3]+84,moved[4]+60),24))
    announce("MELANIA_PACKAGED_CLIP_FRESH_RESIZE_AND_WAYLAND_PRESERVED=true")


def clipboard_roundtrip(capture, focus, press, wait, announce, geometry):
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
    geometry()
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
    def move(point):
        helper["qmp_input"](args.qmp,*(
            {"type":"abs","data":{"axis":ax,"value":n}}
            for ax,n in zip(("x","y"),point)))
    def button(down):
        helper["qmp_input"](args.qmp,{"type":"btn","data":{"down":down,"button":"left"}})
    def focus(point):
        move(point)
        time.sleep(.12)
        for down in (True,False):
            button(down)
            time.sleep(.12)
    def press(key):
        helper["press_key"](args.qmp,key,.12)
    def wait(marker):
        helper["wait_marker"](args.serial,marker,time.monotonic()+15)
    def announce(marker):
        print(marker,flush=True)
    def drag(heads, start, end, kind):
        ax,ay=pointer_coords(heads,start)
        bx,by=pointer_coords(heads,end)
        move((ax,ay))
        time.sleep(.15)
        button(True)
        try:
            wait(f"MELANIA_QEMU_X11_MULTIHEAD_{kind}_REQUEST=true")
            for step in range(1,13):
                move((ax+(bx-ax)*step//12,ay+(by-ay)*step//12))
                time.sleep(.10)
        finally:
            button(False)
        time.sleep(.20)
    clipboard_roundtrip(capture,focus,press,wait,announce,
                        lambda: geometry_roundtrip(capture,drag,press,wait,announce))


if __name__ == "__main__":
    main()
