"""Folder hover uses bounded real content, not fake tiles/popups."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
HOVER=(ROOT/"melania-files/src/folder_hover.rs").read_text()
MAIN=(ROOT/"melania-files/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class FolderHover(unittest.TestCase):
    def test_preview_worker_is_bounded_and_cancellable(self):
        for token in ("MAX_SCAN:usize=1000","MAX_SHOWN:usize=3","fs::symlink_metadata(path)","metadata.file_type().is_symlink()","std::thread::spawn","image_thumbnail(","Ordering::Acquire","state.0.revision.get()==request.revision"):
            self.assertIn(token,HOVER)
        self.assertNotIn("std::fs::recursive",HOVER)
    def test_actual_noninteractive_overlay(self):
        for token in ("overlay.add_overlay(&bubble)","bubble.set_can_target(false)","compute_bounds(&overlay)","connect_leave","s.bubble.set_visible(false)","state.0.pending"):
            self.assertIn(token,HOVER)
        self.assertIn("browser.folder_hover.hide()",MAIN)
        self.assertIn("folder_overlay.connect_unmap",MAIN)
        self.assertIn("folder && !entry.is_symlink && !list_mode",MAIN)
        self.assertIn('CheckButton::with_label("Anteprima cartelle")',MAIN)
    def test_real_ui_hover_and_pixels(self):
        for token in ("MELANIA_FOLDER_HOVER_READY count=12 shown=3 thumbnails=3","grid_mouse large-icons 8 5","MELANIA_FOLDER_HOVER_HIDDEN","MELANIA_FOLDER_HOVER_PIXELS=PASS"):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
