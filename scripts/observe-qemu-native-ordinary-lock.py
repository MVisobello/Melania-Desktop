#!/usr/bin/env python3
"""Host QMP observer for the isolated ordinary-lock protocol fixture."""
import argparse
import importlib.util
import os
import re
import socket
import stat
import time
from pathlib import Path


def load_sibling(name, file):
    spec = importlib.util.spec_from_file_location(name, Path(__file__).with_name(file))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


ORACLE = load_sibling("ordinary_lock_oracle", "verify-qemu-native-ordinary-lock.py")
QMP = load_sibling("qemu_monitor", "wake-qemu-native-sleep.py").qmp
PHASE = {
    # Barrier ACK tokens are disjoint from the S3 test's B/D/S/T.
    "VISIBLE": ("visible", b"v"),
    "PRECONFIRM": ("preconfirm", None),
    "POSTEXIT": ("after-exit", b"x"),
}


def read_serial(path):
    data = ORACLE.read_bounded(path, ORACLE.MAX_LOG)
    return data[:data.rfind(b"\n") + 1].decode("ascii", "replace").splitlines()


def wait_for(serial, marker, *, previous=None, budget=16):
    until = time.monotonic() + budget
    while time.monotonic() < until:
        lines = read_serial(serial)
        if any("Kernel panic" in line or line.startswith("MELANIA_LOCK_PROOF_FAIL=")
               for line in lines):
            raise RuntimeError("guest failed ordinary lock")
        if lines.count(marker) > 1:
            raise RuntimeError(f"duplicate stage: {marker}")
        if marker in lines:
            if previous is not None and (lines.count(previous) != 1
                                         or lines.index(previous) >= lines.index(marker)):
                raise RuntimeError(f"out-of-order stage: {marker}")
            return lines
        if any(line.startswith("MELANIA_LOCK_PROOF_EXIT=") for line in lines):
            raise RuntimeError("guest exited before host captured the required phase")
        time.sleep(0.08)
    raise RuntimeError("timed out waiting for " + marker)


def output_routes(lines, head_indices):
    routes = {}
    for line in lines:
        if not line.startswith(ORACLE.PREFIX + "VISIBLE "):
            continue
        match = re.fullmatch(ORACLE.PREFIX + r"VISIBLE connector=([1-9][0-9]{0,9})"
                             r" crtc=[1-9][0-9]{0,9} fb=[1-9][0-9]{0,9}"
                             r" width=([1-9][0-9]{0,3}) height=([1-9][0-9]{0,3})", line)
        if not match:
            raise ValueError("malformed fixture baseline route")
        connector, w, h = map(int, match.groups())
        if connector in routes or connector not in head_indices or max(w, h) > ORACLE.MAX_SIDE:
            raise ValueError("unexpected baseline connector or geometry")
        routes[connector] = (head_indices[connector], w, h)
    if set(routes) != set(head_indices):
        raise ValueError("fixture connector inventory disagrees with host route map")
    return routes


def preconfirm_challenge(lines, head_count):
    challenge_prefix = ORACLE.PREFIX + "PRECONFIRM_CHALLENGE"
    awaiting = "MELANIA_LOCK_PROBE_AWAITING_PRECONFIRM=true"
    challenges = [(i, s) for i, s in enumerate(lines) if s.startswith(challenge_prefix)]
    flips = [i for i, s in enumerate(lines) if s.startswith(ORACLE.PREFIX + "BLACK_FLIP ")]
    if len(challenges) != 1 or lines.count(awaiting) != 1 or len(flips) != head_count:
        raise ValueError("missing or duplicate pre-confirmation challenge evidence")
    index, candidate = challenges[0]
    match = re.fullmatch(rf"{challenge_prefix} nonce=({ORACLE.NONCE})", candidate)
    if not match or not max(flips) < index < lines.index(awaiting):
        raise ValueError("malformed or out-of-order pre-confirmation challenge")
    if any(s.startswith((ORACLE.PREFIX + "LOCKED_", ORACLE.PREFIX + "PRECONFIRM_QMP_ACK",
                         "MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT"))
           for s in lines):
        raise RuntimeError("LOCKED or ACK was reported before independent capture acknowledgement")
    return bytes.fromhex(match[1])


