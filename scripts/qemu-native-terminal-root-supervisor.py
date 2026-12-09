"""Unlaunched root adapter for the disposable Greetd boot-only observer.

This file alone grants no login or Labwc release. It has no installed runner
and no normal-priority path; the existing fixture must mount the exact new
read-only payload, authenticate the session and perform separate scope and
console checks first/after. Tests inject mirrored /proc and fake pidfd.
"""
from importlib.util import module_from_spec, spec_from_file_location
import os
from pathlib import Path
import re
import select
import stat
import sys
import time

BASE = Path("/run/melania-native-login")
PAYLOAD = Path("/mnt/melania-native-package")
SIDE = "login-terminal-admission-profile"
TEXT = b"greetd-terminal-boot-only\n"
CARD = "/dev/dri/card0"


def existing_module(path, key):
    spec=spec_from_file_location(key,path)
    if spec is None or spec.loader is None:
        raise ValueError("unavailable immutable observer module")
    module=module_from_spec(spec)
    sys.modules[spec.name]=module
    spec.loader.exec_module(module)
    return module


def root_regular(path, *, mode=None):
    info=path.lstat()
    return (stat.S_ISREG(info.st_mode) and info.st_uid==0 and not info.st_mode&0o022 and
            (mode is None or stat.S_IMODE(info.st_mode)==mode))


def require_profile(payload,base):
    if (os.geteuid()!=0 or not (os.statvfs(payload).f_flag & os.ST_RDONLY) or
            not root_regular(base/"DISPOSABLE") or
            not root_regular(payload/SIDE,mode=0o444) or
            (payload/SIDE).stat().st_size!=len(TEXT) or (payload/SIDE).read_bytes()!=TEXT or
            not root_regular(payload/"login-terminal-root-witness.py",mode=0o444) or
            not root_regular(payload/"login-admission.py",mode=0o444)):
        raise ValueError("terminal observer requires exact root-owned disposable read-only package profile")
    info=base.lstat()
    if not stat.S_ISDIR(info.st_mode) or info.st_uid!=0 or info.st_mode&0o022:
        raise ValueError("terminal root token directory is not exclusive")
    dmi=Path("/sys/class/dmi/id")
    name=" ".join((dmi/f).read_text() for f in ("sys_vendor","product_name"))
    if not any(marker in name for marker in ("QEMU","Bochs","KVM")):
        raise ValueError("terminal root observer requires disposable QEMU identity")


def read_nomination(path, uid, helper):
    try:
        fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    except FileNotFoundError:
        return None
    with os.fdopen(fd,"rb") as f:
        m=os.fstat(f.fileno())
        # Refuse non-regular objects before attempting even a bounded read.
        if not stat.S_ISREG(m.st_mode):
            raise ValueError("terminal nomination is not a regular file")
        data=f.read(13)
    return helper.nomination(data,owner=m.st_uid,mode=m.st_mode,expected_uid=uid)


def publish_stop(base,session,pid):
    """Only admits diagnostic teardown of the pin, never a new login."""
    if not re.fullmatch(r"[A-Za-z0-9]{1,64}",session) or not 1<pid<=2**31-1:
        raise ValueError("terminal token identity invalid")
    temp=base/"greetd-terminal-stop.pending"
    final=base/"greetd-terminal-stop"
    fd=os.open(temp,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444)
    try:
        with os.fdopen(fd,"wb") as stream:
            os.fchmod(stream.fileno(),0o444)
            stream.write(f"{session} {pid}\n".encode("ascii"))
        # No overwrite: stale receipt, concurrent duplicate and symlink fail.
        os.link(temp,final,follow_symlinks=False)
    finally:
        temp.unlink()


def verify_then_request_stop(*, helper,pin,read,confirm_root,alive,now,deadline,verify_session,publish):
    """Separate evidence from any privileged file writer for tests/review."""
    def sample():
        return helper.collect_kernel_sample(pin=pin,verify_root_disposable_pin=confirm_root,
            current_pidfd=alive,deadline=deadline,now=now,reads=read)
    startup=helper.observe_startup(pid=pin.pid,uid=pin.uid,session=pin.session,
        namespace=pin.namespace,deadline=deadline,now=now,live_pidfd=alive,
        read_sample=sample,verify_authoritative_session=verify_session)
    if now()>=deadline or not alive() or confirm_root()!=pin:
        raise ValueError("terminal root admissibility changed before diagnostic teardown")
    if startup.pid!=pin.pid or startup.session!=pin.session or startup.primary_node!=pin.primary_node:
        raise ValueError("external terminal startup evidence differs from original pin")
    publish(startup.session,startup.pid)
    return startup


