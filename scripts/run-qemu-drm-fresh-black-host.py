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
ALT = runpy.run_path(str(BASE / "check-qemu-noble-alt-renderer-loader.py"))
YS = "MELANIA_FRESH_BLACK_PRIVATE_SEAT_AND_VT_RESTORED=true"
PRIMARY = (r"MELANIA_FRESH_BLACK_PRIMARY card=(card(?:0|[1-9][0-9]?)) "
           r"node_inode=([1-9][0-9]*) sysfs_inode=([1-9][0-9]*) vt=8")
CAPTURE = r"MELANIA_HOST_FRESH_BLACK_QMP_HEAD=melania-rebind-gpu:0 SHA256=([0-9a-f]{64})"
B = "MELANIA_HOST_FRESH_BLACK_PRIVATE_B_SENT=true"
RENDER_PREFIX = "MELANIA_FRESH_RENDERER_"
RENDER_HOST_PREFIX = "MELANIA_HOST_FRESH_RENDERER_"
RENDER_CAPTURE = r"MELANIA_HOST_FRESH_RENDERER_QMP_HEAD=melania-rebind-gpu:0 SHA256=([0-9a-f]{64})"
RENDER_ACK = "MELANIA_HOST_FRESH_RENDERER_PRIVATE_G_SENT=true"
ALT_G_DRAINED = "MELANIA_HOST_NOBLE_ALT_RENDERER_BARRIER_RELEASED_AFTER_GUEST_CLOSE=true"
RENDER_MODE = b"YES_DISPOSABLE_QEMU\n"
MESA_SHA = "93dfc20b421e207df641426444503fcd20e56019ae6cde5c600608fd45e276ca"
MESA_PLAN_SHA = "54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7"
MESA_GUEST = "MELANIA_QEMU_DRM_REBIND_MESA_PAYLOAD_SHA256=" + MESA_SHA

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


def renderer_enabled(report):
    profile = report / "renderer-profile.txt"
    if not profile.exists():
        return False
    mode=profile.read_bytes()
    if mode==ALT["REPORT"]:
        if not (report/"direct-boot.sha256").is_file() or (
                report/"noble-alt-loader-prerequisite.txt").read_bytes()!=ALT["ADMITTED"]:
            raise ValueError("alternate renderer requires the exact actual positive .5 loader prerequisite")
        return True
    if mode != RENDER_MODE or not (report / "direct-boot.sha256").is_file():
        raise ValueError("renderer mode requires exact independently pinned clean boot")
    expected = f"{MESA_SHA}  mesa-additions.tar\n{MESA_PLAN_SHA}  mesa-plan.json\n"
    if (report / "mesa-payload.sha256").read_text() != expected or not (
            report / "mesa-host-preflight.txt").read_text().endswith(
                "Validation mode: static + signed base ABI loader paths\n"):
        raise ValueError("renderer mode requires compiled exact Mesa bundle/ABI preflight records")
    return True


def verify_renderer_payload_guest(rows,report=None):
    alt=report is not None and (report/"renderer-profile.txt").read_bytes()==ALT["REPORT"]
    required=(MESA_GUEST if not alt else "MELANIA_QEMU_DRM_REBIND_MESA_PAYLOAD_SHA256="+ALT["BUNDLE"])
    witness, _ = CUSTODY["one"](rows, re.escape(required))
    armed, _ = CUSTODY["one"](rows, re.escape(CUSTODY["ARM"]))
    prior, _ = CUSTODY["one"](rows, r"MELANIA_QEMU_DRM_REBIND_PARENT phase=before dev=[1-9][0-9]* inode=[1-9][0-9]*")
    if not armed < witness < prior:
        raise ValueError("Mesa payload not verified before driver custody")
    if alt:
        check, _=CUSTODY["one"](rows,re.escape(ALT["GUEST_MARKER"]))
        if not armed < check < witness or sum(x.startswith("MELANIA_NOBLE_ALT_RENDERER_GUEST_LOADER_POLICY=") for x in rows)!=1:
            raise ValueError("alternate guest loader was not proved pre-custody")
    if sum(line.startswith("MELANIA_QEMU_DRM_REBIND_MESA_PAYLOAD_SHA256=") for line in rows) != 1:
        raise ValueError("ambiguous Mesa payload guest witness")


