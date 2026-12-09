"""Fail closed unless the one isolated guest returned exact loader evidence."""
import hashlib
import json
import re
from pathlib import Path
import sys

MARK=b"MELANIA_NOBLE_ALT_LOADER_ONLY="
EXIT=b"MELANIA_NOBLE_ALT_LOADER_ONLY_EXIT="


def verify(policy_bytes,serial):
    if not (0<len(policy_bytes)<=256*1024 and 0<len(serial)<=1024*1024):
        raise ValueError("unbounded loader evidence")
    policy=json.loads(policy_bytes)
    lines=serial.split(b"\n")
    proof=[(i,x[len(MARK):].rstrip(b"\r")) for i,x in enumerate(lines) if x.startswith(MARK)]
    exits=[(i,x[len(EXIT):].rstrip(b"\r")) for i,x in enumerate(lines) if x.startswith(EXIT)]
    if not (serial.endswith(b"\n") and len(proof)==len(exits)==1 and
            proof[0][0]<exits[0][0] and exits[0][1]==b"0"):
        raise ValueError("missing, malformed or unordered guest loader result")
    receipt=json.loads(proof[0][1].decode("ascii"))
    if not (receipt["policy_sha256"]==hashlib.sha256(policy_bytes).hexdigest()
            and receipt["actual_loader_preflight_passed"] is True and receipt["gpu_seat_vt_mutation"] is False
            and receipt["package_entrypoints_invoked"] is False):
        raise ValueError("guest loader result does not bind to reviewed policy")
    expected={role:{n:{k:policy["providers"][n][k] for k in ("path","sha256")}
                     for n in r["needed_closure"]} for role,r in policy["roots"].items()}
    if not expected or receipt["closures"]!=expected:
        raise ValueError("guest loader closure differs from the exact policy")
    return receipt


STAGE=b"MELANIA_NOBLE_ALT_LOADER_STAGE="
PHASES=("runcmd","vm-admitted","reading-bundle","bundle-alias-verified","bundle-sysfs-verified",
        "bundle-fd-verified","extracting-seed","listing-dependencies","closures-checked")
CAP=1024*1024
SERIAL_CLUES={
    "pinned_linux":re.compile(rb"^(?:\[ *[0-9.]+\] )?Linux version 6\.8\.0-147-generic(?: |$)"),
    "kernel_panic":re.compile(rb"^(?:\[ *[0-9.]+\] )?Kernel panic - not syncing:"),
    "root_wait":re.compile(rb"^(?:\[ *[0-9.]+\] )?Waiting for root device LABEL=cloudimg-rootfs"),
    "systemd":re.compile(rb"^(?:\[ *[0-9.]+\] )?systemd\[1\]: systemd [0-9][A-Za-z0-9.+~() -]* running in system mode"),
    "cloud_init":re.compile(rb"^(?:\[ *[0-9.]+\] |.* cloud-init\[[0-9]+\]: )?Cloud-init v\. [0-9][A-Za-z0-9.+:~_-]* running "),
    "nocloud":re.compile(rb"^(?:\[ *[0-9.]+\] |.* cloud-init\[[0-9]+\]: )?Cloud-init v\. [0-9][A-Za-z0-9.+:~_-]* finished .*Datasource DataSourceNoCloud"),
    "cloud_no_instance":re.compile(rb"^(?:.* cloud-init\[[0-9]+\]: )?No instance datasource found(?:[.!]|$)"),
}
QEMU_CLUES={
    "boot_file_error":re.compile(rb"^qemu-system-x86_64: (?:could not (?:load|open) (?:kernel|initrd))"),
    "disk_error":re.compile(rb"^qemu-system-x86_64: (?:Could not open|Failed to get .* lock)"),
}


def bounded(path):
    try:
        with path.open("rb") as f:
            data=f.read(CAP+1)
    except FileNotFoundError:
        return None,"absent"
    return (None,"oversized") if len(data)>CAP else (data,"complete")


def classify(status,serial_path,qemu_path):
    if not 0<=status<=255:
        raise ValueError("invalid bounded QEMU exit")
    serial,serial_state=bounded(serial_path)
    qemu,qemu_state=bounded(qemu_path)
    # Keep only complete original lines; never reconstruct a split or damaged
    # marker and never echo externally supplied lines, arguments or paths.
    lines=[x.rstrip(b"\r") for x in (serial or b"").split(b"\n")[:-1]]
    phases=[x[len(STAGE):] for x in lines if x.startswith(STAGE)]
    expected=[p.encode() for p in PHASES[:len(phases)]]
    valid_phases=len(phases)<=len(PHASES) and phases==expected
    exits=[x[len(EXIT):] for x in lines if x.startswith(EXIT)]
    e=exits[0] if len(exits)==1 else b""
    valid_exit=re.fullmatch(rb"(?:0|[1-9][0-9]{0,2})",e) and int(e)<=255
    serial_clues=[k for k,p in SERIAL_CLUES.items() if any(p.match(x) for x in lines)]
    qemu_clues=[k for k,p in QEMU_CLUES.items() if any(p.match(x) for x in (qemu or b"").splitlines())]
    return {"scope":"untrusted bounded loader start/exit diagnostics only",
            "qemu_exit":status,"host_outcome":"deadline" if status==124 else "exited" if status==0 else "qemu_error",
            "serial_state":serial_state,"qemu_log_state":qemu_state,
            "serial_bytes":len(serial) if serial is not None else None,
            "serial_sha256":hashlib.sha256(serial).hexdigest() if serial is not None else None,
            "loader_progress":PHASES[len(phases)-1] if valid_phases and phases else (
                "no-loader-marker" if valid_phases else "invalid-loader-order"),
            "serial_clues":serial_clues,"qemu_clues":qemu_clues,
            "guest_exit_marker":int(e) if valid_exit else None,
            "guest_exit_count":len(exits),"loader_receipt_lines":sum(x.startswith(MARK) for x in lines),
            "actual_loader_preflight_passed":False}


if __name__=="__main__":
    if len(sys.argv)==5 and sys.argv[1]=="--classify":
        print(json.dumps(classify(int(sys.argv[2]),Path(sys.argv[3]),Path(sys.argv[4])),sort_keys=True))
    else:
        print(json.dumps(verify(Path(sys.argv[1]).read_bytes(),Path(sys.argv[2]).read_bytes()),sort_keys=True))
