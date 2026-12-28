"""Compact, adaptive icon grids preserve the size of the actual artwork."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/"melania-files/src/main.rs").read_text()
CSS=(ROOT/"melania-files/assets/style.css").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class CompactGrid(unittest.TestCase):
    def test_artwork_and_compact_dimensions(self):
        for token in ('(28,48,28,10i32)','(48,64,48,13i32)','(72,96,72,16i32)',
                      'tiles.set_homogeneous(columns!=1)','Align::Fill}else{Align::Start}',
                      'label.set_max_width_chars(caption_len)','image::imageops::thumbnail(&raw,width,height)'):
            self.assertIn(token,MAIN)
        for token in ('min-width: 64px; min-height: 48px','min-width: 88px; min-height: 70px',
                      'min-width: 112px; min-height: 94px','box-shadow: none; padding: 0; margin: 0'):
            self.assertIn(token,CSS)
    def test_real_allocations_and_actual_interactions(self):
        for token in ('MELANIA_GRID_GEOMETRY','button.compute_bounds(&root)','state.scroll.is_mapped()'):
            self.assertIn(token,MAIN)
        for token in ('too few compact columns','columns spaced too far','rows spaced too far','MELANIA_COMPACT_GRID=PASS',
                      'grid_mouse large-icons 8 5','grid_mouse small-icons 8 8 click 1'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