def verify_alt_console(rows):
    prefix="MELANIA_NOBLE_ALT_RENDERER_OUTER_CONSOLE"
    before,(old,)=CUSTODY["one"](rows,rf"{prefix} phase=before vt=([1-9][0-9]?)")
    after,(new,)=CUSTODY["one"](rows,rf"{prefix} phase=after vt=([1-9][0-9]?) primary_owners=0 seat_socket=absent")
    arm,_=CUSTODY["one"](rows,re.escape(CUSTODY["ARM"]))
    restored,_=CUSTODY["one"](rows,re.escape(YS))
    exitpos,_=CUSTODY["one"](rows,r"MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0")
    if not (before<arm<restored<after<exitpos and old==new and 1<=int(old)<64 and old!="8"
            and sum(x.startswith(prefix) for x in rows)==2):
        raise ValueError("independent original console restoration was not proved")


def renderer_receipt(report, rows, end=False):
    pos, card, inode = selected(rows)
    verify_direct_boot(report, rows, pos)
    base_held, _ = CUSTODY["one"](rows, r"MELANIA_FRESH_BLACK_HELD .+")
    upper = CUSTODY["one"](rows, r"MELANIA_FRESH_RENDERER_DRIVER_HEX=([0-9a-f]{2,320})")
    driver, (driver_hex,) = upper
    if len(driver_hex) % 2:
        raise ValueError("malformed renderer identification")
    tested, _ = CUSTODY["one"](rows, r"MELANIA_FRESH_RENDERER_TEST_ONLY_UNCHANGED=true")
    second, (prior, restored_card, details) = CUSTODY["one"](
        rows, r"MELANIA_FRESH_RENDERER_HELD previous_fb=([1-9][0-9]*) card=(card[0-9]+) (.+)")
    if not pos < base_held < driver < tested < second:
        raise ValueError("second renderer was not independently sequenced")
    canonical = f"MELANIA_FRESH_BLACK_HELD card={restored_card} {details}".encode()
    wh = BLACK["parse_held"](canonical, card, inode)
    original = BLACK["HELD"].fullmatch(rows[base_held].encode()).groups()
    new = BLACK["HELD"].fullmatch(canonical).groups()
    if original[:-3] != new[:-3] or original[-2:] != new[-2:] or int(prior) != int(original[-3]) or new[-3] == original[-3]:
        raise ValueError("renderer reused predecessor FB or changed the KMS route")
    keep = {driver, tested, second}
    if end:
        rollback, _ = CUSTODY["one"](rows, r"MELANIA_FRESH_RENDERER_BASELINE_RESTORED=true")
        closed, _ = CUSTODY["one"](rows, re.escape(BLACK["CLOSED"].decode()))
        if not second < rollback < closed:
            raise ValueError("second-frame rollback/close receipt out of order")
        keep.add(rollback)
    if any(row.startswith(RENDER_PREFIX) and i not in keep for i, row in enumerate(rows)):
        raise ValueError("malformed or unexpected second renderer receipt")
    return wh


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


def await_alt_renderer_release(report, serial, end):
    # A successful sendall does not mean the virtio guest consumed G.
    # Closing the chardev early adds POLLHUP even when a byte is readable.
    # Keep the existing private socket alive, with no second write or new
    # authority, until the helper proves successful post-G rollback/close.
    closed=BLACK["CLOSED"].decode()
    while time.monotonic()<end:
        rows=list(CUSTODY["lines"](serial,live=True))
        if closed in rows:
            renderer_receipt(report,rows,end=True)
            return
        if any(row.startswith("MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=") for row in rows):
            raise ValueError("guest ended before confirmed G consumption and lease close")
        time.sleep(.015)
    raise TimeoutError("no scoped renderer release after G")


