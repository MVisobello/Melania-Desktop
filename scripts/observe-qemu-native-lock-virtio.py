#!/usr/bin/env python3
"""Exercise the actual guest virtio EOF contract from its private host socket."""
import os
import re
import socket
import stat
import sys
import time
from pathlib import Path

CASES = (
    ("exact", "exact_eof"),
    ("static", "mismatch"),
    ("truncated", "truncated"),
    ("stale", "mismatch"),
    ("overlength", "overlength"),
)
PREFIX = "MELANIA_LOCK_VIRTIO_"
MAX_SERIAL = 2 * 1024 * 1024


def records(serial):
    with serial.open("rb") as stream:
        raw = stream.read(MAX_SERIAL + 1)
    if len(raw) > MAX_SERIAL:
        raise RuntimeError("guest serial exceeded bounded limit")
    lines = raw[:raw.rfind(b"\n") + 1].decode("ascii", "replace").splitlines()
    if any("Kernel panic" in line or line.startswith(PREFIX + "FAIL=") for line in lines):
        raise RuntimeError("guest reported a fixture or kernel failure")
    return [s[len(PREFIX):] for s in lines if s.startswith(PREFIX)]


def wait(serial, prior, expected, deadline):
    while time.monotonic() < deadline:
        lines = records(serial)
        if lines[:len(prior)] != prior:
            raise RuntimeError("guest serial history changed")
        if len(lines) > len(prior):
            match = re.fullmatch(expected, lines[len(prior)])
            if not match:
                raise RuntimeError("unexpected guest phase: " + lines[len(prior)])
            return match
        time.sleep(0.02)
    raise RuntimeError("guest marker timeout: " + expected)


def observe(sockpath, serial):
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        raise RuntimeError("refusing non-disposable launch")
    private = sockpath.parent.stat()
    if private.st_uid != os.getuid() or stat.S_IMODE(private.st_mode) != 0o700:
        raise RuntimeError("host channel is not in the private launch directory")
    until = time.monotonic() + 230
    while not sockpath.is_socket():
        if time.monotonic() >= until:
            raise RuntimeError("private QEMU socket absent")
        time.sleep(0.05)
    prior = []
    past_nonce = None
    nonces = set()
    for case, outcome in CASES:
        ready = wait(serial, prior, rf"READY={case} nonce=([0-9a-f]{{32}})", until)
        text = ready[1]
        nonce = bytes.fromhex(text)
        if nonce in nonces or nonce == bytes(16):
            raise RuntimeError("zero or reused guest nonce")
        nonces.add(nonce)
        prior.append(ready[0])
        with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
            conn.settimeout(2)
            conn.connect(str(sockpath))
            if case == "exact":
                conn.sendall(b"P" + nonce[:4])
                time.sleep(0.08)
                conn.sendall(nonce[4:])
                # Full payload on a still-open stream must not satisfy EOF.
                odd = time.monotonic() + 0.40
                while time.monotonic() < odd:
                    if records(serial) != prior:
                        raise RuntimeError("guest treated matching bytes as EOF while host stayed connected")
                    time.sleep(0.02)
                print("MELANIA_LOCK_VIRTIO_HOST_EXACT_OPEN_WINDOW_CONFIRMED=true", flush=True)
            elif case == "static":
                conn.sendall(b"p")
            elif case == "truncated":
                conn.sendall(b"P" + nonce[:-1])
            elif case == "stale":
                conn.sendall(b"P" + past_nonce)
            else:
                conn.sendall(b"P" + nonce)
                time.sleep(0.08)
                conn.sendall(b"!")
        end = wait(serial, prior, rf"RESULT={case} outcome={outcome}", time.monotonic() + 10)
        prior.append(end[0])
        print(f"MELANIA_LOCK_VIRTIO_HOST_VERIFIED={case} outcome={outcome}", flush=True)
        past_nonce = nonce
        until = time.monotonic() + 14
    end = wait(serial, prior, r"GUEST_EXIT=0", time.monotonic() + 4)
    if records(serial) != prior + [end[0]]:
        raise RuntimeError("trailing guest records after final exit")
    print("MELANIA_LOCK_VIRTIO_HOST_PASS=true", flush=True)


if __name__ == "__main__":
    if len(sys.argv) != 3:
        raise SystemExit(78)
    try:
        observe(Path(sys.argv[1]), Path(sys.argv[2]))
    except (OSError, RuntimeError) as error:
        print(f"MELANIA_LOCK_VIRTIO_HOST_FAIL={error}", file=sys.stderr, flush=True)
        raise SystemExit(1)
