"""Guard the opt-in, GPU-only Aero effect and the safe fallback."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
CONFIG=(ROOT/"melania-config/src/lib.rs").read_text()
RENDER=(ROOT/"melania-compositor/src/main.rs").read_text()
SHADER=(ROOT/"melania-compositor/src/aero_blur.rs").read_text()

class AeroGlassPolicy(unittest.TestCase):
    def test_shared_bands_and_no_fake_blur(self):
        for path in ("melania-files/src/main.rs","melania-settings/src/main.rs",
                     "melania-panel/src/panel_preferences.rs"):
            self.assertIn("aero_glass_band()", (ROOT/path).read_text())
        self.assertIn('self.appearance_theme()!="aero" || self.high_contrast',CONFIG)
        self.assertIn('MELANIA_EXPERIMENTAL_AERO_BLUR',SHADER)
        self.assertIn('LIBGL_ALWAYS_SOFTWARE',SHADER)
        self.assertIn('GALLIUM_DRIVER',SHADER)
        self.assertIn('texture2D',SHADER)
        self.assertIn('Offscreen<GlesTexture>',SHADER)
        self.assertNotIn('map_texture',SHADER)
        self.assertNotIn('copy_framebuffer',SHADER)
    def test_composite_order_and_fallback(self):
        self.assertIn('capture(renderer,&elements[top_render_elements..],output_scale)',RENDER)
        self.assertIn('element.geometry(output_scale.into()).intersection(damage)',RENDER)
        self.assertIn('paint(&mut frame,&aero_regions,preferences.blur_strength)',RENDER)
        self.assertIn('draw_render_elements(&mut frame,output_scale,&elements[..top_render_elements]',RENDER)
        self.assertIn('MELANIA_AERO_BLUR_FALLBACK',RENDER)
        self.assertIn('layer.namespace()',RENDER)
        self.assertIn('.intersection(damage)',RENDER)
if __name__=="__main__":
    unittest.main()
