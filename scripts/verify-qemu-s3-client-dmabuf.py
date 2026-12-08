#!/usr/bin/env python3
"""Independent acceptance oracle for the opt-in protected client DMA-BUF lane.

A real runner must capture passive QMP evidence and both process logs. This
oracle has no QMP control, never turns a local compositor import into a client
proof, and is not included in the SHM-only baseline.
"""
import argparse
from pathlib import Path
import re


class BadEvidence(ValueError):
    pass


def evidence(pattern, log, label):
    matches = tuple(re.finditer(r"^" + pattern + r"$", log, re.MULTILINE))
    if len(matches) != 1:
        raise BadEvidence(f"{label}: expected exactly one matching line")
    return matches[0]


def verify_callbacks(server, client, qmp):
    identity = r"peer=([1-9][0-9]*) surface=([1-9][0-9]*)"
    export = r" epoch=([1-9][0-9]*) export=([1-9][0-9]*)"
    registry = r" registry=([1-9][0-9]*)"
    frame = r" buffer=([1-9][0-9]*) frame=([1-9][0-9]*)"
    def s(pattern, label):
        return evidence(pattern, server, label)

    staged = s(r"MELANIA_NATIVE_S3_DMA_PRE_SLEEP " + identity + export, "pre-sleep identity")
    protected = s("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_COVERAGE=true", "real black coverage")
    pam = s("MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true", "PAM")
    deny = s("MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true", "PAM denial")
    blocked = s("MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true", "ordinary input sealed")
    scoped = s(r"MELANIA_NATIVE_S3_DMA_SCOPED " + identity + export, "fresh scoped export")
    old = s(r"MELANIA_NATIVE_S3_DMA_REJECTED_OLD " + identity + export,
            "stale protocol request rejected")
    imported = s(r"MELANIA_NATIVE_S3_DMA_IMPORTED " + identity + export + frame
                 + r" format=XRGB8888 modifier=LINEAR", "actual fresh client import")
    flip = s(r"MELANIA_NATIVE_S3_DMA_RIGHT_FLIP "
             + r"connector=([1-9][0-9]*) crtc=([1-9][0-9]*) "
             + r"old_fb=([1-9][0-9]*) fb=([1-9][0-9]*) "
             + r"vblank=([1-9][0-9]*) frame=([1-9][0-9]*)", "verified hardware page flip")
    capture = s(r"MELANIA_NATIVE_S3_DMA_CAPTURE_CONFIRMED frame=([1-9][0-9]*)",
                "QMP framebuffer confirmation")
    callback = s(r"MELANIA_NATIVE_S3_DMA_CALLBACK " + identity + export + frame,
                 "protocol callback after capture")
    revoked = s("MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true",
                "private authenticated scope revoked")

    submitted = evidence(r"MELANIA_CLIENT_S3_DMA_SUBMITTED surface=([1-9][0-9]*)"
                         + registry + frame, client, "client allocated and submitted DMA-BUF")
    observed = evidence(r"MELANIA_CLIENT_S3_DMA_CALLBACK surface=([1-9][0-9]*)"
                        + registry + frame, client, "same client consumed callback")
    old_name = evidence(r"MELANIA_CLIENT_S3_DMA_PRE_SLEEP surface=([1-9][0-9]*)"
                        + registry, client, "client observed pre-sleep global")
    removed_name = evidence(r"MELANIA_CLIENT_S3_DMA_REMOVED_OLD surface=([1-9][0-9]*)"
                            + registry, client, "client observed pre-sleep global removal")
    submitted_old = evidence(r"MELANIA_CLIENT_S3_DMA_OLD_PARAMS_FAILED "
                             r"surface=([1-9][0-9]*)" + registry, client,
                             "client consumed nonfatal stale-params rejection")
    replay_right = s(r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 "
                     r"connector=([1-9][0-9]*) crtc=([1-9][0-9]*) "
                     r"old_fb=[1-9][0-9]* fb=([1-9][0-9]*)", "right replay front")
    replay_left = s(r"MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 "
                    r"connector=([1-9][0-9]*) crtc=([1-9][0-9]*) "
                    r"old_fb=[1-9][0-9]* fb=([1-9][0-9]*)", "left replay front")

    order = [staged, protected, deny, pam, blocked, replay_left, replay_right,
             scoped, old, imported, flip, capture, callback, revoked]
    if any(a.start() >= b.start() for a, b in zip(order, order[1:])):
        raise BadEvidence("server receipts are out of causal order")
    if not old_name.start() < removed_name.start() < submitted_old.start() < submitted.start() < observed.start():
        raise BadEvidence("client receipts are out of causal order")
    if old.groups() != staged.groups() or not (
        old_name.groups() == removed_name.groups() == submitted_old.groups()
        and old_name[1] == staged[2] and old_name[2] != submitted[2]
    ):
        raise BadEvidence("stale refusal does not bind old scope and retained surface")
    if scoped.groups()[:2] != staged.groups()[:2] or any(
        before == after for before, after in zip(staged.groups()[2:], scoped.groups()[2:])
    ):
        raise BadEvidence("connection/surface changed, or server epoch/export was not replaced")
    if (submitted.groups() != observed.groups()
            or imported.groups() != callback.groups()
            or imported.groups()[:4] != scoped.groups()
            or (imported[2], imported[5], imported[6]) != (observed[1], observed[3], observed[4])):
        raise BadEvidence("fresh import, original surface, buffer and callback identities differ")
    if (flip.groups()[:3] != replay_right.groups()
            or any(left == right for left, right in zip(replay_left.groups()[:2], flip.groups()[:2]))
            or flip[3] == flip[4] or flip[6] != imported[6] or capture[1] != imported[6]):
        raise BadEvidence("page flip did not replace the exact prior right framebuffer")

    for marker in ("MELANIA_QEMU_ACPI_S3_SUSPENDED=true",
                   "MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true",
                   "MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true",
                   "MELANIA_QEMU_S3_DMA_RIGHT_CAPTURE_VERIFIED=true"):
        evidence(marker, qmp, "independent QMP")
    evidence("MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0", server, "guest exit")
    if "MELANIA_QEMU_SYSTEM_SLEEP_FAIL=" in server:
        raise BadEvidence("guest reported a failure")


