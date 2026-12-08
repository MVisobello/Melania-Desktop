"""Contract tests only: synthetic receipts never act as QEMU evidence."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

PATH = Path(__file__).resolve().parents[1] / "scripts/verify-qemu-s3-client-dmabuf.py"
SPEC = importlib.util.spec_from_file_location("s3_client_dmabuf_evidence", PATH)
ORACLE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(ORACLE)

S = """MELANIA_NATIVE_S3_DMA_PRE_SLEEP peer=9 surface=4 epoch=7 export=30
MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_COVERAGE=true
MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true
MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true
MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true
MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=1 connector=41 crtc=40 old_fb=57 fb=58
MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK=2 connector=49 crtc=48 old_fb=59 fb=60
MELANIA_NATIVE_S3_DMA_SCOPED peer=9 surface=4 epoch=8 export=31
MELANIA_NATIVE_S3_DMA_REJECTED_OLD peer=9 surface=4 epoch=7 export=30
MELANIA_NATIVE_S3_DMA_IMPORTED peer=9 surface=4 epoch=8 export=31 buffer=16 frame=3 format=XRGB8888 modifier=LINEAR
MELANIA_NATIVE_S3_DMA_RIGHT_FLIP connector=49 crtc=48 old_fb=60 fb=59 vblank=577 frame=3
MELANIA_NATIVE_S3_DMA_CAPTURE_CONFIRMED frame=3
MELANIA_NATIVE_S3_DMA_CALLBACK peer=9 surface=4 epoch=8 export=31 buffer=16 frame=3
MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true
MELANIA_QEMU_SYSTEM_SLEEP_GUEST_EXIT=0
"""
C = """MELANIA_CLIENT_S3_DMA_PRE_SLEEP surface=4 registry=61
MELANIA_CLIENT_S3_DMA_REMOVED_OLD surface=4 registry=61
MELANIA_CLIENT_S3_DMA_OLD_PARAMS_FAILED surface=4 registry=61
MELANIA_CLIENT_S3_DMA_SUBMITTED surface=4 registry=65 buffer=16 frame=3
MELANIA_CLIENT_S3_DMA_CALLBACK surface=4 registry=65 buffer=16 frame=3
"""
Q = """MELANIA_QEMU_ACPI_S3_SUSPENDED=true
MELANIA_QEMU_ACPI_S3_WAKE_CONFIRMED=true
MELANIA_QEMU_DUAL_REPLAY_REAL_USB_INPUT=true
MELANIA_QEMU_S3_DMA_RIGHT_CAPTURE_VERIFIED=true
"""


class ProtectedClientDmaBufEvidence(unittest.TestCase):
    def test_strict_positive_shape(self):
        ORACLE.verify_callbacks(S, C, Q)

    def test_cannot_pass_with_an_unrelated_rgb_import(self):
        with self.assertRaises(ORACLE.BadEvidence):
            ORACLE.verify_callbacks(S.replace("MELANIA_NATIVE_S3_DMA_IMPORTED",
                                               "MELANIA_NATIVE_DUAL_WAKE_LOCAL_DMABUF_IMPORT"), C, Q)

    def test_disallows_misattribution_and_same_epoch_protocol_reuse(self):
        for old, new in (("CALLBACK peer=9", "CALLBACK peer=8"),
                         ("IMPORTED peer=9 surface=4", "IMPORTED peer=9 surface=5"),
                         ("export=31", "export=30"),
                         ("SCOPED peer=9 surface=4 epoch=8", "SCOPED peer=9 surface=4 epoch=7"),
                         ("REJECTED_OLD peer=9", "REJECTED_OLD peer=8"),
                         ("old_fb=60 fb=59", "old_fb=60 fb=60"),
                         ("RIGHT_FLIP connector=49", "RIGHT_FLIP connector=41")):
            with self.subTest(old=old), self.assertRaises(ORACLE.BadEvidence):
                ORACLE.verify_callbacks(S.replace(old, new), C, Q)

    def test_independent_registry_name_must_change_and_be_removed(self):
        for old, new in (("registry=65", "registry=61"),
                         ("REMOVED_OLD", "NOT_REMOVED"),
                         ("buffer=16", "buffer=17")):
            with self.subTest(old=old), self.assertRaises(ORACLE.BadEvidence):
                ORACLE.verify_callbacks(S, C.replace(old, new), Q)

    def test_requires_actual_qmp_wake_and_capture_before_callback(self):
        with self.assertRaises(ORACLE.BadEvidence):
            ORACLE.verify_callbacks(S, C, Q.replace("S3_WAKE_CONFIRMED", "S3_WAKE_GUESSED"))
        lines = S.splitlines()
        a = next(i for i, line in enumerate(lines) if "CAPTURE_CONFIRMED" in line)
        lines[a:a + 2] = reversed(lines[a:a + 2])
        with self.assertRaises(ORACLE.BadEvidence):
            ORACLE.verify_callbacks("\n".join(lines), C, Q)

    def test_right_changed_pixels_are_not_enough_if_left_changes(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp)
            left = bytes(1280 * 800 * 3)
            before, after = (bytearray(1024 * 768 * 3) for _ in range(2))
            for x, y in ((838, 302), (798, 302), (838, 272)):
                i = (1024 * y + x) * 3
                before[i:i + 3], after[i:i + 3] = bytes((64, 102, 111)), bytes((211, 93, 167))
            def write(name, size, data):
                (path / name).write_bytes(f"P6\n{size}\n255\n".encode() + data)
            write("dual-protected-wake-0.ppm", "1280 800", left)
            write("dual-protected-wake-1.ppm", "1024 768", bytes(len(before)))
            write("dual-scene-wake-0.ppm", "1280 800", left)
            write("dual-dma-wake-0.ppm", "1280 800", left)
            write("dual-scene-wake-1.ppm", "1024 768", before)
            write("dual-dma-wake-1.ppm", "1024 768", after)
            ORACLE.verify_images(path)
            write("dual-protected-wake-1.ppm", "1024 768", before)
            with self.assertRaisesRegex(ORACLE.BadEvidence, "not fully black"):
                ORACLE.verify_images(path)
            write("dual-protected-wake-1.ppm", "1024 768", bytes(len(before)))
            write("dual-dma-wake-0.ppm", "1280 800", b"\x01" + left[1:])
            with self.assertRaisesRegex(ORACLE.BadEvidence, "left scanout"):
                ORACLE.verify_images(path)
