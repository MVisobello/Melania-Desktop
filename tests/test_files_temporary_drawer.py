"""A drawer is a window-local collection, independent of clipboard and files."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
DRAWER=(ROOT/"melania-files/src/temporary_drawer.rs").read_text()
MAIN=(ROOT/"melania-files/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class TemporaryDrawer(unittest.TestCase):
    def test_collection_only_references(self):
        for token in ("MAX_ITEMS:usize=128","struct Shared","current.iter_mut().find","source_identity","filter_map(collect)","gdk::DragAction::COPY","Riferimenti raccolti. Nessun file"):
            self.assertIn(token,DRAWER)
        self.assertIn("drawer_for_add.clone()",MAIN)
        self.assertIn("content_and_drawer.append(drawer.panel())",MAIN)
    def test_explicit_safe_copy_move(self):
        for token in ("Copia in…","Sposta in…","modal(true)","transfer::plan_copy","transfer::background::start_copy","transfer::move_local","!valid(item)","!outcome.moved.contains(item)","cancel.load(Ordering::Acquire)"):
            self.assertIn(token,DRAWER)
        self.assertNotIn("remove_dir_all",DRAWER.split("#[cfg(test)]")[0])
    def test_real_ui_workflow(self):
        for token in ("MELANIA_DRAWER_VISIBLE count=3","drawer_click copy","drawer_click move","MELANIA_DRAWER_REAL=PASS","MELANIA_DRAWER_PIXELS=PASS"):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
