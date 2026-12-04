import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
def source(name):
    return (ROOT / "melania-native/src" / name).read_text()

class SharedDrmMasterFence(unittest.TestCase):
    def test_persistent_frame_receivers_do_not_erase_the_verdict(self):
        for path in ["bin/qemu-rust-kms-continuous.rs", "native_gbm_scanout.rs"]:
            guard = source(path).split("let mut verify_read_drm=||{", 1)[1]
            guard = guard.split("let pending_read=if persistent", 1)[0]
            self.assertIn("native_drm_master::guard_drm_route(", guard)
            self.assertIn("card.as_fd()", guard)
            self.assertIn("rollback.ownership_lost=true;", guard)
        self.assertIn("drm_master_revoked(error.as_ref())", source("wayland_bridge.rs"))

    def test_persistent_gbm_fences_submission_retry_ack_and_rollback(self):
        gpu = source("native_gbm_scanout.rs")
        session = gpu.split("fn qemu_gpu_scene_stream(", 1)[1]
        for marker in ["rollback.submitted=true;", "match card.page_flip", "let mut ack=[0u8;29];"]:
            prefix = session.split(marker, 1)[0]
            self.assertTrue(prefix.rstrip().endswith("rollback.require_persistent_master()?;"))
        restore = gpu.split("fn restore(", 1)[1].split("impl Drop", 1)[0]
        self.assertIn("self.require_persistent_master()?;\n        self.card.set_crtc", restore)
