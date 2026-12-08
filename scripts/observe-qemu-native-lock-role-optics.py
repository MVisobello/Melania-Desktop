#!/usr/bin/env python3
"""Independent QMP optical observer; this intentionally never proves LOCKED."""
import os
import re
import socket
import stat
import sys
import time
from pathlib import Path
import importlib.util

HERE = Path(__file__).parent
SPEC = importlib.util.spec_from_file_location("lock_qmp", HERE / "wake-qemu-native-sleep.py")
QMP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(QMP)
PREFIX = "MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_"


def read_lines(serial):
    with serial.open("rb") as stream:
        raw = stream.read(4 * 1024 * 1024 + 1)
    if len(raw) > 4 * 1024 * 1024:
        raise RuntimeError("unbounded serial")
    lines = raw[:raw.rfind(b"\n")+1].decode("ascii", "replace").splitlines()
    if any("Kernel panic" in line or line.startswith("MELANIA_LOCK_ROLE_VM_FAIL=")
           or line.startswith("MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT")
           for line in lines):
        raise RuntimeError("guest failed or granted LOCKED in refusal-only optics")
    return lines


def await_line(serial, pattern, deadline):
    while time.monotonic() < deadline:
        lines = read_lines(serial)
        matches = [m for line in lines if (m := pattern.fullmatch(line))]
        if len(matches) > 1:
            raise RuntimeError("duplicate guest proof marker")
        if matches:
            return matches[0], lines
        if "MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0" in lines:
            raise RuntimeError("guest exited before the expected evidence")
        time.sleep(0.025)
    raise RuntimeError("guest marker timeout: " + pattern.pattern)


def snap(qmp, path, black):
    # The guest is synchronously holding its verified actual KMS FB.
    if path.exists() or path.is_symlink():
        raise RuntimeError("refusing stale optical artifact")
    QMP.qmp(qmp, "screendump", {"filename": str(path), "format": "ppm",
                                "device": "lockgpu", "head": 0})
    data = path.read_bytes()
    h, pix = b"P6\n1280 800\n255\n", 1280 * 800 * 3
    if len(data) != len(h) + pix or not data.startswith(h):
        raise RuntimeError("wrong host optical capture dimensions")
    pixels = memoryview(data)[len(h):]
    if black:
        QMP.require_all_black_ppm(data, (1280,800))
    elif not all(48 <= r <= 54 and 162 <= g <= 170 and 55 <= b <= 63
                   for r,g,b in zip(pixels[::3],pixels[1::3],pixels[2::3])):
        raise RuntimeError("visible optical predecessor is not the expected solid scene")


def run(qmp, barrier, serial, report):
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        raise RuntimeError("fixture requires disposable QEMU")
    info = qmp.parent.stat()
    if qmp.parent != barrier.parent or qmp == barrier or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise RuntimeError("expected private isolated QMP and virtio channels")
    deadline = time.monotonic()+800
    role_marker = "MELANIA_NATIVE_LOCK_WIRE_CONFIGURED_BUFFER=true"
    same_peer = "MELANIA_NATIVE_LOCK_WIRE_PEER_TRUSTED=true"
    proof = []
    for phase in ("visible", "black"):
        gate = re.compile(rf"{PREFIX}AWAITING phase={phase} connector=([1-9][0-9]*) "
                          r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*) nonce=([0-9a-f]{32})")
        ready, lines = await_line(serial, gate, deadline)
        if lines.count(role_marker)!=1 or lines.count(same_peer)!=1 or \
                not lines.index(same_peer)<lines.index(role_marker)<lines.index(ready[0]):
            raise RuntimeError("optics were not requested by the real configured role")
        current = ready.groups()
        if phase == "black":
            if current[:2]!=proof[0][:2] or current[2]!=proof[0][3] or current[3]==current[2] or current[4]==proof[0][4]:
                raise RuntimeError("black KMS front does not replace the exact visible predecessor")
            if lines.count(PREFIX+"RECEIVED=visible")!=1 or lines.index(PREFIX+"RECEIVED=visible")>=lines.index(ready[0]):
                raise RuntimeError("black capture appeared before the verified visible receipt")
        nonce = bytes.fromhex(current[4])
        if nonce == bytes(16):
            raise RuntimeError("zero optical challenge")
        snap(qmp,report/f"role-optics-{phase}.ppm",phase=="black")
        lines=read_lines(serial)
        if lines.count(ready[0])!=1 or PREFIX+f"RECEIVED={phase}" in lines or \
                PREFIX+"REFUSES_LOCKED=true" in lines:
            raise RuntimeError("optical watcher did not hold the current verified front")
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
            conn.settimeout(2)
            conn.connect(str(barrier))
            conn.sendall(b"P"+nonce)
        proof.append(current)
        deadline=time.monotonic()+12
        print(f"MELANIA_LOCK_ROLE_VM_HOST_CAPTURED={phase}",flush=True)
    _, lines=await_line(serial,re.compile("MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0"),deadline)
    keys=[PREFIX+"RECEIVED=black",PREFIX+"REFUSES_LOCKED=true",
          "MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true","MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0"]
    if any(lines.count(k)!=1 for k in keys) or [lines.index(k) for k in keys]!=sorted(lines.index(k) for k in keys):
        raise RuntimeError("guest failed ordered black receipt and refusal-only wire proof")
    print("MELANIA_LOCK_ROLE_VM_HOST_PASS=true",flush=True)


if __name__=="__main__":
    if len(sys.argv)!=5:
        raise SystemExit(78)
    try:
        run(*(Path(x).resolve() for x in sys.argv[1:]))
    except (OSError,ValueError,RuntimeError) as error:
        print(f"MELANIA_LOCK_ROLE_VM_HOST_FAIL={error}",file=sys.stderr,flush=True)
        raise SystemExit(1)
