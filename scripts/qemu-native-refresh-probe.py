#!/usr/bin/env python3
"""Read-only inventory/readback for the isolated stock QEMU 1024x768 rate probe.

The real test must first pass this before submitting any mode request. Two
separate QEMU runs do not establish that one connector offered both modes.
"""
import argparse
import ctypes as C
import json
import os
from pathlib import Path
import stat

U, H, I = C.c_uint32, C.c_uint16, C.c_int
BASELINE, TRIAL = 74993, 60004
EXPECTED_CLOCK_TOTALS = {BASELINE: (82290, 1382, 794), TRIAL: (65000, 1344, 806)}
OPT_IN = "MELANIA_QEMU_NATIVE_REFRESH_PROBE"
DUAL_OPT_IN = "MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY"


class Mode(C.Structure):
    _fields_ = [
        ("clock", U),
        *((name, H) for name in (
            "hdisplay", "hsync_start", "hsync_end", "htotal", "hskew",
            "vdisplay", "vsync_start", "vsync_end", "vtotal", "vscan",
        )),
        ("vrefresh", U), ("flags", U), ("type", U), ("name", C.c_char * 32),
    ]


class Connector(C.Structure):
    _fields_ = [
        ("id", U), ("encoder", U), ("kind", U), ("kind_id", U),
        ("connection", I), ("mm_width", U), ("mm_height", U), ("subpixel", I),
        ("count_modes", I), ("modes", C.POINTER(Mode)),
        ("count_props", I), ("props", C.POINTER(U)), ("prop_values", C.POINTER(C.c_uint64)),
        ("count_encoders", I), ("encoders", C.POINTER(U)),
    ]


class Encoder(C.Structure):
    _fields_ = [(name, U) for name in ("id", "kind", "crtc", "possible_crtcs", "possible_clones")]


class Crtc(C.Structure):
    _fields_ = [(name, U) for name in ("id", "fb", "x", "y", "width", "height")] + [
        ("valid", I), ("mode", Mode), ("gamma_size", I),
    ]


def fingerprint(mode):
    # type/preferred/name and rounded C vrefresh are not timing authority.
    names = [name for name, _ in Mode._fields_ if name not in ("type", "name", "vrefresh")]
    return {name: getattr(mode, name) for name in names}


