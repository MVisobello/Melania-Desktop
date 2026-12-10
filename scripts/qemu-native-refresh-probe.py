#!/usr/bin/env python3
"""Read-only inventory/readback for the isolated stock QEMU 1024x768 rate probe.

The real test must first pass this before submitting any mode request. Two
separate QEMU runs do not establish that one connector offered both modes.
"""
import argparse
import ctypes as C
import json
import os
import re
from pathlib import Path
import stat
import sys

U, H, I = C.c_uint32, C.c_uint16, C.c_int
BASELINE, TRIAL = 74993, 60004
EXPECTED_CLOCK_TOTALS = {BASELINE: (82290, 1382, 794), TRIAL: (65000, 1344, 806)}
EXPECTED_FULL_RIGHT = {
    rate: dict(clock=clock, flags=10, hdisplay=1024, hskew=0, hsync_end=he,
               hsync_start=hs, htotal=ht, vdisplay=768, vscan=0, vsync_end=ve,
               vsync_start=771, vtotal=vt)
    for rate, (clock, ht, vt), hs, he, ve in (
        (60004, EXPECTED_CLOCK_TOTALS[60004], 1048, 1184, 777),
        (74993, EXPECTED_CLOCK_TOTALS[74993], 1280, 1310, 774))
}
OPT_IN = "MELANIA_QEMU_NATIVE_REFRESH_PROBE"
OFFERS_OPT_IN = "MELANIA_QEMU_DUAL_REFRESH_KERNEL_OFFERS"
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
                    refresh_millihz=timing(crtc.mode,dimensions), rows=exact_rows)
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
    if expected not in (60004,74993) or timing(current)!=expected or by_rate.get(expected)!=[fingerprint(current)]:
        raise ValueError("Virtual-2 current full timing is not the unique exact expected row")
    origin = by_rate.get(60004,[])
    if len(origin)!=1 or tuple(origin[0][field] for field in ("clock","htotal","vtotal")) != EXPECTED_CLOCK_TOTALS[60004]:
        raise ValueError("Virtual-2 does not offer its original exact 60004 mHz DMT row")
    offered = by_rate.get(74993, [])
    if not offered:
        result = "absent_exact_pair"
    elif len(offered) == 1 and tuple(offered[0][field] for field in ("clock","htotal","vtotal")) == EXPECTED_CLOCK_TOTALS[74993]:
        result = "eligible_exact_pair"
    else:
        raise ValueError("Virtual-2 74993 mHz label is ambiguous or has different raw clock/blanking")
    return dict(result=result, offered=by_rate)

