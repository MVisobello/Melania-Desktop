#!/usr/bin/env python3
"""Verify ordered proof for a future isolated post-S3 GTK clipboard lane.

Neither this verifier nor the GTK fixture grants selection authority.
"""
from pathlib import Path
import argparse
import hashlib
import re

ROLES = ("WAYLAND", "X11")
MIMES = {"text/plain", "text/plain;charset=utf-8"}
CLIENT = re.compile(
    r"MELANIA_QEMU_X11_WAKE_CLIP_CLIENT role=(WAYLAND|X11) pid=([1-9][0-9]*) "
    r"start=([1-9][0-9]*) phase=(armed|copy|read_requested|pasted) "
    r"digest=(-|[0-9a-f]{64}) mono_us=([1-9][0-9]*)")
# Emission is reserved for the future actual protocol hooks and GTK
# processes. These receipts are not synthesized by the runner.
BRIDGE = re.compile(
    r"MELANIA_NATIVE_X11_WAKE_CLIP phase=(open|owner|requested|revoked) "
    r"direction=(-|W2X|X2W) source=(-|WAYLAND|X11) target=(-|WAYLAND|X11) "
    r"owner_pid=([0-9]+) owner_start=([0-9]+) owner_resource=(-|0x[1-9a-f][0-9a-f]*) "
    r"request_pid=([0-9]+) request_start=([0-9]+) request_resource=(-|0x[1-9a-f][0-9a-f]*) "
    r"mime=(-|text/plain(?:;charset=utf-8)?) mono_us=([1-9][0-9]*)")


def digest(token, sender):
    return hashlib.sha256(f"melania-wake:{token}:{sender}".encode()).hexdigest()


USB_STAGES = ((1,68),(1,46),(2,68),(2,47),(2,46),(1,47),(2,87))
USB_PREFIX = "MELANIA_NATIVE_X11_WAKE_CLIP_USB_"


def verify_usb(lines, open_index, revoke_index):
    profiles = [line for line in lines if line.startswith("MELANIA_NATIVE_X11_WAKE_CLIP_INPUT=")]
    if profiles != ["MELANIA_NATIVE_X11_WAKE_CLIP_INPUT=real_usb"]:
        raise ValueError("the clipboard must report real USB rather than fixture control")
    wanted = [
        f"{USB_PREFIX}{edge} sequence={i} slot={slot} evdev={key}"
        for i,(slot,key) in enumerate(USB_STAGES,1)
        for edge in ("WAIT","CLICK_FOCUS","DELIVERED")
    ]
    got = [(i,line) for i,line in enumerate(lines) if line.startswith(USB_PREFIX)]
    if ([line for _,line in got] != wanted or not
            (open_index < got[0][0] < got[-1][0] < revoke_index)):
        raise ValueError("wrong, missing, repeated or out-of-scope physical clipboard gestures")


