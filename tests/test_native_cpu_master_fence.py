import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parents[1]
CPU = (ROOT / "melania-native/src/bin/qemu-rust-kms-continuous.rs").read_text()


class NativeCpuMasterFence(unittest.TestCase):
    def test_persistent_start_verifies_master_before_allocations(self):
        startup = CPU.split("let card=Card(card_file);", 1)[1]
        self.assertLess(startup.index("if idle_persistent {melania_native::native_drm_master::verify_drm_master(card.as_fd())?;}"),
                        startup.index("card.create_dumb_buffer"))

    def test_every_persistent_modeset_flip_and_ack_has_a_master_fence(self):
        self.assertIn("rollback.require_persistent_master()?;\n                rollback.submitted=true;\n                card.set_crtc", CPU)
        self.assertIn("rollback.require_persistent_master()?;\n                    match card.page_flip", CPU)
        self.assertIn("rollback.require_persistent_master()?;\n            let mut ack", CPU)

    def test_master_loss_poisons_rollback_even_if_the_route_still_matches(self):
        check = CPU.split("fn require_persistent_master(", 1)[1].split("fn restore", 1)[0]
        self.assertIn("self.ownership_lost=true;", check)
        restore = CPU.split("fn restore(", 1)[1].split("impl Drop for Restore", 1)[0]
        self.assertLess(restore.index("self.require_persistent_master()?"), restore.index("verify_rollback_route"))
        self.assertIn("self.require_persistent_master()?;\n        self.card.set_crtc", restore)
        self.assertIn("if self.submitted && !self.restored && !self.ownership_lost", CPU)


if __name__ == "__main__":
    unittest.main()