def timing(mode, dimensions=(1024, 768)):
    if (mode.hdisplay, mode.vdisplay) != dimensions:
        raise ValueError("unexpected physical mode size")
    if mode.flags & ((1 << 4) | (1 << 5)) or mode.vscan > 1:
        raise ValueError("expected progressive DMT/virtual timing")
    if not (dimensions[0] < mode.hsync_start < mode.hsync_end < mode.htotal and
            dimensions[1] < mode.vsync_start < mode.vsync_end < mode.vtotal and mode.clock):
        raise ValueError("invalid active timing")
    count = mode.htotal * mode.vtotal
    return (mode.clock * 1_000_000 + count // 2) // count


def select(modes, current, expected):
    options = {rate: [] for rate in EXPECTED_CLOCK_TOTALS}
    for mode in modes:
        if (mode.hdisplay, mode.vdisplay) != (1024, 768):
            continue
        rate = timing(mode)
        if rate in options:
            options[rate].append(mode)
    for rate, selected in options.items():
        if len(selected) != 1:
            raise ValueError(f"real connector must offer one unambiguous exact {rate} mHz row")
        mode = selected[0]
        if (mode.clock, mode.htotal, mode.vtotal) != EXPECTED_CLOCK_TOTALS[rate]:
            raise ValueError(f"clock/blanking do not match the independent {rate} mHz fixture")
    if timing(current) != expected or fingerprint(current) != fingerprint(options[expected][0]):
        raise ValueError("current CRTC timing does not match the exact expected offered row")
    return {rate: fingerprint(items[0]) for rate, items in options.items()}


def guest_connector(output_number=1):
    if os.environ.get(OPT_IN) != "YES_DISPOSABLE_QEMU" or os.geteuid() != 0:
        raise ValueError("explicit root disposable-QEMU opt-in required")
    dmi = Path("/sys/class/dmi/id")
    vendor = (dmi / "sys_vendor").read_text().strip()
    model = (dmi / "product_name").read_text().strip()
    if not any(marker in f"{vendor} {model}" for marker in ("QEMU", "Bochs", "KVM")):
        raise ValueError("explicit QEMU DMI required")
    sys_card = Path("/sys/class/drm/card0")
    device = sys_card / "device"
    if not any(path.is_symlink() and path.resolve(strict=True).name == "virtio_gpu"
               for path in (device / "driver", *device.glob("virtio*/driver"))):
        raise ValueError("expected the guest virtio_gpu")
    output = Path(f"/sys/class/drm/card0-Virtual-{output_number}")
    if ((output / "status").read_text().strip() != "connected" or
            (output / "enabled").read_text().strip() != "enabled"):
        raise ValueError(f"stock Virtual-{output_number} must already be connected and active")
    major, minor = map(int, (sys_card / "dev").read_text().strip().split(":"))
    return int((output / "connector_id").read_text()), os.makedev(major, minor)


def read(fd, connector_id, expected, *, output_number=1, dimensions=(1024, 768), select_rows=select):
    lib = C.CDLL("libdrm.so.2", use_errno=True)
    owned = []

    def get(label, arguments, structure, value):
        obtain = getattr(lib, "drmModeGet" + label)
        obtain.argtypes, obtain.restype = [I, U], C.POINTER(structure)
        item = obtain(*arguments)
        if not item:
            raise OSError(C.get_errno(), "KMS readback not available for " + label)
        release = getattr(lib, "drmModeFree" + value)
        release.argtypes, release.restype = [C.POINTER(structure)], None
        owned.append((release, item))
        return item.contents

    try:
        # Current avoids the connector-probe variant of GETCONNECTOR. No
        # SETCRTC, DRM master request, atomic commit or test-only is issued.
        conn = get("ConnectorCurrent", (fd, connector_id), Connector, "Connector")
        if ((conn.id, conn.kind, conn.kind_id, conn.connection) != (connector_id, 15, output_number, 1)
                or not conn.encoder or not 1 <= conn.count_modes <= 512 or not conn.modes):
            raise ValueError("expected exact stock virtio DRM connector and mode list")
        enc = get("Encoder", (fd, conn.encoder), Encoder, "Encoder")
        if enc.id != conn.encoder or not enc.crtc:
            raise ValueError("offered timings lack a matching active encoder")
        crtc = get("Crtc", (fd, enc.crtc), Crtc, "Crtc")
        if (crtc.id != enc.crtc or crtc.valid != 1 or not crtc.fb or
                (crtc.x, crtc.y, crtc.width, crtc.height) != (0, 0, *dimensions)):
            raise ValueError("expected active framebuffer at exact connector/CRTC dimensions")
        exact_rows = select_rows((conn.modes[i] for i in range(conn.count_modes)), crtc.mode, expected)
        return dict(connector=conn.id, encoder=enc.id, crtc=crtc.id, framebuffer=crtc.fb,
                    refresh_millihz=expected, rows=exact_rows)
    finally:
        for release, item in reversed(owned):
            release(item)


def stable_dual(before, after):
    if before != after:
        raise ValueError("dual-head route, timing or framebuffer changed during inventory")
    for field in ("connector", "encoder", "crtc", "framebuffer"):
        if before[0][field] == before[1][field]:
            raise ValueError(f"dual-head inventory did not prove distinct {field} identities")
    return before


def select_left(modes, current, expected):
    dims = (1280, 800)
    if timing(current, dims) != expected:
        raise ValueError("Virtual-1 lost its independently proven boot timing")
    exact = fingerprint(current)
    if sum(fingerprint(mode) == exact for mode in modes) != 1:
        raise ValueError("Virtual-1 current full timing is not uniquely advertised")
    return {expected: exact}


def select_right(modes, current, expected):
    by_rate = {}
    for mode in modes:
        if (mode.hdisplay, mode.vdisplay) == (1024, 768):
            by_rate.setdefault(timing(mode), []).append(fingerprint(mode))
    if (timing(current) != expected or
            by_rate.get(expected) != [fingerprint(current)] or
            (current.clock, current.htotal, current.vtotal) != EXPECTED_CLOCK_TOTALS[expected]):
        raise ValueError("Virtual-2 current full timing is not the unique exact 60004 mHz row")
    offered = by_rate.get(74993, [])
    if not offered:
        result = "absent_exact_pair"
    elif len(offered) == 1 and tuple(offered[0][field] for field in ("clock","htotal","vtotal")) == EXPECTED_CLOCK_TOTALS[74993]:
        result = "eligible_exact_pair"
    else:
        raise ValueError("Virtual-2 74993 mHz label is ambiguous or has different raw clock/blanking")
    return dict(result=result, offered=by_rate)

def scan_dual():
    if os.environ.get(DUAL_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit stock dual-head inventory opt-in required")
    left, dev = guest_connector(1)
    right, right_dev = guest_connector(2)
    if dev != right_dev or left == right:
        raise ValueError("expected distinct virtual connectors on the same DRM device")
    fd = os.open("/dev/dri/card0", os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        info = os.fstat(fd)
        if not stat.S_ISCHR(info.st_mode) or info.st_rdev != dev:
            raise ValueError("DRM device disagrees with sysfs")
        def left_row():
            return read(fd, left, 74994, dimensions=(1280, 800), select_rows=select_left)
        def right_row():
            return read(fd, right, 60004, output_number=2, select_rows=select_right)

        # Interleave two independent snapshots across the same device.
        first = (left_row(), right_row())
        second_right = right_row()
        second = (left_row(), second_right)
        primary, secondary = stable_dual(first, second)
        if guest_connector(1) != (left, dev) or guest_connector(2) != (right, dev):
            raise ValueError("dual sysfs connector identity changed during inventory")
    finally:
        os.close(fd)
    return dict(device=dev, left=primary, right=secondary)

def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action=parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--phase", choices=("baseline", "candidate", "restored"))
    action.add_argument("--dual-secondary-capability", action="store_true")
    args = parser.parse_args()
    if args.dual_secondary_capability:
        try:
            proof=scan_dual()
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU dual refresh capability refused: {err}\n")
        print("MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY=" + json.dumps(proof,sort_keys=True))
        return
    phase = args.phase
    expected = TRIAL if phase == "candidate" else BASELINE
    try:
        connector, device = guest_connector()
        descriptor = os.open("/dev/dri/card0", os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
        try:
            dev = os.fstat(descriptor)
            if not stat.S_ISCHR(dev.st_mode) or dev.st_rdev != device:
                raise ValueError("DRM device disagrees with sysfs")
            first = read(descriptor, connector, expected)
            second = read(descriptor, connector, expected)
            if first != second or guest_connector() != (connector, device):
                raise ValueError("non-stable connector/CRTC/mode/front readback")
        finally:
            os.close(descriptor)
    except (OSError, ValueError) as err:
        parser.exit(1, f"QEMU refresh observation failed: {err}\n")
    print("MELANIA_QEMU_NATIVE_REFRESH_CRTC=" +
          json.dumps(dict(phase=phase, device=device, **first), sort_keys=True))


if __name__ == "__main__":
    main()
