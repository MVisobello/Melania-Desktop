"""Exact private QMP capture/barrier plus offline archival verification."""
import argparse
import hashlib
import json
from pathlib import Path
import re
import runpy
import socket
import time

BASE = Path(__file__).parent
CUSTODY = runpy.run_path(str(BASE / "check-qemu-drm-driver-rebind.py"))
BLACK = runpy.run_path(str(BASE / "check-qemu-drm-rebind-black.py"))
YS = "MELANIA_FRESH_BLACK_PRIVATE_SEAT_AND_VT_RESTORED=true"
PRIMARY = (r"MELANIA_FRESH_BLACK_PRIMARY card=(card(?:0|[1-9][0-9]?)) "
           r"node_inode=([1-9][0-9]*) sysfs_inode=([1-9][0-9]*) vt=8")
CAPTURE = r"MELANIA_HOST_FRESH_BLACK_QMP_HEAD=melania-rebind-gpu:0 SHA256=([0-9a-f]{64})"
B = "MELANIA_HOST_FRESH_BLACK_PRIVATE_B_SENT=true"
BOOT_PREFIX = "MELANIA_QEMU_DRM_REBIND_NO_FBDEV_BOOT"
BOOT_CMDLINE = b"root=LABEL=cloudimg-rootfs ro console=tty1 console=ttyS0 drm_kms_helper.fbdev_emulation=0\n"



def selected(rows):
    pos, (card, ino, sysfs) = CUSTODY["one"](rows, PRIMARY)
    newpos, (newcard, _, newsys) = CUSTODY["one"](
        rows, r"MELANIA_QEMU_DRM_REBIND_GENERATION phase=after primary=(card[0-9]+) "
              r"render=(renderD[0-9]+) primary_inode=([1-9][0-9]*) render_inode=[1-9][0-9]* "
              r"fd_dev=[1-9][0-9]* fd_inode=[1-9][0-9]* fd_rdev=[1-9][0-9]*")
    stop, _ = CUSTODY["one"](rows, re.escape(CUSTODY["RESULT"]))
    if (card, sysfs) != (newcard, newsys) or not newpos < stop < pos:
        raise ValueError("primary not independently joined to verified new custody generation")
    return pos, card.encode(), int(ino)


def verify_direct_boot(report, rows, before_primary):
    if report is None:  # no runtime caller omits its report
        return
    context = report / "direct-boot.sha256"
    options = report / "direct-boot-cmdline.txt"
    markers = [row for row in rows if row.startswith(BOOT_PREFIX)]
    if not (context.exists() or options.exists() or markers):
        return  # original explicit stock profile
    if options.read_bytes() != BOOT_CMDLINE or not re.fullmatch(
            rb"[0-9a-f]{64}  direct-vmlinuz\n[0-9a-f]{64}  direct-initrd\n", context.read_bytes()):
        raise ValueError("missing or unverified fixed direct boot provenance")
    if len(markers) != 2:
        raise ValueError("direct boot witness is missing, duplicate or malformed")
    positions = [CUSTODY["one"](rows, rf"{BOOT_PREFIX} phase={phase} kernel=6\.8\.0-147-generic fbdev=N framebuffers=0")[0]
                 for phase in ("before", "after")]
    anchor, _ = CUSTODY["one"](rows, re.escape(CUSTODY["ARM"]))
    stop, _ = CUSTODY["one"](rows, re.escape(CUSTODY["RESULT"]))
    parent, _ = CUSTODY["one"](rows, r"MELANIA_QEMU_DRM_REBIND_PARENT phase=before dev=[1-9][0-9]* inode=[1-9][0-9]*")
    if not anchor < positions[0] < parent < stop < positions[1] < before_primary:
        raise ValueError("pre-/post-bind direct boot witnesses out of order")
    if any(re.match(r"MELANIA_QEMU_DRM_REBIND_KERNEL .*subsystem=graphics action=add .*?/graphics/fb[0-9]+$", line)
           for line in rows):
        raise ValueError("kernel registered a new framebuffer despite the no-fbdev profile")


def raster_receipt(report, rows, end=False):
    pos, card, ino = selected(rows)
    verify_direct_boot(report, rows, pos)
    required = (BLACK["EARLY"].decode(), BLACK["CLOSED"].decode(), YS)
    early, _ = CUSTODY["one"](rows, re.escape(required[0]))
    held, _ = CUSTODY["one"](rows, r"MELANIA_FRESH_BLACK_HELD .+")
    if not pos < early < held:
        raise ValueError("invalid test/hold order")
    if end:
        closed, _ = CUSTODY["one"](rows, re.escape(required[1]))
        restored, _ = CUSTODY["one"](rows, re.escape(required[2]))
        exitpos, _ = CUSTODY["one"](rows, r"MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0")
        if not held < closed < restored < exitpos:
            raise ValueError("invalid release/VT restoration/guest exit order")
    kept = {pos, early, held}
    if end:
        kept.update([closed, restored])
    if any(line.startswith("MELANIA_FRESH_BLACK_") and i not in kept for i, line in enumerate(rows)):
        raise ValueError("unexpected, malformed or duplicate fresh seat marker")
    width, height = BLACK["parse_held"](rows[held].encode(), card, ino)
    if end:
        data = (report / "fresh-black.ppm").read_bytes()
        BLACK["verify_ppm"](data, width, height)
        return hashlib.sha256(data).hexdigest()
    return width, height


