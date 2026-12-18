#!/usr/bin/env python3
"""Drive only the packaged test VM via its real LightDM graphical controls."""
import json
import re
import socket
import sys
import time
from pathlib import Path

qmp_path, serial, directory, password = map(Path, sys.argv[1:])
credential = password.read_text().strip()
if not re.fullmatch(r"[a-f0-9]{24}", credential):
    raise SystemExit("invalid disposable credential format")

def wait_for(marker, limit):
    deadline = time.monotonic() + limit
    while time.monotonic() < deadline:
        lines = serial.read_bytes().splitlines() if serial.exists() else ()
        if marker.encode() in lines:
            return
        if any(s.startswith((b"MELANIA_QEMU_LIGHTDM_STOCK_FAIL=",
                             b"MELANIA_QEMU_INSTALLED_NATIVE_FAIL=")) for s in lines):
            raise RuntimeError("guest reported a failed stock LightDM phase")
        time.sleep(.25)
    raise TimeoutError(f"no guest receipt: {marker}")

def login(mode, y):
    time.sleep(2)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as monitor:
        monitor.settimeout(4)
        monitor.connect(str(qmp_path))
        f = monitor.makefile("rwb")
        if "QMP" not in json.loads(f.readline()):
            raise RuntimeError("invalid QMP server")
        def qmp(command, **args):
            f.write(json.dumps({"execute":command,"arguments":args}).encode()+b"\n")
            f.flush()
            while True:
                result = json.loads(f.readline())
                if "event" in result:
                    continue
                if "return" not in result:
                    raise RuntimeError(f"QMP {command} failed")
                return result["return"]
        def dump(name):
            path = directory / f"{mode}-{name}.ppm"
            qmp("screendump", filename=str(path.resolve()))
            signature, dimensions, maxval, rgb = path.read_bytes().split(b"\n", 3)
            if (signature, dimensions, maxval, len(rgb)) != (b"P6", b"1280 800", b"255", 1280*800*3):
                raise RuntimeError(f"{mode}: unexpected greeter frame")
            return rgb
        def click(x, y):
            mouse = [{"type":"abs","data":{"axis":a,"value":round(v*32767/(size-1))}}
                     for a,v,size in (("x",x,1280),("y",y,800))]
            qmp("input-send-event", events=mouse)
            time.sleep(.25)
            for down in (True, False):
                qmp("input-send-event", events=[{"type":"btn","data":{"button":"left","down":down}}])
                time.sleep(.12)
        qmp("qmp_capabilities")
        # VT retirement and greeter process creation precede the new
        # Xorg paint. Refuse all pointer/key input while the login card
        # is still black, even if its display mode already matches.
        deadline = time.monotonic() + 55
        while True:
            before = dump("before")
            bright = sum(min(before[(y*1280+x)*3:(y*1280+x)*3+3]) >= 170
                         for y in range(390,426) for x in range(100,381))
            if bright >= 1000:
                print(f"MELANIA_STOCK_HOST_GREETER_CARD_PAINTED={mode} white_pixels={bright}", flush=True)
                break
            if time.monotonic() >= deadline:
                raise RuntimeError(f"{mode}: no visible greeter password card")
            time.sleep(.8)
        click(363,352)
        time.sleep(2)
        menu = dump("menu")
        if sum(before[k:k+3] != menu[k:k+3] for k in range(0,len(menu),3)) < 4000:
            raise RuntimeError(f"{mode}: menu not visibly opened")
        click(210,y)
        time.sleep(2)
        dump("selected")
        click(196,408)
        for key in (*credential,"ret"):
            qmp("send-key",keys=[{"type":"qcode","data":key}],**{"hold-time":90})
            time.sleep(.13)
        print(f"MELANIA_STOCK_HOST_SUBMITTED={mode}", flush=True)

wait_for("MELANIA_QEMU_LIGHTDM_NATIVE_USER_SELECTION_REQUIRED=true", 830)
login("native", 431)
wait_for("MELANIA_QEMU_LIGHTDM_LABWC_USER_SELECTION_REQUIRED=true", 330)
login("labwc", 387)
wait_for("MELANIA_QEMU_LIGHTDM_TWO_FRESH_SESSIONS_RETIRED=true", 180)
