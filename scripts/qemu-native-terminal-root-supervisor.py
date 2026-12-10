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


TAGGED_PROFILE="login-terminal-tagged-operation-profile"
TAGGED_TEXT=b"greetd-terminal-tagged-operation-v1\n"
PARKED_PROFILE="login-terminal-parked-profile"
TAGGED_START="greetd-terminal-tagged-start"
TAGGED_RETURN="greetd-terminal-tagged-return"
TAGGED_RETIRE="greetd-terminal-tagged-retire"
PRIVATE_WIRE_PROFILE="login-terminal-private-lock-wire-profile"
PRIVATE_WIRE_TEXT=b"greetd-terminal-private-lock-wire-v1\n"
OPTICAL_ECHO_PROFILE="login-private-wire-optical-echo-profile"
OPTICAL_ECHO_TEXT=b"greetd-private-wire-optical-echo-v1\n"


def require_profile(payload,base,*,parked=False,tagged=False,wire=False,optical_echo=False,protected_denial=False):
    if parked and tagged:
        raise ValueError("terminal supervisor refuses mixed profiles")
    side=TAGGED_PROFILE if tagged else PARKED_PROFILE if parked else SIDE
    text=TAGGED_TEXT if tagged else b"greetd-terminal-parked-readonly-v1\n" if parked else TEXT
    others={SIDE,PARKED_PROFILE,TAGGED_PROFILE,"login-dual-prepare-profile"}-{side}
    if (os.geteuid()!=0 or not (os.statvfs(payload).f_flag & os.ST_RDONLY) or
            not root_regular(base/"DISPOSABLE") or
            any(os.path.lexists(payload/other) for other in others) or not root_regular(payload/side,mode=0o444) or
            (payload/side).stat().st_size!=len(text) or (payload/side).read_bytes()!=text or
            (parked and not root_regular(payload/"login-terminal-parked-plan.py",mode=0o444)) or
            not root_regular(payload/"login-terminal-root-witness.py",mode=0o444) or
            not root_regular(payload/"login-admission.py",mode=0o444)):
        raise ValueError("terminal observer requires exact root-owned disposable read-only package profile")
    wire_side=payload/PRIVATE_WIRE_PROFILE
    if wire:
        if (not tagged or not root_regular(wire_side,mode=0o444) or
                wire_side.stat().st_size!=len(PRIVATE_WIRE_TEXT) or wire_side.read_bytes()!=PRIVATE_WIRE_TEXT):
            raise ValueError("private wire immutable root profile missing")
    elif os.path.lexists(wire_side):
        raise ValueError("stock terminal observer rejects private lock wire profile")
    echo=payload/OPTICAL_ECHO_PROFILE
    transport=payload/"melania_private_wire_echo.py"
    if optical_echo:
        if (not wire or not root_regular(echo,mode=0o444) or
                echo.stat().st_size!=len(OPTICAL_ECHO_TEXT) or echo.read_bytes()!=OPTICAL_ECHO_TEXT or
                not root_regular(transport,mode=0o444)):
            raise ValueError("private optical echo immutable root profile missing")
    elif os.path.lexists(echo) or os.path.lexists(transport):
        raise ValueError("existing profile rejects private optical echo transport")
    denial=payload/"login-terminal-protected-pam-denial-profile"
    if protected_denial:
        expected=b"greetd-terminal-protected-pam-denial-v1\n"
        if (not optical_echo or not root_regular(denial,mode=0o444) or denial.stat().st_size!=len(expected) or
                denial.read_bytes()!=expected):
            raise ValueError("protected denial requires exact immutable profile")
    elif os.path.lexists(denial):
        raise ValueError("existing profile rejects protected PAM denial")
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


def tagged_payload(pin,reader,forward,returning=None,*,retirement=False):
    if (not re.fullmatch(r"[A-Za-z0-9]{1,64}",pin.session) or not 1<pin.pid<2**31 or
            not 1000<=pin.uid<2**32 or pin.primary_node!=CARD):
        raise ValueError("tagged token lacks exact root pin and primary device")
    words=[reader,forward] if returning is None else [reader,forward,returning]
    if len(set(words))!=len(words) or any(type(word) is not int or not 0<word<2**64 for word in words):
        raise ValueError("tagged phase ids must be fresh, nonzero and distinct")
    if retirement and returning is None:
        raise ValueError("tagged retirement requires both paired kernel cookies")
    phase="tagged-start-v1" if returning is None else "tagged-retire-v1" if retirement else "tagged-return-v1"
    return (f"{phase} {pin.session} {pin.pid} {pin.uid} card0 "+" ".join(f"{word:016x}" for word in words)+"\n").encode("ascii")


