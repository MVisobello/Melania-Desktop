#!/usr/bin/env python3
"""Independent host admission/token and strict archived guest receipt checking."""
from pathlib import Path
import argparse
import hashlib
import json
import os
import re
import socket
import time

ROOT = "/devices/pci0000:00/0000:00:05.0"
ARM = "MELANIA_QEMU_DRM_REBIND_PRIVATE_ARM_REQUIRED=true"
TOKEN = "MELANIA_HOST_DRM_REBIND_PRIVATE_TOKEN_SENT=true"
RESULT = "MELANIA_QEMU_DRM_REBIND_SAME_PARENT_NEW_DRM_RENDER_QUERY_ONLY=true"


def lines(path, live=False):
    raw = Path(path).read_bytes().split(b"\n")
    for pos, entry in enumerate(raw):
        if live and pos == len(raw)-1:
            break
        entry = entry.removesuffix(b"\r") if pos < len(raw)-1 else entry
        if entry.startswith((b"MELANIA_QEMU_DRM_REBIND_", b"MELANIA_HOST_DRM_REBIND_")):
            if pos == len(raw)-1 or any(c < 32 or c > 126 for c in entry):
                raise ValueError("invalid or unterminated rebind receipt")
        yield entry.decode("utf-8", errors="surrogateescape")


def one(log, pattern):
    hits = [(i, m.groups()) for i, line in enumerate(log) if (m := re.fullmatch(pattern, line))]
    if len(hits) != 1:
        raise ValueError(f"missing or duplicate exact receipt: {pattern}")
    return hits[0]


def verify(report):
    guest = list(lines(report / "serial.log"))
    host = list(lines(report / "host.log"))
    forbidden = ("MELANIA_QEMU_DRM_REBIND_REFUSED=", "MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=")
    if any(line.startswith(forbidden) and line != "MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0" for line in guest):
        raise ValueError("guest failed")
    sent, _ = one(host, re.escape(TOKEN))
    checked, _ = one(host, r"MELANIA_HOST_DRM_REBIND_QMP_EXACT_PCI=0000:00:05\.0 1af4:1050")
    if checked >= sent:
        raise ValueError("private token sent before QMP admission")
    arm, _ = one(guest, re.escape(ARM))
    version, _ = one(guest, r"MELANIA_QEMU_DRM_REBIND_NEW_RENDER_VERSION_QUERY=ok")
    kernel_release, _ = one(guest, r"MELANIA_QEMU_DRM_REBIND_KERNEL_RELEASE=[0-9][A-Za-z0-9.+-]*")
    stop, _ = one(guest, re.escape(RESULT))
    finished, _ = one(guest, r"MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0")
    p, g = {}, {}
    for phase in ("before", "gap", "after"):
        p[phase] = one(guest, rf"MELANIA_QEMU_DRM_REBIND_PARENT phase={phase} dev=([1-9][0-9]*) inode=([1-9][0-9]*)")
        if phase != "gap":
            g[phase] = one(guest, rf"MELANIA_QEMU_DRM_REBIND_GENERATION phase={phase} primary=(card[0-9]+) "
                           r"render=(renderD[0-9]+) primary_inode=([1-9][0-9]*) render_inode=([1-9][0-9]*) "
                           r"fd_dev=([1-9][0-9]*) fd_inode=([1-9][0-9]*) fd_rdev=([1-9][0-9]*)")
    if len({v for _, v in p.values()}) != 1:
        raise ValueError("held PCI parent changed")
    old, new = (g[phase][1] for phase in ("before", "after"))
    for row in (old, new):
        primary, render, rdev = int(row[0][4:]), int(row[1][7:]), int(row[6])
        if not (0 <= primary < 64 and 128 <= render < 192 and os.major(rdev) == 226 and os.minor(rdev) == render):
            raise ValueError("invalid DRM primary/render class or descriptor number")
    if old[2] == new[2] or old[3] == new[3] or old[4:6] == new[4:6]:
        raise ValueError("old DRM generation was reused")
    old_dead = {phase: one(guest, rf"MELANIA_QEMU_DRM_REBIND_OLD_RENDER_ENODEV={phase}")[0]
                for phase in ("gap", "after")}
    transitions = {}
    kernel = re.compile(r"MELANIA_QEMU_DRM_REBIND_KERNEL seq=([1-9][0-9]*) subsystem=(\w+) action=(\w+) path=(/[^ ]+)")
    prior_seq = 0
    for i, line in enumerate(guest):
        if line.startswith("MELANIA_QEMU_DRM_REBIND_KERNEL "):
            if not (m := kernel.fullmatch(line)):
                raise ValueError("malformed kernel receipt")
            seq, sub, act, path = m.groups()
            if int(seq) <= prior_seq or (path == ROOT and act in ("add", "remove")):
                raise ValueError("stale kernel evidence or PCI parent removal")
            prior_seq = int(seq)
            transitions.setdefault((sub, act, path), []).append(i)
    child_keys = [("drm", act, ROOT + "/drm/" + node)
                  for act, row in (("remove", old), ("add", new)) for node in row[:2]]
    keys = [*child_keys, ("pci", "unbind", ROOT), ("pci", "bind", ROOT)]
    if any(len(transitions.get(k, [])) != 1 for k in keys):
        raise ValueError("missing or duplicate exact kernel transition")
    for k in transitions:
        if ((k[0] == "drm" and re.fullmatch(r"(card[0-9]+|renderD[0-9]+)", k[2].rsplit("/", 1)[-1]))
            or k[2] == ROOT) and k not in keys and k[1] != "change":
            raise ValueError("unexpected parent or DRM generation transition")
    a,b,c,d,e,f = [transitions[k][0] for k in keys]
    if not (arm < kernel_release < p["before"][0] < g["before"][0] < min(a,b) <= max(a,b) < e <
            p["gap"][0] < old_dead["gap"] < min(c,d) <= max(c,d) < f <
            p["after"][0] < g["after"][0] < old_dead["after"] < version < stop < finished):
        raise ValueError("invalid rebind evidence order")
    return hashlib.sha256((report / "serial.log").read_bytes()).hexdigest()


