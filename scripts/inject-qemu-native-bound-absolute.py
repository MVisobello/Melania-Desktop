#!/usr/bin/env python3
"""Real QEMU USB tablet mapped to the 150% Virtual-2 portrait scanout."""
import argparse
import runpy
import time
from pathlib import Path

helpers=runpy.run_path(str(Path(__file__).with_name("inject-qemu-native-multihead-pointer.py")))
qmp, wait_marker=helpers["qmp"],helpers["wait_marker"]
PREFIX="MELANIA_QEMU_BOUND_ABSOLUTE_"


def raw_tablet_axes(x, y):
    """Input is RIGHT-head upright logical, not full desktop or QMP coordinates."""
    if not 0 <= x < 512 or not 0 <= y < 683:
        raise ValueError("outside the bound 150% portrait head")
    u = y * 1024 / 683
    v = 768 - x * 768 / 512
    # Clamp only the exact physical boundary for the USB integer device.
    return (round(min(u, 1023) * 32767 / 1023),
            round(min(v, 767) * 32767 / 767))


def main():
    parser=argparse.ArgumentParser()
    parser.add_argument("--serial",type=Path,required=True)
    parser.add_argument("--qmp",type=Path,required=True)
    parser.add_argument("--timeout",type=float,required=True)
    args=parser.parse_args()
    wait_marker(args.serial,PREFIX+"READY=true",time.monotonic()+args.timeout)
    deadline=time.monotonic()+30
    # Confirmed B starts at right-head (146,190). Trigger actual wl_pointer
    # events at (60,37.25) and (100,74.5), then leave into right background.
    for step, (x, y) in enumerate(((206,227.25),(246,264.5),(40,60)),1):
        horizontal, vertical=raw_tablet_axes(x,y)
        axes=[{"type":"abs","data":{"axis":"x","value":horizontal}},
              {"type":"abs","data":{"axis":"y","value":vertical}}]
        qmp(args.qmp,{"execute":"input-send-event","arguments":{"events":axes}})
        wait_marker(args.serial,f"{PREFIX}STEP={step}",deadline)
    wait_marker(args.serial,PREFIX+"LOGICAL_COORDS=true",deadline)
    print(PREFIX+"QMP_PROJECTION_PASS=true",flush=True)


if __name__=="__main__":
    main()
