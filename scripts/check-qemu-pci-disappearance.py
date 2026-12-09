#!/usr/bin/env python3
"""Verify the still-live original raster before authorizing guest-only removal."""
from __future__ import annotations

import argparse
import hashlib
import re
import runpy
import socket
import time
from pathlib import Path


def validate_raster(raw: bytes) -> None:
    header = re.match(rb"P6\s+(1280)\s+(800)\s+255\s", raw)
    if not header:
        raise ValueError("not a real full-size PPM")
    pixels = raw[header.end():]
    if len(pixels) != 1280 * 800 * 3:
        raise ValueError("short or oversized QMP raster")
    # Actual first original Wayland SHM frame color, not an arbitrary nonblack image.
    frame = bytes((47, 71, 68))
    if sum(pixels[i:i+3] == frame for i in range(0,len(pixels),3)) < 10000:
        raise ValueError("original client color not present on real QMP raster")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("serial", "qmp", "barrier", "report"):
        parser.add_argument("--"+name, type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    a = parser.parse_args()
    helper=runpy.run_path(str(Path(__file__).with_name("inject-qemu-native-xwayland.py")))
    end=time.monotonic()+a.timeout
    with socket.socket(socket.AF_UNIX) as barrier:
        while True:
            try:
                barrier.connect(str(a.barrier))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= end:
                    raise
                time.sleep(.04)
        barrier.settimeout(1)
        helper["wait_marker"](a.serial,"MELANIA_QEMU_PCI_DISAPPEARANCE_PRELOSS_RASTER_READY=true",end)
        shot=a.report/"pci-disappearance-original.ppm"
        settle=time.monotonic()+.80
        while True:
            helper["qmp"](a.qmp, {"execute":"screendump","arguments":{
                "filename":str(shot.resolve()),"format":"ppm","device":"melania-pci-gpu","head":0}})
            raw=shot.read_bytes()
            try:
                validate_raster(raw)
                break
            except ValueError:
                if time.monotonic()>=settle:
                    raise
                time.sleep(.04)
        print("MELANIA_QEMU_PCI_DISAPPEARANCE_PRELOSS_SHA256="+hashlib.sha256(raw).hexdigest(),flush=True)
        barrier.sendall(b"G")
    print("MELANIA_QEMU_PCI_DISAPPEARANCE_QMP_RASTER_VERIFIED=true",flush=True)


if __name__=="__main__":
    main()
