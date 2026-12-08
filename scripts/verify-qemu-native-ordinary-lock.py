#!/usr/bin/env python3
"""Verify a completed ordinary-lock QEMU run (not suspend/resume evidence).

The runner must capture each KMS route through QMP while the compositor
holds the corresponding pre-confirmation/post-exit barrier. The observer
records successful capture and the compositor records reading each ACK.
"""
import argparse
import re
from pathlib import Path

PREFIX = "MELANIA_LOCK_PROOF_"
MAX_LOG = 4 * 1024 * 1024
MAX_SIDE = 4096
MAX_HEADS = 2
NONCE = r"(?!0{32})[0-9a-f]{32}"


def read_bounded(path, limit):
    with path.open("rb") as f:
        data = f.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"{path.name}: oversized evidence")
    return data


def ppm_pixels(path, width, height):
    size = 3 * width * height
    data = read_bounded(path, size + 96)
    header = f"P6\n{width} {height}\n255\n".encode("ascii")
    if not data.startswith(header) or len(data) != len(header) + size:
        raise ValueError(f"{path.name}: wrong QMP PPM header or size")
    return memoryview(data)[len(header):]


class Receipts:
    def __init__(self, path):
        lines = read_bounded(path, MAX_LOG).decode("ascii").splitlines()
        self.lines = [line[len(PREFIX):] for line in lines if line.startswith(PREFIX)]
        if len(self.lines) > 32:
            raise ValueError("too many ordinary-lock receipts")
        self.index = 0

    def match(self, pattern):
        if self.index == len(self.lines):
            raise ValueError(f"missing receipt: {pattern}")
        actual = self.lines[self.index]
        self.index += 1
        match = re.fullmatch(pattern, actual)
        if not match:
            raise ValueError(f"expected {pattern}, observed {actual}")
        return match

    def next(self, pattern):
        return tuple(map(int, self.match(pattern).groups()))

    def finish(self):
        if self.index != len(self.lines):
            raise ValueError("unexpected receipts after ordinary-lock completion")


def verify(report, expected_heads):
    if not 1 <= expected_heads <= MAX_HEADS:
        raise ValueError("fixture requires an exact bounded head count")
    r = Receipts(report / "ordinary-lock-receipts.log")
    r.next(r"DISPOSABLE_ORDINARY_LOCK=true")
    heads = {}
    crtcs, frames = set(), set()
    for _ in range(expected_heads):
        conn, crtc, front, w, h = r.next(
            r"VISIBLE connector=([1-9][0-9]{0,9}) crtc=([1-9][0-9]{0,9})"
            r" fb=([1-9][0-9]{0,9}) width=([1-9][0-9]{0,3}) height=([1-9][0-9]{0,3})"
        )
        if conn in heads or crtc in crtcs or front in frames or max(w, h) > MAX_SIDE:
            raise ValueError("invalid or duplicate baseline KMS identity")
        heads[conn] = (crtc, front, w, h)
        crtcs.add(crtc)
        frames.add(front)
        if not any(ppm_pixels(report / f"ordinary-lock-visible-{conn}.ppm", w, h)):
            raise ValueError("desktop was already black before lock")
    locker_pid, ordinary_pid = r.next(r"LOCK_REQUEST locker=([1-9][0-9]{0,9}) ordinary=([1-9][0-9]{0,9})")
    if locker_pid < 2 or ordinary_pid < 2 or locker_pid == ordinary_pid:
        raise ValueError("test needs distinct ordinary and trusted locker peers")
    black_frames = {}
    for _ in range(expected_heads):
        conn, crtc, old, front = r.next(
            r"BLACK_FLIP connector=([1-9][0-9]{0,9}) crtc=([1-9][0-9]{0,9})"
            r" old_fb=([1-9][0-9]{0,9}) fb=([1-9][0-9]{0,9})"
        )
        if conn not in heads or conn in black_frames or heads[conn][:2] != (crtc, old):
            raise ValueError("black KMS receipt did not match a live baseline route")
        if front == old or front in frames:
            raise ValueError("black flip did not prove a distinct fresh front")
        frames.add(front)
        black_frames[conn] = (crtc, front)
    nonce = r.match(rf"PRECONFIRM_CHALLENGE nonce=({NONCE})")[1]
    r.next(rf"PRECONFIRM_QMP_ACK nonce={nonce}")
    for conn, (_, _, w, h) in heads.items():
        if any(ppm_pixels(report / f"ordinary-lock-preconfirm-{conn}.ppm", w, h)):
            raise ValueError("a pre-confirmation head was not all black")
    r.next(rf"LOCKED_SENT locker={locker_pid}")
    r.next(rf"LOCKED_RECEIVED locker={locker_pid}")
    r.next(rf"LOCKER_DIED locker={locker_pid}")
    r.next(rf"INPUT_INJECTED ordinary={ordinary_pid} key=1 click=1")
    r.next(rf"INPUT_BLOCKED ordinary={ordinary_pid} key=1 click=1")
    for _ in range(expected_heads):
        conn, crtc, front = r.next(
            r"AFTER_EXIT connector=([1-9][0-9]{0,9}) crtc=([1-9][0-9]{0,9}) fb=([1-9][0-9]{0,9})"
        )
        if black_frames.pop(conn, None) != (crtc, front):
            raise ValueError("post-death active scanout does not match protected front")
        _, _, w, h = heads[conn]
        if any(ppm_pixels(report / f"ordinary-lock-after-exit-{conn}.ppm", w, h)):
            raise ValueError("a head no longer showed black after locker death")
    r.next(r"POSTEXIT_QMP_ACK=true")
    r.next(r"EXIT=0")
    r.finish()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--expected-heads", type=int, required=True)
    args = parser.parse_args()
    try:
        verify(args.report, args.expected_heads)
    except (OSError, ValueError) as error:
        parser.exit(1, f"ordinary-lock proof incomplete: {error}\n")
    print("MELANIA_QEMU_ORDINARY_LOCK_AFTER_LOCKER_DEATH_PASS=true")


if __name__ == "__main__":
    main()
