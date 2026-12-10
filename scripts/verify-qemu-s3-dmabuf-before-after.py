#!/usr/bin/env python3
"""Verify disposable S3 same-client DMA-BUF before/after evidence."""
import argparse
from pathlib import Path
import re

ID = r"([1-9][0-9]*)"
ROLE = rf" surface={ID}"
BUF = ROLE + rf" buffer={ID}"
REG = ROLE + rf" registry={ID}"
ROUTE = rf" connector={ID} crtc={ID} old_fb={ID} fb={ID}"

SERVER = [
    ("old", "S3_PROTOCOL_OLD_EXPORTED" + ROLE),
    ("pre", "S3_PRE_DMA_CREATED" + BUF),
    ("pre_commit", "S3_PRE_DMA_COMMIT" + BUF),
    ("pre_flip", "S3_PRE_DMA_KMS_FRONT_VERIFIED" + ROUTE + rf" generation={ID}"),
    ("pre_capture", "SLEEP_PRE_DMA_QMP_CAPTURE_CONFIRMED=true"),
    ("shm", "S3_PRE_DMA_SHM_FRONT_RESTORED=true"),
    ("pre_ack", "S3_PRE_DMA_ACK" + BUF),
    ("pre_destroy", "S3_PRE_DMA_DESTROYED" + BUF),
    ("retire", "S3_PRE_DMA_RENDERER_RETIRED=true"),
    ("arm", "SLEEP_QUIESCENT_CLIENTS_ARMED=true"),
    ("sleep", "SLEEP_DRM_RESTORED_AND_RELEASED=true"),
    ("deny", "DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true"),
    ("pam", "DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true"),
    ("input", "DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true"),
    ("fresh", "S3_PROTOCOL_FRESH_EXPORTED" + ROLE),
    ("stale", "S3_PROTOCOL_OLD_PARAMS_REFUSED" + ROLE),
    ("post", "S3_PROTOCOL_FRESH_CREATED" + BUF),
    ("post_commit", "S3_DMA_COMMIT" + BUF),
    ("post_flip", "S3_DMA_KMS_FRONT_VERIFIED" + ROUTE + r" vblank=([0-9]+)"),
    ("post_capture", "SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED=true"),
    ("post_ack", "S3_DMA_ACK_AFTER_CAPTURE" + BUF),
    ("post_destroy", "S3_PROTOCOL_FRESH_DESTROYED" + BUF),
    ("scope", "S3_DMA_SAME_PEER_PRESENTED=true"),
    ("revoked", "DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true"),
    ("console", "DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true"),
]
CLIENT = [
    ("pre_commit", "S3_PRE_DMA_COMMIT" + BUF), ("pre_ack", "S3_PRE_DMA_ACK" + BUF),
    ("old", "S3_PROTOCOL_OLD_PARAMS_STAGED" + REG), ("stale", "S3_PROTOCOL_STALE_REFUSED" + REG),
    ("fresh", "S3_PROTOCOL_FRESH_CREATED" + REG + rf" buffer={ID}"),
    ("post_commit", "S3_DMA_COMMIT" + BUF), ("post_ack", "S3_DMA_ACK" + BUF),
    ("retired", "S3_PROTOCOL_SCOPE_RETIRED" + REG),
]
QMP = [
    (key, key + "=true") for key in (
        "PRE_DMA_CRTC_WINDOWS_VERIFIED", "ACPI_S3_SUSPENDED", "ACPI_S3_WAKE_CONFIRMED",
        "DUAL_PROTECTED_CRTC_QMP_ALL_BLACK", "DUAL_REPLAY_CRTC_WINDOWS_VERIFIED",
        "DUAL_REPLAY_REAL_USB_INPUT", "DUAL_REDRAW_CRTC_WINDOWS_VERIFIED",
    )
]


def ordered(lines, source, sequence):
    previous, result = -1, {}
    for key, pattern in sequence:
        hits = [(i, m.groups()) for i, line in enumerate(lines)
                if (m := re.fullmatch(f"MELANIA_{source}_{pattern}", line))]
        if len(hits) != 1 or hits[0][0] <= previous:
            raise ValueError(f"{source} event missing, repeated or out of order: {key}")
        previous, result[key] = hits[0]
    return result