def qmp_inventory(path):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(4)
        sock.connect(str(path))
        with sock.makefile("rwb") as stream:
            if "QMP" not in json.loads(stream.readline()):
                raise ValueError("not a private QMP endpoint")
            result = None
            for command in ("qmp_capabilities", "query-pci"):
                stream.write((json.dumps({"execute": command}) + "\n").encode())
                stream.flush()
                for _ in range(32):
                    reply = json.loads(stream.readline())
                    if "error" in reply:
                        raise ValueError("QMP rejected fixture inventory query")
                    if "return" in reply:
                        result = reply["return"]
                        break
                else:
                    raise ValueError("QMP did not return fixture inventory")
    return result


def require_pci(inventory):
    # This fixture is one direct PCI-root GPU, not an arbitrary device target.
    def gather(buses):
        for bus in buses:
            for device in bus.get("devices", []):
                yield device
                if bridge := device.get("pci_bridge"):
                    yield from gather([bridge])
    direct = [d for bus in inventory if bus["bus"] == 0 for d in bus["devices"]]
    all_gpus = [d for d in gather(inventory) if d["class_info"]["class"] >> 8 == 3]
    target = [d for d in direct if d["slot"] == 5 and d["function"] == 0]
    if (len(target) != 1 or all_gpus != target or target[0]["qdev_id"] != "melania-rebind-gpu"
            or (target[0]["id"].get("vendor"), target[0]["id"].get("device")) != (0x1af4, 0x1050)):
        raise ValueError("QMP inventory not the exact isolated virtio PCI fixture")


def arm(report, qmp, barrier, timeout):
    end = time.monotonic() + timeout
    with socket.socket(socket.AF_UNIX) as sock:
        while True:
            try:
                sock.connect(str(barrier))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= end:
                    raise
                time.sleep(.04)
        require_pci(qmp_inventory(qmp))
        print("MELANIA_HOST_DRM_REBIND_QMP_EXACT_PCI=0000:00:05.0 1af4:1050", flush=True)
        while time.monotonic() < end:
            rows = list(lines(report / "serial.log", live=True))
            if ARM in rows:
                one(rows, re.escape(ARM))
                sock.sendall(b"R")
                print(TOKEN, flush=True)
                return
            if any(row.startswith("MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=") for row in rows):
                raise ValueError("guest exited before requesting its private token")
            time.sleep(.025)
    raise TimeoutError("guest never requested private rebind token")


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--report", type=Path, required=True)
    p.add_argument("--qmp", type=Path)
    p.add_argument("--barrier", type=Path)
    p.add_argument("--timeout", type=float, default=1200)
    args = p.parse_args()
    if args.qmp or args.barrier:
        if not (args.qmp and args.barrier):
            p.error("the token requires both exact private sockets")
        arm(args.report, args.qmp, args.barrier, args.timeout)
    else:
        print("MELANIA_HOST_DRM_REBIND_VERIFIED_SERIAL_SHA256=" + verify(args.report))
