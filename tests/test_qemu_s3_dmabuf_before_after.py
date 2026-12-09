"""The before/after oracle must reject weaker or reordered evidence."""
import importlib.util
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("s3_before_after", ROOT / "scripts/verify-qemu-s3-dmabuf-before-after.py")
PROOF = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(PROOF)


def rows(source, sequence, values):
    result = []
    for key, pattern in sequence:
        args = iter(values.get(key, ()))
        text = re.sub(r"\([^)]*\)", lambda _: str(next(args)), pattern)
        result.append(f"MELANIA_{source}_{text}")
    return result


class BeforeAfterProof(unittest.TestCase):
    def setUp(self):
        ids = {key: (14, 22) for key in (
            "pre", "post", "pre_commit", "pre_ack", "pre_destroy",
            "post_commit", "post_ack", "post_destroy",
        )}
        self.serial = rows("NATIVE", PROOF.SERVER, dict(
            ids, old=(14,), stale=(14,), fresh=(14,),
            pre_flip=(49, 48, 60, 59, 3), post_flip=(49, 48, 60, 59, 101),
        )) + rows("CLIENT", PROOF.CLIENT, dict(
            ids, old=(14, 12), stale=(14, 12), fresh=(14, 13, 22), retired=(14, 13),
        ))
        self.qmp = rows("QEMU", PROOF.QMP, {})

    def index(self, fragment):
        return next(i for i, line in enumerate(self.serial) if fragment in line)

    def test_valid_proof_accepts_recycled_wire_buffer_id(self):
        PROOF.verify_logs(self.serial, self.qmp)

    def test_pre_ack_before_capture_is_not_presentation(self):
        a = self.index("NATIVE_S3_PRE_DMA_ACK")
        b = self.index("NATIVE_SLEEP_PRE_DMA_QMP_CAPTURE_CONFIRMED")
        self.serial[a], self.serial[b] = self.serial[b], self.serial[a]
        with self.assertRaisesRegex(ValueError, "out of order"):
            PROOF.verify_logs(self.serial, self.qmp)

    def test_post_ack_before_capture_is_not_presentation(self):
        a = self.index("NATIVE_S3_DMA_ACK_AFTER_CAPTURE")
        b = self.index("NATIVE_SLEEP_DUAL_REDRAW_1_QMP_CAPTURE_CONFIRMED")
        self.serial[a], self.serial[b] = self.serial[b], self.serial[a]
        with self.assertRaisesRegex(ValueError, "out of order"):
            PROOF.verify_logs(self.serial, self.qmp)

    def test_old_object_must_be_destroyed(self):
        self.serial.pop(self.index("NATIVE_S3_PRE_DMA_DESTROYED"))
        with self.assertRaisesRegex(ValueError, "pre_destroy"):
            PROOF.verify_logs(self.serial, self.qmp)

    def test_foreign_post_surface_is_not_same_client_proof(self):
        at = self.index("CLIENT_S3_DMA_ACK")
        self.serial[at] = self.serial[at].replace("surface=14", "surface=15")
        with self.assertRaisesRegex(ValueError, "foreign"):
            PROOF.verify_logs(self.serial, self.qmp)

    def test_fresh_registry_cannot_reuse_old_export(self):
        self.serial = [s.replace("registry=13", "registry=12") for s in self.serial]
        with self.assertRaisesRegex(ValueError, "old protocol export"):
            PROOF.verify_logs(self.serial, self.qmp)

    def test_captured_pre_frame_must_precede_suspend(self):
        self.qmp[0], self.qmp[1] = self.qmp[1], self.qmp[0]
        with self.assertRaisesRegex(ValueError, "out of order"):
            PROOF.verify_logs(self.serial, self.qmp)


if __name__ == "__main__":
    unittest.main()
