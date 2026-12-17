#!/usr/bin/env python3
"""Open the stock session selector through its visible control; authenticate only the disposable account."""
import json
import re
import socket
import sys
import time
from pathlib import Path


def main():
    monitor, serial, screen, fixture_password = map(lambda p: Path(p).resolve(), sys.argv[1:])
    deadline = time.monotonic() + 710
    while time.monotonic() < deadline:
        lines = serial.read_bytes().splitlines() if serial.exists() else ()
        if b"MELANIA_STOCK_DISCOVERY_READY=true" in lines:
            break
        if any(s.startswith(b"MELANIA_STOCK_DISCOVERY_FAIL=") for s in lines):
            raise RuntimeError("guest reported a failed stock greeter")
        time.sleep(.5)
    else:
        raise TimeoutError("no packaged greeter receipt")
    # Slick paints GTK widgets after it publishes session enumeration.
    # Take the frame after the first frame clock has had time to run.
    time.sleep(2)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as sock:
        sock.settimeout(4)
        sock.connect(str(monitor))
        f = sock.makefile("rwb")
        if "QMP" not in json.loads(f.readline()):
            raise RuntimeError("invalid QMP server")
        def qmp(command, **args):
            f.write(json.dumps({"execute": command, "arguments": args}).encode()+b"\n")
            f.flush()
            while True:
                result = json.loads(f.readline())
                if "event" in result:
                    continue
                if "return" not in result:
                    raise RuntimeError(f"QMP command failed: {result}")
                return result["return"]
        qmp("qmp_capabilities")
        qmp("screendump", filename=str(screen))
        baseline = frame(screen)
        if baseline[:2] != (1280, 800):
            raise RuntimeError("unexpected resolution; refusing coordinate input")
        def move(axis, point, size):
            return {"type":"abs", "data":{"axis":axis, "value":round(point*32767/(size-1))}}
        def button(down):
            return {"type":"btn", "data":{"button":"left", "down":down}}
        def click(x, y):
            qmp("input-send-event", events=[move("x",x,1280), move("y",y,800)])
            time.sleep(.25)
            qmp("input-send-event", events=[button(True)])
            time.sleep(.12)
            qmp("input-send-event", events=[button(False)])
        def key(code):
            qmp("send-key", keys=[{"type":"qcode","data":code}], **{"hold-time":90})
            time.sleep(.13)
        click(363,352)
        time.sleep(2)
        menu = screen.with_name("greeter-selector.ppm")
        qmp("screendump", filename=str(menu))
        observed = frame(menu)
        if observed[:2] != baseline[:2]:
            raise RuntimeError("unexpected resolution change")
        # A pointer or focus ring alone cannot account for this much area.
        changed = sum(baseline[2][k:k+3] != observed[2][k:k+3]
                      for k in range(0,len(baseline[2]),3))
        if changed < 4000:
            raise RuntimeError(f"no substantial visible UI change: {changed} pixels")
        print(f"MELANIA_STOCK_SELECTOR_FRAME_CHANGED_PIXELS={changed}")
        click(210,431)  # Native is the second row in the verified captured menu.
        time.sleep(2)
        selected = screen.with_name("greeter-native-selected.ppm")
        qmp("screendump", filename=str(selected))
        if frame(selected)[:2] != baseline[:2]:
            raise RuntimeError("unexpected selection frame")
        click(196,408)  # password field in the restored login card
        value = fixture_password.read_text().strip()
        if not re.fullmatch(r"[a-f0-9]{24}", value):
            raise RuntimeError("invalid disposable credential format")
        for char in value:
            key(char)
        key("ret")
        # No password or keystrokes go into the proof artifact.


def frame(screen):
    data = screen.read_bytes()
    magic, dimensions, maxval, rgb = data.split(b"\n", 3)
    w, h = map(int, dimensions.split())
    if magic != b"P6" or maxval != b"255" or w < 640 or h < 400 or len(rgb) != w*h*3:
        raise RuntimeError("invalid greeter scanout")
    if len({rgb[k:k+3] for k in range(0, len(rgb), 3)}) < 12:
        raise RuntimeError("blank/monochrome greeter scanout")
    return w, h, rgb


if __name__ == "__main__":
    main()
