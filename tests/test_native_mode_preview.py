from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
PREVIEW = (ROOT / "melania-native/src/native_mode_preview.rs").read_text()


class NativeModePreview(unittest.TestCase):
    def test_confirmation_does_not_start_on_submission(self):
        self.assertIn("MODE_CONFIRMATION_WINDOW:Duration=Duration::from_secs(50)", PREVIEW)
        self.assertIn("state:PreviewState::Applying", PREVIEW)
        verify = PREVIEW.split("pub fn verify_scanout", 1)[1].split("pub fn confirm", 1)[0]
        self.assertLess(verify.index("self.seen.len()!=expected.len()"),
                        verify.index("now.checked_add(MODE_CONFIRMATION_WINDOW)"))
        self.assertLess(verify.index("&readback!=expected"),
                        verify.index("now.checked_add(MODE_CONFIRMATION_WINDOW)"))

    def test_timeout_and_lease_revocation_are_distinct(self):
        self.assertIn("active!=Some(self.epoch)", PREVIEW)
        self.assertIn("if now>=deadline=>PreviewState::RestoreRequired", PREVIEW)
        self.assertIn("if generation<=self.proposed_generation", PREVIEW)
        self.assertNotIn("atomic_commit(", PREVIEW)
        self.assertNotIn("set_crtc(", PREVIEW)
