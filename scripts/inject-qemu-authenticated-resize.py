#!/usr/bin/env python3
"""QMP: physical virtual tablet -> authenticated XDG resize -> real GPU screenshot."""
from __future__ import annotations
import argparse,json,re,socket,sys,time
from pathlib import Path

EXIT="MELANIA_QEMU_NATIVE_GUEST_EXIT="
BG=(27,33,58)
PIXEL=(46,175,219)
W,H=1280,800
GESTURE_SECONDS=28.0


def gesture_deadline(vm_deadline: float, ready_at: float) -> float:
    if ready_at >= vm_deadline:
        raise TimeoutError("VM deadline expired before authenticated resize input")
    return min(vm_deadline, ready_at+GESTURE_SECONDS)

def wait_marker(serial:Path,needle:str,deadline:float)->str:
    while time.monotonic()<deadline:
        log=serial.read_text(errors="replace") if serial.exists() else ""
        if needle in log:
            return log
        if EXIT in log:
            raise RuntimeError("guest exited before "+needle)
        time.sleep(.08)
    raise TimeoutError("missing live QEMU marker: "+needle)

def qmp(qmp_path:Path,command:dict)->None:
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as sock:
        sock.settimeout(8)
        sock.connect(str(qmp_path))
        io=sock.makefile("rwb",buffering=0)
        if "QMP" not in json.loads(io.readline()):
            raise RuntimeError("QMP greeting missing")
        for request in ({"execute":"qmp_capabilities"},command):
            io.write((json.dumps(request)+"\n").encode())
            for _ in range(60):
                result=json.loads(io.readline())
                if "error" in result:
                    raise RuntimeError("QEMU rejected "+str(result["error"]))
                if "return" in result:
                    break
            else:
                raise RuntimeError("QMP request not acknowledged")

def tablet(path:Path,x:int,y:int,button:str|None=None)->None:
    if not 0<=x<W or not 0<=y<H:
        raise ValueError("tablet coordinates outside guest")
    events=([{"type":"btn","data":{"button":"left","down":button=="press"}}]
            if button is not None else [
              {"type":"abs","data":{"axis":"x","value":round(x*32767/(W-1))}},
              {"type":"abs","data":{"axis":"y","value":round(y*32767/(H-1))}},
            ])
    qmp(path,{"execute":"input-send-event","arguments":{"events":events}})

def ppm(path:Path)->tuple[bytes,int]:
    data=path.read_bytes()
    match=re.match(rb"P6\s+(\d+)\s+(\d+)\s+255\s",data)
    if not match or tuple(map(int,match.groups()))!=(W,H):
        raise ValueError("not a real 1280x800 QEMU PPM")
    offset=match.end()
    if len(data)!=offset+W*H*3:
        raise ValueError("truncated QEMU framebuffer")
    return data,offset

# The persistent fixture must give its readiness markers only after the
# initial frame and Wayland role are live. No finite frame counts are reused.
PERSISTENT_PRESENTED = re.compile(
    r"^MELANIA_NATIVE_PERSISTENT_XDG_RESIZE_PRESENTED=(\d+) generation=(\d+) "
    r"slot=(\d+) serial=(\d+) transport=(dmabuf|shm) "
    r"x=(\d+) y=(\d+) w=(\d+) h=(\d+)$", re.MULTILINE)


def parse_point(value):
    try:
        x, y = map(int, value.split(","))
        if 0 <= x < W and 0 <= y < H:
            return x, y
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("expected an in-bounds x,y pair")


def geometry(value):
    try:
        x, y, w, h = map(int, value.split(","))
        if 0 <= x < W and 0 <= y < H and w > 0 and h > 0 and x+w <= W and y+h <= H:
            return x, y, w, h
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("expected an in-bounds x,y,width,height")


def persistent_receipt(log, slot, transport, expected):
    for match in PERSISTENT_PRESENTED.finditer(log):
        frame, generation, actual_slot, serial, actual_transport, x, y, w, h = match.groups()
        if (int(actual_slot) == slot and actual_transport == transport
                and tuple(map(int, (x, y, w, h))) == expected):
            return int(frame), int(generation), int(serial)
    return None


def pixel(path, xy):
    data, offset = ppm(path)
    x, y = xy
    i = offset + 3 * (y * W + x)
    return tuple(data[i:i+3])


def capture(qmp_path, output):
    qmp(qmp_path, {"execute": "screendump", "arguments": {
        "filename": str(output.resolve()), "format": "ppm"}})


