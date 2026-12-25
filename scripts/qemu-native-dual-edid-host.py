#!/usr/bin/env python3
"""Private QEMU console fixture; host D-Bus ACK is not guest EDID proof."""
import argparse
import os
from pathlib import Path
import re
import stat
import subprocess
import time

NAME = "org.qemu"
CONSOLE = "org.qemu.Display1.Console"


def gdbus(address, path, method, *args):
    return subprocess.check_output(
        ["gdbus", "call", "--address", address, "--dest", NAME,
         "--object-path", path, "--method", method, "--timeout", "2", *map(str,args)],
        text=True, timeout=3).strip()


def console_identities(address, call=gdbus):
    identities = []
    for head in range(2):
        path = f"/org/qemu/Display1/Console_{head}"
        props = "org.freedesktop.DBus.Properties.Get"
        number = call(address, path, props, CONSOLE, "Head")
        device = call(address, path, props, CONSOLE, "DeviceAddress")
        if number != f"(<uint32 {head}>,)" or not re.fullmatch(
                r"\(<'pci/[0-9A-Fa-f:/.\-]+'>,\)", device):
            raise ValueError(f"console {head} is not the expected pinned virtual PCI head")
        identities.append(device)
    if identities[0] != identities[1]:
        raise ValueError("two console IDs were not heads of the same virtual PCI display")
    return identities[0]


def set_right(address, expected_device, width, height, call=gdbus, console=1):
    allowed = {0: {(1280,800),(0,0)}, 1: {(1024,768),(0,0)}}
    if console not in allowed or (width,height) not in allowed[console]:
        raise ValueError("unapproved diagnostic console action")
    if console_identities(address,call) != expected_device:
        raise ValueError("QEMU D-Bus console identity changed")
    path = f"/org/qemu/Display1/Console_{console}"
    if call(address,path,CONSOLE+".SetUIInfo",0,0,0,0,width,height) != "()":
        raise ValueError("QEMU rejected or malformed the Virtual-2 UI-info response")


def wait_serial(serial, label, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        lines = serial.read_bytes().splitlines() if serial.exists() else []
        if lines.count(label.encode()) == 1:
            return
        if any(line.startswith((b"MELANIA_QEMU_NATIVE_GUEST_EXIT=",
                                b"MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=",
                                b"MELANIA_QEMU_DM_GUEST_FAIL=",
                                b"MELANIA_QEMU_DM_SESSION_FAIL=")) for line in lines):
            raise ValueError(f"guest stopped before {label}")
        time.sleep(0.1)
    raise ValueError(f"bounded wait expired before {label}")


def request_then_restore(bus,identity,serial,*,terminal_disposable=False):
    reset_authorized=False
    try:
        set_right(bus,identity,1024,768)
        print("MELANIA_QEMU_VIRTUAL_EDID_HOST_REQUEST_ACK=true",flush=True)
        wait_serial(serial,"MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RESET=true",90)
        reset_authorized=True
    finally:
        # In the tagged fixture an uncertain modeset is terminal. Do not
        # issue a synthetic reconnect/reset until the guest proves restore.
        if reset_authorized or not terminal_disposable:
            set_right(bus,identity,0,0)
            print("MELANIA_QEMU_VIRTUAL_EDID_HOST_RESET_ACK=true",flush=True)


def connect_for_boot(bus, timeout, *, arm_primary=False):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            identity = console_identities(bus)
        except (subprocess.CalledProcessError, subprocess.TimeoutExpired):
            time.sleep(0.1)
            continue
        if arm_primary:
            # The first virtio scanout is enabled by default, but QEMU caches
            # zero UI dimensions initially. A zero-to-zero SetUIInfo is a
            # no-op. Pin the original 1280x800 host request before any guest
            # user session so the later zero request is an actual transition.
            set_right(bus, identity, 1280, 800, console=0)
            print("MELANIA_QEMU_PACKAGED_PRIMARY_HOST_ARMED=true", flush=True)
        set_right(bus, identity, 1024, 768)
        print("MELANIA_QEMU_PACKAGED_SECOND_DISPLAY_HOST_CONNECTED=true", flush=True)
        return identity
    raise ValueError("QEMU's two host consoles were not available before startup")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--private-socket", type=Path, required=True)
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--before", type=int, required=True)
    parser.add_argument("--terminal-disposable-on-failure", action="store_true")
    parser.add_argument("--connect-for-boot", action="store_true")
    parser.add_argument("--withdraw-after-installed-idle", action="store_true")
    parser.add_argument("--reconnect-after-installed-idle", action="store_true")
    parser.add_argument("--withdraw-primary", action="store_true")
    args = parser.parse_args()
    if os.environ.get("MELANIA_QEMU_VIRTUAL_EDID_HOST") != "YES_DISPOSABLE_QEMU":
        parser.error("explicit stock disposable QEMU EDID host scope required")
    meta = args.private_socket.lstat()
    directory = args.private_socket.parent.lstat()
    if (not args.private_socket.is_absolute() or
            not re.fullmatch(r"/[A-Za-z0-9/_.-]+",str(args.private_socket)) or
            not stat.S_ISSOCK(meta.st_mode) or not stat.S_ISDIR(directory.st_mode) or
            meta.st_uid != os.getuid() or directory.st_uid != os.getuid() or
            stat.S_IMODE(directory.st_mode) != 0o700 or not 1 <= args.before <= 2100):
        parser.error("expected a bounded dedicated private VM D-Bus socket in an owned 0700 directory")
    bus = f"unix:path={args.private_socket}"
    if args.reconnect_after_installed_idle and not args.withdraw_after_installed_idle:
        parser.error("reconnect requires the actual earlier withdrawal")
    if args.withdraw_primary and (not args.withdraw_after_installed_idle or args.reconnect_after_installed_idle):
        parser.error("primary loss fixture requires one independently observed terminal withdrawal")
    if args.withdraw_after_installed_idle and not args.connect_for_boot:
        parser.error("installed withdrawal requires the independently connected startup head")
    if args.connect_for_boot:
        # Keep the second screen connected for this VM's entire lifetime.
        # Guest connector readback, not this ACK, determines the outcome.
        if args.terminal_disposable_on_failure or args.before > 90:
            parser.error("startup attach requires a dedicated short host deadline")
        identity = connect_for_boot(bus, args.before, arm_primary=args.withdraw_primary)
        if args.withdraw_after_installed_idle:
            # Root guest witness checks both original connectors before
            # this actual host-side virtual unplug. Never reconnect in
            # this session or use host ACK instead of real guest readback.
            wait_serial(args.serial, "MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_HOST_READY=true", 1170)
            set_right(bus, identity, 0, 0, console=0 if args.withdraw_primary else 1)
            print("MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_HOST_ACK=true", flush=True)
            if args.reconnect_after_installed_idle:
                wait_serial(args.serial, "MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_HOST_READY=true", 60)
                set_right(bus, identity, 1024, 768)
                print("MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_HOST_ACK=true", flush=True)
        return
    wait_serial(args.serial,"MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RIGHT=true",args.before)
    identity = console_identities(bus)
    request_then_restore(bus,identity,args.serial,terminal_disposable=args.terminal_disposable_on_failure)


if __name__ == "__main__":
    main()
