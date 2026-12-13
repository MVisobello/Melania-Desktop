#!/usr/bin/env python3
"""Compare both real QEMU outputs before, during and after the GTK panel."""
import argparse
from pathlib import Path
import runpy
import re
import socket
import time

helpers = runpy.run_path(str(Path(__file__).with_name("qemu-live-lock-hold-host.py")))


def run():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("serial", "qmp", "phase", "report"):
        parser.add_argument("--" + name, required=True, type=Path)
    parser.add_argument("--timeout", type=int, required=True)
    opt = parser.parse_args()
    deadline = time.monotonic() + opt.timeout
    wait = lambda label: helpers["wait_marker"](opt.serial, label, deadline)
    dump = lambda label: [helpers["dump"](opt.qmp, opt.report / f"retained-panel-{label}-{head}.ppm", head)
                          for head in range(2)]
    with socket.socket(socket.AF_UNIX) as phase:
        helpers["connect_phase"](phase, opt.phase, deadline)
        wait("MELANIA_QEMU_RETAINED_PANEL_BASE_READY=true")
        baseline = dump("before")
        assert [x[0] for x in baseline] == [(1280, 800), (1024, 768)]
        helpers["original_b_tablet_point"](baseline)
        left = baseline[0][1]
        assert len(set(left[i:i+3] for i in range(0, len(left), 3))) >= 2, "left original app missing"
        phase.sendall(b"B")
        wait("MELANIA_QEMU_RETAINED_PANEL_VISIBLE_READY=true")
        for _ in range(20):
            shown = dump("visible")
            if shown != baseline:
                break
            time.sleep(0.1)
        assert [x[0] for x in shown] == [x[0] for x in baseline], "modes changed"
        assert shown[1] == baseline[1], "the other output changed"
        heights = re.findall(r"^MELANIA_QEMU_RETAINED_PANEL_VISIBLE_HEIGHT=([0-9]{2})$",
                             opt.serial.read_text(errors="replace"), re.MULTILINE)
        assert len(heights) == 1 and 40 <= int(heights[0]) <= 80, "invalid acknowledged taskbar size"
        split = 1280 * (800 - int(heights[0])) * 3
        actual = shown[0][1]
        assert actual[:split] == left[:split], "original primary window pixels changed"
        changed = sum(actual[i:i+3] != left[i:i+3] for i in range(split, len(left), 3))
        assert changed > 2000, f"not enough painted GTK panel pixels: {changed}"
        phase.sendall(b"P")
        wait("MELANIA_QEMU_RETAINED_PANEL_REMOVED_READY=true")
        for _ in range(20):
            restored = dump("removed")
            if restored == baseline:
                break
            time.sleep(0.1)
        assert restored == baseline, "removal did not restore both original outputs"
        phase.sendall(b"R")
    print(f"MELANIA_QEMU_RETAINED_PANEL_HOST_PIXELS_PASS=true changed_primary_bottom={changed}")


if __name__ == "__main__":
    run()
