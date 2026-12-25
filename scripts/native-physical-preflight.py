#!/usr/bin/env python3
"""Read-only inventory for the final native-compositor hardware comparison."""
import argparse
import datetime
import errno
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys

DRM = Path("/sys/class/drm")
CARD = re.compile(r"card[0-9]+\Z")
CONNECTOR = re.compile(r"card[0-9]+-[A-Za-z0-9-]+\Z")
MODE = re.compile(r"[1-9][0-9]*x[1-9][0-9]*[A-Za-z0-9-]*\Z")
SESSION = re.compile(r"[A-Za-z0-9_-]{1,64}\Z")
SESSION_FIELDS = ("Type", "Active", "Remote", "Seat", "VTNr", "Class")

def read(path, limit=65536):
    try:
        with path.open("r", encoding="utf-8", errors="replace") as stream:
            value = stream.read(limit + 1)
        return value.strip() if len(value) <= limit else None
    except (OSError, UnicodeError):
        return None

def enum_value(value, valid):
    return value if value in valid else None

def symlink_basename(path):
    try:
        return path.resolve(strict=True).name if path.is_symlink() else None
    except OSError:
        return None

def gpu_inventory(drm=DRM, dev=Path("/dev/dri")):
    gpus = []
    try:
        entries = sorted(drm.iterdir(), key=lambda p: p.name)
    except OSError:
        return gpus
    for card in entries:
        if not CARD.fullmatch(card.name):
            continue
        device = card / "device"
        node = dev / card.name
        gpus.append({
            "card": card.name,
            "driver": symlink_basename(device / "driver"),
            "pci_vendor": read(device / "vendor", 32),
            "pci_device": read(device / "device", 32),
            "node_readable_by_user": os.access(node, os.R_OK),
            "node_writable_by_user": os.access(node, os.W_OK),
        })
    return gpus

def connector_inventory(drm=DRM):
    outputs = []
    try:
        entries = sorted(drm.iterdir(), key=lambda p: p.name)
    except OSError:
        return outputs
    for entry in entries:
        if not CONNECTOR.fullmatch(entry.name):
            continue
        status_before = enum_value(read(entry / "status", 64),
                                   {"connected", "disconnected", "unknown"})
        enabled_before = enum_value(read(entry / "enabled", 64),
                                    {"enabled", "disabled"})
        modes = read(entry / "modes")
        modes = (sorted({line for line in modes.splitlines() if MODE.fullmatch(line)})
                 if modes is not None else None)
        status_after = enum_value(read(entry / "status", 64),
                                  {"connected", "disconnected", "unknown"})
        enabled_after = enum_value(read(entry / "enabled", 64),
                                   {"enabled", "disabled"})
        outputs.append({
            "connector": entry.name, "status": status_after,
            "enabled": enabled_after, "advertised_resolutions": modes,
            "status_stable_during_read": status_before is not None and
            enabled_before is not None and status_before == status_after and
            enabled_before == enabled_after,
        })
    return outputs

def command(args):
    try:
        return subprocess.run(args, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True,
                              timeout=3, check=False)
    except (OSError, subprocess.SubprocessError):
        return None

def login_inventory():
    sid = os.environ.get("XDG_SESSION_ID", "")
    if not SESSION.fullmatch(sid):
        return None
    args = ["loginctl", "show-session", sid, "--no-pager"]
    for field in SESSION_FIELDS:
        args += ["--property", field]
    result = command(args)
    if result is None or result.returncode:
        return None
    values = {}
    for line in result.stdout.splitlines():
        key, sep, value = line.partition("=")
        if sep and key in SESSION_FIELDS and re.fullmatch(r"[A-Za-z0-9_-]{0,64}", value):
            values[key] = value
    return values

def cpu_model():
    data = read(Path("/proc/cpuinfo"), 1048576)
    if data:
        for line in data.splitlines():
            key, sep, value = line.partition(":")
            if sep and key.strip() in {"model name", "Hardware"}:
                return value.strip()[:160]
    return None

def ram_kib():
    data = read(Path("/proc/meminfo"), 65536)
    match = re.search(r"^MemTotal:\s+(\d+) kB$", data or "", re.M)
    return int(match.group(1)) if match else None

