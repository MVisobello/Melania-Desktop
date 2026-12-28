"""Semantic full-color places and bounded, private taskbar preview contracts."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/'melania-panel/src/main.rs').read_text()
CSS=(ROOT/'melania-panel/assets/panel.css').read_text()
PREFS=(ROOT/'melania-panel/src/panel_preferences.rs').read_text()
FILES=(ROOT/'melania-files/src/main.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()

class VisualPolish(unittest.TestCase):
    def test_sidebar_uses_original_full_color_places_and_png_fallback(self):
        for name in ('user-home','folder-desktop','folder-documents','folder-pictures','folder-download',
                     'folder-music','folder-videos','drive-harddisk','user-trash','user-trash-full'):
            self.assertIn(f'"{name}"',FILES)
        fn=FILES.split('fn sidebar_place_name',1)[1].split('fn repaint_favorites',1)[0]
        self.assertNotIn('-symbolic',fn)
        self.assertIn('sidebar_place_fallback(name)',fn)
        self.assertIn('icon.set_pixel_size(26)',fn)
        self.assertIn('MELANIA_FILES_SIDEBAR_COLOR_ICONS=10',FILES)
        self.assertIn('sidebar place artwork appears monochrome',SMOKE)
    def test_hover_preview_is_delayed_private_cancellable_and_opt_out(self):
        fn=PANEL.split('fn attach_single_task_preview',1)[1].split('fn running_window_strip',1)[0]
        for token in ('Duration::from_millis(450)','revision.get()!=generation','button.is_mapped()',
                      'if !prefs.preview_windows{return;}','melania_control::request_preview(&socket,id)','task_preview::read_private_preview(&path)',
                      'button.state_flags().contains(gtk::StateFlags::PRELIGHT)',
                      'button.connect_unrealize', 'preview.hide(id)', 'Ok("labwc")'):
            self.assertIn(token,fn)
        self.assertIn('self.picture.set_paintable(None::<&gdk::Paintable>)',PANEL)
        self.assertIn('"melania-task-preview",0',PANEL)
        self.assertIn('window.set_margin(Edge::Left,START_HIDE_OFFSET)',PANEL)
        self.assertIn('gdk::MemoryTexture::new(pixels.width,pixels.height',PANEL)
        self.assertIn('actual thumbnail content was blank',SMOKE)
        self.assertNotIn('scrot',fn)
        self.assertIn('MELANIA_TASKBAR_PREVIEW_REAL=PASS',SMOKE)
    def test_active_minimized_and_reduce_motion(self):
        self.assertIn('border-bottom-style: dashed',CSS)
        self.assertIn('box-shadow: inset 0 -1px #74caff',CSS)
        self.assertIn('transition: background-color 120ms ease-out',CSS)
        self.assertIn('prefs.animations && !prefs.reduce_motion && !prefs.high_contrast',PREFS)
        self.assertIn('bar.remove_css_class("melania-motion-enabled")',PREFS)

if __name__=="__main__":
    unittest.main()