def verify(bridge_lines, client_logs, pinned, token, require_usb=False):
    if re.fullmatch(r"[0-9a-f]{32}", token) is None:
        raise ValueError("the diagnostic token must be fresh 128-bit hexadecimal")
    if set(pinned) != set(ROLES) or set(client_logs) != set(ROLES):
        raise ValueError("exactly the two original peers are required")
    if any(not all(isinstance(part, int) and part > 0 for part in pinned[role])
           or len(pinned[role]) != 2 for role in ROLES) or pinned["WAYLAND"] == pinned["X11"]:
        raise ValueError("invalid or duplicate original peer identity")

    if bridge_lines.count("MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true") != 1:
        raise ValueError("missing accepted PAM receipt")
    accepted_index = bridge_lines.index("MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true")
    frame_indices = [i for i, line in enumerate(bridge_lines) if re.fullmatch(
        r"MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=(?:true|false)", line)]
    bridge = []
    for i, line in enumerate(bridge_lines):
        if line.startswith("MELANIA_NATIVE_X11_WAKE_CLIP "):
            match = BRIDGE.fullmatch(line)
            if match is None:
                raise ValueError("malformed scoped bridge receipt")
            bridge.append((i, *match.groups()))
    if len(bridge) != 6 or len(frame_indices) != 1 or not accepted_index < frame_indices[0] < bridge[0][0]:
        raise ValueError("scope must start after PAM and the scoped KMS redraw")
    cleared = "MELANIA_NATIVE_X11_WAKE_CLIP_STALE_BOTH_CLEARED=true"
    if bridge_lines.count(cleared) != 1 or not frame_indices[0] < bridge_lines.index(cleared) < bridge[0][0]:
        raise ValueError("actual stale selections must be confirmed absent before opening scope")
    empty = "MELANIA_NATIVE_X11_WAKE_CLIP_FINAL_SELECTIONS_EMPTY=true"
    if bridge_lines.count(empty) != 1 or not bridge[-2][0] < bridge_lines.index(empty) < bridge[-1][0]:
        raise ValueError("the real two selection routes must be empty before scope revocation")
    revoked = "MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true"
    if bridge_lines.count(revoked) != 1 or bridge[-1][0] >= bridge_lines.index(revoked):
        raise ValueError("scope must close before normal revocation is confirmed")

    if require_usb:
        verify_usb(bridge_lines,bridge[0][0],bridge[-1][0])

    expected = [
        ("open", "-", "-", "-"), ("owner", "W2X", "WAYLAND", "X11"),
        ("requested", "W2X", "WAYLAND", "X11"), ("owner", "X2W", "X11", "WAYLAND"),
        ("requested", "X2W", "X11", "WAYLAND"), ("revoked", "-", "-", "-"),
    ]
    if [row[1:5] for row in bridge] != expected:
        raise ValueError("unexpected owner/transfer order or direction")
    times = [int(row[-1]) for row in bridge]
    if times != sorted(set(times)) or times[-1] - times[0] > 12_000_000:
        raise ValueError("bridge exceeded its strict monotonic scope")
    for row in (bridge[0], bridge[-1]):
        if row[5:12] != ("0", "0", "-", "0", "0", "-", "-"):
            raise ValueError("an open/revoked receipt must not grant an owner or MIME")
    for owner, request in ((bridge[1], bridge[2]), (bridge[3], bridge[4])):
        if tuple(map(int, owner[5:7])) != pinned[owner[3]] or owner[7] == "-":
            raise ValueError("selection owner is not independently tied to the original source")
        if owner[5:8] != request[5:8] or owner[8:12] != ("0", "0", "-", "-") or request[11] not in MIMES:
            raise ValueError("wrong owner/resource or non-text transfer")
        if tuple(map(int, request[8:10])) != pinned[request[4]] or request[10] == "-":
            raise ValueError("requestor is not independently tied to the original target")

    client = {}
    for role, lines in client_logs.items():
        seen = {}
        for line in lines:
            if "MELANIA_QEMU_X11_WAKE_CLIP_FIXTURE_FAIL=" in line or "PASTE_FAILED=" in line:
                raise ValueError("GTK runtime reported a clipboard failure")
            if line.startswith("MELANIA_QEMU_X11_WAKE_CLIP_CLIENT "):
                match = CLIENT.fullmatch(line)
                if match is None:
                    raise ValueError("malformed client receipt")
                actual, pid, start, phase, got, tick = match.groups()
                if actual != role or (int(pid), int(start)) != pinned[role] or phase in seen:
                    raise ValueError("wrong client identity or repeated operation")
                seen[phase] = (got, int(tick))
        order = ["armed", "copy", "read_requested", "pasted"] if role == "WAYLAND" else [
            "armed", "read_requested", "pasted", "copy"]
        if list(seen) != order or [seen[phase][1] for phase in order] != sorted(
                {seen[phase][1] for phase in order}):
            raise ValueError("expected exactly one real client operation in each phase")
        if seen["armed"][0] != "-" or seen["read_requested"][0] != "-" or seen["copy"][0] != digest(token, role):
            raise ValueError("missing fresh copy token or unexpectedly supplied read data")
        if seen["pasted"][0] != digest(token, next(peer for peer in ROLES if peer != role)):
            raise ValueError("GTK pasted wrong or stale content")
        client[role] = {phase: tick for phase, (_, tick) in seen.items()}

    wl, x11 = client["WAYLAND"], client["X11"]
    if not (times[0] < wl["armed"] < wl["copy"] < times[1] < x11["read_requested"] <
            times[2] < x11["pasted"] < x11["copy"] < times[3] < wl["read_requested"] <
            times[4] < wl["pasted"] < times[5] and times[0] < x11["armed"] < x11["read_requested"]):
        raise ValueError("request, ownership, receipt, and revocation order did not match real transfers")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bridge", type=Path, required=True)
    parser.add_argument("--wayland", type=Path, required=True)
    parser.add_argument("--x11", type=Path, required=True)
    parser.add_argument("--wayland-id", nargs=2, type=int, required=True, metavar=("PID", "START"))
    parser.add_argument("--x11-id", nargs=2, type=int, required=True, metavar=("PID", "START"))
    parser.add_argument("--token-file", type=Path, required=True)
    parser.add_argument("--require-usb", action="store_true")
    args = parser.parse_args()
    verify(args.bridge.read_text().splitlines(),
           {"WAYLAND": args.wayland.read_text().splitlines(), "X11": args.x11.read_text().splitlines()},
           {"WAYLAND": tuple(args.wayland_id), "X11": tuple(args.x11_id)},
           args.token_file.read_text().strip(), require_usb=args.require_usb)
    print("Verified exact fresh text in both directions inside the protected wake scope.")


if __name__ == "__main__":
    main()
