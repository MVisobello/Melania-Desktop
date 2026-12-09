#!/usr/bin/env python3
"""Read-only admission witness for a future disposable #662 Greetd profile.

Not a launcher, grant, lock verifier or fallback gate. User nominate only;
root pins the genuine installed presenter in the already authenticated scope.
"""
import os
from pathlib import Path
import re
import stat
import subprocess as sp
import time

BASE = Path("/run/melania-native-login")
PAYLOAD = Path("/mnt/melania-native-package")
PROFILE = PAYLOAD / "login-admission-profile"
WORKLOAD = PAYLOAD / "login-workload"
ID = re.compile(r"[A-Za-z0-9]{1,64}")
OBJECT = re.compile(r'o "(/org/freedesktop/login1/(?:session|seat)/[A-Za-z0-9_]+)"')
ACTIVE = re.compile(r'\(so\) "([A-Za-z0-9]{1,64})" "(/org/freedesktop/login1/session/[A-Za-z0-9_]+)"')
SERVICE = "org.freedesktop.login1"
MANAGER = SERVICE + ".Manager"
MANAGER_PATH = "/org/freedesktop/login1"
MARKER = "MELANIA_QEMU_DM_ADMISSION_ONLY_LOCK_NOT_STARTED=true"


def command(deadline, argv):
    left = min(3.0, deadline - time.monotonic())
    if left <= 0:
        raise TimeoutError("authenticated admission evidence expired")
    raw = sp.check_output(argv, timeout=left, stderr=sp.DEVNULL,
                          env={"PATH":"/usr/bin:/bin", "LC_ALL":"C", "SYSTEMD_COLORS":"0"})
    if len(raw) > 4096:
        raise ValueError("unexpected oversized local logind record")
    return raw.decode("ascii").strip()


def object_path(value, kind):
    match = OBJECT.fullmatch(value)
    if not match or f"/{kind}/" not in match[1]:
        raise ValueError("unexpected logind object identity")
    return match[1]


def verify_authoritative_session(query, pid, uid, session):
    """Use the system bus, not child env or a guessed session object path."""
    if uid < 1000 or not ID.fullmatch(session) or not (1 < pid <= 2**31 - 1):
        raise ValueError("invalid guest process nomination")
    call = ("/usr/bin/busctl", "--system", "--no-pager", "call", SERVICE, MANAGER_PATH, MANAGER)
    owner = object_path(query((*call, "GetSessionByPID", "u", str(pid))), "session")
    expected = object_path(query((*call, "GetSession", "s", session)), "session")
    seat = object_path(query((*call, "GetSeat", "s", "seat0")), "seat")
    active = ACTIVE.fullmatch(query(("/usr/bin/busctl", "--system", "--no-pager",
                                     "get-property", SERVICE, seat, SERVICE+".Seat", "ActiveSession")))
    if owner != expected or not active or active.groups() != (session, expected):
        raise ValueError("installed PID is not in the exact active Greetd seat")
    values = {"Service":"greetd", "User":str(uid), "Type":"wayland", "Remote":"no",
              "Seat":"seat0", "Active":"yes", "VTNr":"1", "Scope":f"session-{session}.scope",
              "LockedHint":"no"}
    rows = query(("/usr/bin/loginctl", "--no-pager", "show-session", session,
                  *(item for key in values for item in ("-p",key)))).splitlines()
    pairs = [row.split("=", 1) for row in rows]
    if len(pairs) != len(values) or any(len(row)!=2 for row in pairs) or dict(pairs) != values:
        raise ValueError("unexpected Greetd session properties")
    return expected


def fixed_root_file(path):
    meta = path.lstat()
    return stat.S_ISREG(meta.st_mode) and meta.st_uid == 0 and not meta.st_mode & 0o022


def require_observer_profile():
    if (os.geteuid() != 0 or not fixed_root_file(BASE/"DISPOSABLE")
            or not (os.statvfs(PAYLOAD).f_flag & os.ST_RDONLY)
            or not fixed_root_file(PROFILE) or PROFILE.read_bytes() != b"greetd-admission\n"
            or not fixed_root_file(WORKLOAD) or WORKLOAD.read_bytes() != b"runtime-incomplete\n"):
        raise ValueError("admission witness is disposable-root only")
    dmi = Path("/sys/class/dmi/id")
    name = " ".join((dmi/file).read_text() for file in ("sys_vendor","product_name"))
    if not any(tag in name for tag in ("QEMU","Bochs","KVM")):
        raise ValueError("admission witness requires disposable QEMU DMI")


def require_declared_backend(pid):
    # This is corroborating config evidence, not the source of logind identity.
    # Never report environ contents; the profile must not give credentials to
    # this compositor command at all.
    proc = Path("/proc")/str(pid)
    with (proc/"environ").open("rb") as stream:
        raw = stream.read(16385)
    if len(raw)>16384 or not raw.endswith(b"\x00"):
        raise ValueError("unexpected compositor environment framing")
    fields=raw[:-1].split(b"\x00")
    choices=[value for value in fields if value.startswith(b"LIBSEAT_BACKEND=")]
    blocked=(b"MELANIA_NATIVE_LOCK_WIRE",b"MELANIA_NATIVE_TRUSTED_LOCK_PID",
             b"MELANIA_NATIVE_QEMU_ORDINARY_LOCK",b"MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL")
    if choices!=[b"LIBSEAT_BACKEND=logind"] or any(value.startswith(blocked) for value in fields):
        raise ValueError("expected logind with no lock fixture selected")


def observe_pinned(uid, session, pid, still_alive, pinned, pins_now, retirement_deadline):
    """Reuse the original #662 pidfd, nominated PID, and exact kernel pin.

    The observer neither selects a process nor delays retirement past the
    already-running host/guest deadlines.
    """
    require_observer_profile()
    deadline=min(retirement_deadline, time.monotonic()+12)
    query=lambda args: command(deadline,args)
    if not still_alive():
        raise ValueError("installed compositor died before admission witness")
    try:
        first=verify_authoritative_session(query,pid,uid,session)
        before=pins_now()
        require_declared_backend(pid)
        after=pins_now()
        second=verify_authoritative_session(query,pid,uid,session)
    except sp.SubprocessError as error:
        raise ValueError("real logind admission query failed") from error
    if (time.monotonic()>=deadline or not still_alive() or pinned!=before or pinned!=after
            or first!=second or Path("/sys/class/tty/tty0/active").read_text().strip()!="tty1"):
        raise ValueError("original compositor process/seat/DRM witness changed")
    print(f"MELANIA_QEMU_DM_ADMISSION_GET_SESSION_BY_PID=uid:{uid} id:{session} seat0 vt1 backend_config:logind",flush=True)
    print(MARKER,flush=True)
