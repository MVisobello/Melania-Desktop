#!/usr/bin/env python3
"""A fixed, authenticated greetd client for one disposable Melania guest."""
from __future__ import annotations

import json
import os
from pathlib import Path
import re
import socket
import stat
import struct
import sys
import time

BASE = Path("/run/melania-native-login")
PAYLOAD = "/mnt/melania-native-package"
USERNAME = "melania-vm-user"
MAX_MESSAGE = 16_384


def read_exact(connection: socket.socket, length: int) -> bytes:
    data = bytearray()
    while len(data) < length:
        chunk = connection.recv(length - len(data))
        if not chunk:
            raise RuntimeError("greetd closed an incomplete reply")
        data.extend(chunk)
    return bytes(data)


def roundtrip(connection: socket.socket, request: dict) -> dict:
    wire = json.dumps(request, ensure_ascii=True, separators=(",", ":")).encode("ascii")
    if len(wire) > MAX_MESSAGE:
        raise RuntimeError("oversized greetd request")
    connection.sendall(struct.pack("=I", len(wire)) + wire)
    (size,) = struct.unpack("=I", read_exact(connection, 4))
    if not 0 < size <= MAX_MESSAGE:
        raise RuntimeError("invalid greetd response size")
    result = json.loads(read_exact(connection, size))
    if not isinstance(result, dict) or result.get("type") not in {"success", "error", "auth_message"}:
        raise RuntimeError("unexpected greetd response")
    return result


def authenticate(connection: socket.socket, credential: str, should_pass: bool) -> None:
    result = roundtrip(connection, {"type": "create_session", "username": USERNAME})
    challenges = 0
    for _ in range(8):
        if result["type"] == "error":
            if not should_pass and challenges == 1 and result.get("error_type") == "auth_error":
                return
            raise RuntimeError("unexpected PAM denial")
        if result["type"] == "success":
            if should_pass and challenges == 1:
                return
            raise RuntimeError("unexpected PAM success or no password prompt")
        form = result.get("auth_message_type")
        if form == "secret" and challenges == 0:
            challenges += 1
            reply = {"type": "post_auth_message_response", "response": credential}
        elif form in {"info", "error"}:
            reply = {"type": "post_auth_message_response"}
        else:
            raise RuntimeError("unexpected PAM challenge")
        result = roundtrip(connection, reply)
    raise RuntimeError("PAM message budget exceeded")


def private_fixture_file(path: Path) -> str:
    fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW)
    with os.fdopen(fd, "r", encoding="ascii") as resource:
        info = os.fstat(resource.fileno())
        if not stat.S_ISREG(info.st_mode) or info.st_uid != os.getuid() or info.st_mode & 0o077:
            raise RuntimeError("unsafe test greeter state")
        data = resource.read(129)
    if len(data) > 128:
        raise RuntimeError("test greeter state too large")
    return data.strip()


def connect_greetd() -> socket.socket:
    name = os.environ.get("GREETD_SOCK", "")
    if not name.startswith("/run/") or not stat.S_ISSOCK(Path(name).lstat().st_mode):
        raise RuntimeError("greetd socket missing")
    connection = socket.socket(socket.AF_UNIX)
    connection.settimeout(12)
    try:
        connection.connect(name)
        _, uid, _ = struct.unpack("=iII", connection.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))
        if uid != 0:
            raise RuntimeError("greetd peer must be the authenticated login daemon")
        return connection
    except Exception:
        connection.close()
        raise


def guest_scope() -> bool:
    if os.getuid() == 0 or not (BASE / "DISPOSABLE").is_file() or not (BASE / "DISPOSABLE").stat().st_uid == 0:
        return False
    dmi = Path("/sys/class/dmi/id")
    system = " ".join((dmi / name).read_text().strip() for name in ("sys_vendor", "product_name"))
    return any(vm in system for vm in ("QEMU", "Bochs", "KVM"))