def publish_tagged_phase(base,phase,pin,reader,forward,returning=None,*,current_pin):
    if current_pin()!=pin or any(os.path.lexists(base/name) for name in (
            "greetd-terminal-stop","greetd-terminal-parked-start","greetd-terminal-parked-return","greetd-terminal-parked-stop")):
        raise ValueError("tagged token no longer has the independent exact root scope")
    if phase in {TAGGED_RETURN,TAGGED_RETIRE} and returning is not None:
        previous=base/TAGGED_START
        if not root_regular(previous,mode=0o444) or previous.stat().st_size>192 or previous.read_bytes()!=tagged_payload(pin,reader,forward):
            raise ValueError("return or retirement does not match exclusive previous root phase")
        if phase==TAGGED_RETIRE:
            turn=base/TAGGED_RETURN
            if (not root_regular(turn,mode=0o444) or turn.stat().st_size>192 or
                    turn.read_bytes()!=tagged_payload(pin,reader,forward,returning)):
                raise ValueError("retirement does not match the earlier authorized return")
        elif os.path.lexists(base/TAGGED_RETIRE):
            raise ValueError("retirement occurred before root return")
    elif phase!=TAGGED_START or returning is not None or any(
            os.path.lexists(base/name) for name in (TAGGED_RETURN,TAGGED_RETIRE)):
        raise ValueError("unknown or unordered tagged root phase")
    temp=base/(phase+".pending")
    fd=os.open(temp,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444)
    try:
        with os.fdopen(fd,"wb") as stream:
            os.fchmod(stream.fileno(),0o444)
            stream.write(tagged_payload(pin,reader,forward,returning,retirement=phase==TAGGED_RETIRE))
        if current_pin()!=pin:
            raise ValueError("tagged pin changed at publication boundary")
        os.link(temp,base/phase,follow_symlinks=False)
    finally:
        temp.unlink()


OPTICAL_WITNESS="greetd-terminal-wire-optics-consumed-witness"

def publish_optical_witness(base,pin,reader,cookie,nonce,*,current_pin):
    if (re.fullmatch(r"[a-f0-9]{64}",nonce) is None or nonce=="0"*64 or current_pin()!=pin or
            any(os.path.lexists(base/name) for name in (TAGGED_RETURN,TAGGED_RETIRE,
                "greetd-terminal-stop","greetd-terminal-parked-stop"))):
        raise ValueError("private optical witness no longer has current root scope")
    start=base/TAGGED_START
    earlier=tagged_payload(pin,reader,cookie)
    if not root_regular(start,mode=0o444) or start.stat().st_size!=len(earlier) or start.read_bytes()!=earlier:
        raise ValueError("optical witness does not match exclusive current root start")
    exact=earlier.removesuffix(b"\n").replace(b"tagged-start-v1 ",b"wire-optical-witness-v1 ",1)+b" "+nonce.encode()+b"\n"
    pending=base/(OPTICAL_WITNESS+".pending")
    fd=os.open(pending,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW|os.O_CLOEXEC,0o444)
    try:
        with os.fdopen(fd,"wb") as stream:
            os.fchmod(stream.fileno(),0o444)
            stream.write(exact)
        if current_pin()!=pin: raise ValueError("private optics pin changed before publication")
        os.link(pending,base/OPTICAL_WITNESS,follow_symlinks=False)
    finally:
        pending.unlink()


def optical_worker_consumed(path,uid,conf):
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        m=os.fstat(stream.fileno())
        if not stat.S_ISREG(m.st_mode) or m.st_uid!=uid or m.st_mode&0o022:
            raise ValueError("unexpected optical worker witness source")
        data=stream.read(65537)
    if len(data)>65536: raise ValueError("oversized optical worker witness")
    prefix=b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_OPTICAL_WITNESS_CONSUMED="
    lines=data.split(b"\n")[:-1]
    matches=[line for line in lines if line.startswith(prefix)]
    if not matches: return False
    if matches!=[prefix+conf.encode("ascii")]:
        raise ValueError("foreign or duplicate optical worker witness")
    return True


