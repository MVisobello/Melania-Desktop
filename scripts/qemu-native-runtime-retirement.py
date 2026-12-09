#!/usr/bin/env python3
"""Root witness for the isolated installed presenter, never a session launcher."""

from pathlib import Path
import os
import re
import select
import stat
import sys
import time

BASE = Path("/run/melania-native-login")
NATIVE = "/usr/lib/melania-native-diagnostic/melania-native"
PROFILE = Path("/mnt/melania-native-package/login-workload")
PROC = Path("/proc")


def read_candidate(path, uid):
    # User-owned data nominates a PID/path; never use it as retirement proof.
    try:
        fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    except FileNotFoundError:
        return None
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(stream.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != uid or info.st_mode & 0o077:
            raise ValueError("unsafe native runtime nomination")
        fields = re.fullmatch(rb"([1-9][0-9]{0,9}) (melania-native-seat-[1-8])\n", stream.read(129))
        if not fields:
            raise ValueError("invalid native runtime nomination")
        return int(fields[1]), fields[2].decode("ascii")


def unix_listener(lines, path):
    inodes = set()
    for line in lines:
        fields = line.split(maxsplit=7)
        if len(fields) == 8 and fields[7].strip() == str(path):
            if fields[4:6] == ["0001", "01"] and int(fields[3], 16) & 0x10000:
                inodes.add(fields[6])
    if len(inodes) != 1:
        raise ValueError("native Wayland path did not name exactly one listening UNIX inode")
    return inodes.pop()


def kernel_pins(pid, uid, cgroup, path):
    process = PROC / str(pid)
    ids = next(line.split()[1:] for line in (process / "status").read_text().splitlines()
               if line.startswith("Uid:"))
    if ids != [str(uid)] * 4 or os.readlink(process / "exe") != NATIVE:
        raise ValueError("native PID was not the installed executable under the fixture UID")
    groups = (process / "cgroup").read_text().splitlines()
    if groups != [f"0::{cgroup}"]:
        raise ValueError("native PID was outside the pinned logind scope")
    info = path.lstat()
    if not stat.S_ISSOCK(info.st_mode) or info.st_uid != uid:
        raise ValueError("native Wayland socket was not owned by the authenticated UID")
    inode = unix_listener((PROC / "net/unix").read_text().splitlines(), path)
    owns_listener = False
    devices = set()
    for fd in (process / "fd").iterdir():
        try:
            target = os.readlink(fd)
            if target == f"socket:[{inode}]":
                owns_listener = True
            if not re.fullmatch(r"/dev/dri/card[0-9]+", target):
                continue
            opened = fd.stat()
            named = Path(target).stat()
            if stat.S_ISCHR(opened.st_mode) and stat.S_ISCHR(named.st_mode) and opened.st_rdev == named.st_rdev:
                devices.add(target)
        except FileNotFoundError:
            continue
    if not owns_listener or len(devices) != 1:
        raise ValueError("native PID did not own the live Wayland socket and exact DRM primary FD")
    return inode, devices.pop()


def require_socket_retired(path, lines, inode):
    if os.path.lexists(path) or os.path.lexists(f"{path}.lock"):
        raise ValueError("native Wayland socket or lock still exists; no fallback")
    for line in lines:
        fields = line.split(maxsplit=7)
        if len(fields) >= 7 and (fields[6] == inode or (len(fields) == 8 and fields[7].strip() == str(path))):
            raise ValueError("old Wayland listener still exists; no fallback")


def observe_optional_admission(uid, session, pid, still_alive, pinned, pins_now, deadline):
    profile=PROFILE.with_name("login-admission-profile")
    observer=PROFILE.with_name("login-admission.py")
    if not os.path.lexists(profile) and not os.path.lexists(observer):
        return
    # This additional observer has no process launch, retirement, or auth
    # authority. It is loaded only from the same verified immutable ISO.
    from importlib.util import module_from_spec, spec_from_file_location
    for path in (profile,observer):
        info=path.lstat()
        if not stat.S_ISREG(info.st_mode) or info.st_uid!=0 or info.st_mode&0o022:
            raise ValueError("unexpected disposable admission payload")
    if not (os.statvfs(PROFILE.parent).f_flag & os.ST_RDONLY):
        raise ValueError("admission observer payload is not read-only")
    spec=spec_from_file_location("packaged_greetd_admission", observer)
    if spec is None or spec.loader is None:
        raise ValueError("unavailable packaged admission observer")
    sys.dont_write_bytecode=True
    module=module_from_spec(spec)
    spec.loader.exec_module(module)
    module.observe_pinned(uid,session,pid,still_alive,pinned,pins_now,deadline)


def dual_profile():
    path=PROFILE.with_name("login-dual-profile")
    if not os.path.lexists(path):
        return False
    info=path.lstat()
    if (not stat.S_ISREG(info.st_mode) or info.st_uid!=0 or info.st_mode&0o022 or
            not (os.statvfs(PROFILE.parent).f_flag & os.ST_RDONLY) or
            path.read_bytes()!=b"greetd-dual-admission\n"):
        raise ValueError("unexpected disposable dual Greetd payload")
    for name in ("login-admission-profile","login-admission.py"):
        if not os.path.lexists(PROFILE.with_name(name)):
            raise ValueError("dual Greetd requires the exact admission observer")
    return True


def publish_dual_shutdown(session, pid):
    # Not an authorization or signal. The authenticated launcher may request
    # its existing graceful compositor shutdown once root has pinned it.
    flags=os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW
    path=BASE/"greetd-dual-shutdown.pending"
    with os.fdopen(os.open(path,flags,0o444),"w",encoding="ascii") as f:
        os.fchmod(f.fileno(),0o444)
        f.write(f"{session} {pid}\n")
    os.rename(path,BASE/"greetd-dual-shutdown")
    print(f"MELANIA_QEMU_DM_GREETD_DUAL_ROOT_SHUTDOWN={session} pid={pid}",flush=True)


def verify_prepare_profile(dual):
    prep=PROFILE.with_name("login-dual-prepare-profile")
    if os.path.lexists(prep):
        info=prep.lstat()
        if (not dual or not stat.S_ISREG(info.st_mode) or info.st_uid!=0 or
                stat.S_IMODE(info.st_mode)!=0o444 or info.st_size!=20 or
                prep.read_bytes()!=b"greetd-dual-prepare\n"):
            raise ValueError("unexpected disposable prepare-only Greetd payload")


def main():
    if os.geteuid() != 0 or (BASE / "DISPOSABLE").lstat().st_uid != 0 or PROFILE.read_text().strip() != "runtime-incomplete":
        raise ValueError("runtime teardown observation is disposable-root only")
    dmi = Path("/sys/class/dmi/id")
    identity = " ".join((dmi / name).read_text() for name in ("sys_vendor", "product_name"))
    if not any(vm in identity for vm in ("QEMU", "Bochs", "KVM")):
        raise ValueError("QEMU DMI required")
    uid, session, cgroup = sys.argv[1:]
    if not uid.isdecimal() or int(uid) < 1000 or not re.fullmatch(r"[A-Za-z0-9]{1,64}", session):
        raise ValueError("unexpected fixture session identity")
    if cgroup != f"/user.slice/user-{uid}.slice/session-{session}.scope":
        raise ValueError("unexpected systemd logind scope path")
    dual = dual_profile()
    verify_prepare_profile(dual)
    deadline = time.monotonic() + 120
    candidate = None
    while time.monotonic() < deadline:
        candidate = read_candidate(BASE / "user/runtime-ready", int(uid))
        if candidate is not None:
            break
        time.sleep(.1)
    if candidate is None:
        raise ValueError("never observed the installed workload after its real frames")
    pid, socket = candidate
    path = Path(f"/run/user/{uid}") / socket
    pidfd = os.pidfd_open(pid)
    try:
        watch = select.poll()
        watch.register(pidfd, select.POLLIN)
        inode, device = kernel_pins(pid, int(uid), cgroup, path)
        if watch.poll(0):
            raise ValueError("native PID exited before its live proof")
        print(f"MELANIA_QEMU_DM_ROOT_RUNTIME_PINNED={session} pid={pid} wayland_inode={inode} DRM={device}", flush=True)
        observe_optional_admission(int(uid),session,pid,lambda:not watch.poll(0),(inode,device),
                                   lambda:kernel_pins(pid,int(uid),cgroup,path),deadline)
        if dual:
            if watch.poll(0) or kernel_pins(pid,int(uid),cgroup,path)!=(inode,device):
                raise ValueError("dual worker scope changed before normal retirement")
            publish_dual_shutdown(session,pid)
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not any(events & select.POLLIN for _, events in watch.poll(int(remaining * 1000))):
            raise ValueError("pinned native PID did not exit within the original bound")
        # pidfd detects exit, but only reaping also removes the proc identity.
        while (PROC / str(pid)).exists() and time.monotonic() < deadline:
            time.sleep(.1)
        if (PROC / str(pid)).exists():
            raise ValueError("old native PID was not reaped")
        require_socket_retired(path, (PROC / "net/unix").read_text().splitlines(), inode)
        print(f"MELANIA_QEMU_DM_ROOT_RUNTIME_RETIRED={session} pid={pid} wayland_inode={inode}", flush=True)
    finally:
        os.close(pidfd)


if __name__ == "__main__":
    try:
        main()
    except (OSError, ValueError, StopIteration) as error:
        print(f"QEMU installed runtime witness: {error}", file=sys.stderr)
        sys.exit(1)
