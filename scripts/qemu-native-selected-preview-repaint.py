"""Verify retained-scene repaint receipts inside a real selected-rate preview."""
import json
import re
import sys
from pathlib import Path


def validate(lines):
    def one(pattern):
        matches = [(index, m) for index, line in enumerate(lines) if (m := re.fullmatch(pattern, line))]
        if len(matches) != 1:
            raise ValueError(f"expected exactly one receipt: {pattern}")
        return matches[0]

    _, capture = one(r"MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993=(.+)")
    heads = json.loads(capture[1])
    applied, _ = one(r"MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_PRESENTER_LEG=candidate cookie:9223372036854775809")
    expired, _ = one(r"MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS=([0-9]+)")
    restored, _ = one(r"MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_PRESENTER_LEG=restored cookie:9223372036854775810")
    marks = []
    for index, line in enumerate(lines):
        if line.startswith("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_REPAINT "):
            m = re.fullmatch(
                r"MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_REPAINT pass=([12]) generation=([0-9]+)"
                r" connector=([0-9]+) crtc=([0-9]+) old_fb=([0-9]+) fb=([0-9]+)", line,
            )
            if m is None:
                raise ValueError("malformed retained repaint receipt")
            marks.append((index, tuple(map(int, m.groups()))))
    if len(marks) != 4 or [v[0] for _, v in marks] != [1, 1, 2, 2]:
        raise ValueError("expected two complete ordinary flip cohorts")
    if not applied < marks[0][0] <= marks[-1][0] < expired < restored:
        raise ValueError("retained repaint fell outside the original preview window")

    by_connector = {
        heads[side]["connector"]: (sequence, heads[side]["crtc"], heads[side]["framebuffer"])
        for sequence, side in [(1, "left"), (2, "right")]
    }
    fronts = {connector: old for connector, (_, _, old) in by_connector.items()}
    for pass_no in (1, 2):
        group = [(i, v) for i, v in marks if v[0] == pass_no]
        if {v[2] for _, v in group} != set(by_connector):
            raise ValueError("repaint omitted or duplicated an original connector")
        start = applied if pass_no == 1 else marks[1][0]
        for index, (_, generation, connector, crtc, old_fb, fb) in group:
            sequence, original_crtc, original_fb = by_connector[connector]
            if (generation != 2 or crtc != original_crtc or old_fb != fronts[connector]
                or fb <= 0 or fb == old_fb or (pass_no == 2 and fb != original_fb)):
                raise ValueError("repaint moved a front not owned by its original CRTC")
            sample = f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence={sequence} connector={connector} fb={fb}"
            if lines[start + 1:index].count(sample) != 1:
                raise ValueError("original client pixels not sampled before the verified flip")
            fronts[connector] = fb


if __name__ == "__main__":
    validate(Path(sys.argv[1]).read_text().splitlines())
    print("MELANIA_QEMU_ACTIVE_SELECTED_RETAINED_SCENE_REPAINT_PROVEN=true")