def protected_pam_phases(path,uid,conf):
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        m=os.fstat(stream.fileno())
        if not stat.S_ISREG(m.st_mode) or m.st_uid!=uid or m.st_mode&0o022:
            raise ValueError("unexpected protected PAM witness source")
        data=stream.read(65537)
    if len(data)>65536: raise ValueError("oversized protected PAM witness")
    lines=data.split(b"\n")[:-1]
    ids=conf.encode("ascii").split(b" ")
    armed=b"MELANIA_NATIVE_QEMU_GREETD_PROTECTED_KEYBOARD_ARMED="+b" ".join(ids[2:4])
    denied=b"MELANIA_NATIVE_QEMU_GREETD_PROTECTED_PAM_WRONG_PASSWORD_HELD="+b" ".join(ids[:4])
    result=[line for line in lines if line.startswith((b"MELANIA_NATIVE_QEMU_GREETD_PROTECTED_KEYBOARD_",
        b"MELANIA_NATIVE_QEMU_GREETD_PROTECTED_PAM_"))]
    if result not in ([],[armed],[armed,denied]):
        raise ValueError("foreign, duplicate or unsequenced protected PAM observation")
    return len(result)


def tagged_forward_nomination(path,uid,pin,reader,forward,returned=None):
    # Marker is *only* a notification to begin a second independent root
    # audit. It never proves a real kernel event or allows fallback/cleanup.
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        m=os.fstat(stream.fileno())
        if not stat.S_ISREG(m.st_mode) or m.st_uid!=uid or m.st_mode&0o022:
            raise ValueError("unexpected tagged nomination source")
        data=stream.read(65537)
    if len(data)>65536: raise ValueError("oversized tagged nomination")
    if returned is None:
        prefix=b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_FORWARD_HELD="
        expected=prefix+f"{pin.session} pid={pin.pid} reader={reader:016x} cookie={forward:016x}\n".encode("ascii")
    else:
        prefix=b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURNED_BOOT="
        expected=prefix+f"{pin.session} pid={pin.pid} reader={reader:016x} forward={forward:016x} returned={returned:016x}\n".encode("ascii")
    rows=[line for line in data.splitlines(keepends=True) if line.startswith(prefix) and line.endswith(b"\n")]
    if rows and rows!=[expected]: raise ValueError("tagged forward nomination repeated or belongs to foreign scope")
    return rows==[expected]