def ppm(path, width, height):
    with path.open("rb") as f:
        # QEMU screendump emits this exact bounded binary PPM format.
        if (f.readline(8) != b"P6\n"
                or f.readline(32) != f"{width} {height}\n".encode()
                or f.readline(8) != b"255\n"):
            raise BadEvidence(f"{path.name}: unexpected PPM header")
        size = width * height * 3
        data = f.read(size + 1)
        if len(data) != size:
            raise BadEvidence(f"{path.name}: incorrect PPM payload length")
        return data


def verify_images(directory):
    black_left = ppm(directory / "dual-protected-wake-0.ppm", 1280, 800)
    black_right = ppm(directory / "dual-protected-wake-1.ppm", 1024, 768)
    if any(black_left) or any(black_right):
        raise BadEvidence("a protected pre-auth scanout was not fully black")
    left_before = ppm(directory / "dual-scene-wake-0.ppm", 1280, 800)
    left_after = ppm(directory / "dual-dma-wake-0.ppm", 1280, 800)
    if left_before != left_after:
        raise BadEvidence("new right buffer changed pixels on the left scanout")
    right_before = ppm(directory / "dual-scene-wake-1.ppm", 1024, 768)
    right_after = ppm(directory / "dual-dma-wake-1.ppm", 1024, 768)
    for x, y in ((838, 302), (798, 302), (838, 272)):
        i = (1024 * y + x) * 3
        if right_before[i:i + 3] != bytes((64, 102, 111)) or right_after[i:i + 3] != bytes((211, 93, 167)):
            raise BadEvidence("right window is not the expected old and new client color")
    for x, y in ((20, 20), (200, 200)):
        i = (1024 * y + x) * 3
        if right_before[i:i + 3] != right_after[i:i + 3]:
            raise BadEvidence("unrelated right background changed")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("evidence", type=Path)
    folder = parser.parse_args().evidence
    try:
        verify_callbacks(*((folder / name).read_text() for name in (
            "serial.normalized.log", "s3-dmabuf-client.log", "qmp-wake.log")))
        verify_images(folder)
    except (OSError, UnicodeError, BadEvidence) as exc:
        parser.exit(1, f"Protected client DMA-BUF evidence rejected: {exc}\n")
    print("MELANIA_QEMU_S3_SAME_CLIENT_FRESH_DMABUF_PASS=true")


if __name__ == "__main__":
    main()
