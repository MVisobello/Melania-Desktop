"""Disposable opt-in only: extend verified parent custody with a new seat and black front."""
import fcntl
import hashlib
import os
from pathlib import Path
import re
import runpy
import stat
import struct
import subprocess
import sys
import time

PAYLOAD = Path("/opt/melania-rebind")
RUNTIME = Path("/run/melania-fresh-black")
DRIVER = Path("/sys/bus/pci/drivers/virtio-pci")
PORT = Path("/dev/virtio-ports/org.melania.qemu.drm-parent-rebind")
EXTRACTED = PAYLOAD / "extracted"
PIN = {
    "seatd.deb": "63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a",
    "libseat1.deb": "d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f",
}
VT_ACTIVATE, VT_WAITACTIVE, VT_GETSTATE = 0x5606, 0x5607, 0x5603
TEST_VT = 8
BOOT_MODE = "PINNED_NOBLE_NO_FBDEV"
KERNEL = "6.8.0-147-generic"
BOOT_ARGS = b"root=LABEL=cloudimg-rootfs ro console=tty1 console=ttyS0 drm_kms_helper.fbdev_emulation=0"
BOOT_MARKER = "MELANIA_QEMU_DRM_REBIND_NO_FBDEV_BOOT"


def need(test, why):
    if not test:
        raise RuntimeError(why)


def check_no_fbdev(release, arguments, value, framebuffers):
    need(release == KERNEL and arguments == BOOT_ARGS + b"\n",
         "pinned direct Noble boot not independently proven")
    need(value == b"N\n" and not any(re.fullmatch(r"fb[0-9]+", name) for name in framebuffers),
         "fbdev is enabled or an existing framebuffer is present")


def verify_boot(phase):
    need(phase in ("before", "after"), "wrong direct boot witness phase")
    check_no_fbdev(os.uname().release, Path("/proc/cmdline").read_bytes(),
                   Path("/sys/module/drm_kms_helper/parameters/fbdev_emulation").read_bytes(),
                   (entry.name for entry in Path("/sys/class/graphics").iterdir()))
    print(f"{BOOT_MARKER} phase={phase} kernel={KERNEL} fbdev=N framebuffers=0", flush=True)


def active_vt(tty):
    data = bytearray(6)
    fcntl.ioctl(tty, VT_GETSTATE, data)
    return struct.unpack("=HHH", data)[0]


def primary_owners(expected):
    owners = set()
    for process in Path("/proc").glob("[0-9]*"):
        try:
            for fd in (process / "fd").iterdir():
                try:
                    other = fd.stat()
                except FileNotFoundError:
                    continue
                if stat.S_ISCHR(other.st_mode) and other.st_rdev == expected:
                    owners.add(process.name)
        except (FileNotFoundError, ProcessLookupError):
            continue
    return owners


def same_generation(parent, cardfd, sys_path, char_path, expected, char_stat):
    base = Path("/sys/devices/pci0000:00/0000:00:05.0")
    need(os.path.samestat(os.fstat(parent.fd), base.stat(follow_symlinks=False)) and
         (base / "driver").resolve(strict=True) == DRIVER and
         os.path.samestat(os.fstat(cardfd), sys_path.stat(follow_symlinks=False)) and
         os.path.samestat(char_stat, char_path.stat(follow_symlinks=False)) and
         (sys_path / "dev").read_text() == f"226:{os.minor(expected)}\n" and
         char_stat.st_rdev == expected,
         "parent/primary generation changed during fresh seat probe")


def helper(parent, cardfd, port, card_name, env):
    # Remap only the explicit directory/serial witness fds in a single-threaded
    # child. Old read-only render fd, netlink fd and tty fd remain CLOEXEC.
    pid = os.fork()
    if pid == 0:
        try:
            copies = [fcntl.fcntl(fd, fcntl.F_DUPFD_CLOEXEC, 10)
                      for fd in (port, parent.fd, cardfd)]
            for source, target in zip(copies, (0, 3, 4), strict=True):
                os.dup2(source, target, inheritable=True)
            executable = str(PAYLOAD / "fresh-black")
            os.execve(executable, [executable, "--isolated-fresh-black", card_name], env)
        except BaseException as error:
            print(f"MELANIA_FRESH_BLACK_EXEC_REFUSED={error}", file=sys.stderr, flush=True)
            os._exit(78)
    until = time.monotonic() + 8
    try:
        while time.monotonic() < until:
            done, status = os.waitpid(pid, os.WNOHANG)
            if done:
                pid = None
                need(os.waitstatus_to_exitcode(status) == 0, "fresh primary helper failed")
                return
            time.sleep(.025)
        raise TimeoutError("bounded fresh primary helper did not exit")
    finally:
        if pid is not None:
            os.kill(pid, 9)
            os.waitpid(pid, 0)


