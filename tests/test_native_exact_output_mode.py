from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
OUT = (ROOT / "melania-native/src/outputs.rs").read_text()
MAIN = (ROOT / "melania-native/src/main.rs").read_text()


class NativeExactOutputMode(unittest.TestCase):
    def test_exact_rates_come_from_per_connector_kernel_timing(self):
        for label in ("mode.clock()", "mode.hsync()", "mode.vsync()", "mode.vscan()",
                      "ModeFlags::INTERLACE", "ModeFlags::DBLSCAN", "kernel_mode:*mode",
                      "ExactModeError::AmbiguousTiming"):
            self.assertIn(label, OUT)
        self.assertIn("MELANIA_NATIVE_ACTIVE_DRM_EXACT_MODE", MAIN)
        self.assertIn("MELANIA_NATIVE_ADVERTISED_DRM_EXACT_MODE", MAIN)
        self.assertIn("unique_timing={} (READ_ONLY)", MAIN)
        for forbidden in ("set_crtc(", "atomic_commit(", "page_flip("):
            self.assertNotIn(forbidden, OUT)