def private_wire_held(data,pin,reader,cookie):
    prefix=b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LOCKED="
    expected=prefix+f"{pin.session} pid={pin.pid} reader={reader:016x} cookie={cookie:016x}".encode()
    held=b"MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LIVE_BLACK_HELD=true"
    lines=data.splitlines()
    if any(line.startswith((b"MELANIA_NATIVE_WAYLAND_SOCKET_READY=",
            b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_QUARANTINED=",
            b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURNED_BOOT=")) for line in lines):
        raise ValueError("unexpected ordinary publication, quarantine or release in wire probe")
    observed=[line for line in lines if line.startswith(prefix)]
    if (observed and observed!=[expected]) or lines.count(held)>1:
        raise ValueError("foreign or duplicate private wire callback")
    if held in lines and (not observed or lines.index(held)<=lines.index(expected)):
        raise ValueError("private black-hold confirmation precedes actual LOCKED")
    return observed==[expected] and held in lines


def read_private_wire_held(path,uid,pin,reader,cookie):
    fd=os.open(path,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
    with os.fdopen(fd,"rb") as stream:
        m=os.fstat(stream.fileno())
        if not stat.S_ISREG(m.st_mode) or m.st_uid!=uid or m.st_mode&0o022:
            raise ValueError("unexpected private wire nomination source")
        data=stream.read(65537)
    if len(data)>65536: raise ValueError("oversized private wire nomination")
    return private_wire_held(data,pin,reader,cookie)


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


def run_observer(uid,session,cgroup,*,parked=False,tagged=False,wire=False,optical_echo=False,protected_denial=False):
    require_profile(PAYLOAD,BASE,parked=parked,tagged=tagged,wire=wire,optical_echo=optical_echo,protected_denial=protected_denial)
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
            if tagged:
                ids=set()
                while len(ids)<3:
                    value=secrets.randbits(64)
                    if value: ids.add(value)
                reader,forward,returning=ids
                print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STARTUP_NO_LISTENER={s} pid={p}",flush=True)
                publish_tagged_phase(BASE,TAGGED_START,pin,reader,forward,current_pin=confirm_root)
                print(f"MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_START={s} pid={p} reader={reader:016x} cookie={forward:016x}",flush=True)
                if wire:
                    def still_held():
                        if (os.path.lexists(BASE/TAGGED_RETURN) or os.path.lexists(BASE/TAGGED_RETIRE)):
                            raise ValueError("private lock wire has no return or retirement authority")
                        return read_private_wire_held(BASE/"user/render.log",uid,pin,reader,forward)
                    while confirm_root()==pin:
                        if still_held(): break
                        time.sleep(.025)
                    else:
                        raise ValueError("private wire lock hold was not observed live")
                    def emit_capture(s2,p2):
                        if (s2,p2)!=(s,p) or not still_held():
                            raise ValueError("exact private locked marker no longer matches root audit")
                        print(f"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_BLACK_CAPTURE_READY={s} pid={p} reader={reader:016x} cookie={forward:016x}",flush=True)
                    verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                        alive=alive,now=time.monotonic,deadline=deadline,verify_session=verify_session,publish=emit_capture)
                    # Host independently checks both optical routes and
                    # terminates this whole disposable VM before deadline.
                    # Never create a guest return command or authorize fallback.
                    wait=time.monotonic()+8
                    if optical_echo:
                        echo=existing_module(PAYLOAD/"melania_private_wire_echo.py","terminal_wire_echo")
                        challenge=secrets.token_hex(32).encode("ascii")
                        conf=f"{s} pid={p} reader={reader:016x} cookie={forward:016x} nonce={challenge.decode('ascii')}"
                        # Only root opens the exact named disposable character
                        # port. Continued guest authorization is not issued.
                        fd=os.open(echo.PORT,os.O_RDONLY|os.O_NONBLOCK|os.O_CLOEXEC)
                        try:
                            node=os.fstat(fd)
                            sysname=Path(f"/sys/dev/char/{os.major(node.st_rdev)}:{os.minor(node.st_rdev)}/name")
                            if (not stat.S_ISCHR(node.st_mode) or node.st_uid!=0 or node.st_gid!=0 or
                                    node.st_mode&0o007 or sysname.read_text().strip()!="org.melania.private-wire-optics" or
                                    confirm_root()!=pin or not still_held()):
                                raise ValueError("private optical echo lacks exact live root scope")
                            print(f"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_CHALLENGE={conf}",flush=True)
                            echo.receive_once(fd,challenge,min(deadline,wait),lambda: alive() and still_held())
                            def emit_accepted(s2,p2):
                                if (s2,p2)!=(s,p) or confirm_root()!=pin or not still_held() or time.monotonic()>=min(deadline,wait):
                                    raise ValueError("private optical echo outlived root scope")
                                publish_optical_witness(BASE,pin,reader,forward,challenge.decode("ascii"),
                                    current_pin=confirm_root)
                                print(f"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_ECHO_ACCEPTED={conf}",flush=True)
                            # Recheck real logind identity and proc/card/no-listener
                            # on the same live pidfd; the old child line alone is
                            # not a current authorization witness.
                            verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                                alive=alive,now=time.monotonic,deadline=min(deadline,wait),
                                verify_session=verify_session,publish=emit_accepted)
                        finally:
                            os.close(fd)
                        while time.monotonic()<min(wait,deadline) and confirm_root()==pin and still_held():
                            if optical_worker_consumed(BASE/"user/render.log",uid,conf):
                                print(f"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_WORKER_CONSUMED={conf}",flush=True)
                                break
                            time.sleep(.025)
                        else:
                            raise ValueError("live worker did not consume current private optical witness")
                        if protected_denial:
                            progress=0
                            render=BASE/"user/render.log"
                            while time.monotonic()<min(wait,deadline) and confirm_root()==pin and still_held():
                                phase=protected_pam_phases(render,uid,conf)
                                if phase<progress or phase>progress+1:
                                    raise ValueError("protected keyboard phase did not remain current")
                                if phase>progress:
                                    mark=("PROTECTED_KEYBOARD_ARMED","PROTECTED_PAM_WRONG_PASSWORD_HELD")[progress]
                                    def emit_denial(s2,p2):
                                        if (s2,p2)!=(s,p) or not still_held() or protected_pam_phases(render,uid,conf)!=phase:
                                            raise ValueError("protected denial lost audited scope")
                                        print(f"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_{mark}={conf}",flush=True)
                                    verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                                        alive=alive,now=time.monotonic,deadline=min(deadline,wait),
                                        verify_session=verify_session,publish=emit_denial)
                                    progress=phase
                                    if progress==2: break
                                time.sleep(.025)
                            else:
                                raise ValueError("no live exact protected keyboard PAM denial")

                    while alive() and time.monotonic()<wait:
                        if not still_held(): raise ValueError("private wire hold missing during optical verification")
                        time.sleep(.025)
                    raise ValueError("private wire must terminate by isolated host QMP quit")

                while confirm_root()==pin:
                    if tagged_forward_nomination(BASE/"user/render.log",uid,pin,reader,forward):
                        break
                    time.sleep(.025)
                else:
                    raise ValueError("tagged forward nomination lost root scope")
                def separately_verify_return(s2,p2):
                    if (s2,p2)!=(s,p) or not tagged_forward_nomination(BASE/"user/render.log",uid,pin,reader,forward):
                        raise ValueError("root re-audit no longer agrees with tagged forward nomination")
                    publish_tagged_phase(BASE,TAGGED_RETURN,pin,reader,forward,returning,current_pin=confirm_root)
                    print(f"MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_RETURN={s} pid={p} reader={reader:016x} forward={forward:016x} returned={returning:016x}",flush=True)
                verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                    alive=alive,now=time.monotonic,deadline=deadline,verify_session=verify_session,publish=separately_verify_return)
                while confirm_root()==pin:
                    if tagged_forward_nomination(BASE/"user/render.log",uid,pin,reader,forward,returning):
                        break
                    time.sleep(.025)
                else:
                    raise ValueError("tagged exact boot return nomination lost root scope")
                def separately_verify_retire(s3,p3):
                    if (s3,p3)!=(s,p) or not tagged_forward_nomination(BASE/"user/render.log",
                            uid,pin,reader,forward,returning):
                        raise ValueError("third root re-audit no longer agrees with tagged return nomination")
                    publish_tagged_phase(BASE,TAGGED_RETIRE,pin,reader,forward,returning,current_pin=confirm_root)
                    print(f"MELANIA_QEMU_DM_TERMINAL_TAGGED_ROOT_RETIRE={s} pid={p} reader={reader:016x} forward={forward:016x} returned={returning:016x}",flush=True)
                    print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_STOP_ISSUED={s} pid={p}",flush=True)
                verify_then_request_stop(helper=helper,pin=pin,read=read,confirm_root=confirm_root,
                    alive=alive,now=time.monotonic,deadline=deadline,verify_session=verify_session,publish=separately_verify_retire)
                # No release grant: wait for actual worker exit; the
                # explicit historical close marker is additional evidence,
                # not a substitute for reaping and root console checks.
                return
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
        if tagged:
            render=BASE/"user/render.log"
            fd=os.open(render,os.O_RDONLY|os.O_NOFOLLOW|os.O_NONBLOCK|os.O_CLOEXEC)
            with os.fdopen(fd,"rb") as stream:
                stat_result=os.fstat(stream.fileno())
                if not stat.S_ISREG(stat_result.st_mode) or stat_result.st_uid!=uid or stat_result.st_mode&0o022:
                    raise ValueError("untrusted tagged close marker source")
                data=stream.read(65537)
            lines=data.splitlines()
            if (len(data)>65536 or lines.count(b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_ORIGINAL_CONSOLE_RELEASED=true")!=1 or
                b"MELANIA_NATIVE_QEMU_GREETD_TAGGED_QUARANTINED=true" in lines):
                raise ValueError("absent or quarantined exact tagged process-level console close")
        # No matching process means its held DRM descriptors gone; no claim
        # about console, session/scope retirement or fresh Labwc here.
        print(f"MELANIA_QEMU_DM_TERMINAL_ROOT_PROCESS_REAPED={session} pid={pid}",flush=True)
    finally:
        os.close(pidfd)


if __name__=="__main__":
    try:
        args=sys.argv[1:]
        parked=args[:1]==["--parked-readonly"]
        protected_denial=args[:1]==["--private-lock-wire-protected-pam-denial"]
        optical_echo=protected_denial or args[:1]==["--private-lock-wire-optical-echo"]
        wire=optical_echo or args[:1]==["--private-lock-wire"]
        tagged=wire or args[:1]==["--tagged-operation"]
        uid,session,cgroup=args[1:] if parked or tagged else args
        if not re.fullmatch(r"[1-9][0-9]{3,9}",uid):
            raise ValueError("invalid terminal UID")
        run_observer(int(uid),session,cgroup,parked=parked,tagged=tagged,wire=wire,optical_echo=optical_echo,protected_denial=protected_denial)
    except (OSError,ValueError) as error:
        # Keep terminal observations secret-free; do not dump child data.
        print(f"QEMU terminal root observer: {error}",file=sys.stderr)
        raise SystemExit(1)
