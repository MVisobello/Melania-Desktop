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
import secrets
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


def require_profile(payload,base,*,parked=False):
    side="login-terminal-parked-profile" if parked else SIDE
    text=b"greetd-terminal-parked-readonly-v1\n" if parked else TEXT
    other=SIDE if parked else "login-terminal-parked-profile"
    if (os.geteuid()!=0 or not (os.statvfs(payload).f_flag & os.ST_RDONLY) or
            not root_regular(base/"DISPOSABLE") or
            os.path.lexists(payload/other) or not root_regular(payload/side,mode=0o444) or
            (payload/side).stat().st_size!=len(text) or (payload/side).read_bytes()!=text or
            (parked and not root_regular(payload/"login-terminal-parked-plan.py",mode=0o444)) or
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


def publish_parked_phase(base,name,data):
    if name not in {"greetd-terminal-parked-start","greetd-terminal-parked-stop"}:
        raise ValueError("parked recipe cannot publish a return operation")
    if os.path.lexists(base/"greetd-terminal-parked-return") or os.path.lexists(base/"greetd-terminal-stop"):
        raise ValueError("operative return or old stop present in parked recipe")
    temp=base/(name+".pending")
    fd=os.open(temp,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444)
    try:
        with os.fdopen(fd,"wb") as stream:
            os.fchmod(stream.fileno(),0o444)
            stream.write(data)
        os.link(temp,base/name,follow_symlinks=False)
    finally:
        temp.unlink()


def read_parked_marker(path,uid,start):
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        st=os.fstat(stream.fileno())
        if not stat.S_ISREG(st.st_mode) or st.st_uid!=uid or st.st_mode&0o022:
            raise ValueError("invalid parked marker source")
        data=stream.read(65537)
    if len(data)>65536:
        raise ValueError("parked marker source exceeded bound")
    prefix=b"MELANIA_NATIVE_QEMU_GREETD_PARKED_READBACK_AND_RETURN_DENIED="
    expected=prefix+f"{start.session} pid={start.pid} start={start.challenge:016x}\n".encode("ascii")
    rows=[line for line in data.splitlines(keepends=True) if line.startswith(prefix) and line.endswith(b"\n")]
    if rows and rows!=[expected]:
        raise ValueError("parked phase marker was repeated, stale, or mismatched")
    return rows==[expected]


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


def run_observer(uid,session,cgroup,*,parked=False):
    require_profile(PAYLOAD,BASE,parked=parked)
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
            if parked:
                plan=existing_module(PAYLOAD/"login-terminal-parked-plan.py","terminal_parked_readonly_plan")
                start=plan.preflight(profile=plan.PROFILE_BYTES,root_readonly=True,
                    confirmed_pin=pin,current_pin=confirm_root,
                    challenge=secrets.randbits(64) or 1,now=time.monotonic,deadline=deadline,
                    start_exists=lambda:os.path.lexists(BASE/plan.START_FILE),
                    return_exists=lambda:os.path.lexists(BASE/plan.RETURN_FILE))
                print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STARTUP_NO_LISTENER={s} pid={p}",flush=True)
                publish_parked_phase(BASE,plan.START_FILE,start.encode())
                print(f"MELANIA_QEMU_DM_TERMINAL_PARKED_START_ISSUED={s} pid={p} start={start.challenge:016x}",flush=True)
                while confirm_root()==pin:
                    if os.path.lexists(BASE/plan.RETURN_FILE):
                        raise ValueError("read-only recipe refuses any operative return")
                    if read_parked_marker(BASE/"user/render.log",uid,start):
                        break
                    time.sleep(.025)
                else:
                    raise ValueError("parked read-only marker timed out or scope revoked")
                # Child marker is not root, kernel, or tagging authority.
                # Repeat the independent no-listener + PID + DRM audit before
                # permitting only existing exact boot-console cleanup.
                def verified_cleanup(session_now,pid_now):
                    if (session_now,pid_now)!=(start.session,start.pid) or not read_parked_marker(
                            BASE/"user/render.log",uid,start):
                        raise ValueError("parked marker changed before independent cleanup")
                    decision=plan.reject_return(alternate_kernel_proof=None)
                    print(f"MELANIA_QEMU_DM_TERMINAL_PARKED_RETURN={decision} {s} pid={p} start={start.challenge:016x}",flush=True)
                    publish_parked_phase(BASE,"greetd-terminal-parked-stop",
                        f"cleanup-v1 {s} {p} {start.challenge:016x}\n".encode("ascii"))
                    print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED={s} pid={p}",flush=True)
                verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                    alive=alive,now=time.monotonic,deadline=deadline,verify_session=verify_session,publish=verified_cleanup)
                return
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
        args=sys.argv[1:]
        parked=args[:1]==["--parked-readonly"]
        uid,session,cgroup=args[1:] if parked else args
        if not re.fullmatch(r"[1-9][0-9]{3,9}",uid):
            raise ValueError("invalid terminal UID")
        run_observer(int(uid),session,cgroup,parked=parked)
    except (OSError,ValueError) as error:
        # Keep terminal observations secret-free; do not dump child data.
        print(f"QEMU terminal root observer: {error}",file=sys.stderr)
        raise SystemExit(1)
