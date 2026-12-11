#!/usr/bin/env python3
"""Check exact independent KMS readbacks and matching original Wayland roles."""
import json
from pathlib import Path
import re
import sys


def verify(samples, server, client, gtk, decision, kept_duration=None):
    if decision not in {"keep", "revert", "expire"}:
        raise ValueError("invalid test decision")
    target = 74993 if decision == "keep" else 60004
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
    if [s["right"]["refresh_millihz"] for s in samples] != [60004,74993,74993,target]:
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
    applied_button, _ = unique(r"MELANIA_QEMU_GTK_OWNED_REFRESH_TRY=1024x768@74993",gtk)
    if decision != "expire":
        clicked, _ = unique(rf"MELANIA_QEMU_GTK_OWNED_REFRESH_CLICK={decision}",gtk)
        confirmed, _ = unique(rf"MELANIA_QEMU_GTK_OWNED_REFRESH_DONE={decision}",gtk)
        if not applied_button < clicked < confirmed:
            raise ValueError("actual Settings button was not acknowledged")
    elif any("MELANIA_QEMU_GTK_OWNED_REFRESH_CLICK=" in row for row in gtk):
        raise ValueError("expiry must use no button")
    if decision == "keep":
        settled, _ = unique(r"MELANIA_NATIVE_SELECTED_LIVE_REFRESH_KEEP=true",server)
        if kept_duration is None or not 50_500 <= kept_duration <= 57_000:
            raise ValueError("candidate was not independently sampled past the deadline")
        if any(row.startswith("MELANIA_NATIVE_SELECTED_LIVE_REFRESH_RESTORE_MS=") for row in server):
            raise ValueError("Keep unexpectedly reverted")
    else:
        settled, m = unique(r"MELANIA_NATIVE_SELECTED_LIVE_REFRESH_RESTORE_MS=([0-9]+)",server)
        lo, hi = (49_995,54_000) if decision == "expire" else (0,15_000)
        if not lo <= int(m[1]) <= hi or any(row=="MELANIA_NATIVE_SELECTED_LIVE_REFRESH_KEEP=true" for row in server):
            raise ValueError("wrong rollback timing or settlement")
    fresh,_ = unique(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=6 generation=6",server)
    console,_ = unique(r"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true",server)
    release,_ = unique(r"MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true",server)
    if not applied < active < settled < fresh < console < release:
        raise ValueError("the settlement did not preserve the live client and console lifecycle")
    identities = [unique(rf"MELANIA_QEMU_OWNED_REFRESH_CLIENT_OUTPUT={phase} rate={rate} proxy=([1-9][0-9]*) surface=([1-9][0-9]*)",client)
                  for phase, rate in [("candidate",74993),("kept" if decision=="keep" else "restored",target)]]
    if identities[0][0]>=identities[1][0] or identities[0][1].groups()!=identities[1][1].groups():
        raise ValueError("the app's selected output proxy or surface was replaced")


if __name__ == "__main__":
    root = Path(sys.argv[1])
    decision = sys.argv[2]
    stages = ("before", "candidate", "held", "settled")
    if decision == "keep":
        kept_duration = int((root / "kept-duration-ms").read_text())
        print(f"MELANIA_QEMU_OWNED_REFRESH_KEEP_HELD_MS={kept_duration}")
    else:
        kept_duration = None
    evidence = [(root / f"{stage}.json").read_text() for stage in stages]
    for stage, raw in zip(stages, evidence):
        print(f"MELANIA_QEMU_OWNED_REFRESH_KMS_{stage.upper()}={raw.strip()}")
    verify([json.loads(s) for s in evidence],
           (root/"server.log").read_text().splitlines(), (root/"client.log").read_text().splitlines(),
           (root/"gtk.log").read_text().splitlines(), decision, kept_duration)
    print(f"MELANIA_QEMU_OWNED_REFRESH_SETTLED={decision}")
    print("MELANIA_QEMU_OWNED_REFRESH_PASS=true")
