import unittest
from pathlib import Path

UI = (Path(__file__).resolve().parents[1] / "melania-files/src/gio_remote.rs").read_text()


class RemoteToolbarContract(unittest.TestCase):
    def test_path_and_filter_keep_main_toolbar_space(self):
        chrome = UI.split("pub fn create(", 1)[1].split("root.append(&toolbar)", 1)[0]
        self.assertIn("location.set_hexpand(true)", chrome)
        self.assertIn("toolbar.append(&ToolbarIcon::Network.field(&location))", chrome)
        self.assertIn("toolbar.append(&ToolbarIcon::Search.field(&search))", chrome)
        for widget in ("sort", "descending", "show_hidden", "connect"):
            self.assertNotIn(f"toolbar.append(&{widget})", chrome)

    def test_primary_actions_and_cancel_remain_exposed(self):
        self.assertIn('actionbar.append(&command_menu("Nuovo"', UI)
        self.assertIn("for button in [&copy, &paste]", UI)
        self.assertIn("actionbar.append(&rename_menu)", UI)
        self.assertIn("actionbar.append(&cancel)", UI)
        self.assertIn('Some(ToolbarIcon::More), &more_choices, true', UI)
        self.assertIn("scroller.set_max_content_height(360)", UI)

    def test_remote_content_shares_opaque_local_grid_surface(self):
        content = UI.split("root.append(&actions_scroll)", 1)[1]
        self.assertIn('scroll.add_css_class("files-grid")', content)
        self.assertIn("scroll.set_child(Some(&rows))", content)
        css = (Path(__file__).resolve().parents[1] / "melania-files/assets/style.css").read_text()
        self.assertIn(".melania-theme-aero:not(.high-contrast) .files-grid { background: #ffffff; }", css)

    def test_text_inputs_keep_editing_and_confirm_on_enter(self):
        self.assertIn("field.connect_activate", UI)
        self.assertIn("key==gdk::Key::F2 && !is_editing", UI)
        self.assertIn("rename_menu.popup()", UI)
        self.assertIn("|| rename_entry.has_focus() || blank_entry.has_focus() || folder_entry.has_focus()", UI)
        self.assertIn("&& key==gdk::Key::a\n            && !is_editing", UI)


if __name__ == "__main__":
    unittest.main()
