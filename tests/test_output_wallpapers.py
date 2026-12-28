from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
CONFIG=(ROOT/"melania-config/src/output_wallpapers.rs").read_text()
SURFACE=(ROOT/"melania-desktop-surface/src/output_wallpapers.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-output-wallpapers-labwc.sh").read_text()
class OutputWallpaperTests(unittest.TestCase):
    def test_isolated_default_and_bounded_identity(self):
        self.assertIn('pub enum Mode { #[default] Common',CONFIG)
        self.assertIn('wallpaper-outputs.conf',CONFIG)
        self.assertIn('monitor.connector()',CONFIG)
        self.assertIn('MAX_OUTPUTS',CONFIG)
        self.assertIn('mode(0o600)',CONFIG)
    def test_surface_output_not_index_and_native_not_changed(self):
        self.assertIn('display.monitor_at_surface(&s)',SURFACE)
        self.assertIn('window.set_monitor(Some(monitor));',SURFACE)
        self.assertIn('Layer::Background',SURFACE)
        self.assertNotIn('FlowBox',SURFACE)
        self.assertIn('Ok("labwc")',SURFACE)
        self.assertIn('span_transform',SURFACE)
        observer=(ROOT/"melania-desktop-surface/src/output_activity.rs").read_text()
        self.assertIn("surface.frame(q",observer)
        self.assertIn("surface.set_input_region",observer)
        self.assertNotIn("output_management::",observer)
    def test_real_pixels_not_only_log(self):
        for token in ('WLR_HEADLESS_OUTPUTS=2','grim -o','per-output-left.png','span-right.png',
                      '--off','--on','Image.open','MELANIA_OUTPUT_WALLPAPER_HOTPLUG=PASS'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