def persistent_resize(args, deadline):
    if not all((args.start, args.end, args.geometry, args.new_pixel,
                args.ready_marker, args.grant_marker)) or args.slot < 1:
        raise ValueError("persistent probe requires readiness, grant, geometry and pointer arguments")
    x, y, w, h = args.geometry
    sx, sy = args.new_pixel
    if not (x < sx < x+w-1 and y < sy < y+h-1):
        raise ValueError("new pixel must be strictly inside the resized surface")
    wait_marker(args.serial, args.ready_marker, deadline)
    before = args.output.with_name(args.output.stem + "-before.ppm")
    capture(args.qmp, before)
    if any(abs(a-b)>18 for a,b in zip(pixel(before,args.new_pixel),BG)):
        raise ValueError("new pixel was not background before the drag")
    tablet(args.qmp, *args.start)
    time.sleep(.18)
    baseline = args.serial.stat().st_size
    tablet(args.qmp, *args.start, "press")
    try:
        moved = False
        while time.monotonic() < deadline:
            with args.serial.open("rb") as stream:
                stream.seek(baseline)
                log = stream.read().decode(errors="replace").replace("\r", "")
            if EXIT in log:
                raise RuntimeError("guest exited during persistent resize")
            if not moved and args.grant_marker in log.splitlines():
                baseline = args.serial.stat().st_size
                tablet(args.qmp, *args.end)
                moved = True
                continue
            if moved:
                receipt = persistent_receipt(log, args.slot, args.persistent_transport, args.geometry)
                if receipt is not None:
                    break
            time.sleep(.06)
        else:
            raise TimeoutError("no matching persistent resize KMS receipt during the physical drag")
        capture(args.qmp, args.output)
        if any(abs(a-b)>18 for a,b in zip(pixel(args.output,args.new_pixel),PIXEL)):
            raise ValueError("new client pixels not visible after the KMS receipt")
    finally:
        tablet(args.qmp, *args.end, "release")
    frame, generation, serial = receipt
    print(f"MELANIA_QEMU_PERSISTENT_RESIZE_CRTC_PIXELS=true slot={args.slot} "
          f"transport={args.persistent_transport} frame={frame} generation={generation} serial={serial}",
          flush=True)
    return 0


def main()->int:
    p=argparse.ArgumentParser()
    p.add_argument("--serial",required=True,type=Path)
    p.add_argument("--qmp",required=True,type=Path)
    p.add_argument("--output",required=True,type=Path)
    p.add_argument("--timeout",type=float,default=2050)
    p.add_argument("--persistent-transport", choices=("dmabuf", "shm"))
    p.add_argument("--slot", type=int, default=1)
    p.add_argument("--start", type=parse_point)
    p.add_argument("--end", type=parse_point)
    p.add_argument("--geometry", type=geometry)
    p.add_argument("--new-pixel", type=parse_point)
    p.add_argument("--ready-marker")
    p.add_argument("--grant-marker")
    args=p.parse_args()
    started=time.monotonic()
    deadline=started+args.timeout
    if args.persistent_transport:
        return persistent_resize(args, deadline)
    wait_marker(args.serial,"MELANIA_NATIVE_AUTH_RESIZE_FRAME1_ACK=true",deadline)
    ready_at=time.monotonic()
    print(f"MELANIA_QEMU_AUTH_RESIZE_OBSERVER_READY_ELAPSED_SEC={ready_at-started:.3f}",flush=True)
    deadline=gesture_deadline(deadline,ready_at)
    tablet(args.qmp,200,160)
    time.sleep(.18)
    tablet(args.qmp,200,160,"press")
    try:
        wait_marker(args.serial,"MELANIA_NATIVE_XDG_CLIENT_RESIZE_GRANTED=1 edge=TopLeft",deadline)
        tablet(args.qmp,240,180)
        # QMP ABS X and Y may be delivered as separate libinput events.
        # The first XDG configure may only resize one axis: never pass on it.
        rect=None
        while time.monotonic()<deadline:
            log=args.serial.read_text(errors="replace") if args.serial.exists() else ""
            if EXIT in log:
                raise RuntimeError("guest exited before final 2D XDG configure")
            rows=re.findall(r"MELANIA_NATIVE_XDG_RESIZE_CONFIGURE=1 x=(\d+) y=(\d+) w=(\d+) h=(\d+)",log)
            for parts in reversed(rows):
                x,y,w,h=map(int,parts)
                if x+w==520 and y+h==344 and 0<x<520 and 0<y<344 and 96<=w<360 and 72<=h<224:
                    rect=(x,y,w,h)
                    break
            if rect is not None:
                break
            time.sleep(.06)
        if rect is None:
            raise RuntimeError("no valid 2-axis TopLeft configure with anchored opposite edges")
        x,y,w,h=rect
        wait_marker(args.serial,"MELANIA_NATIVE_AUTH_RESIZE_FRAME2_ACK=true",deadline)
        qmp(args.qmp,{"execute":"screendump","arguments":{
            "filename":str(args.output.resolve()),"format":"ppm"}})
        data,offset=ppm(args.output)
        def color(px:int,py:int)->tuple[int,int,int]:
            i=offset+3*(py*W+px)
            return tuple(data[i:i+3])
        for label,point,expected in (
            ("new-client-pixels",(x+10,y+10),PIXEL),
            ("old-top-left-cleared",(165,125),BG),
            ("right-edge-cleared",(520,170),BG),
            ("outside-output-background",(40,40),BG),
        ):
            actual=color(*point)
            if any(abs(a-b)>18 for a,b in zip(actual,expected)):
                raise ValueError(f"{label}: actual={actual}, expected={expected}")
        print(f"MELANIA_QEMU_AUTH_RESIZE_CRTC_PIXELS=true x={x} y={y} w={w} h={h}",flush=True)
    finally:
        tablet(args.qmp,240,180,"release")
    wait_marker(args.serial,"MELANIA_NATIVE_AUTH_RESIZE_FINAL_CONFIGURE_ACK=true",deadline)
    print("MELANIA_QEMU_AUTH_RESIZE_REAL_POINTER_RELEASE=true",flush=True)
    return 0

if __name__=="__main__":
    try:
        raise SystemExit(main())
    except (OSError,RuntimeError,TimeoutError,ValueError,EOFError) as exc:
        print("MELANIA_QEMU_AUTH_RESIZE_CRTC_PIXELS=false: "+str(exc),file=sys.stderr)
        raise SystemExit(1)
