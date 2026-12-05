"""Keep real mixed-scale texture verification inside the QEMU KMS baseline check."""
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
GBM = (ROOT / "melania-native/src/native_gbm_scanout.rs").read_text()
MAIN = (ROOT / "melania-native/src/main.rs").read_text()
RUNNER = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()


class NativeMixedDpiGpuSeam(unittest.TestCase):
    def test_real_render_and_pixel_readback_cover_both_sides_of_the_seam(self):
        proof = GBM.split("pub fn verify_mixed_dpi_seam_offscreen(", 1)[1].split(
            "pub fn copy_gpu_recovery_backing(", 1
        )[0]
        self.assertIn("x:-32,y:32,width:64,height:32", proof)
        self.assertIn("1,-128,128,96,120", proof)
        self.assertIn("2,0,192,144,180", proof)
        self.assertIn("import_memory(&source,Fourcc::Xrgb8888,(96,48)", proof)
        self.assertLess(proof.index("draw_logical_output_scene"), proof.index("frame.finish()?.wait()?"))
        self.assertLess(proof.index("frame.finish()?.wait()?"), proof.index("sample_direct_gpu_pixel"))
        self.assertIn("(127,[0xd1,0x44,0x25])", proof)
        self.assertIn("(0,[0x20,0x64,0xc9])", proof)
        self.assertIn("(48,background)", proof)
        self.assertNotIn(".set_crtc(", proof)
        self.assertNotIn(".page_flip(", proof)

    def test_run_requires_pixel_match_and_unchanged_kms_state(self):
        at = MAIN.index("verify_mixed_dpi_seam_offscreen(")
        self.assertLess(MAIN.rindex("let before=", 0, at), at)
        self.assertLess(at, MAIN.index("!after.unchanged_since(&before)", at))
        self.assertIn("MELANIA_NATIVE_MIXED_DPI_OFFSCREEN_SEAM_PIXELS_PASS=true", RUNNER)
