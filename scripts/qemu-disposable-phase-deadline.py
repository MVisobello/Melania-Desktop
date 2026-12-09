#!/usr/bin/env python3
"""Watch only a disposable QEMU process using separate boot and test deadlines."""
import argparse
from pathlib import Path
import os
import signal
import subprocess
import sys
import time

READY = b"MELANIA_QEMU_FOCUSED_WORKLOAD_START=true"


class Readiness:
    """Accept an exact, complete serial line, including split CRLF writes."""
    def __init__(self):
        self.line = bytearray()
        self.discard = False
        self.ready = False

    def feed(self, chunk):
        pieces = chunk.split(b"\n")
        for i, piece in enumerate(pieces):
            if not self.discard:
                if len(self.line) + len(piece) <= len(READY) + 1:
                    self.line.extend(piece)
                else:
                    self.line.clear()
                    self.discard = True
            if i + 1 < len(pieces):
                if not self.discard and bytes(self.line).removesuffix(b"\r") == READY:
                    self.ready = True
                self.line.clear()
                self.discard = False


def bounded_seconds(value):
    count = int(value)
    if not 1 <= count <= 1800:
        raise argparse.ArgumentTypeError("seconds outside 1..1800")
    return count


def terminate(child):
    if child.poll() is not None:
        return
    try:
        os.killpg(child.pid, signal.SIGTERM)
    except ProcessLookupError:
        pass
    try:
        child.wait(timeout=10)
    except subprocess.TimeoutExpired:
        try:
            os.killpg(child.pid, signal.SIGKILL)
        except ProcessLookupError:
            pass
        child.wait()


def interrupted(number, _frame):
    raise SystemExit(128 + number)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--boot", type=bounded_seconds, required=True)
    parser.add_argument("--workload", type=bounded_seconds, required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    command = args.command[1:] if args.command[:1] == ["--"] else args.command
    if (os.getenv("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU"
            or not command or Path(command[0]).name != "qemu-system-x86_64"):
        print("Explicit disposable QEMU opt-in and executable required", file=sys.stderr)
        return 78
    signal.signal(signal.SIGTERM, interrupted)
    signal.signal(signal.SIGINT, interrupted)
    mark = Readiness()
    with args.serial.open("rb") as serial:
        if os.fstat(serial.fileno()).st_size:
            raise RuntimeError("expected a fresh disposable QEMU serial log")
        start = time.monotonic()
        deadline = start + args.boot
        phase = "provisioning"
        child = subprocess.Popen(command, start_new_session=True)
        try:
            while True:
                now = time.monotonic()
                # Never extend a time limit for a late marker.
                if now >= deadline:
                    print(f"MELANIA_QEMU_HOST_PHASE_TIMEOUT={phase}", file=sys.stderr, flush=True)
                    return 124
                if phase == "provisioning":
                    mark.feed(serial.read(128 * 1024))
                    if mark.ready:
                        phase = "workload"
                        deadline = now + args.workload
                        print(f"MELANIA_QEMU_HOST_PROVISIONED_MS={int((now-start)*1000)}", flush=True)
                code = child.poll()
                if code is not None:
                    if code == 0 and not mark.ready:
                        # The last chunk may have been written between the
                        # preceding serial read and reaping the child.
                        mark.feed(serial.read(128 * 1024))
                        if not mark.ready:
                            print("MELANIA_QEMU_HOST_WORKLOAD_NEVER_STARTED=true", file=sys.stderr)
                            return 1
                        print(f"MELANIA_QEMU_HOST_PROVISIONED_MS={int((now-start)*1000)}", flush=True)
                    return code if code >= 0 else 128 - code
                time.sleep(min(0.10, max(0, deadline - time.monotonic())))
        finally:
            terminate(child)


if __name__ == "__main__":
    sys.exit(main())