def process_identity(pid):
    if pid is None:
        return None
    root = Path("/proc") / str(pid)
    try:
        if root.stat().st_uid != os.getuid():
            return None
        first = read(root / "stat", 65536)
        name = read(root / "comm", 64)
        second = read(root / "stat", 65536)
        def start_ticks(text):
            return text.rsplit(")", 1)[1].split()[19]
        if first is None or second is None or start_ticks(first) != start_ticks(second):
            return None
        if name not in ("labwc", "melania-native") or (root / "exe").resolve(strict=True).name != name:
            return None
        return {"pid": pid, "comm": name}
    except (OSError, IndexError, ValueError):
        return None

def snapshot(pid):
    dmi = Path("/sys/class/dmi/id")
    vm = command(["systemd-detect-virt", "--vm"])
    vm_kind = None if vm is None else (
        vm.stdout.strip() if vm.returncode == 0 else
        "none-detected" if vm.returncode == 1 and vm.stdout.strip() == "none" else None)
    if vm_kind is not None and not re.fullmatch(r"[a-z0-9_-]{1,64}", vm_kind):
        vm_kind = None
    gpus = gpu_inventory()
    connectors = connector_inventory()
    login = login_inventory()
    proc = process_identity(pid)
    notes = []
    if os.getuid() == 0:
        notes.append("Run as the authenticated desktop user, not root.")
    if not login or login.get("Active") != "yes" or login.get("Remote") != "no":
        notes.append("No independently observed active local logind session.")
    if vm_kind not in (None, "none-detected"):
        notes.append("VM detected: this does not establish physical GPU validation.")
    if vm_kind is None:
        notes.append("VM detection unavailable; physical environment must be verified separately.")
    if not gpus:
        notes.append("No DRM primary cards visible.")
    if not any(o["status"] == "connected" and o["enabled"] == "enabled"
               and o["status_stable_during_read"] for o in connectors):
        notes.append("No stable, connected and enabled output observed.")
    if pid is not None and proc is None:
        notes.append("Specified compositor PID not verified for the current user.")
    return {
        "schema_version": 1,
        "captured_utc": datetime.datetime.now(datetime.timezone.utc).isoformat(),
        "kernel": platform.release(),
        "architecture": platform.machine(),
        "cpu_model": cpu_model(),
        "logical_cpu_count": os.cpu_count(),
        "ram_kib": ram_kib(),
        "system_vendor": read(dmi / "sys_vendor", 160),
        "system_model": read(dmi / "product_name", 160),
        "vm_detection": vm_kind,
        "session": login,
        "compositor": proc,
        "gpus": gpus,
        "connectors": connectors,
        "available_sleep_states": read(Path("/sys/power/state"), 128),
        "memory_sleep_selection": read(Path("/sys/power/mem_sleep"), 128),
        "observations": notes,
        "limits": [
            "Read-only inventory; no DRM-master, rendering, refresh-rate, rotation or lock proof.",
            "Advertised resolutions are not current kernel modes or negotiated refresh rates.",
            "File access flags are not DRM seat authorization or a test of master ownership.",
            "No EDID, user names, machine serials, system logs or unrelated process details collected.",
        ],
    }

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pid", type=int, help="exact compositor PID of this user")
    parser.add_argument("--output", required=True, type=Path,
                        help="new report file; existing files are never overwritten")
    args = parser.parse_args()
    if args.pid is not None and args.pid <= 0:
        parser.error("--pid must be a positive PID")
    report = snapshot(args.pid)
    try:
        fd = os.open(args.output, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600)
        with os.fdopen(fd, "w", encoding="utf-8") as stream:
            json.dump(report, stream, ensure_ascii=False, indent=2)
            stream.write("\n")
    except OSError as exc:
        if exc.errno == errno.EEXIST:
            parser.error("output already exists; choose a different filename")
        parser.error("cannot save report: " + (exc.strerror or str(exc.errno)))
    print("Inventory saved. This inventory does not establish physical rendering or release readiness.")

if __name__ == "__main__":
    main()
