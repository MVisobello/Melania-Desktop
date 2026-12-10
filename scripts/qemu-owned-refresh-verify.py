#!/usr/bin/env python3
"""Check exact independent KMS readbacks and matching original Wayland roles."""
import json
from pathlib import Path
import re
import sys


def verify(samples, server, client):
    before, candidate, held, restored = samples
    if len({s["device"] for s in samples}) != 1 or not before["device"]:
        raise ValueError("the readbacks did not share the original DRM device")
    if before["left"] != candidate["left"] or held["left"] != restored["left"]:
        raise ValueError("selected modeset disturbed the spectator connector")
    routes = ("connector", "encoder", "crtc")
    key = lambda row: tuple(row[k] for k in routes)
    if len({key(s["right"]) for s in samples}) != 1 or len({key(s["left"]) for s in samples}) != 1:
        raise ValueError("a connector or CRTC route was replaced")
    if any(a == b or a <= 0 or b <= 0 for a,b in zip(key(before["left"]),key(before["right"]))):
        raise ValueError("baseline routes were not distinct kernel objects")
    if [s["right"]["refresh_millihz"] for s in samples] != [60004,74993,74993,60004]:
        raise ValueError("right monitor did not show both exact refresh legs")
    fronts = [s["right"]["framebuffer"] for s in samples]
    if fronts[0] != fronts[1] or fronts[1] == fronts[2] or fronts[2] != fronts[3]:
        raise ValueError("the modeset replaced a front, or no original app frame was presented during preview")
    def unique(pattern, lines):
        hits = [(i, m) for i, line in enumerate(lines) if (m := re.fullmatch(pattern, line))]
        if len(hits)!=1:
            raise ValueError(f"missing or duplicate proof: {pattern}")
        return hits[0]
    applied,_ = unique(r"MELANIA_NATIVE_SELECTED_LIVE_REFRESH_APPLY=[1-9][0-9]* after_frame=2",server)
    active,_ = unique(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=4 generation=4",server)
    reverted, m = unique(r"MELANIA_NATIVE_SELECTED_LIVE_REFRESH_RESTORE_MS=([0-9]+)",server)
    fresh,_ = unique(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=6 generation=6",server)
    console,_ = unique(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true",server)
    if not applied < active < reverted < fresh < console or not 49_995 <= int(m[1]) <= 54_000:
        raise ValueError("the compositor did not restore once at its 50s deadline with the original client still active")
    identities = [unique(rf"MELANIA_QEMU_OWNED_REFRESH_CLIENT_OUTPUT={phase} rate={rate} proxy=([1-9][0-9]*) surface=([1-9][0-9]*)",client)
                  for phase, rate in [("candidate",74993),("restored",60004)]]
    if identities[0][0]>=identities[1][0] or identities[0][1].groups()!=identities[1][1].groups():
        raise ValueError("the app's selected output proxy or surface was replaced")


if __name__ == "__main__":
    root = Path(sys.argv[1])
    stages = ("before", "candidate", "held", "restored")
    evidence = [(root / f"{stage}.json").read_text() for stage in stages]
    for stage, raw in zip(stages, evidence):
        print(f"MELANIA_QEMU_OWNED_REFRESH_KMS_{stage.upper()}={raw.strip()}")
    verify([json.loads(s) for s in evidence],
           (root/"server.log").read_text().splitlines(), (root/"client.log").read_text().splitlines())
    print("MELANIA_QEMU_OWNED_REFRESH_PASS=true")