def live(report, qmp, barrier, max_seconds):
    end = time.monotonic() + max_seconds
    serial, capture = report / "serial.log", report / "fresh-black.ppm"
    second = report / "fresh-renderer.ppm"
    renderer = renderer_enabled(report)
    alt = renderer and (report / "renderer-profile.txt").read_bytes()==ALT["REPORT"]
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
        sent = first_captured = False
        while time.monotonic() < end:
            rows = list(CUSTODY["lines"](serial, live=True))
            if CUSTODY["ARM"] in rows and not sent:
                CUSTODY["one"](rows, re.escape(CUSTODY["ARM"]))
                sock.sendall(b"R")
                print(CUSTODY["TOKEN"], flush=True)
                sent = True
            if not first_captured and any(row.startswith("MELANIA_FRESH_BLACK_HELD ") for row in rows):
                if not sent or capture.exists() or any(row.startswith(RENDER_PREFIX) for row in rows):
                    raise ValueError("invalid fresh capture transaction")
                width, height = raster_receipt(report, rows)
                if renderer:
                    verify_renderer_payload_guest(rows,report)
                screendump(qmp, capture)
                data = capture.read_bytes()
                BLACK["verify_ppm"](data, width, height)
                digest = hashlib.sha256(data).hexdigest()
                print(f"MELANIA_HOST_FRESH_BLACK_QMP_HEAD=melania-rebind-gpu:0 SHA256={digest}", flush=True)
                sock.sendall(b"B")
                print(B, flush=True)
                first_captured = True
                if not renderer:
                    return
            if renderer and any(row.startswith("MELANIA_FRESH_RENDERER_HELD ") for row in rows):
                if not first_captured or second.exists():
                    raise ValueError("invalid second capture transaction")
                wh = renderer_receipt(report, rows)
                screendump(qmp, second)
                rgb = second.read_bytes()
                BLACK["verify_ppm"](rgb, *wh)
                digest = hashlib.sha256(rgb).hexdigest()
                print(f"MELANIA_HOST_FRESH_RENDERER_QMP_HEAD=melania-rebind-gpu:0 SHA256={digest}", flush=True)
                sock.sendall(b"G")
                print(RENDER_ACK, flush=True)
                if alt:
                    await_alt_renderer_release(report,serial,end)
                    print(ALT_G_DRAINED,flush=True)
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
            if row.startswith((b"MELANIA_FRESH_BLACK_", b"MELANIA_HOST_FRESH_BLACK_",
                               RENDER_PREFIX.encode(), RENDER_HOST_PREFIX.encode(),b"MELANIA_NOBLE_ALT_RENDERER_")):
                if not row.endswith(b"\n") or any(c < 32 or c > 126 for c in row.rstrip(b"\r\n")):
                    raise ValueError("invalid fresh seat marker framing")
    raster_hash = raster_receipt(report, list(CUSTODY["lines"](report / "serial.log")), end=True)
    host = list(CUSTODY["lines"](report / "host.log"))
    token, _ = CUSTODY["one"](host, re.escape(CUSTODY["TOKEN"]))
    capture, (digest,) = CUSTODY["one"](host, CAPTURE)
    barrier, _ = CUSTODY["one"](host, re.escape(B))
    if not token < capture < barrier or digest != raster_hash:
        raise ValueError("invalid private capture/barrier order or altered raster")
    guest = list(CUSTODY["lines"](report / "serial.log"))
    renderer_path = report / "fresh-renderer.ppm"
    if renderer_enabled(report):
        verify_renderer_payload_guest(guest,report)
        alt=(report/"renderer-profile.txt").read_bytes()==ALT["REPORT"]
        if alt:
            verify_alt_console(guest)
        wh = renderer_receipt(report, guest, end=True)
        raster = renderer_path.read_bytes()
        BLACK["verify_ppm"](raster, *wh)
        renderer_capture, (r_digest,) = CUSTODY["one"](host, RENDER_CAPTURE)
        renderer_ack, _ = CUSTODY["one"](host, re.escape(RENDER_ACK))
        if not barrier < renderer_capture < renderer_ack or hashlib.sha256(raster).hexdigest() != r_digest:
            raise ValueError("wrong second capture barrier order or hash")
        if alt:
            drained,_=CUSTODY["one"](host,re.escape(ALT_G_DRAINED))
            if drained<=renderer_ack:
                raise ValueError("alternate private barrier released before G")
        if any(row.startswith(RENDER_HOST_PREFIX) and i not in {renderer_capture,renderer_ack}
               for i,row in enumerate(host)):
            raise ValueError("unexpected additional second host receipt")
    elif renderer_path.exists() or any(row.startswith((RENDER_PREFIX, "MELANIA_QEMU_DRM_REBIND_MESA_PAYLOAD_SHA256=")) for row in guest) or any(
            row.startswith(RENDER_HOST_PREFIX) for row in host):
        raise ValueError("renderer record outside authorized scope")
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
