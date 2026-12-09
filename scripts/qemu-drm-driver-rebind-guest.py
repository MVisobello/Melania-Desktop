#!/usr/bin/env python3
"""Disposable QEMU guest only: parent continuity, not graphics recovery."""
import ctypes
import errno
import os
from pathlib import Path
import re
import runpy
import select
import socket
import stat
import struct
import sys
import time

SYS = Path("/sys")
BDF = "0000:00:05.0"
PARENT = SYS / "devices/pci0000:00" / BDF
ALIAS = SYS / "bus/pci/devices" / BDF
DRIVER = SYS / "bus/pci/drivers/virtio-pci"
PORT = Path("/dev/virtio-ports/org.melania.qemu.drm-parent-rebind")
FIXTURE = "YES_DISPOSABLE_QEMU"
DRM = re.compile(r"(card(?:0|[1-9][0-9]*)|renderD[1-9][0-9]*)")


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def parse_event(data, addr, flags, ancillary):
    require(addr == (0, 1) and not flags & (socket.MSG_TRUNC | socket.MSG_CTRUNC), "invalid kernel datagram origin/framing")
    creds = [value for level, kind, value in ancillary
             if (level, kind) == (socket.SOL_SOCKET, socket.SCM_CREDENTIALS)]
    require(creds == [struct.pack("3i", 0, 0, 0)], "invalid kernel datagram credentials")
    require(data.endswith(b"\x00"), "unterminated kernel datagram")
    head, *pairs = data[:-1].split(b"\x00")
    props = {}
    for pair in pairs:
        key, sep, value = pair.partition(b"=")
        require(key and sep and key not in props, "malformed kernel event fields")
        props[key] = value
    require(b"SYNTH_UUID" not in props, "synthetic uevent refused")
    action, path = props[b"ACTION"], props[b"DEVPATH"]
    require(head == action + b"@" + path, "event header and fields differ")
    return int(props[b"SEQNUM"]), props[b"SUBSYSTEM"].decode("ascii"), action.decode("ascii"), path.decode("ascii")


class Monitor:
    """Raw kernel multicast group, before any action, never udevadm trigger."""

    def __init__(self):
        self.socket = socket.socket(socket.AF_NETLINK, socket.SOCK_DGRAM | socket.SOCK_CLOEXEC, 15)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_PASSCRED, 1)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_RCVBUF, 1024 * 1024)
        self.socket.bind((0, 1))
        self.sequence = None

    def close(self):
        self.socket.close()

    def drain(self, seconds):
        end = time.monotonic() + seconds
        relevant = []
        while time.monotonic() < end:
            if not select.select([self.socket], [], [], max(0, end - time.monotonic()))[0]:
                break
            blob, creds, flags, addr = self.socket.recvmsg(16384, socket.CMSG_SPACE(12))
            seq, sub, action, devpath = parse_event(blob, addr, flags, creds)
            require(self.sequence is None or seq == self.sequence + 1,
                    "out-of-order, duplicate or unaccounted kernel sequence gap")
            self.sequence = seq
            parent = str(PARENT).removeprefix("/sys")
            if devpath == parent or devpath.startswith(parent + "/"):
                relevant.append((sub, action, devpath))
                print(f"MELANIA_QEMU_DRM_REBIND_KERNEL seq={seq} subsystem={sub} action={action} path={devpath}", flush=True)
        return relevant


def verify_events(events, phase, primary, render):
    parent = str(PARENT).removeprefix("/sys")
    expected = {"unbind": "remove", "bind": "add"}[phase]
    exact = (("drm", expected, primary), ("drm", expected, render), ("pci", phase, parent))
    order = []
    for row in exact:
        require(events.count(row) == 1, f"missing or duplicate keeper event {row}")
        order.append(events.index(row))
    require(max(order[:2]) < order[2], "PCI phase completion preceded child DRM events")
    for sub, action, path in events:
        if path == parent:
            require((sub, action) == ("pci", phase) or (sub, action) == ("pci", "change"),
                    "parent removal, replacement, or unexpected bind")
        if sub == "drm" and DRM.fullmatch(path.rsplit("/", 1)[-1]):
            require((sub, action, path) in exact[:2] or action == "change",
                    "unexpected DRM primary/render generation event")


