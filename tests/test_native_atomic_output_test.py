from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
PREFLIGHT = (ROOT / "melania-native/src/native_atomic_output_test.rs").read_text()
GBM = (ROOT / "melania-native/src/native_gbm_scanout.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()


class NativeAtomicOutputTest(unittest.TestCase):
    def test_one_test_only_for_complete_inventory_with_exact_existing_modes(self):
        for marker in ("before.active.len()!=targets.len()", "target.route==*route", "trial_ids.insert",
                       "route.original_fb==target.owned_framebuffer", "PlaneType::Primary",
                       'b"MODE_ID"', 'b"ACTIVE"', 'b"CRTC_ID"',
                       "AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET",
                       "verify_unchanged_scanout_epoch", "unchanged_since(&baseline)"):
            self.assertIn(marker, PREFLIGHT)
        self.assertEqual(PREFLIGHT.count("card.atomic_commit("), 1)
        self.assertNotIn(".set_crtc(", PREFLIGHT)
        multi = GBM.split("pub fn qemu_multi_output_gpu_frames(", 1)[1]
        self.assertLess(multi.index("test_active_targets"), multi.index("NativeMultiOutputFlips::capture"))
        self.assertIn("MELANIA_NATIVE_ATOMIC_TARGETS_TEST_ONLY_PASS outputs=1", GUEST)

    def test_candidate_owns_blob_and_tests_distinct_resolution_without_modeset(self):
        for marker in ("info.modes().contains(mode)", "blobs.create(mode)?", "blobs.close()?",
                       "destroy_property_blob", 'b"SRC_W".as_slice(),u64::from(w)<<16',
                       'b"CRTC_W".as_slice(),u64::from(w)', 'find_property(card,plane,b"rotation")'):
            self.assertIn(marker, PREFLIGHT)
        self.assertIn("(key.width,key.height)!=(W as u16,H as u16)", GBM)
        self.assertIn("MELANIA_NATIVE_ATOMIC_CANDIDATE_TEST_ONLY_PASS", GUEST)
