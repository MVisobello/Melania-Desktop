#!/usr/bin/env python3
"""Wake only the private, explicitly opted-in QEMU ACPI S3 fixture."""
from __future__ import annotations

import argparse
import json
import os
import re
import socket
import time
from pathlib import Path


def qmp(path: Path, request: str, arguments: dict | None = None):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(5)
        conn.connect(str(path))
        with conn.makefile("rwb", buffering=0) as wire:
            if "QMP" not in json.loads(wire.readline()):
                raise RuntimeError("no QEMU monitor greeting")
            for command in ("qmp_capabilities", request):
                payload = {"execute": command}
                if command == request and arguments is not None:
                    payload["arguments"] = arguments
                wire.write((json.dumps(payload) + "\n").encode())
                for _ in range(40):
                    reply = json.loads(wire.readline())
                    if "error" in reply:
                        raise RuntimeError(f"QMP {command} rejected: {reply['error']}")
                    if "return" in reply:
                        break
                else:
                    raise RuntimeError(f"no QMP reply for {command}")
            return reply["return"]


PROTECTED_FLIP_RECEIPT = (
    r"MELANIA_NATIVE_SLEEP_PROTECTED_FLIP_RECEIPT connector=([1-9][0-9]*) "
    r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*) vblank=([0-9]+)"
)


