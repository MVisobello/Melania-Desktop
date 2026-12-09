#!/usr/bin/env python3
"""Host-only two-phase VM watchdog for the disposable startup-refusal probe."""

import argparse
import os
from pathlib import Path
import signal
import subprocess
import sys
import time

LEGACY_SECONDS = 1200
PROVISION_SECONDS = 1500
# The guest still owns its unchanged 210-second login window. The remaining
# time here is for the package checks/removal, artifact writes and poweroff.
MIN_COMPLETION_SECONDS = 300
SCAN_BYTES = 256 * 1024
MAX_LINE_BYTES = 32 * 1024


class ReceiptReader:
    def __init__(self, path, receipt):
        self.path = path
        self.receipt = receipt.encode("ascii")
        self.offset = 0
        self.partial = b""
        self.discard = False
        self.more = False

    def seen(self):
        try:
            with self.path.open("rb") as stream:
                stream.seek(self.offset)
                chunk = stream.read(SCAN_BYTES)
                self.offset += len(chunk)
                self.more = len(chunk) == SCAN_BYTES
        except FileNotFoundError:
            return False
        lines = chunk.split(b"\n")
        if len(lines) == 1:
            if not self.discard:
                self.partial += lines[0]
                if len(self.partial) > MAX_LINE_BYTES:
                    self.partial = b""
                    self.discard = True
            return False
        started = [] if self.discard else [self.partial + lines[0]]
        self.partial = lines[-1] if len(lines[-1]) <= MAX_LINE_BYTES else b""
        self.discard = len(lines[-1]) > MAX_LINE_BYTES
        return any(line.removesuffix(b"\r") == self.receipt for line in started + lines[1:-1])


def terminate(child):
    if child.poll() is not None:
        return
    for sig in (signal.SIGTERM, signal.SIGKILL):
        try:
            # Popen starts a new session, so this targets only this VM group.
            os.killpg(child.pid, sig)
        except ProcessLookupError:
            pass
        try:
            child.wait(timeout=10)
            break
        except subprocess.TimeoutExpired:
            pass


def run(serial, receipt, command, *, legacy=LEGACY_SECONDS,
        provisioning=PROVISION_SECONDS, completion=MIN_COMPLETION_SECONDS, interval=.2):
    reader = ReceiptReader(serial, receipt)
    start = time.monotonic()
    provision_deadline = start + provisioning
    completion_deadline = None
    child = subprocess.Popen(command, start_new_session=True)
    try:
        while True:
            now = time.monotonic()
            if completion_deadline is None:
                if now >= provision_deadline:
                    print("Startup-refusal VM provisioning deadline reached without exact archive receipt", file=sys.stderr)
                    return 124
                if reader.seen():
                    completion_deadline = max(start + legacy, now + completion)
                    print("Startup-refusal VM exact archive receipt observed; switched to completion watchdog", flush=True)
            elif now >= completion_deadline:
                print("Startup-refusal VM completion deadline reached after exact archive receipt", file=sys.stderr)
                return 124
            rc = child.poll()
            if rc is not None:
                if rc == 0 and completion_deadline is None:
                    if reader.more:
                        continue
                    print("Startup-refusal VM exited without exact archive receipt", file=sys.stderr)
                    return 78
                return rc if rc >= 0 else 128 - rc
            time.sleep(interval)
    finally:
        terminate(child)


def interrupted(_signum, _frame):
    raise SystemExit(143)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--serial", required=True, type=Path)
    parser.add_argument("--receipt", required=True)
    parser.add_argument("command", nargs=argparse.REMAINDER)
    args = parser.parse_args()
    if len(args.command) < 2 or args.command[0] != "--":
        parser.error("expected -- followed by the VM command")
    signal.signal(signal.SIGTERM, interrupted)
    return run(args.serial, args.receipt, args.command[1:])


if __name__ == "__main__":
    raise SystemExit(main())
