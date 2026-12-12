#!/usr/bin/env python3
"""Check both heads of the private, disposable live-lock QEMU fixture."""
import argparse
import json
import re
import socket
import time
from pathlib import Path


def wait_marker(serial, marker, deadline):
    while time.monotonic() < deadline:
        if serial.exists() and marker in serial.read_text(errors="replace").splitlines():
            return
        time.sleep(0.1)
    raise RuntimeError(f"missing VM marker: {marker}")


def dump(qmp, path, head):
    with socket.socket(socket.AF_UNIX) as conn:
        conn.settimeout(8)
        conn.connect(str(qmp))
        with conn.makefile("rwb") as stream:
            if "QMP" not in json.loads(stream.readline()):
                raise RuntimeError("missing QMP greeting")
            for command in (
                {"execute": "qmp_capabilities"},
                {"execute": "screendump", "arguments": {
                    "filename": str(path), "device": "melania-display", "head": head}},
            ):
                stream.write((json.dumps(command) + "\n").encode())
                stream.flush()
                for _ in range(32):
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise RuntimeError(str(reply))
                    if "return" in reply:
                        break
                else:
                    raise RuntimeError("missing QMP receipt")
    data = path.read_bytes()
    header = re.match(rb"P6\s+([1-9][0-9]*)\s+([1-9][0-9]*)\s+255\n", data)
    if not header:
        raise RuntimeError("invalid QMP PPM header")
    dimensions = tuple(map(int, header.groups()))
    pixels = data[header.end():]
    if len(pixels) != dimensions[0] * dimensions[1] * 3:
        raise RuntimeError("invalid QMP pixel count")
    return dimensions, pixels


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("serial", "qmp", "phase", "report"):
        parser.add_argument(f"--{name}", type=Path, required=True)
    parser.add_argument("--timeout", type=int, required=True)
    parser.add_argument("--authenticate", action="store_true")
    args = parser.parse_args()
    deadline = time.monotonic() + args.timeout
    wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_DESKTOP_READY=true", deadline)
    before = [dump(args.qmp, args.report / f"live-lock-before-{head}.ppm", head) for head in range(2)]
    if not all(any(pixels) for _, pixels in before) or before[0] == before[1]:
        raise RuntimeError("desktop did not have two distinct, visible heads")
    with socket.socket(socket.AF_UNIX) as phase:
        phase.settimeout(8)
        phase.connect(str(args.phase))
        phase.sendall(b"L")
        wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_OPAQUE_READY=true", deadline)
        for sample in range(2):
            for head in range(2):
                size, pixels = dump(args.qmp, args.report / f"live-lock-opaque-{sample}-{head}.ppm", head)
                if size != before[head][0] or any(pixels):
                    raise RuntimeError(f"head {head} changed size or is not fully opaque black")
        if args.authenticate:
            phase.sendall(b"D")
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_DENIED_READY=true", deadline)
            for head in range(2):
                size, pixels = dump(args.qmp, args.report / f"live-lock-denied-{head}.ppm", head)
                if size != before[head][0] or any(pixels):
                    raise RuntimeError(f"rejected credential exposed head {head}")
            phase.sendall(b"A")
            wait_marker(args.serial, "MELANIA_QEMU_LIVE_LOCK_RESTORED_READY=true", deadline)
            for head in range(2):
                restored = dump(args.qmp, args.report / f"live-lock-restored-{head}.ppm", head)
                if restored != before[head]:
                    raise RuntimeError(f"head {head} did not restore its original application pixels")
        phase.sendall(b"Q")
    wait_marker(args.serial, "MELANIA_QEMU_FOCUSED_LIVE_LOCK_HOLD_PASS=true", deadline)
    if args.authenticate:
        wait_marker(args.serial, "MELANIA_QEMU_FOCUSED_LIVE_LOCK_AUTH_PASS=true", deadline)
        print("MELANIA_QEMU_LIVE_LOCK_HOST_AUTH_CAPTURES_PASS=true")
    print("MELANIA_QEMU_LIVE_LOCK_HOST_CAPTURES_PASS=true")


if __name__ == "__main__":
    main()