def screendump(qmp, path):
    with socket.socket(socket.AF_UNIX) as sock:
        sock.settimeout(.75)
        sock.connect(str(qmp))
        with sock.makefile("rwb") as stream:
            if "QMP" not in json.loads(stream.readline()):
                raise ValueError("not exact private QMP")
            requests = [
                ("qmp_capabilities", {}),
                ("query-pci", {}),
                ("screendump", {"filename": str(path), "device": "melania-rebind-gpu", "head": 0, "format": "ppm"}),
            ]
            for name, args in requests:
                stream.write((json.dumps({"execute": name, "arguments": args, "id": name}) + "\n").encode())
                stream.flush()
                for _ in range(32):
                    reply = json.loads(stream.readline())
                    if reply.get("id") != name:
                        if "event" in reply:
                            continue
                        raise ValueError("unexpected QMP response")
                    if "return" not in reply:
                        raise ValueError(f"QMP refused exact {name}: {reply}")
                    if name == "query-pci":
                        CUSTODY["require_pci"](reply["return"])
                    break
                else:
                    raise ValueError("missing QMP response")


def live(report, qmp, barrier, max_seconds):
    end = time.monotonic() + max_seconds
    serial, capture = report / "serial.log", report / "fresh-black.ppm"
    with socket.socket(socket.AF_UNIX) as sock:
        while True:
            try:
                sock.connect(str(barrier))
                break
            except (FileNotFoundError, ConnectionRefusedError):
                if time.monotonic() >= end:
                    raise
                time.sleep(.025)
        CUSTODY["require_pci"](CUSTODY["qmp_inventory"](qmp))
        print("MELANIA_HOST_DRM_REBIND_QMP_EXACT_PCI=0000:00:05.0 1af4:1050", flush=True)
        sent = False
        while time.monotonic() < end:
            rows = list(CUSTODY["lines"](serial, live=True))
            if CUSTODY["ARM"] in rows and not sent:
                CUSTODY["one"](rows, re.escape(CUSTODY["ARM"]))
                sock.sendall(b"R")
                print(CUSTODY["TOKEN"], flush=True)
                sent = True
            if any(row.startswith("MELANIA_FRESH_BLACK_HELD ") for row in rows):
                if not sent or capture.exists():
                    raise ValueError("invalid fresh capture transaction")
                width, height = raster_receipt(report, rows)
                screendump(qmp, capture)
                data = capture.read_bytes()
                BLACK["verify_ppm"](data, width, height)
                digest = hashlib.sha256(data).hexdigest()
                print(f"MELANIA_HOST_FRESH_BLACK_QMP_HEAD=melania-rebind-gpu:0 SHA256={digest}", flush=True)
                sock.sendall(b"B")
                print(B, flush=True)
                return
            if any(row.startswith("MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=") for row in rows):
                raise ValueError("guest ended before positive held-proof capture")
            time.sleep(.015)
    raise TimeoutError("no scoped fresh black receipt")


def verify(report):
    custody_hash = CUSTODY["verify"](report)
    for name in ("serial.log", "host.log"):
        raw = (report / name).read_bytes()
        for row in raw.splitlines(keepends=True):
            if row.startswith((b"MELANIA_FRESH_BLACK_", b"MELANIA_HOST_FRESH_BLACK_")):
                if not row.endswith(b"\n") or any(c < 32 or c > 126 for c in row.rstrip(b"\r\n")):
                    raise ValueError("invalid fresh seat marker framing")
    raster_hash = raster_receipt(report, list(CUSTODY["lines"](report / "serial.log")), end=True)
    host = list(CUSTODY["lines"](report / "host.log"))
    token, _ = CUSTODY["one"](host, re.escape(CUSTODY["TOKEN"]))
    capture, (digest,) = CUSTODY["one"](host, CAPTURE)
    barrier, _ = CUSTODY["one"](host, re.escape(B))
    if not token < capture < barrier or digest != raster_hash:
        raise ValueError("invalid private capture/barrier order or altered raster")
    return custody_hash, raster_hash


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--report", type=Path, required=True)
    p.add_argument("--qmp", type=Path)
    p.add_argument("--barrier", type=Path)
    args = p.parse_args()
    if args.qmp and args.barrier:
        live(args.report, args.qmp, args.barrier, 1200)
    elif args.qmp or args.barrier:
        p.error("requires both private sockets")
    else:
        custody_hash, raster_hash = verify(args.report)
        print(f"MELANIA_HOST_FRESH_BLACK_VERIFIED serial={custody_hash} ppm={raster_hash}")