def verify_logs(serial, qmp, joint=False):
    n = ordered(serial, "NATIVE", SERVER)
    c = ordered(serial, "CLIENT", CLIENT)
    qmp_expected = QMP
    if joint:
        steps = [(key, key + "=true") for key in (
            "X11_FRESH_RIGHT_AND_UNCHANGED_LEFT", "JOINT_S3_NATIVE_LEFT_AND_X11_RIGHT_VERIFIED",
        )]
        qmp_expected = QMP[:-1] + steps
    ordered(qmp, "QEMU", qmp_expected)
    surface, = n["old"]
    if n["fresh"] != (surface,) or n["stale"] != (surface,):
        raise ValueError("different surface in the pre/post exports")
    for phase in ("pre", "post"):
        ident = n[phase]
        if ident[0] != surface or any(
            row != ident for row in (n[phase + "_commit"], n[phase + "_ack"],
                                     n[phase + "_destroy"], c[phase + "_commit"], c[phase + "_ack"])
        ):
            raise ValueError(f"{phase} has a foreign surface or buffer")
        _, _, old, new, _ = n[phase + "_flip"]
        if old == new:
            raise ValueError(f"{phase} has no distinct framebuffer")
    if n["pre_flip"][:2] != n["post_flip"][:2]:
        raise ValueError("native DMA-BUF changed display routes across suspend")
    if joint:
        left = ordered(serial, "NATIVE", [("left", "DUAL_SLEEP_REPLAY_ACK=1" + ROUTE)])["left"]
        right = ordered(serial, "NATIVE", [("right", "DUAL_SLEEP_REPLAY_ACK=2" + ROUTE)])["right"]
        x11_done = [i for i,line in enumerate(serial) if re.fullmatch(
            r"MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback=(?:true|false)",line)]
        fresh = [i for i,line in enumerate(serial) if line.startswith("MELANIA_NATIVE_S3_PROTOCOL_FRESH_EXPORTED ")]
        if (len(x11_done) != 1 or len(fresh) != 1 or x11_done[0] >= fresh[0] or
            n["post_flip"][:4] != (*left[:2],left[3],left[2]) or
            any(a==b for a,b in zip(left,right)) or len(set((*left[2:],*right[2:]))) != 4 or
            serial.count("MELANIA_QEMU_JOINT_ORIGINAL_NATIVE_AND_X11_CLIENTS_VERIFIED=true") != 1):
            raise ValueError("the two original applications did not present on independent S3 routes in order")
    if (c["old"] != c["stale"] or c["old"][0] != surface or c["fresh"][0] != surface
            or c["fresh"][2] != n["post"][1] or c["fresh"][:2] != c["retired"]
            or c["old"][1] == c["fresh"][1]):
        raise ValueError("old protocol export reused or fresh export not retired")


def read_pixels(path, size):
    data = path.read_bytes()
    header = re.match(rb"P6\s+([0-9]{1,5})\s+([0-9]{1,5})\s+255\s", data)
    if not header or tuple(map(int, header.groups())) != size:
        raise ValueError(f"invalid PPM geometry: {path.name}")
    pixels = data[header.end():]
    if len(pixels) != size[0] * size[1] * 3:
        raise ValueError(f"incomplete capture: {path.name}")
    return pixels


def count_rgb(pixels, rgb):
    return sum(p == rgb for p in zip(pixels[::3], pixels[1::3], pixels[2::3]))


def verify_pixels(report, joint=False):
    sizes = ((1280, 800), (1024, 768))
    pre, black, restored, post = (
        tuple(read_pixels(report / f"{stem}-{i}.ppm", size) for i, size in enumerate(sizes))
        for stem in ("pre-dma", "dual-protected-wake", "dual-scene-wake", "dual-redraw-wake")
    )
    if any(any(head) for head in black):
        raise ValueError("protected scanout not entirely black")
    if joint:
        x11 = tuple(read_pixels(report / f"x11-redraw-wake-{i}.ppm",size) for i,size in enumerate(sizes))
        if pre[1] != restored[1] or x11[0] != restored[0] or x11[1] != post[1] or x11[1] == restored[1]:
            raise ValueError("joint S3 changed the wrong display or missed the X11 redraw")
        colors = ((222,143,45), (31,135,204), (211,93,167))
        for head, expected in zip((pre[0], restored[0], post[0]),colors):
            if count_rgb(head,expected)!=360*224 or any(count_rgb(head,c) for c in colors if c!=expected):
                raise ValueError("joint native DMA-BUF colors were missing or mixed on the left")
        return
    if restored[0] != post[0] or count_rgb(pre[0], (47, 71, 68)) != 360 * 224:
        raise ValueError("left retained scene changed")
    colors = ((222, 143, 45), (64, 102, 111), (211, 93, 167))
    for head, expected in zip((pre[1], restored[1], post[1]), colors):
        if count_rgb(head, expected) != 360 * 224 or any(
                count_rgb(head, other) for other in colors if other != expected):
            raise ValueError("missing or mixed pre-GPU, restored SHM, or post-GPU right pixels")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path)
    parser.add_argument("--joint", action="store_true")
    args = parser.parse_args()
    try:
        verify_logs((args.report / "serial.normalized.log").read_text().splitlines(),
                    (args.report / "qmp-wake.log").read_text().splitlines(),joint=args.joint)
        verify_pixels(args.report,joint=args.joint)
    except (OSError, ValueError) as error:
        parser.exit(1, f"same-client before/after DMA-BUF evidence: {error}\n")


if __name__ == "__main__":
    main()