def inventory():
    cards = {}
    for link in (SYS / "class/drm").iterdir():
        if not DRM.fullmatch(link.name):
            continue
        target = link.resolve(strict=True)
        require(target.is_relative_to(PARENT), "foreign DRM primary or render node")
        suffix = target.relative_to(PARENT).parts
        require(suffix == ("drm", link.name), "DRM node not on exact fixture parent")
        kind = "render" if link.name.startswith("renderD") else "primary"
        require(kind not in cards, "ambiguous DRM inventory")
        minor = int(re.search(r"[0-9]+$", link.name).group(0))
        require((128 <= minor < 192) if kind == "render" else (0 <= minor < 64), "DRM minor outside intended class")
        require((target / "dev").read_bytes() == f"226:{minor}\n".encode(), "unexpected DRM dev_t")
        cards[kind] = (target, Path("/dev/dri") / link.name, os.makedev(226, minor))
    return cards


def open_render(item):
    sys_path, dev_path, rdev = item
    require(sys_path.name.startswith("renderD") and os.minor(rdev) >= 128, "not a render-only FD")
    fd = os.open(dev_path, os.O_RDONLY | os.O_NOFOLLOW | os.O_CLOEXEC | os.O_NONBLOCK)
    try:
        actual = os.fstat(fd)
        require(stat.S_ISCHR(actual.st_mode) and actual.st_rdev == rdev
                and os.path.samestat(actual, dev_path.stat(follow_symlinks=False)), "render FD differs from live device node")
        return fd
    except BaseException:
        os.close(fd)
        raise


def assert_version(fd, unplugged=False):
    # drmGetVersion targets DRM_IOCTL_VERSION, not a KMS or master operation.
    lib = ctypes.CDLL("libdrm.so.2", use_errno=True)
    lib.drmGetVersion.argtypes, lib.drmGetVersion.restype = [ctypes.c_int], ctypes.c_void_p
    lib.drmFreeVersion.argtypes, lib.drmFreeVersion.restype = [ctypes.c_void_p], None
    ctypes.set_errno(0)
    version = lib.drmGetVersion(fd)
    error = ctypes.get_errno()
    if version:
        lib.drmFreeVersion(version)
    if unplugged:
        require(not version and error == errno.ENODEV, f"old render FD did not return ENODEV (errno={error})")
    else:
        require(version is not None, f"current render-only version query failed (errno={error})")


def read_private_token(fd):
    require(bool(select.select([fd], [], [], 2)[0]) and os.read(fd, 2) == b"R",
            "missing private host authorization")


def parent_receipt(parent, phase):
    dev, inode = os.fstat(parent.fd).st_dev, os.fstat(parent.fd).st_ino
    require(dev > 0 and inode > 0, "missing canonical parent descriptor identity")
    print(f"MELANIA_QEMU_DRM_REBIND_PARENT phase={phase} dev={dev} inode={inode}", flush=True)


def generation_receipt(cards, render_fd, phase):
    primary_sys, _, _ = cards["primary"]
    render_sys, _, _ = cards["render"]
    descriptor = os.fstat(render_fd)
    print(f"MELANIA_QEMU_DRM_REBIND_GENERATION phase={phase} "
          f"primary={primary_sys.name} render={render_sys.name} "
          f"primary_inode={primary_sys.stat().st_ino} render_inode={render_sys.stat().st_ino} "
          f"fd_dev={descriptor.st_dev} fd_inode={descriptor.st_ino} fd_rdev={descriptor.st_rdev}", flush=True)


def verify_dmi(vendor, product):
    require((vendor, product) == ("QEMU\n", "Melania-Rebind-QEMU-Disposable\n"),
            "exact disposable rebind SMBIOS vendor/product required")


def guard():
    require(sys.argv[1:] == ["--isolated-driver-rebind"] and os.environ.get("MELANIA_QEMU_DRM_PARENT_REBIND") == FIXTURE,
            "explicit isolated launch opt-in required")
    require(os.geteuid() == 0 and not os.getenv("DISPLAY") and not os.getenv("WAYLAND_DISPLAY"),
            "private guest root only; no graphical session")
    require(os.readlink("/proc/self/ns/mnt") == os.readlink("/proc/1/ns/mnt"), "different mount namespace")
    require(any(line.split(" - ", 1)[0].split()[4] == "/sys" and line.split(" - ",1)[1].startswith("sysfs ")
                for line in Path("/proc/self/mountinfo").read_text().splitlines() if " - " in line),
            "fixture requires actual kernel sysfs")
    dmi = SYS / "class/dmi/id"
    verify_dmi((dmi / "sys_vendor").read_text(), (dmi / "product_name").read_text())
    require(ALIAS.resolve(strict=True) == PARENT and (PARENT / "driver").resolve(strict=True) == DRIVER
            and (PARENT / "vendor").read_bytes() == b"0x1af4\n" and (PARENT / "device").read_bytes() == b"0x1050\n",
            "wrong exact virtio fixture driver/BDF")
    fd = os.open(PORT, os.O_RDONLY | os.O_CLOEXEC | os.O_NONBLOCK)
    try:
        require(stat.S_ISCHR(os.fstat(fd).st_mode) and
                Path(os.readlink(f"/proc/self/fd/{fd}")).parent == Path("/dev") and
                Path(os.readlink(f"/proc/self/fd/{fd}")).name.startswith("vport"), "not private virtio serial")
        print("MELANIA_QEMU_DRM_REBIND_PRIVATE_ARM_REQUIRED=true", flush=True)
        read_private_token(fd)
    finally:
        os.close(fd)


