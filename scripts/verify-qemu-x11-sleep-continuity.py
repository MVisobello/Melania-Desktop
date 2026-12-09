#!/usr/bin/env python3
"""Audit the exact X11 diagnostic's archived serial and independent QMP PPMs."""
import argparse
import hashlib
from pathlib import Path
import runpy
import re

WAKE = runpy.run_path(str(Path(__file__).with_name("wake-qemu-native-sleep.py")))
QMP_REQUIRED = (
    "MELANIA_QEMU_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true",
    "MELANIA_QEMU_ACPI_S3_SUSPENDED=true",
    "MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true",
    "MELANIA_QEMU_DUAL_PROTECTED_CRTC_QMP_ALL_BLACK=true",
    "MELANIA_QEMU_X11_RETAINED_PIXELS_BOTH_HEADS_UNCHANGED=true",
    "MELANIA_QEMU_DUAL_REPLAY_CRTC_WINDOWS_VERIFIED=true",
    "MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true",
    "MELANIA_QEMU_X11_FRESH_RIGHT_AND_UNCHANGED_LEFT=true",
)


def evidence_lines(path):
    """Preserve raw serial noise; only complete ASCII records are receipts."""
    # Console producers can interleave in the middle of a UTF-8 glyph. Never
    # delete a bad byte or let a Unicode line separator create a new record.
    pieces = path.read_bytes().split(b"\n")
    for index, chunk in enumerate(pieces):
        terminated = index < len(pieces) - 1
        line = chunk.removesuffix(b"\r") if terminated else chunk
        if line.startswith(b"MELANIA_") and (
                not terminated or any(c < 32 or c > 126 for c in line)):
            raise ValueError(f"{path.name}:{index + 1}: malformed evidence marker")
        yield line.decode("utf-8", errors="surrogateescape")


def verify_qmp(lines):
    last = -1
    for expected in QMP_REQUIRED:
        positions = [i for i, line in enumerate(lines) if line == expected]
        if len(positions) != 1 or positions[0] <= last:
            raise ValueError(f"QMP marker missing, repeated or out of order: {expected}")
        last = positions[0]


def verify_captures(report):
    hashes = {}
    for head, size in enumerate(((1280, 800), (1024, 768))):
        def read(stage):
            name = f"{stage}-{head}.ppm"
            data = (report / name).read_bytes()
            hashes[name] = hashlib.sha256(data).hexdigest()
            return data
        original = read("x11-presleep")
        WAKE["require_x11_original_ppm"](original, head)
        WAKE["require_all_black_ppm"](read("dual-protected-wake"), size)
        replay = read("dual-scene-wake")
        if original != replay:
            raise ValueError(f"head {head}: original and retained replay differ")
        fresh = read("x11-redraw-wake")
        if head:
            WAKE["require_x11_fresh_right"](replay, fresh)
        elif fresh != replay:
            raise ValueError("the left scanout changed during the X11 F9 redraw")
    return hashes


def verify_gtk_identity(serial):
    records = []
    for phase in ("BEFORE", "AFTER"):
        native = [m.groups() for line in serial if (m := re.fullmatch(
            rf"MELANIA_NATIVE_X11_SLEEP_{phase} gtk=([1-9][0-9]*) "
            r"gtk_start=([1-9][0-9]*) xid=(0x[1-9a-f][0-9a-f]*) "
            r"xwayland=([1-9][0-9]*) xwayland_start=([1-9][0-9]*)", line))]
        gtk = [m.groups() for line in serial if (m := re.fullmatch(
            rf"MELANIA_QEMU_X11_CONTINUITY_{phase} role=X11 pid=([1-9][0-9]*) "
            r"start=([1-9][0-9]*) xid=(0x[1-9a-f][0-9a-f]*) size=280x180", line))]
        if len(gtk) != 1 or len(native) != 1 or gtk[0] != native[0][:3]:
            raise ValueError(f"{phase}: GTK round-trip does not match the compositor's pinned X11 client")
        records.append(native[0])
    if records[0] != records[1]:
        raise ValueError("the original X11 client or XWayland server changed")


def verify_report(report, revision):
    if (report / "checkout-sha.txt").read_text().strip() != revision:
        raise ValueError("artifact was not produced from the expected checkout")
    serial = list(evidence_lines(report / "serial.normalized.log"))
    if not WAKE["guest_receipt_complete"](
            serial, require_dual_retained=True, require_dual_pam=True,
            require_dual_replay=True, require_dual_x11_identity=True,
            require_dual_x11_replay=True, require_dual_x11_redraw=True):
        raise ValueError("missing protected original-client S3/F9 guest receipt")
    verify_gtk_identity(serial)
    verify_qmp(list(evidence_lines(report / "qmp-wake.log")))
    return verify_captures(report)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--expected-revision", required=True)
    args = parser.parse_args()
    for name, digest in sorted(verify_report(args.report, args.expected_revision).items()):
        print(f"{digest}  {name}")


if __name__ == "__main__":
    main()