def after_custody(parent, cards):
    if os.getenv("MELANIA_QEMU_FRESH_BLACK_BOOT") == BOOT_MODE:
        verify_boot("after")
    sys_path, char_path, expected = cards["primary"]
    char_stat = char_path.stat(follow_symlinks=False)
    need(stat.S_ISCHR(char_stat.st_mode) and not primary_owners(expected),
         "inherited primary descriptor owner")
    cardfd = os.open(sys_path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    daemon = None
    tty = port = None
    original = None
    try:
        same_generation(parent, cardfd, sys_path, char_path, expected, char_stat)
        RUNTIME.mkdir(mode=0o700)
        EXTRACTED.mkdir(mode=0o700)
        for name, digest in PIN.items():
            package = PAYLOAD / name
            need(hashlib.sha256(package.read_bytes()).hexdigest() == digest, "wrong guest package bytes")
            subprocess.run(["dpkg-deb", "-x", str(package), str(EXTRACTED)],
                           check=True, timeout=3)
        tty = os.open("/dev/tty0", os.O_RDWR | os.O_NOCTTY | os.O_NOFOLLOW | os.O_CLOEXEC)
        need(stat.S_ISCHR(os.fstat(tty).st_mode) and os.fstat(tty).st_rdev == os.makedev(4, 0),
             "fixture lacks exact Linux tty0")
        original = active_vt(tty)
        need(1 <= original < 64 and original != TEST_VT
             and not primary_owners(os.makedev(4, TEST_VT)),
             "dedicated VT is unavailable")
        fcntl.ioctl(tty, VT_ACTIVATE, TEST_VT)
        fcntl.ioctl(tty, VT_WAITACTIVE, TEST_VT)
        need(active_vt(tty) == TEST_VT, "could not independently witness dedicated active VT")
        env = {"PATH": "/usr/sbin:/usr/bin", "LANG": "C",
               "SEATD_SOCK": str(RUNTIME / "seatd.sock"), "LIBSEAT_BACKEND": "seatd",
               "MELANIA_QEMU_FRESH_BLACK": "YES_DISPOSABLE_QEMU",
               "LD_LIBRARY_PATH": str(EXTRACTED / "usr/lib/x86_64-linux-gnu")}
        # Noble seatd 0.8 has a compiled /run/seatd.sock, not a -s
        # option. Bind only the new private directory over /run in
        # seatd's own mount namespace so it cannot see any ambient socket.
        # Only the synchronous helper/guest own the serial evidence stream.
        # seatd writes diagnostics in multiple syscalls and may interleave
        # bytes with a valid helper marker unless both of its outputs are
        # redirected before exec.
        log_fd = os.open(RUNTIME / "seatd.log",
                         os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC,
                         0o600)
        try:
            daemon = subprocess.Popen([
                "/usr/bin/unshare", "--mount", "--propagation", "private",
                "/bin/sh", "-ec",
                'mount --bind /run/melania-fresh-black /run; exec "$1" -l info',
                "melania-seatd", str(EXTRACTED / "usr/sbin/seatd"),
            ], env=env, stdin=subprocess.DEVNULL, stdout=log_fd, stderr=log_fd)
        finally:
            os.close(log_fd)
        end = time.monotonic() + 2
        socket = Path(env["SEATD_SOCK"])
        while not socket.exists() and daemon.poll() is None and time.monotonic() < end:
            time.sleep(.025)
        need(socket.exists() and stat.S_ISSOCK(socket.lstat().st_mode) and daemon.poll() is None,
             "fresh isolated seatd socket not available")
        need(active_vt(tty) == TEST_VT and not primary_owners(expected), "fresh VT/primary no longer exclusive")
        same_generation(parent, cardfd, sys_path, char_path, expected, char_stat)
        port = os.open(PORT, os.O_RDONLY | os.O_NONBLOCK | os.O_CLOEXEC)
        need(stat.S_ISCHR(os.fstat(port).st_mode) and
             Path(os.readlink(f"/proc/self/fd/{port}")).match("/dev/vport*"), "wrong private token descriptor")
        print(f"MELANIA_FRESH_BLACK_PRIMARY card={sys_path.name} node_inode={char_stat.st_ino} "
              f"sysfs_inode={os.fstat(cardfd).st_ino} vt={TEST_VT}", flush=True)
        helper(parent, cardfd, port, sys_path.name, env)
        same_generation(parent, cardfd, sys_path, char_path, expected, char_stat)
        need(active_vt(tty) == TEST_VT and not primary_owners(expected), "primary lease or VT escaped helper")
    finally:
        if port is not None:
            os.close(port)
        os.close(cardfd)
        if daemon is not None:
            if daemon.poll() is None:
                daemon.terminate()
            try:
                daemon.wait(timeout=2)
            except subprocess.TimeoutExpired:
                daemon.kill()
                daemon.wait(timeout=2)
        if tty is not None:
            try:
                if original is not None:
                    fcntl.ioctl(tty, VT_ACTIVATE, original)
                    fcntl.ioctl(tty, VT_WAITACTIVE, original)
                    need(active_vt(tty) == original, "could not restore original VT")
            finally:
                os.close(tty)
    need(not primary_owners(expected) and not (RUNTIME / "seatd.sock").exists(),
         "private fresh lease daemon or primary descriptor survived")
    print("MELANIA_FRESH_BLACK_PRIVATE_SEAT_AND_VT_RESTORED=true", flush=True)


if __name__ == "__main__":
    try:
        need(sys.argv[1:] == ["--isolated-fresh-seat"] and
             os.getenv("MELANIA_QEMU_FRESH_BLACK") == "YES_DISPOSABLE_QEMU",
             "explicit disposable fresh seat opt-in required")
        # Existing guarded observer still performs DMI, inherited sysfs, port,
        # exact PCI/driver and one-shot R admission before driver writes.
        sys.argv[1:] = ["--isolated-driver-rebind"]
        mode = os.getenv("MELANIA_QEMU_FRESH_BLACK_BOOT", "")
        need(mode in ("", BOOT_MODE), "unknown or unreviewed boot mode")
        before = (lambda: verify_boot("before")) if mode == BOOT_MODE else None
        runpy.run_path(str(PAYLOAD / "qemu-drm-driver-rebind-guest.py"))["main"](after_custody, before)
    except (OSError, RuntimeError, subprocess.SubprocessError, ValueError, KeyError) as error:
        print(f"MELANIA_FRESH_BLACK_REFUSED={error}", file=sys.stderr)
        sys.exit(1)
