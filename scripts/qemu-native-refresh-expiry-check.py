#!/usr/bin/env python3
"""Verify the independently sampled exact CRTC route plus retained Wayland expiry."""
import json
from pathlib import Path
import re
import sys


def unique(pattern, trace):
    matches = list(re.finditer(pattern, trace, re.MULTILINE))
    if len(matches) != 1:
        raise ValueError(f"expected unique receipt: {pattern}")
    return matches[0]


def verify(root):
    server = (root / "server.log").read_text()
    client = (root / "client.log").read_text()
    snapshots = []
    for phase, rate in (("baseline", 74993), ("candidate", 60004), ("restored", 74993)):
        trace = (root / f"refresh-{phase}.log").read_text()
        match = unique(r"^MELANIA_QEMU_NATIVE_REFRESH_CRTC=(\{[^\n]+\})$", trace)
        data = json.loads(match[1])
        fields = ("device", "connector", "encoder", "crtc", "framebuffer")
        if data.get("phase") != phase or data.get("refresh_millihz") != rate:
            raise ValueError("unexpected sampled phase/rate")
        if any(not isinstance(data.get(field), int) or data[field] <= 0 for field in fields):
            raise ValueError("invalid exact CRTC/device identity")
        rows = data.get("rows", {})
        if set(rows) != {"74993", "60004"}:
            raise ValueError("both offered full timing rows must remain present")
        for key, values in {"74993": (82290, 1382, 794), "60004": (65000, 1344, 806)}.items():
            row = rows[key]
            if tuple(row.get(field) for field in ("clock", "htotal", "vtotal")) != values or (
                row.get("hdisplay"), row.get("vdisplay")
            ) != (1024, 768):
                raise ValueError("raw timing is not the expected same-resolution refresh")
        snapshots.append(data)
    original, candidate, restored = snapshots
    if any(item[field] != original[field] for item in snapshots for field in (
        "device", "connector", "encoder", "crtc", "rows"
    )):
        raise ValueError("route or advertised inventory changed across preview")
    connector, encoder, crtc = (original[name] for name in ("connector", "encoder", "crtc"))
    pin = fr"connector={connector} crtc={crtc} encoder={encoder}"
    preflight = unique(
        r"^MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2$", server)
    start = unique(fr"^MELANIA_NATIVE_REFRESH_WINDOW_STARTED {pin} fb=([1-9]\d*) candidate_millihz=60004 timeout_ms=50000$", server)
    repeat = unique(r"^MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb=([1-9]\d*) vblank=\d+$", server)
    user = unique(r"^MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true$", server)
    expiry = unique(r"^MELANIA_NATIVE_REFRESH_TYPED_EXPIRY_MS=(\d+)$", server)
    rollback = unique(fr"^MELANIA_NATIVE_REFRESH_RESTORED {pin} fb=([1-9]\d*) refresh_millihz=74993 vblank=\d+ elapsed_ms=(\d+)$", server)
    published = unique(r"^MELANIA_NATIVE_WAYLAND_LIVE_MODE_RESTORED=1024x768 refresh_millihz=74993$", server)
    server_next = unique(r"^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=3$", server)
    if not (preflight.start() < start.start() < repeat.start() < user.start() < expiry.start()
            < rollback.start() < published.start() < server_next.start()):
        raise ValueError("kernel preview, candidate client, expiry, restoration and fresh frame were not ordered")
    if len({int(start[1]), int(repeat[1]), int(rollback[1])}) != 2 or start[1] != repeat[1]:
        raise ValueError("candidate re-paint is not the independently pinned candidate framebuffer")
    if candidate["framebuffer"] != int(repeat[1]):
        raise ValueError("independent CRTC did not sample the candidate client frame")
    if not 50000 <= int(expiry[1]) <= int(rollback[2]) < 58000:
        raise ValueError("restore did not originate from the actual expiry")

    boot = unique(r"^MELANIA_QEMU_WL_OUTPUT_REFRESH_BASELINE=74993 proxy=([1-9]\d*)$", client)
    trial = unique(r"^MELANIA_QEMU_WL_OUTPUT_REFRESH_CANDIDATE=60004 proxy=([1-9]\d*)$", client)
    old = unique(r"^MELANIA_QEMU_WL_OUTPUT_REFRESH_RESTORED=74993 proxy=([1-9]\d*)$", client)
    commit = unique(r"^MELANIA_QEMU_WL_OUTPUT_CANDIDATE_CLIENT_COMMIT=true$", client)
    client_frame = unique(r"^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 window=A$", client)
    if not boot[1] == trial[1] == old[1] or not (
        boot.start() < trial.start() < commit.start() < old.start() < client_frame.start()
    ):
        raise ValueError("original output proxy/current-done and real post-restore frame not established")


if __name__ == "__main__":
    try:
        verify(Path(sys.argv[1]))
    except (OSError, ValueError) as error:
        sys.exit(f"QEMU retained refresh evidence refused: {error}")