def write_phase(phase):
    require(phase in ("bind", "unbind"), "unexpected driver operation")
    fd = os.open(DRIVER / phase, os.O_WRONLY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        data = (BDF + "\n").encode()
        require(os.write(fd, data) == len(data), "partial fixture driver request")
    finally:
        os.close(fd)


def main(after_custody=None, before_custody=None):
    guard()
    if before_custody is not None:
        before_custody()
    print(f"MELANIA_QEMU_DRM_REBIND_KERNEL_RELEASE={os.uname().release}", flush=True)
    tag = Path("/proc/sys/kernel/random/boot_id").read_text()
    helper = runpy.run_path(str(Path(__file__).with_name("qemu-drm-parent-witness.py")))
    monitor = Monitor()
    old = new = None
    sysfd_old = []
    try:
        with helper["ParentWitness"](PARENT, ALIAS) as parent:
            parent.verify("before")
            prior = inventory()
            require(set(prior) == {"primary", "render"}, "fixture needs one primary and one render device")
            for kind in ("primary", "render"):
                sysfd_old.append(os.open(prior[kind][0], helper["DIR"]))
            old = open_render(prior["render"])
            assert_version(old)
            parent_receipt(parent, "before")
            generation_receipt(prior, old, "before")
            require(not monitor.drain(.1), "unexpected fixture activity before requested detach")
            write_phase("unbind")
            results = monitor.drain(.5)
            verify_events(results, "unbind", *(str(prior[k][0]).removeprefix("/sys") for k in ("primary", "render")))
            parent.verify("gap")
            require(not inventory() and all(not row[1].exists() and not row[0].exists() for row in prior.values()),
                    "old DRM nodes or primary inventory remained")
            assert_version(old, unplugged=True)
            parent_receipt(parent, "gap")
            print("MELANIA_QEMU_DRM_REBIND_OLD_RENDER_ENODEV=gap", flush=True)
            # Old FD is deliberately still held as a dead read-only witness;
            # never give it to the new probe. No client or libseat is running.
            write_phase("bind")
            results = monitor.drain(.5)
            parent.verify("after")
            after = inventory()
            require(set(after) == {"primary", "render"}, "wrong renewed DRM inventory")
            verify_events(results, "bind", *(str(after[k][0]).removeprefix("/sys") for k in ("primary", "render")))
            for k, fd in zip(("primary", "render"), sysfd_old):
                require(not os.path.samestat(os.fstat(fd), after[k][0].stat()), "old DRM sysfs generation reused")
            new = open_render(after["render"])
            require(not os.path.samestat(os.fstat(old), os.fstat(new)), "same DRM character-device inode reused")
            assert_version(old, unplugged=True)
            assert_version(new)
            parent_receipt(parent, "after")
            generation_receipt(after, new, "after")
            print("MELANIA_QEMU_DRM_REBIND_OLD_RENDER_ENODEV=after", flush=True)
            print("MELANIA_QEMU_DRM_REBIND_NEW_RENDER_VERSION_QUERY=ok", flush=True)
            require(Path("/proc/sys/kernel/random/boot_id").read_text() == tag, "guest rebooted across custody witness")
            print("MELANIA_QEMU_DRM_REBIND_SAME_PARENT_NEW_DRM_RENDER_QUERY_ONLY=true", flush=True)
            if after_custody is not None:
                after_custody(parent, after)
    finally:
        for fd in [*sysfd_old, old, new]:
            if fd is not None:
                os.close(fd)
        monitor.close()


if __name__ == "__main__":
    try:
        main()
    except (OSError, RuntimeError, ValueError, KeyError) as error:
        print(f"MELANIA_QEMU_DRM_REBIND_REFUSED={error}", file=sys.stderr)
        sys.exit(1)