def scan_dual(edid=False, *, exact_active=False, active_rate=60004):
    if os.environ.get(DUAL_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit stock dual-head inventory opt-in required")
    if active_rate not in (60004,74993) or (active_rate!=60004 and (not exact_active or
        os.environ.get("MELANIA_QEMU_ACTIVE_SELECTED_RATE_CAPTURE")!="YES_DISPOSABLE_QEMU")):
        raise ValueError("nonbaseline active rate requires explicit selected-retained capture scope")
    if exact_active and os.environ.get(OFFERS_OPT_IN)!="YES_DISPOSABLE_QEMU":
        raise ValueError("explicit kernel-offers active scope required")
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
        def edid_rows(modes,current,_):
            rows=select_right(modes,current,timing(current))
            if exact_active:
                validate_kernel_offers(rows["offered"],True)
                if timing(current)!=active_rate:
                    raise ValueError("actual right KMS rate is not the requested full timing")
            if rows["result"]!="eligible_exact_pair":
                raise ValueError("QEMU right EDID did not produce both actual offered kernel mode rows")
            return rows

        def right_row():
            return read(fd, right, active_rate, output_number=2, select_rows=edid_rows if edid or exact_active else select_right)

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

def validate_secondary_edid(raw):
    """QEMU-generated base EDID: precise detailed mode + VESA established DMT."""
    if (len(raw) < 128 or len(raw) != (raw[126] + 1) * 128 or
            raw[:8] != bytes.fromhex("00ffffffffffff00") or
            any(sum(raw[i:i + 128]) % 256 for i in range(0,len(raw),128)) or
            not raw[36] & 8):
        raise ValueError("right EDID lacks valid checksums or DMT 1024x768@60")
    exact = []
    for i in range(54,126,18):
        d = raw[i:i + 18]
        width = d[2] | ((d[4] >> 4) << 8)
        height = d[5] | ((d[7] >> 4) << 8)
        hblank = d[3] | ((d[4] & 15) << 8)
        vblank = d[6] | ((d[7] & 15) << 8)
        if (width,height,hblank,vblank,int.from_bytes(d[:2],"little")) == (1024,768,358,26,8229):
            exact.append(d)
    if len(exact) != 1:
        raise ValueError("right EDID does not contain one exact 74993 mHz detailed descriptor")


def is_card_hotplug(data, sender_port, devpath):
    parts=data.split(b"\0")
    return (sender_port==0 and bool(parts) and parts[0]==b"change@"+devpath and
            {b"ACTION=change", b"SUBSYSTEM=drm", b"HOTPLUG=1",b"DEVPATH="+devpath}.issubset(parts))


def observe_secondary_notification(left_hash, *, reset=False):
    import hashlib
    import socket
    import time
    guest_connector(1)
    if os.environ.get(DUAL_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit stock dual-head EDID observation opt-in required")
    if reset and os.environ.get(OFFERS_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit kernel-offers reset scope required")
    base = Path("/sys/class/drm")
    devpath = b"/" + os.fsencode((base / "card0").resolve(strict=True).relative_to("/sys"))
    deadline = time.monotonic() + 10
    with socket.socket(socket.AF_NETLINK,socket.SOCK_DGRAM,15) as events:
        events.bind((0,1))
        events.settimeout(0.1)
        print("MELANIA_QEMU_VIRTUAL_EDID_REQUEST_" + ("RESET" if reset else "RIGHT") + "=true",flush=True)
        while time.monotonic() < deadline:
            if hashlib.sha256((base/"card0-Virtual-1"/"edid").read_bytes()).hexdigest()!=left_hash:
                raise ValueError("Virtual-1 EDID changed during Virtual-2 negotiation")
            try:
                payload, (port, _) = events.recvfrom(8192)
            except TimeoutError:
                continue
            if is_card_hotplug(payload,port,devpath):
                print("MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_" + ("RESET_" if reset else "") + "HOTPLUG=true",flush=True)
                return
    raise ValueError("no pinned kernel DRM card hotplug while Virtual-2 was forced closed")


def verify_secondary_edid(left_hash, right_hash):
    import hashlib
    import time
    if os.environ.get(DUAL_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit stock dual-head EDID observation opt-in required")
    left, dev = guest_connector(1)
    right_path = Path("/sys/class/drm/card0-Virtual-2")
    left_path = Path("/sys/class/drm/card0-Virtual-1")
    deadline=time.monotonic()+3
    reason="right raw EDID absent or unchanged after unowned reprobe"
    while time.monotonic()<deadline:
        if hashlib.sha256((left_path/"edid").read_bytes()).hexdigest()!=left_hash:
            raise ValueError("Virtual-1 EDID changed after Virtual-2 reprobe")
        if ((right_path/"enabled").read_text().strip()!="disabled" or
                (right_path/"status").read_text().strip()!="connected"):
            raise ValueError("Virtual-2 became owned during the right EDID read")
        raw=(right_path/"edid").read_bytes()
        digest=hashlib.sha256(raw).hexdigest()
        if digest!=right_hash and raw:
            try:
                validate_secondary_edid(raw)
            except ValueError as error:
                reason=str(error)
            else:
                if raw==(right_path/"edid").read_bytes() and guest_connector(1)==(left,dev):
                    print("MELANIA_QEMU_VIRTUAL_EDID_RIGHT_RAW_SHA256="+digest,flush=True)
                    return
        time.sleep(0.05)
    raise ValueError(reason)

def validate_unowned_right(connection, encoder, connector, output_id, expected_connected):
    if (connection, encoder, connector, output_id) != (1 if expected_connected else 2,0,15,2):
        raise ValueError(f"Virtual-2 must be unowned; DRM connection={connection} encoder={encoder}")


def right_exact_offers(connector):
    if not 1<=connector.count_modes<=512 or not connector.modes:
        raise ValueError("no bounded right GETCONNECTOR inventory after unowned reprobe")
    offers={}
    for i in range(connector.count_modes):
        mode=connector.modes[i]
        if (mode.hdisplay,mode.vdisplay)==(1024,768):
            offers.setdefault(timing(mode),[]).append(fingerprint(mode))
    return offers

def validate_kernel_offers(offers, paired):
    expected = {60004,74993} if paired else {60004}
    if set(offers) != expected:
        raise ValueError("unexpected exact 1024x768 kernel rate catalogue")
    for rate in expected:
        rows=offers[rate]
        if len(rows)!=1 or rows[0]!=EXPECTED_FULL_RIGHT[rate]:
            raise ValueError(f"nonunique or different full kernel timing for {rate} mHz")


def edid_ownership_boundary(stage, *, kernel_offers=False):
    if os.environ.get(DUAL_OPT_IN) != "YES_DISPOSABLE_QEMU":
        raise ValueError("explicit stock dual-head EDID observation opt-in required")
    left, dev = guest_connector(1)
    right_path = Path("/sys/class/drm/card0-Virtual-2")
    right = int((right_path / "connector_id").read_text())
    expected_connected = stage == "open"
    lib = C.CDLL("libdrm.so.2", use_errno=True)
    lib.drmModeGetConnectorCurrent.argtypes = [I,U]
    lib.drmModeGetConnectorCurrent.restype = C.POINTER(Connector)
    lib.drmModeFreeConnector.argtypes = [C.POINTER(Connector)]
    lib.drmModeFreeConnector.restype = None
    fd = os.open("/dev/dri/card0", os.O_RDONLY | os.O_CLOEXEC | os.O_NOFOLLOW)
    try:
        info=os.fstat(fd)
        if not stat.S_ISCHR(info.st_mode) or info.st_rdev!=dev or left==right:
            raise ValueError("invalid pinned EDID DRM device")
        def snap():
            before=read(fd,left,74994,dimensions=(1280,800),select_rows=select_left)
            status=(right_path / "status").read_text().strip()
            enabled=(right_path / "enabled").read_text().strip()
            print(f"MELANIA_QEMU_VIRTUAL_EDID_RIGHT_STATE stage={stage} status={status} enabled={enabled}",
                  file=sys.stderr,flush=True)
            rp=lib.drmModeGetConnectorCurrent(fd,right)
            if not rp:
                raise OSError(C.get_errno(),"cannot independently read Virtual-2 ownership")
            offers=None
            try:
                connector=rp.contents
                print(f"MELANIA_QEMU_VIRTUAL_EDID_RIGHT_DRM stage={stage} connector={connector.id} connection={connector.connection} encoder={connector.encoder}",
                      file=sys.stderr,flush=True)
                if connector.id!=right:
                    raise ValueError("Virtual-2 connector identity changed")
                validate_unowned_right(connector.connection,connector.encoder,connector.kind,
                    connector.kind_id,expected_connected)
                if expected_connected:
                    offers = right_exact_offers(connector)
                    print("MELANIA_QEMU_VIRTUAL_EDID_PREWORKER_RIGHT_OFFERS="+json.dumps(offers,sort_keys=True),
                          file=sys.stderr,flush=True)

            finally:
                lib.drmModeFreeConnector(rp)
            if (status,enabled)!=("connected" if expected_connected else "disconnected","disabled"):
                raise ValueError("Virtual-2 sysfs disagrees with exact pre-worker ownership")
            return before,offers
        first, second = snap(), snap()
        if first!=second or guest_connector(1)!=(left,dev) or int((right_path/"connector_id").read_text())!=right:
            raise ValueError("pre-worker EDID ownership boundary changed during sample")
    finally:
        os.close(fd)
    # Stage labels are kept out of this object: compare raw bytes across fences.
    result=dict(device=dev,right=right,left=first[0])
    if kernel_offers:
        if os.environ.get(OFFERS_OPT_IN)!="YES_DISPOSABLE_QEMU":
            raise ValueError("explicit kernel-offers observation scope required")
        result["offers"]=first[1]
    return result


def validate_kernel_offers_serial(lines, *, exact_active=False, test_only=False, r1_read_only=False, tagged=False):
    order=[]
    boundary=None
    prefix="MELANIA_QEMU_KERNEL_OFFERS_"
    closed=("ORIGINAL","ARMED","NOTIFIED","RESET_ARMED","FINAL")

    def only(predicate):
        found=[(i,line) for i,line in enumerate(lines) if predicate(line)]
        if len(found)!=1:
            raise ValueError("missing or duplicate kernel-offers evidence")
        order.append(found[0][0])
        return found[0][1]

    def phase(stage):
        nonlocal boundary
        key=prefix+stage+"="
        sample=json.loads(only(lambda line: line.startswith(key))[len(key):])
        offers=sample.pop("offers")
        if stage in closed:
            if offers is not None:
                raise ValueError(f"{stage} was not the unowned disconnected fence")
        else:
            validate_kernel_offers({int(rate):rows for rate,rows in offers.items()},stage in ("CHANGED","AFTER_WORKER"))
        if boundary is None:
            boundary=sample
        if sample!=boundary:
            raise ValueError("primary scanout or right connector identity changed")
        right=sample["right"]
        left=sample["left"]
        if not (sample["device"]>0 and right>0 and left["connector"]>0 and right!=left["connector"]
                and min(left["encoder"],left["crtc"],left["framebuffer"])>0
                and left["refresh_millihz"]==74994 and "74994" in left["rows"]):
            raise ValueError("missing pinned original primary scanout")

    def marker(label):
        only(lambda line: line==label)

    phase("ORIGINAL")
    phase("STOCK")
    phase("ARMED")
    marker("MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RIGHT=true")
    marker("MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true")
    phase("NOTIFIED")
    phase("CHANGED")
    if exact_active:
        marker("MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true")
        prefix_active="MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY="
        live=json.loads(only(lambda line:line.startswith(prefix_active))[len(prefix_active):])
        ref=boundary["left"]
        left,right=live["left"],live["right"]
        for key in ("connector","encoder","crtc","refresh_millihz","rows"):
            if left[key]!=ref[key]:
                raise ValueError("original left timing and route changed at the live active witness")
        if (live["device"]!=boundary["device"] or right["connector"]!=boundary["right"] or
                right["refresh_millihz"]!=60004 or right["rows"]["result"]!="eligible_exact_pair" or
                any(left[key]==right[key] or min(left[key],right[key])<=0
                    for key in ("connector","encoder","crtc","framebuffer"))):
            raise ValueError("both actual fronts and exact 60004 startup were not observed")
        validate_kernel_offers({int(rate):rows for rate,rows in right["rows"]["offered"].items()},True)
        # Server log is emitted after process teardown, not a serial wall-clock
        # report of the actual boot moment. The guest gates the live witness on it.
        marker("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2")
        if test_only:
            key="MELANIA_NATIVE_QEMU_RIGHT_RATE_R0="
            expected=("left:"+":".join(str(left[field]) for field in ("connector","encoder","crtc","framebuffer"))+
                      " right:"+":".join(str(right[field]) for field in ("connector","encoder","crtc","framebuffer"))+
                      " from:60004 trial:74993 test_only:1")
            if only(lambda line:line.startswith(key))!=key+expected:
                raise ValueError("R0 TEST_ONLY receipt did not preserve both independently observed fronts")
        if r1_read_only:
            marker("MELANIA_NATIVE_QEMU_R1_BRIDGE_ESCROW=live_dispatch_no_producer")
            key="MELANIA_NATIVE_QEMU_RIGHT_RATE_R1_READ_ONLY="
            expected=(f"device:{live['device']} " +
                      "heads:"+",".join(":".join(str(head[field]) for field in ("connector","crtc","framebuffer"))
                                       for head in sorted((left,right),key=lambda head:head["connector"])) +
                      " polls:2 ready:0 events_read:0")
            if only(lambda line:line.startswith(key))!=key+expected:
                raise ValueError("read-only R1 boundary does not match the independent two-front sample")
        if tagged:
            marks=[]
            for stage in ("candidate","restored"):
                tag_prefix="MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE="+stage
                wanted=(tag_prefix+" right:"+":".join(str(right[k]) for k in ("connector","crtc","framebuffer"))+
                        " left:"+":".join(str(left[k]) for k in ("connector","crtc","framebuffer"))+" cookie:")
                record=only(lambda line:line.startswith(tag_prefix))
                ticket=record.removeprefix(wanted)
                if len(ticket)>20 or not ticket.isascii() or not ticket.isdecimal():
                    raise ValueError("tagged rate transition lost its exact preserved scanout IDs")
                marks.append(int(ticket))
            if marks[0]<=2**32 or marks[0]&0xffffffff!=1 or marks[1]!=marks[0]+1:
                raise ValueError("tagged rate transitions lack fresh distinct exact DRM cookies")
        marker("MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true")
        phase("AFTER_WORKER")
    phase("RESET_ARMED")
    marker("MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RESET=true")
    marker("MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_RESET_HOTPLUG=true")
    phase("RESTORED")
    phase("FINAL")
    marker(prefix+"INVENTORY_COMPLETE=true")
    marker("MELANIA_QEMU_NATIVE_GUEST_EXIT=0")
    forbidden=("MELANIA_QEMU_VIRTUAL_EDID_RIGHT_RAW_SHA256=",
               "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_SELECTION",
               "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_REQUEST_ACCEPTED",
               "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_CRTCS")
    if test_only:
        forbidden+=("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=",
                    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_MANUAL_REVERT_MS=",
                    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORED_CRTCS=",
                    "MELANIA_NATIVE_QEMU_R1_LIFECYCLE_REVOKED=",
                    "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_QUARANTINED=",
                    "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_TERMINAL_DISPOSABLE=")
    if not exact_active:
        forbidden+=("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_", "MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=")
    if order!=sorted(set(order)) or any(line.startswith(forbidden) for line in lines):
        raise ValueError("kernel-offers inventory has unexpected ordering or a forbidden action")


def validate_late_queue_serial(lines):
    def one(prefix):
        matches=[(i,line[len(prefix):]) for i,line in enumerate(lines) if line.startswith(prefix)]
        if len(matches)!=1:
            raise ValueError(f"late queue evidence missing or duplicated: {prefix}")
        return matches[0]
    boot_at,boot_raw=one("MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY=")
    sample_at,sample_raw=one("MELANIA_QEMU_LATE_QUEUE_ACTIVE=")
    ack_at,ack=one("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=2 ")
    worker_at,fronts_raw=one("MELANIA_NATIVE_QEMU_LATE_QUEUE_NO_WRITE_RETURN=front_ids:")
    bridge_at,bridge=one("MELANIA_NATIVE_QEMU_LATE_QUEUE_BRIDGE_READ_ONLY_RETURNED=")
    held_at,held=one("MELANIA_QEMU_LATE_QUEUE_CLIENT_HELD=")
    returned_at,returned=one("MELANIA_QEMU_LATE_QUEUE_CLIENT_RETURNED=")
    console_at,_=one("MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER=")
    if not (boot_at<sample_at<ack_at<worker_at<bridge_at<held_at<returned_at<console_at) or bridge!="true":
        raise ValueError("late queue evidence out of retained live/return order")
    if len(held.split(":"))!=2 or len(set(held.split(":")))!=2 or not all(
        role.isascii() and role.isdecimal() and int(role)>0 for role in held.split(":")
    ) or returned!=held:
        raise ValueError("late queue lost exact original protocol roles")
    if not ack.startswith("generation=") or not ack.removeprefix("generation=").isdecimal():
        raise ValueError("late queue missing real frame-2 acknowledgement")
    boot,live=json.loads(boot_raw),json.loads(sample_raw)
    if boot["device"]!=live["device"]:
        raise ValueError("late queue DRM node changed")
    for slot in ("left","right"):
        original,current=boot[slot],live[slot]
        if dict((k,v) for k,v in original.items() if k!="framebuffer")!=dict(
            (k,v) for k,v in current.items() if k!="framebuffer"
        ):
            raise ValueError("late queue timing or route changed before independent live sample")
    fronts=[live[slot]["framebuffer"] for slot in ("left","right")]
    got=json.loads(fronts_raw)
    if len(set(fronts))!=2 or min(fronts)<=0 or not isinstance(got,list) or sorted(got)!=sorted(fronts):
        raise ValueError("late queue worker fronts do not match independently observed held scanout")
    if any(line.startswith("MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=") for line in lines):
        raise ValueError("late read-only evidence unexpectedly includes a tagged write")


def validate_active_selected_serial(lines,manual=False,fresh_frame=False):
    if manual and fresh_frame:
        raise ValueError("the fresh original-client test needs automatic restore")
    order=[]
    def unique(prefix):
        matches=[(i,line[len(prefix):]) for i,line in enumerate(lines) if line.startswith(prefix)]
        if len(matches)!=1:
            raise ValueError(f"active selected evidence missing or duplicated: {prefix}")
        order.append(matches[0][0])
        return matches[0][1]
    candidate=json.loads(unique("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993="))
    advanced=json.loads(unique("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_AFTER_CLIENT=")) if fresh_frame else candidate
    restored=json.loads(unique("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_60004="))
    left,right=candidate["left"],candidate["right"]
    if (candidate["device"]<=0 or candidate["device"]!=restored["device"] or left!=restored["left"] or
        left["refresh_millihz"]!=74994 or right["refresh_millihz"]!=74993 or
        restored["right"]["refresh_millihz"]!=60004 or
        any(min(left[k],right[k])<=0 or left[k]==right[k] for k in ("connector","encoder","crtc","framebuffer"))):
        raise ValueError("active selected stable spectator or exact held two rates missing")
    advanced_right=advanced["right"]
    if fresh_frame and (advanced["device"]!=candidate["device"] or advanced["left"]!=left or
        {k:v for k,v in advanced_right.items() if k!="framebuffer"}!={k:v for k,v in right.items() if k!="framebuffer"} or
        advanced_right["framebuffer"] in (0,left["framebuffer"],right["framebuffer"])):
        raise ValueError("fresh selected client failed the independent in-preview framebuffer readback")
    if dict((k,v) for k,v in advanced_right.items() if k!="refresh_millihz")!=dict(
        (k,v) for k,v in restored["right"].items() if k!="refresh_millihz"):
        raise ValueError("active selected reverse changed right route or held framebuffer")
    for result in (candidate,restored):
        validate_kernel_offers({int(k):v for k,v in result["right"]["rows"]["offered"].items()},True)
    def tag(phase,selected):
        pair="right:"+":".join(str(selected[k]) for k in ("connector","crtc","framebuffer"))+" left:"+":".join(
            str(left[k]) for k in ("connector","crtc","framebuffer"))
        value=unique(f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE={phase} {pair} cookie:")
        if len(value)>20 or not value.isascii() or not value.isdecimal():
            raise ValueError("active selected tagged completion cookie missing")
        return int(value)
    trial=tag("candidate",right)
    if fresh_frame:
        coords=f'connector={right["connector"]} crtc={right["crtc"]}'
        new_fb=advanced_right["framebuffer"]
        if unique("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence=3 ")!=(
            f'connector={right["connector"]} fb={new_fb}') or unique("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_SCANOUT ")!=(
            f"sequence=3 generation=3 {coords} fb={new_fb}") or unique(
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRONT_VERIFIED=")!=(
            f'generation=3 {coords} old_fb={right["framebuffer"]} fb={new_fb}'):
            raise ValueError("fresh client did not present and settle on the original selected CRTC")
    expired="MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS="
    early="MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_MANUAL_RESTORE_MS="
    request="MELANIA_QEMU_ACTIVE_SETTINGS_REVERT_QUEUED="
    if manual:
        match=re.fullmatch(r"generation:1 remaining_ms:([0-9]+)",unique(request))
        elapsed=unique(early)
        if (not match or not re.fullmatch(r"[0-9]+",elapsed) or
            not 35000<=int(match[1])<=50000 or not 0<=int(elapsed)<17000 or
            not 49999<=int(match[1])+int(elapsed)<=52000 or
            any(line.startswith(expired) for line in lines)):
            raise ValueError("manual restore did not respond early to the current preview")
        # Guest tools stream directly; internal server receipts are copied
        # only at guest teardown. Check both causal subsequences separately.
        requested_at=order.pop(-2)
        if not order[0]<requested_at<order[1]:
            raise ValueError("manual request must follow the independent candidate capture")
    else:
        raw=unique(expired)
        if (not raw.isascii() or not raw.isdecimal() or not 50000<=int(raw)<52000 or
            any(line.startswith((early,request)) for line in lines)):
            raise ValueError("active selected genuine 50-second confirmation did not expire")
    reverse=tag("restored",advanced_right)
    if (not validate_active_cookie(lines,"candidate",trial) or
        not validate_active_cookie(lines,"restored",reverse) or reverse!=trial+1):
        raise ValueError("active selected lacks distinct real tagged reverse completion")
    if unique("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_RETURNED_ORIGINALS=")!="true":
        raise ValueError("active selected original bridge return missing")
    seq=4 if fresh_frame else 3
    line=unique(f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={seq} ")
    fresh=re.fullmatch(rf"generation={seq} connector=(\d+) crtc=(\d+) fb=(\d+)",line)
    if not fresh or tuple(map(int,fresh.groups()[:2]))!=(right["connector"],right["crtc"]) or (
        int(fresh.group(3)) in (0,left["framebuffer"],advanced_right["framebuffer"])):
        raise ValueError("active selected fresh frame was not on the original right CRTC")
    if unique(f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={seq} ")!=f"generation={seq}" or (
        unique("MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=")!="true"):
        raise ValueError("active selected fresh frame or real console stop absent")
    def observed(cookie,rate):
        raw=unique(f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={cookie} mode=1024x768 refresh_millihz={rate} ")
        fields=re.fullmatch(r"right_proxy=(\d+) right_surface=(\d+)",raw)
        if not fields or min(map(int,fields.groups()))<=0:
            raise ValueError("active selected client scope did not report original real proxy/surface")
        return fields.groups()
    proxy,surface=observed(trial,74993)
    if fresh_frame and unique("MELANIA_QEMU_ACTIVE_SELECTED_PREVIEW_FRAME_CALLBACK=")!=(
        f"surface:{surface} output:{proxy} sequence:3"):
        raise ValueError("fresh preview frame callback came from a different client surface or output")
    if observed(reverse,60004)!=(proxy,surface) or unique(
        "MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT=")!=f"surface:{surface} output:{proxy}":
        raise ValueError("active selected same-client/surface/output did not survive rollback")
    if unique("MELANIA_QEMU_ACTIVE_SELECTED_CLIENT_EXIT_AFTER_CONSOLE=")!="true":
        raise ValueError("active selected client did not deliberately close after console")
    unique("MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER=")
    forbidden=(f"MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED={seq+1}","MELANIA_NATIVE_WINDOW_REMOVED=",
               "MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=","MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=",
               "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_TERMINAL_DISPOSABLE=")
    if order!=sorted(set(order)) or any(line.startswith(forbidden) for line in lines):
        raise ValueError("active selected evidence has partial/terminal/wrong-order settlement")


def validate_active_cookie(lines, phase, cookie):
    """Retained scope uses a private high-bit tag; old evidence remains exact."""
    scoped = "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_SCOPED_EVENT="
    scoped_records = [line for line in lines if line.startswith(scoped)]
    if not scoped_records:
        first = cookie if phase == "candidate" else cookie - 1
        return 2**32 < first < 2**63 and first & 0xffffffff == 1
    expected = 2**63 + (1 if phase == "candidate" else 2)
    prefix = scoped + phase + " "
    marker = prefix + f"cookie:{cookie}"
    actual = [i for i, line in enumerate(lines) if line.startswith(prefix)]
    tagged = [i for i, line in enumerate(lines)
              if line.startswith("MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=" + phase + " ")]
    native = "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_NATIVE_WRITER="
    if any(line.startswith(native) for line in lines):
        records = [(i, line) for i, line in enumerate(lines) if line.startswith(native+phase+" ")]
        if len(records)!=1 or len(actual)!=1 or len(tagged)!=1 or not actual[0]<records[0][0]<tagged[0]:
            return False
        write = re.fullmatch(re.escape(native+phase+f" cookie:{cookie} ") + r"crtc:([1-9][0-9]*) sequence:([0-9]+)", records[0][1])
        route = re.search(r" right:[1-9][0-9]*:([1-9][0-9]*):[1-9][0-9]* ", lines[tagged[0]])
        if not write or not route or write[1]!=route[1] or int(write[2])>=2**32:
            return False
    allowed = {scoped + f"candidate cookie:{2**63+1}", scoped + f"restored cookie:{2**63+2}"}
    return (len(scoped_records) == len(set(scoped_records)) and set(scoped_records) <= allowed and
            cookie == expected and len(actual) == len(tagged) == 1 and
            lines[actual[0]] == marker and actual[0] < tagged[0])


def validate_active_kept_serial(lines):
    def one(prefix):
        matches=[(i,line[len(prefix):]) for i,line in enumerate(lines) if line.startswith(prefix)]
        if len(matches)!=1:
            raise ValueError(f"kept refresh evidence missing or duplicated: {prefix}")
        return matches[0]
    c,candidate=one("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993=")
    q,queued=one("MELANIA_QEMU_ACTIVE_SETTINGS_KEEP_QUEUED=")
    h,held=one("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_KEPT_HELD=")
    w,waited=one("MELANIA_QEMU_ACTIVE_SELECTED_KEEP_HELD_MS=")
    z,after=one("MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_KEPT_AFTER_DEADLINE=")
    qmatch=re.fullmatch(r"generation:1 remaining_ms:([0-9]+)",queued)
    if not (c<q<h<w<z and qmatch and re.fullmatch(r"[0-9]+",waited) and
            35000<=int(qmatch[1])<=50000 and 50000<=int(waited)<56000):
        raise ValueError("kept refresh did not survive an independent wait beyond the preview")
    candidate,held,after=map(json.loads,(candidate,held,after))
    if candidate!=held or candidate["device"]<=0 or (
        candidate["device"]!=after["device"] or candidate["left"]!=after["left"]):
        raise ValueError("kept refresh changed the original adopted front or its spectator")
    left,right,painted=candidate["left"],candidate["right"],after["right"]
    if (left["refresh_millihz"],right["refresh_millihz"],painted["refresh_millihz"])!=(74994,74993,74993) or (
        any(min(left[k],right[k])<=0 or left[k]==right[k] for k in ("connector","encoder","crtc","framebuffer"))):
        raise ValueError("kept refresh missing two exact independent live rates")
    if {k:v for k,v in right.items() if k!="framebuffer"}!={k:v for k,v in painted.items() if k!="framebuffer"}:
        raise ValueError("kept refresh changed the original right route or timing after repaint")
    for result in (candidate,after):
        validate_kernel_offers({int(k):v for k,v in result["right"]["rows"]["offered"].items()},True)
    pair="right:"+":".join(str(right[k]) for k in ("connector","crtc","framebuffer"))+" left:"+":".join(
        str(left[k]) for k in ("connector","crtc","framebuffer"))
    t,cookie=one(f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate {pair} cookie:")
    v,verified=one("MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_TRY_VERIFIED=")
    r,early=one("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_REQUEST_MS=")
    a,adopted=one("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_ADOPTED=")
    f,scanout=one("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=3 ")
    k,ack=one("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=3 ")
    p,console=one("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_CONSOLE_PAIR_RESTORED=")
    s,shutdown=one("MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=")
    e,closed=one("MELANIA_QEMU_ACTIVE_SELECTED_CLIENT_EXIT_AFTER_CONSOLE=")
    o,_=one("MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER=")
    if (not v<t<r<a<f<k<p<s<e<o or
        (verified,adopted,ack,console,shutdown,closed)!=("true","true","generation=3","true","true","true") or
        not re.fullmatch(r"[0-9]{1,20}",cookie) or not validate_active_cookie(lines,"candidate",int(cookie)) or
        not re.fullmatch(r"[0-9]+",early) or not 0<=int(early)<17000 or
        not 49999<=int(qmatch[1])+int(early)<=52000):
        raise ValueError("kept refresh did not adopt the exact published candidate before KMS paint")
    if (painted["framebuffer"] in (0,left["framebuffer"],right["framebuffer"]) or
        scanout!=f'generation=3 connector={right["connector"]} crtc={right["crtc"]} fb={painted["framebuffer"]}'):
        raise ValueError("kept refresh missed the newly presented original right frame")
    _,observed=one(f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={cookie} mode=1024x768 refresh_millihz=74993 ")
    fields=re.fullmatch(r"right_proxy=([1-9][0-9]*) right_surface=([1-9][0-9]*)",observed)
    _,fresh=one("MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT=")
    if not fields or fresh!=f"surface:{fields[2]} output:{fields[1]}":
        raise ValueError("kept refresh lost the original Wayland objects")
    forbidden=("MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=restored ","MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS=",
        "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_MANUAL_RESTORE_MS=","MELANIA_NATIVE_WINDOW_REMOVED=",
        "MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=","MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=",
        "MELANIA_NATIVE_QEMU_SELECTED_TAGGED_TERMINAL_DISPOSABLE=","MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED=4")
    if any(line.startswith(forbidden+("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_SCOPED_EVENT=restored ",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_NATIVE_WRITER=restored ")) for line in lines):
        raise ValueError("kept refresh reversed or entered an unverified terminal state")


def settings_wire_sender(path):
    import socket
    runtime = Path(os.environ["XDG_RUNTIME_DIR"])
    info = path.lstat()
    if (not path.is_absolute() or path.parent != runtime or not stat.S_ISSOCK(info.st_mode)
            or info.st_uid != os.geteuid() or stat.S_IMODE(info.st_mode) != 0o600):
        raise ValueError("unexpected retained refresh catalogue socket")
    def send(command):
        with socket.socket(socket.AF_UNIX) as sock:
            sock.settimeout(2)
            sock.connect(str(path))
            sock.sendall((command+"\n").encode("ascii"))
            # The production client frames each request with a write-half
            # close. Match that protocol, not an alternate parser.
            sock.shutdown(socket.SHUT_WR)
            with sock.makefile("rb") as reader:
                wire=reader.read(129)
            if len(wire)>128 or wire.count(b"\n")!=1 or not wire.endswith(b"\n"):
                raise ValueError(f"invalid bounded display response to {command}")
            return wire[:-1].decode("ascii")
    return send


def request_exact_settings_refresh(path, send=None):
    """Drive the same catalogue wire protocol as Settings; not a GUI test."""
    if send is None:
        send=settings_wire_sender(path)
    match=re.fullmatch(r"DISP CATALOG ([1-9][0-9]*) 2",send("DISP LIST"))
    if not match:
        raise ValueError("expected exactly two live catalogue heads")
    revision=int(match[1])
    heads={}
    for i in range(2):
        info=re.fullmatch(rf"DISP HEAD {revision} ([1-9][0-9]*) ([01]) ([12]) 1",send(f"DISP HEAD {revision} {i}"))
        if not info:
            raise ValueError("unexpected retained refresh head")
        connector,current,count=map(int,info.groups())
        if connector in heads or current>=count:
            raise ValueError("invalid retained refresh catalogue identity")
        rows=[]
        for j in range(count):
            row=re.fullmatch(rf"DISP MODE {revision} {connector} {j} ([1-9][0-9]*) ([1-9][0-9]*) ([1-9][0-9]*)",
                send(f"DISP MODE {revision} {connector} {j}"))
            if not row:
                raise ValueError("missing exact retained refresh row")
            rows.append(tuple(map(int,row.groups())))
        heads[connector]=(current,rows)
    spectator=[c for c,(i,rows) in heads.items() if i==0 and rows==[(1280,800,74994)]]
    selected=[(c,1-i) for c,(i,rows) in heads.items()
        if len(rows)==2 and rows[i]==(1024,768,60004) and rows[1-i]==(1024,768,74993)]
    if len(spectator)!=1 or len(selected)!=1:
        raise ValueError("catalogue did not isolate the selected same-size rate")
    connector,index=selected[0]
    for wrong in (f"DISP TRY {revision+1} {connector} {index} 0",
        f"DISP TRY {revision} {spectator[0]} 0 0",f"DISP TRY {revision} {connector} {index} 180"):
        if send(wrong)!="DISP REJECTED":
            raise ValueError("retained refresh catalogue accepted a foreign choice")
    if send(f"DISP TRY {revision} {connector} {index} 0")!="DISP QUEUED":
        raise ValueError("retained refresh catalogue did not queue the selected choice")
    return revision,connector,index


def request_exact_settings_revert(path, send=None):
    if send is None:
        send=settings_wire_sender(path)
    state=re.fullmatch(r"MODE PREVIEW 1 ([1-9][0-9]*)",send("MODE STATUS"))
    if not state or not 35000<=int(state[1])<=50000:
        raise ValueError("published retained confirmation not live for early revert")
    for unsupported in ("MODE KEEP 1","MODE REVERT 2"):
        if send(unsupported)!="MODE REJECTED":
            raise ValueError("retained Revert preview accepted an unsupported decision")
    if send("MODE REVERT 1")!="MODE OK":
        raise ValueError("retained Revert was not accepted")
    return int(state[1])


def request_exact_settings_keep(path, send=None):
    if send is None:
        send=settings_wire_sender(path)
    state=re.fullmatch(r"MODE PREVIEW 1 ([1-9][0-9]*)",send("MODE STATUS"))
    if not state or not 35000<=int(state[1])<=50000:
        raise ValueError("published retained confirmation not live for Keep")
    for stale in ("MODE KEEP 2","MODE REVERT 2"):
        if send(stale)!="MODE REJECTED":
            raise ValueError("retained Keep accepted a foreign generation")
    if send("MODE KEEP 1")!="MODE OK":
        raise ValueError("retained Keep was not accepted")
    return int(state[1])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    action=parser.add_mutually_exclusive_group(required=True)
    action.add_argument("--phase", choices=("baseline", "candidate", "restored"))
    action.add_argument("--dual-secondary-capability", action="store_true")
    action.add_argument("--dual-secondary-edid-capability", action="store_true")
    action.add_argument("--wait-right-kernel-notification", metavar="LEFT_SHA256")
    action.add_argument("--verify-secondary-edid", nargs=2, metavar=("LEFT_SHA256", "RIGHT_SHA256"))
    action.add_argument("--edid-ownership-boundary", choices=("closed","open"))
    action.add_argument("--wait-right-kernel-reset", metavar="LEFT_SHA256")
    action.add_argument("--kernel-offers-boundary", choices=("closed","stock","changed"))
    action.add_argument("--kernel-offers-serial", type=Path)
    action.add_argument("--dual-secondary-exact-active", action="store_true")
    action.add_argument("--kernel-offers-active-serial", type=Path)
    action.add_argument("--kernel-offers-r0-serial", type=Path)
    action.add_argument("--kernel-offers-r1-read-only-serial", type=Path)
    action.add_argument("--kernel-offers-tagged-serial", type=Path)
    action.add_argument("--kernel-offers-late-queue-serial", type=Path)
    action.add_argument("--dual-secondary-active-rate",type=int,choices=(60004,74993))
    action.add_argument("--kernel-offers-active-selected-serial",type=Path)
    action.add_argument("--kernel-offers-active-client-frame-serial",type=Path)
    action.add_argument("--retained-settings-refresh-try",type=Path)
    action.add_argument("--retained-settings-refresh-revert",type=Path)
    action.add_argument("--retained-settings-refresh-keep",type=Path)
    action.add_argument("--kernel-offers-active-kept-serial",type=Path)
    action.add_argument("--kernel-offers-active-manual-serial",type=Path)
    args = parser.parse_args()
    if args.retained_settings_refresh_try:
        try:
            if os.environ.get("MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST")!="YES_DISPOSABLE_QEMU":
                raise ValueError("retained Settings request requires explicit isolated scope")
            revision,connector,index=request_exact_settings_refresh(args.retained_settings_refresh_try)
        except (OSError,ValueError,TypeError,KeyError) as err:
            parser.exit(1,f"QEMU retained Settings request refused: {err}\\n")
        print(f"MELANIA_QEMU_ACTIVE_SETTINGS_CATALOG_QUEUED revision={revision} connector={connector} mode={index}")
        return
    if args.retained_settings_refresh_keep:
        try:
            if os.environ.get("MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST")!="YES_DISPOSABLE_QEMU":
                raise ValueError("retained Settings Keep requires explicit isolated scope")
            remaining=request_exact_settings_keep(args.retained_settings_refresh_keep)
        except (OSError,ValueError,TypeError,KeyError) as err:
            parser.exit(1,f"QEMU retained Settings Keep refused: {err}\n")
        print(f"MELANIA_QEMU_ACTIVE_SETTINGS_KEEP_QUEUED=generation:1 remaining_ms:{remaining}")
        return
    if args.kernel_offers_active_kept_serial:
        try:
            lines=args.kernel_offers_active_kept_serial.read_text().splitlines()
            validate_kernel_offers_serial(lines,exact_active=True,test_only=True,r1_read_only=True)
            validate_active_kept_serial(lines)
        except (OSError,ValueError,TypeError,KeyError,AttributeError) as err:
            parser.exit(1,f"QEMU retained Keep proof refused: {err}\n")
        print("MELANIA_QEMU_ACTIVE_SELECTED_KEEP_AFTER_50S_PROVEN=true")
        return
    if args.retained_settings_refresh_revert:
        try:
            if os.environ.get("MELANIA_QEMU_ACTIVE_SETTINGS_REQUEST")!="YES_DISPOSABLE_QEMU":
                raise ValueError("retained Settings Revert requires explicit isolated scope")
            remaining=request_exact_settings_revert(args.retained_settings_refresh_revert)
        except (OSError,ValueError,TypeError,KeyError) as err:
            parser.exit(1,f"QEMU retained Settings Revert refused: {err}\n")
        print(f"MELANIA_QEMU_ACTIVE_SETTINGS_REVERT_QUEUED=generation:1 remaining_ms:{remaining}")
        return
    if args.kernel_offers_active_selected_serial or args.kernel_offers_active_manual_serial or args.kernel_offers_active_client_frame_serial:
        manual=args.kernel_offers_active_manual_serial is not None
        fresh_frame=args.kernel_offers_active_client_frame_serial is not None
        try:
            lines=(args.kernel_offers_active_manual_serial or args.kernel_offers_active_selected_serial or
                   args.kernel_offers_active_client_frame_serial).read_text().splitlines()
            validate_kernel_offers_serial(lines,exact_active=True,test_only=True,r1_read_only=True)
            validate_active_selected_serial(lines,manual=manual,fresh_frame=fresh_frame)
        except (OSError,ValueError,TypeError,KeyError,AttributeError) as err:
            parser.exit(1,f"QEMU retained active selected-rate proof refused: {err}\n")
        print("MELANIA_QEMU_ACTIVE_SELECTED_MANUAL_REAL_RESTORATION_PROVEN=true" if manual
            else "MELANIA_QEMU_ACTIVE_SELECTED_50S_REAL_RESTORATION_PROVEN=true")
        return
    if args.dual_secondary_active_rate:
        try:
            if os.environ.get("MELANIA_QEMU_ACTIVE_SELECTED_RATE_CAPTURE")!="YES_DISPOSABLE_QEMU":
                raise ValueError("active selected capture requires explicit isolated scope")
            proof=scan_dual(exact_active=True,active_rate=args.dual_secondary_active_rate)
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU retained active DRM capture refused: {err}\n")
        print(json.dumps(proof,sort_keys=True))
        return
    if args.kernel_offers_late_queue_serial:
        try:
            lines=args.kernel_offers_late_queue_serial.read_text().splitlines()
            validate_kernel_offers_serial(lines,exact_active=True,test_only=True,r1_read_only=True)
            validate_late_queue_serial(lines)
        except (OSError,ValueError,TypeError,KeyError,AttributeError) as err:
            parser.exit(1,f"QEMU retained late read-only queue proof refused: {err}\n")
        print("MELANIA_QEMU_LATE_QUEUE_RETAINED_ORIGINALS_AND_CONSOLE_PROVEN=true")
        return
    if args.kernel_offers_serial or args.kernel_offers_active_serial or args.kernel_offers_r0_serial or args.kernel_offers_r1_read_only_serial or args.kernel_offers_tagged_serial:
        try:
            serial=args.kernel_offers_serial or args.kernel_offers_active_serial or args.kernel_offers_r0_serial or args.kernel_offers_r1_read_only_serial or args.kernel_offers_tagged_serial
            validate_kernel_offers_serial(serial.read_text().splitlines(),
                exact_active=bool(args.kernel_offers_active_serial or args.kernel_offers_r0_serial or args.kernel_offers_r1_read_only_serial or args.kernel_offers_tagged_serial),
                test_only=bool(args.kernel_offers_r0_serial or args.kernel_offers_r1_read_only_serial or args.kernel_offers_tagged_serial),
                r1_read_only=bool(args.kernel_offers_r1_read_only_serial or args.kernel_offers_tagged_serial),
                tagged=bool(args.kernel_offers_tagged_serial))
        except (OSError,ValueError,TypeError,KeyError,AttributeError) as err:
            parser.exit(1,f"QEMU kernel-offers serial proof refused: {err}\n")
        print("MELANIA_QEMU_KERNEL_OFFERS_"+("SELECTED_TAGGED_RATE_RESTORED" if args.kernel_offers_tagged_serial else
              "SELECTED_QUEUE_READ_ONLY_RESTORED" if args.kernel_offers_r1_read_only_serial else
              "SELECTED_TEST_ONLY_RESTORED" if args.kernel_offers_r0_serial else
              "EXACT_DMT_BOOT_RESTORED" if args.kernel_offers_active_serial else "STOCK_CHANGED_RESTORED")+"=true")
        return
    if args.kernel_offers_boundary:
        stage=args.kernel_offers_boundary
        try:
            proof=edid_ownership_boundary("closed" if stage=="closed" else "open",kernel_offers=True)
            if stage!="closed":
                validate_kernel_offers(proof["offers"],stage=="changed")
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU kernel-offers boundary refused: {err}\n")
        print(json.dumps(proof,sort_keys=True))
        return
    if args.edid_ownership_boundary:
        try:
            proof=edid_ownership_boundary(args.edid_ownership_boundary)
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU EDID ownership boundary refused: {err}\n")
        print(json.dumps(proof,sort_keys=True))
        return
    if args.wait_right_kernel_notification or args.wait_right_kernel_reset:
        try:
            observe_secondary_notification(args.wait_right_kernel_notification or args.wait_right_kernel_reset,
                                           reset=bool(args.wait_right_kernel_reset))
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU Virtual-2 notification preflight failed: {err}\n")
        return
    if args.verify_secondary_edid:
        try:
            verify_secondary_edid(*args.verify_secondary_edid)
        except (OSError,ValueError) as err:
            parser.exit(1,f"QEMU Virtual-2 EDID preflight failed: {err}\n")
        return
    if args.dual_secondary_capability or args.dual_secondary_edid_capability or args.dual_secondary_exact_active:
        try:
            proof=scan_dual(args.dual_secondary_edid_capability,exact_active=args.dual_secondary_exact_active)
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
