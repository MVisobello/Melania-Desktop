"""Guard the Explorer-style chrome without changing file-operation semantics."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
FILES=(ROOT/"melania-files/src/main.rs").read_text()
CSS=(ROOT/"melania-files/assets/style.css").read_text()

class ExplorerChrome(unittest.TestCase):
    def test_address_precedes_commands_and_body(self):
        tab=FILES.split("fn file_tab(",1)[1]
        self.assertLess(tab.index("root.append(&toolbar)"),tab.index("root.append(&actions_scroll)"))
        self.assertLess(tab.index("root.append(&actions_scroll)"),tab.index("root.append(&content)"))
        for marker in ("files-win11-address","files-win11-search","files-win11-navigation"):
            self.assertIn(marker,tab)
            self.assertIn(marker,CSS)
        self.assertIn("location.set_hexpand(true)",tab)

    def test_path_has_short_reading_view_and_editable_full_path(self):
        for marker in ('location_switch.add_named(&location_button,Some("browse"))',
                       'location_switch.add_named(&ToolbarIcon::Folder.field(&location),Some("edit"))',
                       'location_caption.set_ellipsize(gtk::pango::EllipsizeMode::Start)',
                       'begin_location_edit(&location_edit,&do_location)',
                       'if key!=gdk::Key::Escape',
                       'if browser.location_switch.visible_child_name().as_deref()!=Some("edit")'):
            self.assertIn(marker,FILES)
        self.assertIn("state.open_remote",FILES)
        self.assertIn("files-location-display",CSS)

    def test_compact_commands_keep_existing_callbacks_and_menus(self):
        for marker in ("actions.append(&copy_button)", "actions.append(&paste_button)",
                       "actions.append(&rename_menu)", "actions.append(&sort_menu)",
                       "actions.append(&view_menu)", "actions.append(&more_menu)",
                       "new_menu.set_popover(Some(&new_popover))",
                       "other_choices.append(&cut_button)", "other_choices.append(&trash_button)",
                       "other_choices.append(&refresh_button)", "other_choices.append(&home_button)",
                       "if key == gdk::Key::F2 { rename_controls.popup();"):
            self.assertIn(marker,FILES)
        for marker in ("copy_button.connect_clicked","cut_button.connect_clicked",
                       "paste_button.connect_clicked","trash_button.connect_clicked"):
            self.assertIn(marker,FILES)
        self.assertNotIn("actions.append(&trash_button)",FILES)
        self.assertNotIn("toolbar.append(&refresh_button)",FILES)
        self.assertIn("files-command-icon",CSS)

    def test_toolbar_draws_distinct_vector_icons_without_theme_lookup(self):
        module = (ROOT / "melania-files/src/toolbar_icons.rs").read_text()
        for name in ("Copy", "Cut", "Paste", "Rename", "Sort", "View", "More", "Search"):
            self.assertIn(f"ToolbarIcon::{name}", FILES)
            self.assertIn(f"Self::{name} =>", module)
        self.assertIn('button.update_property(&[gtk::accessible::Property::Label(label)])', module)
        self.assertIn("overlay.set_child(Some(entry))", module)
        self.assertNotIn("Image::from_icon_name", module)

    def test_tabs_keep_existing_shared_window_actions(self):
        self.assertIn("files-win11-header",FILES)
        self.assertIn("window_controls::install(&window, &aero_header)",FILES)
        self.assertIn("tab_rail.append(&tab_scroll)",FILES)
        self.assertIn("tab_rail.append(&add_button)",FILES)
        self.assertIn("tab_rail.append(&network_button)",FILES)
        self.assertIn("files-tab-close",FILES)
        self.assertIn("files-tab-active",CSS)

if __name__=="__main__":
    unittest.main()
