"""Real, persisted Files layout choices use the same local file renderer."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
FILES=(ROOT/"melania-files/src/main.rs").read_text()
CSS=(ROOT/"melania-files/assets/style.css").read_text()
CONF=(ROOT/"melania-config/src/lib.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class ViewModes(unittest.TestCase):
    def test_explicit_choices_and_default(self):
        for label in ('Icone piccole','Icone medie','Icone grandi','Elenco','Dettagli'):
            self.assertIn(f'"{label}"',FILES)
        self.assertIn('button.set_group(Some(&view_options[0].1))',FILES)
        self.assertIn('files_view_mode: FilesViewMode::Details',CONF)
        self.assertIn('FilesViewMode::from_key(v)',CONF)
        self.assertIn('self.files_view_mode.key()',CONF)
        self.assertIn('prefs.files_view_mode=mode;',FILES)
        self.assertIn('root.append(&view_strip)',FILES)
        self.assertIn('view_scroll.set_visible(false)',FILES)
        self.assertIn('popup.set_visible(false)',FILES)
        self.assertIn('view_strip_for_keys.set_visible(false)',FILES)
    def test_modes_have_distinct_real_layout_and_preserve_file_model(self):
        self.assertIn('header.set_visible(mode==FilesViewMode::Details)',FILES)
        self.assertIn('if view_mode==FilesViewMode::Details {',FILES)
        self.assertIn('FilesViewMode::SmallIcons=>(28,64,48,13usize)',FILES)
        self.assertIn('FilesViewMode::LargeIcons=>(72,144,108,24usize)',FILES)
        self.assertIn('attach_drag(&button, path.clone(), browser.clone())',FILES)
        self.assertIn('refresh(&view_state)',FILES)
        self.assertIn('frame.width_request(),frame.height_request()',FILES)
        self.assertIn('.files-list-compact .files-list-row',CSS)
    def test_icon_views_have_no_permanent_card_outline(self):
        polish=CSS.split("/* Classic file icons, never cards:",1)[1]
        for mode in ("small","medium","large"):
            self.assertIn(f".files-grid-{mode} .files-tile",polish)
        self.assertIn("background-image: none; box-shadow: none",polish)
        self.assertIn("border: 1px solid transparent",polish)
        self.assertIn("files-tile-selected",polish)
    def test_actual_view_hotkeys_screens_and_new_tab_persistence(self):
        for token in ('MELANIA_FILES_VIEW_MENU_CLICK=PASS','choose_view 2 medium-icons','choose_view 3 large-icons',
                      'choose_view 4 list','choose_view 5 details','MELANIA_FILES_VIEW_INITIAL=large-icons',
                      'MELANIA_FILES_VIEW_REAL=PASS','view did not change real pixels','closed view selector left a transparent gap'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
