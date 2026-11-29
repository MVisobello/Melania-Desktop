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

    def test_compact_commands_keep_existing_callbacks_and_menus(self):
        for marker in ("&cut_button, &copy_button, &paste_button","actions.append(&rename_menu)",
                       "actions.append(&trash_button)","actions.append(&sort_menu)",
                       "actions.append(&view_menu)","actions.append(&more_menu)",
                       "new_menu.set_popover(Some(&new_popover))"):
            self.assertIn(marker,FILES)
        for marker in ("copy_button.connect_clicked","cut_button.connect_clicked",
                       "paste_button.connect_clicked","trash_button.connect_clicked"):
            self.assertIn(marker,FILES)
        self.assertIn("files-command-divider",CSS)
        self.assertIn("files-command-icon",CSS)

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