def capture(qmp, barrier, serial, report, stage, routes):
    phase, token = PHASE[stage]
    nonce = preconfirm_challenge(read_serial(serial), len(routes)) if stage == "PRECONFIRM" else None
    for connector, (head, width, height) in routes.items():
        path = report / f"ordinary-lock-{phase}-{connector}.ppm"
        if path.exists() or path.is_symlink():
            raise ValueError(f"{path.name}: refusing stale capture")
        QMP(qmp, "screendump", {"filename": str(path), "format": "ppm",
                               "device": "ordinary-lock-gpu", "head": head})
        valid = any(ORACLE.ppm_pixels(path, width, height))
        if valid != (stage == "VISIBLE"):
            raise ValueError(f"{path.name}: incorrect scanout for ordinary lock stage")
    if nonce is not None:
        if preconfirm_challenge(read_serial(serial), len(routes)) != nonce:
            raise RuntimeError("pre-confirmation challenge changed during capture")
        token = b"P" + nonce
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as transport:
        transport.settimeout(4)
        transport.connect(str(barrier))
        transport.sendall(token)


def inject(qmp):
    # Reuse actual emulated pointer/keyboard events. Both press and release
    # must stay isolated; guest checks the exact F9/left press edges.
    events = [
        {"type": "abs", "data": {"axis": "x", "value": 16384}},
        {"type": "abs", "data": {"axis": "y", "value": 16384}},
    ]
    for down in (True, False):
        events.append({"type": "btn", "data": {"down": down, "button": "left"}})
        events.append({"type": "key", "data": {"down": down, "key": {"type": "qcode", "data": "f9"}}})
    QMP(qmp, "input-send-event", {"events": events})


def observe(qmp, barrier, serial, report, head_indices, startup_timeout):
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        raise RuntimeError("ordinary lock observer requires explicit disposable QEMU opt-in")
    private = qmp.parent.stat()
    if (qmp == barrier or qmp.parent != barrier.parent
            or private.st_uid != os.getuid() or stat.S_IMODE(private.st_mode) != 0o700):
        raise ValueError("expected separate QMP and virtio sockets in a private directory")
    until = time.monotonic() + startup_timeout
    while not (qmp.is_socket() and barrier.is_socket()):
        if time.monotonic() >= until:
            raise TimeoutError("missing private QMP or barrier socket")
        time.sleep(0.08)
    if not report.is_dir() or not serial.is_file():
        raise ValueError("missing private report directory or serial log")
    previous = None
    for stage in ("VISIBLE", "PRECONFIRM", "INPUT", "POSTEXIT"):
        marker = f"MELANIA_LOCK_PROBE_AWAITING_{stage}=true"
        lines = wait_for(serial, marker, previous=previous,
                         budget=max(0, until - time.monotonic()) if stage == "VISIBLE" else 16)
        if stage == "VISIBLE":
            routes = output_routes(lines, head_indices)
        if stage == "INPUT":
            if sum(line.startswith(ORACLE.PREFIX + "LOCKER_DIED locker=") for line in lines) != 1:
                raise RuntimeError("ordinary input probe must follow the actual locker death")
            inject(qmp)
        else:
            capture(qmp, barrier, serial, report, stage, routes)
        previous = marker
    lines = wait_for(serial, ORACLE.PREFIX + "EXIT=0", previous=previous)
    receipt_file = report / "ordinary-lock-receipts.log"
    with receipt_file.open("x", encoding="ascii") as output:
        output.writelines(line + "\n" for line in lines if line.startswith(ORACLE.PREFIX))
    ORACLE.verify(report, len(head_indices))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("qmp", "barrier", "serial", "report"):
        parser.add_argument("--" + name, type=Path, required=True)
    parser.add_argument("--head", action="append", required=True, metavar="CONNECTOR=QMP_INDEX")
    parser.add_argument("--startup-timeout", type=int, default=540)
    args = parser.parse_args()
    if not 1 <= args.startup_timeout <= 900:
        parser.error("startup timeout must be 1–900 seconds")
    heads = {}
    for value in args.head:
        match = re.fullmatch(r"([1-9][0-9]{0,9})=([01])", value)
        if not match:
            parser.error("invalid connector to QMP head mapping")
        connector, index = map(int, match.groups())
        if connector in heads or index in heads.values():
            parser.error("duplicate connector or head index")
        heads[connector] = index
    if len(heads) > ORACLE.MAX_HEADS or set(heads.values()) != set(range(len(heads))):
        parser.error("a complete fixture head mapping is required")
    try:
        observe(args.qmp.resolve(), args.barrier.resolve(), args.serial.resolve(),
                args.report.resolve(), heads, args.startup_timeout)
    except (OSError, ValueError, RuntimeError) as error:
        parser.exit(1, f"ordinary-lock observation aborted: {error}\n")
    print("MELANIA_QEMU_ORDINARY_LOCK_AFTER_LOCKER_DEATH_PASS=true")


if __name__ == "__main__":
    main()
