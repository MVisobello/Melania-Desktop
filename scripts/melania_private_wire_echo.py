"""One-shot non-secret echo for the separately opted-in QEMU diagnostic."""
import os
import re
import select
import socket
import time

CHALLENGE = re.compile(rb"[0-9a-f]{64}")
PORT = "/dev/virtio-ports/org.melania.private-wire-optics"


def frame(challenge):
    if CHALLENGE.fullmatch(challenge) is None or challenge == b"0"*64:
        raise ValueError("invalid private optical challenge")
    return b"melania-private-wire-optics-v1:" + challenge + b"\n"


def receive_once(fd, challenge, deadline, still_current):
    expected = frame(challenge)
    received = bytearray()
    while True:
        remaining = deadline - time.monotonic()
        if remaining <= 0 or not still_current():
            raise ValueError("private optical echo no longer current")
        ready, _, _ = select.select([fd], [], [], min(.025, remaining))
        if not ready:
            continue
        try:
            part = os.read(fd, len(expected)+1-len(received))
        except BlockingIOError:
            continue
        if not part:
            # A virtio port with no host yet can signal HUP and read zero.
            # This is not a receipt; only a complete exact frame followed
            # by EOF can authenticate this one attempt.
            if not received:
                time.sleep(min(.025, max(0, deadline-time.monotonic())))
                continue
            if received != expected or time.monotonic() >= deadline or not still_current():
                raise ValueError("private optical echo missing, stale or not exact")
            return
        received.extend(part)
        if len(received) > len(expected) or not expected.startswith(received):
            raise ValueError("private optical echo malformed")


def send_once(path, challenge, deadline):
    payload = frame(challenge)
    with socket.socket(socket.AF_UNIX) as channel:
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError("private optical echo deadline")
        channel.settimeout(remaining)
        channel.connect(str(path))
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise ValueError("private optical echo deadline")
        channel.settimeout(remaining)
        channel.sendall(payload)
        channel.shutdown(socket.SHUT_WR)