def advance(stage_file: Path, stage: str) -> None:
    if stage not in {"native", "labwc"} or private_fixture_file(stage_file)!=stage:
        raise RuntimeError("greeter selection did not match the previous stage")
    temp = stage_file.with_name("next")
    fd = os.open(temp, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
    try:
        with os.fdopen(fd, "w", encoding="ascii") as stream:
            print({"native": "labwc", "labwc": "done"}[stage], file=stream)
            stream.flush()
            os.fsync(stream.fileno())
        os.replace(temp, stage_file)
    finally:
        temp.unlink(missing_ok=True)


def require_retired_native(path: Path, timeout: float = 35) -> str:
    """Wait for the root supervisor's logind observation, never a client log."""
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        try:
            fd = os.open(path, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
        except FileNotFoundError:
            time.sleep(0.1)
            continue
        with os.fdopen(fd, "r", encoding="ascii") as permit:
            info = os.fstat(permit.fileno())
            if not stat.S_ISREG(info.st_mode) or info.st_uid != 0 or info.st_mode & 0o022:
                raise RuntimeError("untrusted root teardown receipt")
            session_id = permit.read(129).strip()
        if re.fullmatch(r"[A-Za-z0-9]{1,64}", session_id):
            return session_id
        raise RuntimeError("invalid retired logind session")
    raise RuntimeError("previous logind teardown not witnessed")


def run() -> None:
    if not guest_scope():
        raise RuntimeError("greetd automation is available only in the isolated QEMU fixture")
    state = BASE / "greeter"
    stage = private_fixture_file(state / "stage")
    if stage not in {"native", "labwc", "done"}:
        raise RuntimeError("invalid fixture stage")
    with (state / "trace").open("a", encoding="ascii") as trace:
        def mark(label: str) -> None:
            print(label, file=trace, flush=True)

        mark(f"GREETER_ACTIVE stage={stage} pid={os.getpid()}")
        if stage == "done":
            time.sleep(120)
            return
        secret = private_fixture_file(state / "secret")
        workload = Path(PAYLOAD) / "login-workload"
        selected = workload.read_text().strip() if workload.is_file() else ""
        ordinary_marker = Path(PAYLOAD) / "packaged-preview-lock"
        ordinary_lock = False
        if ordinary_marker.exists() or ordinary_marker.is_symlink():
            with os.fdopen(os.open(ordinary_marker, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK),
                           "r", encoding="ascii") as marker:
                info = os.fstat(marker.fileno())
                if (selected != "packaged-preview" or not stat.S_ISREG(info.st_mode)
                        or info.st_uid != 0 or stat.S_IMODE(info.st_mode) != 0o444
                        or marker.read(15) != "ordinary-lock\n"):
                    raise RuntimeError("invalid disposable lock fixture marker")
            ordinary_lock = True
        pattern = r"[a-f0-9]{24}" if selected == "graphical-lock" or ordinary_lock else r"[a-f0-9]{48}"
        if not re.fullmatch(pattern, secret):
            raise RuntimeError("invalid disposable credential format")
        if stage == "native":
            with connect_greetd() as connection:
                authenticate(connection, "wrong-" + secret, should_pass=False)
                # Retire the rejected conversation before beginning another.
                # Older greetd may report an already-closed PAM worker here.
                if roundtrip(connection, {"type": "cancel_session"})["type"] not in {"success", "error"}:
                    raise RuntimeError("greetd did not retire the rejected conversation")
            mark("PAM_WRONG_PASSWORD_REJECTED=true")
        if stage == "labwc" and (ordinary_lock or selected in {
            "startup-refusal", "runtime-incomplete", "graphical-lock"
        }):
            retired = require_retired_native(BASE / "fresh-login-authorized")
            mark(f"ROOT_TEARDOWN_WITNESSED id={retired}")
        with connect_greetd() as connection:
            authenticate(connection, secret, should_pass=True)
            result = roundtrip(connection, {
                "type": "start_session",
                "cmd": ["/usr/bin/bash", f"{PAYLOAD}/login-session.sh", stage],
                "env": ["XDG_SESSION_TYPE=wayland", "XDG_CURRENT_DESKTOP=MelaniaDiagnostic"],
            })
            if result["type"] != "success":
                raise RuntimeError("display manager refused the authenticated launch")
        mark(f"PAM_CORRECT_PASSWORD_ACCEPTED stage={stage}")
        advance(state / "stage", stage)


if __name__ == "__main__":
    try:
        run()
    except Exception:
        # Never log protocol replies or the disposable credential. Only the
        # isolated parent collector may consume the explicit abort marker.
        try:
            if guest_scope():
                (BASE / "greeter" / "abort").touch(mode=0o600, exist_ok=False)
        except OSError:
            pass
        print("MELANIA_QEMU_GREETER_ABORT=true", file=sys.stderr, flush=True)
        sys.exit(1)
