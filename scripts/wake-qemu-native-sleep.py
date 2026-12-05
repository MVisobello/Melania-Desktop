#!/usr/bin/env python3
"""Wake only the private, explicitly opted-in QEMU ACPI S3 fixture."""
from __future__ import annotations

import argparse
import os
import json
import socket
import time
from pathlib import Path


def qmp(path: Path, request: str):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(5)
        conn.connect(str(path))
        with conn.makefile("rwb", buffering=0) as wire:
            if "QMP" not in json.loads(wire.readline()):
                raise RuntimeError("no QEMU monitor greeting")
            for command in ("qmp_capabilities", request):
                wire.write((json.dumps({"execute": command}) + "\n").encode())
                for _ in range(40):
                    reply = json.loads(wire.readline())
                    if "error" in reply:
                        raise RuntimeError(f"QMP {command} rejected: {reply['error']}")
                    if "return" in reply:
                        break
                else:
                    raise RuntimeError(f"no QMP reply for {command}")
            return reply["return"]


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qmp", type=Path, required=True)
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    args = parser.parse_args()
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        parser.error("disposable QEMU opt-in required")
    deadline = time.monotonic() + args.timeout
    while not args.qmp.is_socket():
        if time.monotonic() >= deadline:
            raise TimeoutError("private QEMU monitor did not appear")
        time.sleep(0.10)
    if args.qmp.parent.stat().st_mode & 0o077:
        raise RuntimeError("QEMU monitor directory must be private")
    machine = qmp(args.qmp, "query-current-machine")
    if not isinstance(machine, dict) or machine.get("wakeup-suspend-support") is not True:
        raise RuntimeError("QEMU did not advertise wakeup-suspend-support")

    def state() -> str:
        value = qmp(args.qmp, "query-status")
        if not isinstance(value, dict) or not isinstance(value.get("status"), str):
            raise RuntimeError("invalid QMP status")
        return value["status"]

    # Wait for the guest's opt-in and for the hypervisor to observe
    # actual hardware suspend. Never substitute QMP stop/cont for that.
    while time.monotonic() < deadline:
        lines = args.serial.read_text(errors="replace").splitlines()
        if any(line.startswith(("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=", "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT="))
               for line in lines):
            raise RuntimeError("guest ended before confirmed ACPI S3")
        if "MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true" in lines and state() == "suspended":
            break
        time.sleep(0.15)
    else:
        raise TimeoutError("QEMU did not enter confirmed ACPI S3")
    print("MELANIA_QEMU_ACPI_S3_SUSPENDED=true", flush=True)
    time.sleep(4.0)
    if state() != "suspended":
        raise RuntimeError("VM woke before the dedicated QMP wake command")
    qmp(args.qmp, "system_wakeup")
    resume_deadline = time.monotonic() + 10
    while state() != "running":
        if time.monotonic() >= resume_deadline:
            raise TimeoutError("QEMU did not resume after wake request")
        time.sleep(0.15)
    print("MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true", flush=True)


if __name__ == "__main__":
    main()