def audit_reaped_no_native_paths(*, helper,pin,read,process_exists):
    if (process_exists() or read.link("/proc/self/ns/net")!=pin.namespace or
            any(read.exists(name) for name in helper.native_paths(pin.uid))):
        raise ValueError("terminal process/DRM or possible socket not retired")
    rows=helper._unix_table(read.read("/proc/self/net/unix",helper.MAX_UNIX_BYTES))
    aliases=re.compile(rf"/run/user/{pin.uid}/melania-native-seat-[1-8](?:\.lock)?(?: .*)?")
    if any(aliases.fullmatch(row[3]) for row in rows.values()):
        raise ValueError("native pathname remains in independently observed namespace")


def run_observer(uid,session,cgroup):
    require_profile(PAYLOAD,BASE)
    if (uid<1000 or not re.fullmatch(r"[A-Za-z0-9]{1,64}",session) or
            cgroup!=f"/user.slice/user-{uid}.slice/session-{session}.scope"):
        raise ValueError("invalid root-pinned terminal Greetd scope")
    bound=BASE/"native-observed"
    if not root_regular(bound,mode=0o444) or bound.read_bytes()!=f"{session}\n".encode():
        raise ValueError("missing root-established terminal session")
    sys.dont_write_bytecode=True
    helper=existing_module(PAYLOAD/"login-terminal-root-witness.py","terminal_root_witness")
    admission=existing_module(PAYLOAD/"login-admission.py","terminal_greetd_admission")
    cutoff=time.monotonic()+120
    pid=None
    while time.monotonic()<cutoff:
        pid=read_nomination(BASE/"user/terminal-ready",uid,helper)
        if pid is not None:
            break
        time.sleep(.05)
    if pid is None:
        raise ValueError("no bounded terminal process nomination")
    pidfd=os.pidfd_open(pid)
    try:
        watcher=select.poll()
        watcher.register(pidfd,select.POLLIN)
        alive=lambda:not watcher.poll(0)
        if not alive():
            raise ValueError("terminal nominee already retired")
        read=helper.BoundedInspectionReads()
        # The old known root/Greetd process shares this dedicated guest
        # namespace; a terminal process in another namespace fails closed.
        namespace=read.link("/proc/self/ns/net")
        pin=helper.VerifiedDisposablePin(pid,uid,session,namespace,CARD)
        deadline=min(cutoff,time.monotonic()+12)
        def verify_session(p,u,s):
            return admission.verify_authoritative_session(lambda argv:admission.command(deadline,argv),p,u,s)
        def confirm_root():
            if not alive() or time.monotonic()>=deadline or not root_regular(bound,mode=0o444):
                return None
            if bound.read_bytes()!=f"{session}\n".encode():
                return None
            return pin
        # Initial existing system bus check precedes any target /proc member
        # (other than pidfd pin). The helper repeats its normal admission
        # proof independently around each rendered-namespace sample.
        verify_session(pid,uid,session)
        def nominate_stop(s,p):
            print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STARTUP_NO_LISTENER={s} pid={p}",flush=True)
            publish_stop(BASE,s,p)
            print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED={s} pid={p}",flush=True)
        verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
            alive=alive,now=time.monotonic,deadline=deadline,verify_session=verify_session,publish=nominate_stop)
        remain=cutoff-time.monotonic()
        if remain<=0 or not any(event & select.POLLIN for _,event in watcher.poll(int(remain*1000))):
            raise ValueError("terminal process did not exit within original deadline")
        proc=Path("/proc")/str(pid)
        while proc.exists() and time.monotonic()<cutoff:
            time.sleep(.05)
        audit_reaped_no_native_paths(helper=helper,pin=pin,read=read,process_exists=proc.exists)
        # No matching process means its held DRM descriptors gone; no claim
        # about console, session/scope retirement or fresh Labwc here.
        print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_PROCESS_REAPED={session} pid={pid}",flush=True)
    finally:
        os.close(pidfd)


if __name__=="__main__":
    try:
        uid,session,cgroup=sys.argv[1:]
        if not re.fullmatch(r"[1-9][0-9]{3,9}",uid):
            raise ValueError("invalid terminal UID")
        run_observer(int(uid),session,cgroup)
    except (OSError,ValueError) as error:
        # Keep terminal observations secret-free; do not dump child data.
        print(f"QEMU terminal root observer: {error}",file=sys.stderr)
        raise SystemExit(1)