def guest_receipt_complete(
    lines: list[str], require_logind: bool = False, require_bridge: bool = False,
    require_authenticated: bool = False, require_dual_retained: bool = False,
    require_dual_pam: bool = False, require_dual_replay: bool = False,
    require_dual_input: bool = False, require_dual_redraw: bool = False,
    require_dual_x11_identity: bool = False, require_dual_x11_replay: bool = False,
    require_dual_x11_redraw: bool = False, require_joint_native_x11: bool = False,
) -> bool:
    """Require one ordered, complete guest receipt before stopping QEMU."""
    if any(line.startswith("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=") or "Kernel panic" in line
           for line in lines):
        raise RuntimeError("guest reported a suspend or kernel failure")
    if any(line.startswith("MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=")
           and line != "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0" for line in lines):
        raise RuntimeError("guest suspend probe exited unsuccessfully")
    if require_authenticated and not require_bridge:
        raise ValueError("authenticated capture requires the bridge")
    if require_dual_redraw and not (require_dual_retained and require_dual_pam and
                                    require_dual_replay and require_dual_input):
        raise ValueError("dual redraw requires the full protected, authenticated input chain")
    if require_dual_x11_redraw and not require_dual_x11_replay:
        raise ValueError("scoped X11 F9 requires protected X11 replay")
    if require_dual_x11_replay and not require_dual_x11_identity:
        raise ValueError("X11 replay requires the exact original-client identity")
    if require_dual_x11_identity and not (require_dual_retained and require_dual_pam and
                                         require_dual_replay == require_dual_x11_replay and
                                         not require_dual_input and not require_dual_redraw):
        raise ValueError("X11 identity/replay requires the protected dual PAM lane without input")
    if require_joint_native_x11 and not require_dual_x11_redraw:
        raise ValueError("joint evidence requires scoped X11 redraw")
    redraw_receipt = (r"MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=([1-9][0-9]*) "
                      r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*) vblank=([0-9]+)")
    if require_joint_native_x11:
        redraws = [(i, m) for i, line in enumerate(lines) if (m := re.fullmatch(redraw_receipt, line))]
        if len(redraws) > 2:
            raise RuntimeError("joint S3 has an unexpected third redraw")
        if len(redraws) < 2:
            return False
    identity = (r"gtk=[1-9][0-9]* gtk_start=[1-9][0-9]* xid=0x[1-9a-f][0-9a-f]* "
                r"xwayland=[1-9][0-9]* xwayland_start=[1-9][0-9]*")
    wake_proof = (
        r"MELANIA_NATIVE_SLEEP_AUTH_PROTECTED_READY=true",
        r"MELANIA_NATIVE_SLEEP_BLACKOUT_AWAITING_QMP=true",
        r"MELANIA_NATIVE_SLEEP_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
        r"MELANIA_NATIVE_SLEEP_AUTH_SCENE_PRESENTED=true",
        r"MELANIA_NATIVE_SLEEP_AUTH_SCENE_AWAITING_QMP=true",
        r"MELANIA_NATIVE_SLEEP_AUTH_SCENE_QMP_CAPTURE_CONFIRMED=true",
    ) if require_authenticated else (
        r"MELANIA_NATIVE_SLEEP_PROTECTED_RETAINED_SHM_MATCHED=2",
        r"MELANIA_NATIVE_SLEEP_BLACKOUT_AWAITING_QMP=true",
        r"MELANIA_NATIVE_SLEEP_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
    )
    patterns = (
        r"MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true",
        *((
            r"MELANIA_NATIVE_LOGIND_DELAY_HELD=true",
            r"MELANIA_NATIVE_LOGIND_PREPARE=true",
            r"MELANIA_NATIVE_LOGIND_DELAY_RELEASED=true",
            r"MELANIA_NATIVE_LOGIND_RESUME=true",
        ) if require_logind else ()),
        *((
            r"MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_HEAD_ARMED=true",
            *((r"MELANIA_QEMU_PAM_PREFLIGHT_ACCEPT_AND_DENY=true",) if require_dual_pam else ()),
            r"MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_PASS=true",
            *((r"MELANIA_NATIVE_X11_SLEEP_BEFORE " + identity,) if require_dual_x11_identity else ()),
            *((r"MELANIA_NATIVE_SLEEP_X11_PRESLEEP_AWAITING_QMP=true",
               r"MELANIA_NATIVE_SLEEP_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true",) if require_dual_x11_replay else ()),
            r"MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true",
            r"MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2",
            r"MELANIA_NATIVE_DUAL_SLEEP_PRIOR_DRM_RELEASE_VERIFIED=true",
            r"MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
            r"MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS=([0-9]+)",
            r"MELANIA_NATIVE_DUAL_SLEEP_RETAINED_SCENE_VERIFIED=2",
            r"MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_COVERAGE=true",
            r"MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_AWAITING_QMP=true",
            r"MELANIA_NATIVE_SLEEP_DUAL_BLACKOUT_QMP_CAPTURE_CONFIRMED=true",
            r"MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_POST_CAPTURE_VERIFIED=true",
            *((r"MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true",
               r"MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true",
               r"MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true",) if require_dual_pam else ()),
            *((r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 connector=[1-9][0-9]* crtc=[1-9][0-9]* old_fb=[1-9][0-9]* fb=[1-9][0-9]*",
               r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 connector=[1-9][0-9]* crtc=[1-9][0-9]* old_fb=[1-9][0-9]* fb=[1-9][0-9]*",
               r"MELANIA_NATIVE_SLEEP_DUAL_SCENE_AWAITING_QMP=true",
               r"MELANIA_NATIVE_SLEEP_DUAL_SCENE_QMP_CAPTURE_CONFIRMED=true",
               *((r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_RIGHT_INPUT=true",) if require_dual_input else ()),
               *((r"MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=[1-9][0-9]* crtc=[1-9][0-9]* old_fb=[1-9][0-9]* fb=[1-9][0-9]* vblank=[0-9]+",
                  r"MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_AWAITING_QMP=true",
                  r"MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
                  r"MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1",) if require_dual_redraw else ()),
               *((r"MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true",
                  r"MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true",
                  (re.escape(lines[redraws[0][0]]) if require_joint_native_x11 else
                   r"MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector=[1-9][0-9]* crtc=[1-9][0-9]* old_fb=[1-9][0-9]* fb=[1-9][0-9]* vblank=[0-9]+"),
                  r"MELANIA_NATIVE_SLEEP_X11_REDRAW_1_AWAITING_QMP=true",
                  r"MELANIA_NATIVE_SLEEP_X11_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
                  r"MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=(?:true|false)",) if require_dual_x11_redraw else ()),
               *((re.escape(lines[redraws[1][0]]),
                  re.escape(lines[redraws[1][0]]).replace("DUAL_SLEEP_REDRAW_FLIP", "S3_DMA_KMS_FRONT_VERIFIED"),
                  r"MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_AWAITING_QMP=true",
                  r"MELANIA_NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true",
                  r"MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1",
                  r"MELANIA_NATIVE_S3_DMA_SAME_PEER_PRESENTED=true",) if require_joint_native_x11 else ()),
               r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true",) if require_dual_replay else ()),
            r"MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true",
            *((r"MELANIA_NATIVE_X11_SLEEP_AFTER " + identity,) if require_dual_x11_identity else ()),
            r"MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
            r"MELANIA_QEMU_DUAL_RETAINED_VIRTUAL_BASELINE_RESTORED=true",
        ) if require_dual_retained else (
            r"MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=1",
            r"MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true",
            r"MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2",
            r"MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true",
            r"MELANIA_NATIVE_SLEEP_RESTORED_ROUTE_WITH_DRM_MASTER=true",
            r"MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true",
            r"MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2",
            r"MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true",
            r"MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS=([0-9]+)",
            *((r"MELANIA_NATIVE_SLEEP_FRESH_PROTECTED_LEASE=true",) if not require_authenticated else ()),
            r"MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=1 connector=[1-9][0-9]*",
            PROTECTED_FLIP_RECEIPT,
            r"MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=2 connector=[1-9][0-9]*",
            r"MELANIA_NATIVE_SLEEP_PROTECTED_RECEIPT_CONSUMED=true",
            r"MELANIA_NATIVE_SLEEP_PROTECTED_COVERAGE_WITHOUT_UNLOCK=true",
            *wake_proof,
            r"MELANIA_NATIVE_SLEEP_BLACKOUT_CONSOLE_RESTORED=true",
            r"MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true",
        ) if require_bridge else (r"MELANIA_NATIVE_KERNEL_SLEEP_MIN_NS=([0-9]+)",)),
        r"MELANIA_QEMU_KERNEL_PM_RECEIPT=.*PM: suspend entry \(deep\)",
        r"MELANIA_QEMU_KERNEL_PM_RECEIPT=.*PM: suspend exit",
        *((r"MELANIA_QEMU_DUAL_REPLAY_RIGHT_WAYLAND_INPUT=true",) if require_dual_input else ()),
        *((r"MELANIA_QEMU_DUAL_REDRAW_RIGHT_WAYLAND_CALLBACK=1",) if require_dual_redraw else ()),
        *((r"MELANIA_QEMU_X11_RIGHT_ORIGINAL_GTK_F9_ROUNDTRIP=true",) if require_dual_x11_redraw else ()),
        *((r"MELANIA_QEMU_X11_SLEEP_ORIGINAL_GTK_IDENTITY_VERIFIED=true",) if require_dual_x11_identity else
          ((r"MELANIA_QEMU_SLEEP_TWO_CLIENT_CALLBACKS_VERIFIED=true",) if require_bridge or require_dual_retained else ()) ),
        *((r"MELANIA_QEMU_JOINT_ORIGINAL_NATIVE_AND_X11_CLIENTS_VERIFIED=true",) if require_joint_native_x11 else ()),
        r"MELANIA_QEMU_SYSTEM_SUSPEND_TO_RAM_PASS=true",
        r"MELANIA_NATIVE_SESSION_READY=false",
        r"MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0",
    )
    prior = -1
    for pattern in patterns:
        receipts = [(i, m) for i, line in enumerate(lines) if (m := re.fullmatch(pattern, line))]
        if not receipts:
            return False
        if len(receipts) != 1 or receipts[0][0] <= prior:
            raise RuntimeError("ambiguous or out-of-order guest suspend receipt")
        prior, match = receipts[0]
        if match.lastindex == 1 and not 1_000_000_000 <= int(match[1]) < 30_000_000_000:
            raise RuntimeError("guest clock did not prove the expected sleep gap")
    if require_bridge:
        connectors = [m[1] for line in lines if (m := re.fullmatch(
            r"MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=[12] connector=([1-9][0-9]*)", line
        ))]
        receipt = next(m for line in lines if (m := re.fullmatch(PROTECTED_FLIP_RECEIPT, line)))
        connector, crtc, old_fb, front, vblank = map(int, receipt.groups())
        if len(set(connectors)) != 1 or str(connector) != connectors[0]:
            raise RuntimeError("protected wake frames used different connectors")
        if old_fb == front or any(number > 0xFFFFFFFF for number in (connector, crtc, old_fb, front, vblank)):
            raise RuntimeError("protected wake did not attest a distinct DRM front and valid kernel IDs")
    if require_dual_x11_identity:
        evidence = [[line[len(prefix):] for line in lines if line.startswith(prefix)]
                    for prefix in ("MELANIA_NATIVE_X11_SLEEP_BEFORE ", "MELANIA_NATIVE_X11_SLEEP_AFTER ")]
        if len(evidence[0]) != 1 or evidence[0] != evidence[1]:
            raise RuntimeError("original X11 kernel process or role identity changed")
        blocked = ("MELANIA_NATIVE_CONTROL_SOCKET_READY=",
                   "MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=")
        if not require_dual_x11_redraw:
            blocked += ("MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=", "MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=")
        if not require_dual_x11_replay:
            blocked += ("MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=",)
        if any(line.startswith(blocked) for line in lines):
            raise RuntimeError("X11 S3 lane reopened ordinary presentation/input/clipboard/IPC")
        if require_dual_x11_replay:
            # Require exact replay receipts on both distinct fresh fronts.
            fronts = [m.groups() for line in lines if (m := re.fullmatch(
                r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=([12]) connector=([1-9][0-9]*) "
                r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*)", line))]
            if ([r[0] for r in fronts] != ["1","2"] or
                    len({r[1] for r in fronts}) != 2 or len({r[2] for r in fronts}) != 2 or
                    len({fb for r in fronts for fb in r[3:]}) != 4):
                raise RuntimeError("X11 retained replay lacks two exact independent fresh KMS fronts")
    if require_dual_redraw or require_dual_x11_redraw:
        first_replay = next(m for line in lines if (m := re.fullmatch(
            r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 connector=([1-9][0-9]*) "
            r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*)", line)))
        right_replay = next(m for line in lines if (m := re.fullmatch(
            r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 connector=([1-9][0-9]*) "
            r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*)", line)))
        redraw = (redraws[0][1] if require_joint_native_x11 else
                  next(m for line in lines if (m := re.fullmatch(redraw_receipt, line))))
        left = first_replay.groups()
        right = right_replay.groups()
        connector, crtc, old_fb, new_fb, vblank = redraw.groups()
        if (connector, crtc, old_fb, new_fb) != (right[0], right[1], right[3], right[2]) or (
                connector == left[0] or crtc == left[1] or len(set((*left[2:], old_fb, new_fb))) != 4
                or any(int(value) > 0xFFFFFFFF for value in redraw.groups())):
            raise RuntimeError("redraw did not flip the authenticated right route to its other owned framebuffer")
        if require_joint_native_x11:
            native = redraws[1][1].groups()
            if native[:4] != (left[0], left[1], left[3], left[2]) or any(
                    int(value) > 0xFFFFFFFF for value in native):
                raise RuntimeError("joint native redraw did not flip the authenticated left route")

    return True


def wait_for_guest_receipt(
    path: Path, deadline: float, require_logind: bool, require_bridge: bool,
    require_authenticated: bool = False, require_dual_retained: bool = False,
    require_dual_pam: bool = False, require_dual_replay: bool = False,
    require_dual_input: bool = False, require_dual_redraw: bool = False,
    require_dual_x11_identity: bool = False, require_dual_x11_replay: bool = False,
    require_dual_x11_redraw: bool = False, require_joint_native_x11: bool = False,
) -> None:
    while time.monotonic() < deadline:
        serial = path.read_text(errors="replace")
        # Never decide on a marker that is still being written.
        lines = serial[:serial.rfind("\n") + 1].splitlines()
        if guest_receipt_complete(lines, require_logind, require_bridge, require_authenticated,
                                  require_dual_retained, require_dual_pam, require_dual_replay,
                                  require_dual_input, require_dual_redraw, require_dual_x11_identity,
                                  require_dual_x11_replay, require_dual_x11_redraw,
                                  require_joint_native_x11):
            return
        time.sleep(0.15)
    raise TimeoutError("no complete guest suspend receipt after wake")


def require_all_black_ppm(data: bytes, size: tuple[int, int] = (1280, 800)) -> None:
    width, height = size
    header = re.match(rb"P6\s+([0-9]{1,5})\s+([0-9]{1,5})\s+255\s", data)
    if not header or tuple(map(int, header.groups())) != size:
        raise ValueError(f"QMP protected scanout is not a {width}x{height} PPM")
    pixels = memoryview(data)[header.end():]
    if len(pixels) != width * height * 3 or any(pixels):
        raise ValueError("QMP protected scanout has missing or non-black visible pixels")


AUTH_WAKE_STREAM_FRAMES = 8


def require_authenticated_ppm(data: bytes, *, redraw_frame: int | None = None) -> None:
    header = re.match(rb"P6\s+(1280)\s+(800)\s+255\s", data)
    if not header:
        raise ValueError("authenticated QMP scanout is not a 1280x800 PPM")
    pixels = memoryview(data)[header.end():]
    if len(pixels) != 1280 * 800 * 3:
        raise ValueError("authenticated QMP scanout has missing pixels")
    # Same ordinary Wayland client commits as the pre-sleep GPU pair:
    # independently sample the interior of both windows and background.
    if redraw_frame is None:
        right = (64,102,111)
    elif 1 <= redraw_frame <= AUTH_WAKE_STREAM_FRAMES:
        n = redraw_frame - 1
        right = (211-13*n,93+11*n,167-9*n)
    else:
        raise ValueError("invalid authenticated redraw frame number")
    for x, y, expected in ((340,232,(47,71,68)), (830,302,right), (20,20,(27,33,58))):
        offset = 3 * (1280 * y + x)
        actual = tuple(pixels[offset:offset+3])
        if any(abs(a-b) > 4 for a,b in zip(actual,expected)):
            raise ValueError(f"authenticated wake pixel at ({x},{y}) is {actual}, expected {expected}")


def capture_authenticated_crtc(qmp_path: Path, serial: Path, barrier: Path,
                               output: Path, *, redraw_frame: int | None = None) -> None:
    stage = f"AUTH_REDRAW_{redraw_frame}" if redraw_frame is not None else "AUTH_SCENE"
    awaiting = f"MELANIA_NATIVE_SLEEP_{stage}_AWAITING_QMP=true"
    confirmed = f"MELANIA_NATIVE_SLEEP_{stage}_QMP_CAPTURE_CONFIRMED=true"
    deadline = time.monotonic() + 16
    while time.monotonic() < deadline:
        lines = serial.read_text(errors="replace").splitlines()
        if any(line.startswith(("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=",
                                "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=")) for line in lines):
            raise RuntimeError("guest ended before independent authenticated scene capture")
        if awaiting in lines:
            break
        time.sleep(0.10)
    else:
        raise TimeoutError("guest did not hold the authenticated scene for QMP")
    if barrier.parent != qmp_path.parent or not barrier.is_socket():
        raise RuntimeError("missing private authenticated capture barrier socket")
    for attempt in range(10):
        qmp(qmp_path, "screendump", {
            "filename": str(output), "format": "ppm", "device": "sleep-gpu", "head": 0,
        })
        try:
            require_authenticated_ppm(output.read_bytes(), redraw_frame=redraw_frame)
            break
        except ValueError:
            if attempt == 9:
                raise
            time.sleep(0.10)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(2)
        conn.connect(str(barrier))
        conn.sendall(b"R" if redraw_frame is not None else b"A")
        ack_deadline = time.monotonic() + 4
        while time.monotonic() < ack_deadline:
            if confirmed in serial.read_text(
                errors="replace"
            ).splitlines():
                break
            time.sleep(0.08)
        else:
            raise TimeoutError("guest did not acknowledge the authenticated screenshot")
    print(f"MELANIA_QEMU_AUTHENTICATED_CRTC_REDRAW={redraw_frame}" if redraw_frame is not None else
          "MELANIA_QEMU_AUTHENTICATED_CRTC_BOTH_WINDOWS=true", flush=True)


def require_authenticated_stream(serial: str) -> None:
    # Validate routing, ownership and ordering independently of the guest's
    # pass markers. Each callback must follow the matching observed flip.
    flip_prefix = "MELANIA_NATIVE_SLEEP_AUTH_REDRAW_FLIP "
    callback_prefix = "MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE="
    upload_prefix = "MELANIA_NATIVE_SLEEP_AUTH_REDRAW_UPLOAD "
    upload = None
    uploaded_bytes = 0
    pending = None
    completed = 0
    first = None
    previous = None
    for line in serial.splitlines():
        if line.startswith(flip_prefix):
            m = re.fullmatch(r"frame=(\d+) connector=(\d+) crtc=(\d+) old_fb=(\d+) fb=(\d+) vblank=(\d+)",
                             line[len(flip_prefix):])
            if m is None or pending is not None:
                raise ValueError("invalid authenticated wake flip sequence")
            frame, connector, crtc, old_fb, fb, vblank = map(int, m.groups())
            if (frame != completed + 1 or frame > AUTH_WAKE_STREAM_FRAMES or
                    not all((connector, crtc, old_fb, fb)) or old_fb == fb or not 0 <= vblank < 2**32):
                raise ValueError("invalid authenticated wake flip route")
            if first is None:
                first = (connector, crtc, frozenset((old_fb,fb)))
            if (connector, crtc, frozenset((old_fb,fb))) != first:
                raise ValueError("authenticated wake left its two owned framebuffers")
            if previous is not None and (previous[0] != old_fb or
                    not 0 < (vblank - previous[1]) % (2**32) < (2**31)):
                raise ValueError("authenticated wake front or kernel sequence went backwards")
            pending = frame
            previous = (fb,vblank)
        elif line.startswith(upload_prefix):
            m = re.fullmatch(r"frame=(\d+) slot=(\d+) bytes=(\d+) reused=(\d+)",
                             line[len(upload_prefix):])
            if m is None or upload is not None or pending is None:
                raise ValueError("invalid or duplicate authenticated wake texture upload")
            frame, slot, payload, reused = map(int,m.groups())
            if (frame,slot,payload,reused)!=(pending,2,360*224*4,1):
                raise ValueError("wake update did not upload only the changed window")
            upload = frame
            uploaded_bytes += payload
        elif line.startswith(callback_prefix):
            if pending is None or upload != pending or line != callback_prefix + str(pending):
                raise ValueError("authenticated wake callback preceded its flip")
            completed = pending
            pending = upload = None
    if pending is not None or completed != AUTH_WAKE_STREAM_FRAMES:
        raise ValueError("authenticated wake stream was incomplete")
    print(f"MELANIA_QEMU_AUTHENTICATED_REDRAW_TOTAL_UPLOAD_BYTES={uploaded_bytes}",flush=True)


def probe_authenticated_usb(qmp_path: Path, serial: Path, *, dual: bool = False) -> None:
    def wait(marker: str, budget: float) -> None:
        deadline = time.monotonic() + budget
        while time.monotonic() < deadline:
            text = serial.read_text(errors="replace")
            lines = text[:text.rfind("\n") + 1].splitlines()
            if marker in lines:
                return
            if any(line.startswith(("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=",
                                    "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=")) for line in lines):
                raise RuntimeError("guest ended before authenticated input receipt")
            time.sleep(0.06)
        raise TimeoutError("no authenticated guest input receipt: " + marker)

    wait("MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true", 5)
    def event(tag: str, data: dict) -> None:
        qmp(qmp_path,"input-send-event",{"events":[{"type":tag,"data":data}]})
    # Click the center in the full desktop viewport. The dual fixture
    # targets global (1280+838,302) on a 2304x768 layout, not head-local pixels.
    x_raw, y_raw = (30122, 12885) if dual else (21247, 12370)
    qmp(qmp_path,"input-send-event",{"events":[
        {"type":"abs","data":{"axis":"x","value":x_raw}},
        {"type":"abs","data":{"axis":"y","value":y_raw}},
    ]})
    for down in (True,False):
        event("btn",{"down":down,"button":"left"})
    for down in (True,False):
        event("key",{"down":down,"key":{"type":"qcode","data":"f9"}})
    wait("MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true", 6)
    print("MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true" if dual else
          "MELANIA_QEMU_AUTHENTICATED_REAL_USB_INPUT=true", flush=True)


def require_dual_replay_ppm(data: bytes, index: int, *, redraw: bool = False, pre_dma: bool = False) -> None:
    if index not in (0, 1):
        raise ValueError("unrecognized retained replay output")
    width, height = ((1280, 800), (1024, 768))[index]
    header = re.match(rb"P6\s+([0-9]{1,5})\s+([0-9]{1,5})\s+255\s", data)
    if not header or tuple(map(int, header.groups())) != (width, height):
        raise ValueError("dual retained replay has the wrong PPM geometry")
    pixels = memoryview(data)[header.end():]
    if len(pixels) != width * height * 3:
        raise ValueError("dual retained replay is missing visible pixels")
    # Independent fixed fixture coordinates. The second window clamps
    # to the inner right margin of the physically narrower 1024 head.
    center, rgb = (((340, 232), (47, 71, 68)), ((838, 302), (64, 102, 111)))[index]
    if redraw and index == 1:
        rgb = (211, 93, 167)
    if pre_dma and index == 1:
        rgb = (222, 143, 45)
    x, y = center
    background = (20, 31, 46) if pre_dma else (27, 33, 58)
    samples = ((20, 20, background), (x, y, rgb),
               (x - 100, y - 70, rgb), (x + 100, y + 70, rgb))
    for x, y, expected in samples:
        offset = 3 * (width * y + x)
        actual = tuple(pixels[offset:offset+3])
        if any(abs(a-b) > 4 for a,b in zip(actual,expected)):
            raise ValueError(f"dual retained head {index} pixel ({x},{y}) is {actual}, expected {expected}")


def require_x11_original_ppm(data: bytes, index: int) -> None:
    if index not in (0, 1):
        raise ValueError("X11 fixture requires the exact two-head cohort")
    width, height = ((1280, 800), (1024, 768))[index]
    header = re.match(rb"P6\s+([0-9]{1,5})\s+([0-9]{1,5})\s+255\s", data)
    if not header or tuple(map(int, header.groups())) != (width, height):
        raise ValueError("X11 original QMP head has wrong PPM geometry")
    pixels = memoryview(data)[header.end():]
    if len(pixels) != width * height * 3:
        raise ValueError("X11 original QMP head has truncated pixel evidence")
    # Independent fixed fixture coordinates: 280x180 Wayland slot 1 at
    # (160,120) on head 0 and GTK/X11 slot 2 at (650,190) on head 1.
    x, y, color = ((300,210,(31,135,204)), (790,280,(214,59,36)))[index]
    for sx, sy, want in [(20,20,(20,31,46)), (x,y,color),
                         (x-70,y-45,color), (x+70,y+45,color)]:
        offset=3*(sy*width+sx)
        actual=tuple(pixels[offset:offset+3])
        if any(abs(a-b)>4 for a,b in zip(actual,want)):
            raise ValueError(f"X11 fixture head {index} pixel ({sx},{sy}) is {actual}, expected {want}")


def require_x11_fresh_right(previous: bytes, current: bytes) -> None:
    require_x11_original_ppm(previous, 1)
    header = b"P6\n1024 768\n255\n"
    if not previous.startswith(header) or not current.startswith(header) or len(current) != len(previous):
        raise ValueError("X11 right redraw lost its exact scanout dimensions")
    start = len(header)
    for y in range(768):
        row = start + 3 * 1024 * y
        end = row + 3 * 1024
        if 190 <= y < 370:
            a, b = row + 3 * 650, row + 3 * 930
            expected = previous[row:a] + bytes((94,201,88)) * 280 + previous[b:end]
            if previous[a:b] != bytes((214,59,36)) * 280:
                raise ValueError("original X11 window pixels differ from the exact red fixture")
        else:
            expected = previous[row:end]
        if current[row:end] != expected:
            raise ValueError(f"fresh X11 right pixels or surrounding background differ at row {y}")


def require_joint_native_left_ppm(data: bytes, rgb: tuple[int, int, int],
                                  previous: bytes | None = None) -> None:
    """Check the complete original 360x224 native window on the 1280x800 left head."""
    header = b"P6\n1280 800\n255\n"
    if not data.startswith(header) or len(data) != len(header) + 1280 * 800 * 3:
        raise ValueError("joint native capture lost the exact left scanout geometry")
    if previous is not None and (not previous.startswith(header) or len(previous) != len(data)):
        raise ValueError("joint native capture lost the original left framebuffer")
    for y in range(800):
        row = len(header) + 3 * 1280 * y
        end = row + 1280 * 3
        if not 120 <= y < 344:
            if previous is not None and data[row:end] != previous[row:end]:
                raise ValueError("joint redraw changed a left pixel outside the native window")
            continue
        lo, hi = row + 160 * 3, row + 520 * 3
        if previous is not None and (data[row:lo] != previous[row:lo] or data[hi:end] != previous[hi:end]):
            raise ValueError("joint redraw changed the surrounding left desktop")
        if any(abs(data[n] - rgb[(n - lo) % 3]) > 4 for n in range(lo, hi)):
            raise ValueError("joint redraw did not fill its original native window")


def capture_protected_crtc(qmp_path: Path, serial: Path, barrier: Path, output: Path,
                           *, second: Path | None = None, replay: bool = False,
                           unchanged_left: Path | None = None,
                           x11_presleep: bool = False,
                           x11_reference: tuple[Path, Path] | None = None,
                           x11_unchanged_right: Path | None = None,
                           pre_dma: bool = False, wait_seconds: float = 16,
                           joint_pre_dma: bool = False,
                           joint_post_reference: tuple[Path, Path] | None = None) -> None:
    joint_post = joint_post_reference is not None
    redraw = unchanged_left is not None or joint_post
    x11_fresh = x11_unchanged_right is not None
    if joint_pre_dma and (not pre_dma or joint_post):
        raise ValueError("joint pre-S3 sample must use the exact pre-DMA stage")
    if joint_post and (not replay or pre_dma or x11_fresh or x11_presleep or x11_reference is not None or
                       unchanged_left is not None or second is None or
                       len({*joint_post_reference,output,second}) != 4):
        raise ValueError("joint post-S3 capture must preserve both independent X11-redraw references")
    if pre_dma and (not replay or redraw or second is None or
            x11_presleep or x11_reference is not None or x11_fresh):
        raise ValueError("pre-S3 DMA-BUF capture must use only the independent two-head replay fixture")
    if x11_fresh and (not redraw or x11_unchanged_right in (unchanged_left,output,second)):
        raise ValueError("X11 redraw requires both independent retained references")
    if x11_presleep and (replay or x11_reference is not None or second is None):
        raise ValueError("X11 pre-sleep capture requires two original live fronts")
    if x11_reference is not None and (not replay or redraw or second is None or
            len({*x11_reference,output,second}) != 4):
        raise ValueError("X11 replay requires distinct prior two-head snapshots and no redraw")
    if redraw and (not replay or unchanged_left in (output, second)):
        raise ValueError("dual redraw requires independent earlier left-front evidence")
    if replay and second is None:
        raise ValueError("dual retained replay requires two captured heads")
    if second is not None and second == output:
        raise ValueError("dual protected heads must use separate evidence files")
    stage = "PRE_DMA" if pre_dma else "X11_PRESLEEP" if x11_presleep else (
        (("X11_REDRAW_1" if x11_fresh else "DUAL_REDRAW_1") if redraw else "DUAL_SCENE") if replay else (
            "DUAL_BLACKOUT" if second is not None else "BLACKOUT"))
    awaiting = f"MELANIA_NATIVE_SLEEP_{stage}_AWAITING_QMP=true"
    confirmed = f"MELANIA_NATIVE_SLEEP_{stage}_QMP_CAPTURE_CONFIRMED=true"
    restored = ("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true"
                if second is not None else "MELANIA_NATIVE_SLEEP_BLACKOUT_CONSOLE_RESTORED=true")
    deadline = time.monotonic() + wait_seconds
    while time.monotonic() < deadline:
        lines = serial.read_text(errors="replace").splitlines()
        if any(line.startswith(("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=",
                                "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=")) for line in lines):
            raise RuntimeError("guest ended before independent protected scanout capture")
        if restored in lines:
            raise RuntimeError("QMP capture missed the protected scanout")
        if awaiting in lines:
            break
        time.sleep(0.10)
    else:
        raise TimeoutError("guest did not hold protected scanout for QMP")
    # The guest waits on a private virtio serial port, so a newer console
    # or a splash cannot silently replace the protected image in this test.
    if barrier.parent != qmp_path.parent or not barrier.is_socket():
        raise RuntimeError("missing private protected capture barrier socket")
    heads = [(0, output, (1280, 800))]
    if second is not None:
        heads.append((1, second, (1024, 768)))
    for attempt in range(10):
        try:
            for index, filename, size in heads:
                qmp(qmp_path, "screendump", {
                    "filename": str(filename), "format": "ppm", "device": "sleep-gpu", "head": index,
                })
                data = filename.read_bytes()
                if x11_presleep or x11_reference is not None:
                    require_x11_original_ppm(data, index)
                    if x11_reference is not None and data != x11_reference[index].read_bytes():
                        raise ValueError(f"X11 head {index} does not match the independent pre-sleep capture")
                elif x11_fresh:
                    if index == 0:
                        if data != unchanged_left.read_bytes():
                            raise ValueError("X11 redraw disturbed the unaffected left scanout")
                    else:
                        require_x11_fresh_right(x11_unchanged_right.read_bytes(), data)
                elif joint_pre_dma:
                    if index == 0:
                        require_joint_native_left_ppm(data, (222,143,45))
                    else:
                        require_x11_original_ppm(data, index)
                elif joint_post:
                    if index == 0:
                        require_joint_native_left_ppm(data, (211,93,167), joint_post_reference[0].read_bytes())
                    elif data != joint_post_reference[1].read_bytes():
                        raise ValueError("native DMA-BUF redraw changed the already verified X11 scanout")
                elif replay:
                    require_dual_replay_ppm(data, index, redraw=redraw, pre_dma=pre_dma)
                    if redraw and index == 0 and data != unchanged_left.read_bytes():
                        raise ValueError("unaffected left front differs from the independent restored image")
                else:
                    require_all_black_ppm(data, size)
            break
        except ValueError:
            if attempt == 9:
                raise
            time.sleep(0.10)
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(2)
        conn.connect(str(barrier))
        conn.sendall(b"P" if pre_dma else b"X" if x11_presleep else (
            ((b"F" if x11_fresh else b"T") if redraw else b"S") if replay else (b"D" if second is not None else b"B")))
        ack_deadline = time.monotonic() + 4
        while time.monotonic() < ack_deadline:
            if confirmed in serial.read_text(errors="replace").splitlines():
                break
            time.sleep(0.08)
        else:
            raise TimeoutError("guest did not acknowledge the protected screenshot")
    if pre_dma:
        print("MELANIA_QEMU_PRE_DMA_CRTC_WINDOWS_VERIFIED=true", flush=True)
    elif x11_presleep:
        print("MELANIA_QEMU_X11_PRESLEEP_QMP_CAPTURE_CONFIRMED=true", flush=True)
    elif x11_fresh:
        print("MELANIA_QEMU_X11_FRESH_RIGHT_AND_UNCHANGED_LEFT=true", flush=True)
    elif joint_post:
        print("MELANIA_QEMU_JOINT_S3_NATIVE_LEFT_AND_X11_RIGHT_VERIFIED=true", flush=True)
    elif replay:
        if x11_reference is not None:
            print("MELANIA_QEMU_X11_RETAINED_PIXELS_BOTH_HEADS_UNCHANGED=true", flush=True)
        print("MELANIA_QEMU_DUAL_REDRAW_CRTC_WINDOWS_VERIFIED=true" if redraw else
              "MELANIA_QEMU_DUAL_REPLAY_CRTC_WINDOWS_VERIFIED=true", flush=True)
    else:
        print("MELANIA_QEMU_DUAL_PROTECTED_CRTC_QMP_ALL_BLACK=true" if second is not None else
              "MELANIA_QEMU_PROTECTED_CRTC_QMP_ALL_BLACK=true", flush=True)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--qmp", type=Path, required=True)
    parser.add_argument("--serial", type=Path, required=True)
    parser.add_argument("--timeout", type=float, required=True)
    proof = parser.add_mutually_exclusive_group()
    proof.add_argument("--require-logind", action="store_true")
    proof.add_argument("--require-bridge", action="store_true")
    proof.add_argument("--require-dual-retained", action="store_true")
    parser.add_argument("--require-authenticated", action="store_true")
    parser.add_argument("--require-dual-pam", action="store_true")
    parser.add_argument("--require-dual-replay", action="store_true")
    parser.add_argument("--require-dual-input", action="store_true")
    parser.add_argument("--require-dual-redraw", action="store_true")
    parser.add_argument("--require-dual-x11-identity", action="store_true")
    parser.add_argument("--require-dual-x11-replay", action="store_true")
    parser.add_argument("--require-dual-x11-redraw", action="store_true")
    parser.add_argument("--require-pre-dma", action="store_true")
    parser.add_argument("--require-joint-native-x11", action="store_true")
    parser.add_argument("--require-input", action="store_true")
    parser.add_argument("--screen-socket", type=Path)
    parser.add_argument("--screen-report", type=Path)
    args = parser.parse_args()
    if args.require_input and not args.require_authenticated:
        parser.error("USB wake proof requires authenticated scanout")
    if args.require_authenticated and not args.require_bridge:
        parser.error("authenticated proof requires the screen bridge")
    if args.require_dual_pam and not args.require_dual_retained:
        parser.error("dual PAM requires the retained two-head proof")
    if args.require_dual_replay and not args.require_dual_pam:
        parser.error("dual replay requires the isolated PAM proof")
    if args.require_dual_input and not args.require_dual_replay:
        parser.error("dual USB input requires both independently captured retained windows")
    if args.require_dual_redraw and not args.require_dual_input:
        parser.error("dual Wayland redraw requires the exact retained USB-input target")
    if args.require_dual_x11_redraw and not args.require_dual_x11_replay:
        parser.error("scoped X11 F9 requires original X11 pixel replay")
    if args.require_dual_x11_replay and not args.require_dual_x11_identity:
        parser.error("X11 pixel replay requires the exact original-client identity")
    if args.require_dual_x11_identity and not (args.require_dual_retained and args.require_dual_pam and
                                              args.require_dual_replay == args.require_dual_x11_replay and
                                              not args.require_dual_input and not args.require_dual_redraw):
        parser.error("X11 identity/replay requires a protected dual-PAM guest without input")
    if args.require_joint_native_x11 and not (args.require_dual_x11_redraw and args.require_pre_dma):
        parser.error("joint S3 requires the original X11 F9 and native pre-S3 DMA-BUF checks")
    if args.require_pre_dma and not (args.require_dual_redraw or args.require_joint_native_x11):
        parser.error("pre-S3 DMA-BUF belongs only to the scoped dual redraw")
    needs_screens = args.require_bridge or args.require_dual_retained
    if ((args.screen_socket is not None) != needs_screens or
            (args.screen_report is not None) != needs_screens):
        parser.error("bridge proof requires both protected screenshot flags")
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        parser.error("disposable QEMU opt-in required")
    deadline = time.monotonic() + args.timeout
    while not args.qmp.is_socket():
        if time.monotonic() >= deadline:
            raise TimeoutError("private QEMU monitor did not appear")
        time.sleep(0.10)
    if args.qmp.parent.stat().st_mode & 0o077:
        raise RuntimeError("QEMU monitor directory must be private")
    machine = qmp(args.qmp, "query-current-machine")
    if not isinstance(machine, dict) or machine.get("wakeup-suspend-support") is not True:
        raise RuntimeError("QEMU did not advertise wakeup-suspend-support")

    def state() -> str:
        value = qmp(args.qmp, "query-status")
        if not isinstance(value, dict) or not isinstance(value.get("status"), str):
            raise RuntimeError("invalid QMP status")
        return value["status"]

    x11_reference = None
    if args.require_joint_native_x11:
        report = args.screen_report.resolve()
        # The native buffer is briefly visible, then backed by its
        # retained SHM so the full original image can be replayed.
        capture_protected_crtc(args.qmp,args.serial,args.screen_socket,
                               report / "pre-dma-0.ppm",second=report / "pre-dma-1.ppm",
                               replay=True,pre_dma=True,joint_pre_dma=True,
                               wait_seconds=max(0.1,deadline-time.monotonic()))
    if args.require_dual_x11_replay:
        report = args.screen_report.resolve()
        x11_reference = (report / "x11-presleep-0.ppm", report / "x11-presleep-1.ppm")
        capture_protected_crtc(args.qmp,args.serial,args.screen_socket,
                               x11_reference[0],second=x11_reference[1],x11_presleep=True,
                               wait_seconds=max(0.1, deadline-time.monotonic()))
    # Wait for the guest's opt-in and for the hypervisor to observe
    # actual hardware suspend. Never substitute QMP stop/cont for that.
    saw_pre_dma = args.require_joint_native_x11
    if saw_pre_dma and (report / "pre-dma-1.ppm").read_bytes() != x11_reference[1].read_bytes():
        raise ValueError("pre-S3 native DMA-BUF disturbed the exact X11 right front")
    while time.monotonic() < deadline:
        lines = args.serial.read_text(errors="replace").splitlines()
        if any(line.startswith(("MELANIA_QEMU_SYSTEM_SLEEP_FAIL=", "MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT="))
               for line in lines):
            raise RuntimeError("guest ended before confirmed ACPI S3")
        if args.require_pre_dma and not saw_pre_dma and "MELANIA_NATIVE_SLEEP_PRE_DMA_AWAITING_QMP=true" in lines:
            if state() != "running":
                raise RuntimeError("pre-S3 DMA-BUF observer missed the live run")
            capture_protected_crtc(args.qmp, args.serial, args.screen_socket,
                args.screen_report / "pre-dma-0.ppm", second=args.screen_report / "pre-dma-1.ppm",
                replay=True, pre_dma=True)
            saw_pre_dma = True
        if "MELANIA_QEMU_SYSTEM_SLEEP_WATCHING=true" in lines and state() == "suspended":
            if args.require_pre_dma and not saw_pre_dma:
                raise RuntimeError("S3 began before independently verified initial DMA-BUF scanout")
            break
        time.sleep(0.15)
    else:
        if args.require_bridge:
            # This is troubleshooting evidence only; never confuse it
            # with a post-resume protected screenshot or send the barrier.
            try:
                qmp(args.qmp, "screendump", {
                    "filename": str(args.screen_report.resolve() / "before-suspend-failure.ppm"),
                    "format": "ppm", "device": "sleep-gpu", "head": 0,
                })
            except (OSError, RuntimeError, ValueError) as error:
                print(f"QMP pre-suspend diagnostic capture failed: {error}", flush=True)
        raise TimeoutError("QEMU did not enter confirmed ACPI S3")
    print("MELANIA_QEMU_ACPI_S3_SUSPENDED=true", flush=True)
    time.sleep(4.0)
    if state() != "suspended":
        raise RuntimeError("VM woke before the dedicated QMP wake command")
    qmp(args.qmp, "system_wakeup")
    resume_deadline = time.monotonic() + 10
    while state() != "running":
        if time.monotonic() >= resume_deadline:
            raise TimeoutError("QEMU did not resume after wake request")
        time.sleep(0.15)
    print("MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true", flush=True)
    if args.require_bridge:
        capture_protected_crtc(args.qmp, args.serial, args.screen_socket,
                               args.screen_report.resolve() / "protected-wake.ppm")
    if args.require_dual_retained:
        capture_protected_crtc(args.qmp, args.serial, args.screen_socket,
                               args.screen_report.resolve() / "dual-protected-wake-0.ppm",
                               second=args.screen_report.resolve() / "dual-protected-wake-1.ppm")
    if args.require_dual_replay:
        capture_protected_crtc(args.qmp, args.serial, args.screen_socket,
                               args.screen_report.resolve() / "dual-scene-wake-0.ppm",
                               second=args.screen_report.resolve() / "dual-scene-wake-1.ppm", replay=True,
                               x11_reference=x11_reference)
    if args.require_dual_input or args.require_dual_x11_redraw:
        probe_authenticated_usb(args.qmp, args.serial, dual=True)
    if args.require_dual_x11_redraw:
        report = args.screen_report.resolve()
        capture_protected_crtc(args.qmp,args.serial,args.screen_socket,
                               report / "x11-redraw-wake-0.ppm", second=report / "x11-redraw-wake-1.ppm",
                               replay=True, unchanged_left=report / "dual-scene-wake-0.ppm",
                               x11_unchanged_right=report / "dual-scene-wake-1.ppm")
    if args.require_joint_native_x11:
        capture_protected_crtc(args.qmp,args.serial,args.screen_socket,
                               report / "dual-redraw-wake-0.ppm",second=report / "dual-redraw-wake-1.ppm",
                               replay=True,joint_post_reference=(report / "x11-redraw-wake-0.ppm",
                                                                 report / "x11-redraw-wake-1.ppm"))
    if args.require_dual_redraw:
        report = args.screen_report.resolve()
        capture_protected_crtc(args.qmp, args.serial, args.screen_socket,
                               report / "dual-redraw-wake-0.ppm", second=report / "dual-redraw-wake-1.ppm",
                               replay=True, unchanged_left=report / "dual-scene-wake-0.ppm")
    if args.require_authenticated:
        capture_authenticated_crtc(args.qmp,args.serial,args.screen_socket,
                                   args.screen_report.resolve() / "authenticated-wake.ppm")
    if args.require_input:
        probe_authenticated_usb(args.qmp,args.serial)
        for frame in range(1, AUTH_WAKE_STREAM_FRAMES+1):
            capture_authenticated_crtc(args.qmp,args.serial,args.screen_socket,
                                       args.screen_report.resolve() / f"authenticated-redraw-{frame}.ppm",
                                       redraw_frame=frame)
    wait_for_guest_receipt(args.serial, time.monotonic() + 30, args.require_logind,
                           args.require_bridge, args.require_authenticated, args.require_dual_retained,
                           args.require_dual_pam, args.require_dual_replay, args.require_dual_input,
                           args.require_dual_redraw, args.require_dual_x11_identity,
                           args.require_dual_x11_replay, args.require_dual_x11_redraw,
                           args.require_joint_native_x11)
    if args.require_input:
        require_authenticated_stream(args.serial.read_text(errors="replace"))
    if state() != "running":
        raise RuntimeError("guest no longer running after suspend receipt")
    # ACPI S5 is a separate capability: this fixture measures S3 only.
    # The disposable guest has flushed its writes and the complete receipt.
    qmp(args.qmp, "quit")
    print("MELANIA_QEMU_POST_RESUME_TEARDOWN=true", flush=True)


if __name__ == "__main__":
    main()
