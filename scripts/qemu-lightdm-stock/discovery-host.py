#!/usr/bin/env python3
"""Read-only QMP capture while the real packaged greeter is ready."""
import json
import socket
import sys
import time
from pathlib import Path


def main():
    monitor, serial, screen = map(lambda p: Path(p).resolve(), sys.argv[1:])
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
        for cmd in ({"execute": "qmp_capabilities"},
                    {"execute": "screendump", "arguments": {"filename": str(screen)}}):
            f.write(json.dumps(cmd).encode()+b"\n")
            f.flush()
            while True:
                result = json.loads(f.readline())
                if "event" in result:
                    continue
                if "return" not in result:
                    raise RuntimeError(f"QMP command failed: {result}")
                break
    data = screen.read_bytes()
    magic, dimensions, maxval, rgb = data.split(b"\n", 3)
    w, h = map(int, dimensions.split())
    if magic != b"P6" or maxval != b"255" or w < 640 or h < 400 or len(rgb) != w*h*3:
        raise RuntimeError("invalid greeter scanout")
    if len({rgb[k:k+3] for k in range(0, len(rgb), 3)}) < 12:
        raise RuntimeError("blank/monochrome greeter scanout")
    print(f"MELANIA_STOCK_DISCOVERY_FRAME={w}x{h}")


if __name__ == "__main__":
    main()
