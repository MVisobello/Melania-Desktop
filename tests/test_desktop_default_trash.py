"""Fresh desktop has a virtual Trash, and normal user files are independent."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
SURFACE=(ROOT/"melania-desktop-surface/src/main.rs").read_text()
FILES=(ROOT/"melania-files/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()

class DefaultTrash(unittest.TestCase):
    def test_virtual_first_and_not_a_user_file(self):
        self.assertIn('grid.insert(&trash_row, 0)',SURFACE)
        self.assertIn('clear_file_icons(grid);',SURFACE)
        self.assertIn('clear_file_icons(&sort_grid);',SURFACE)
        self.assertIn('item.has_css_class("melania-desktop-trash")',SURFACE)
        self.assertIn('list_desktop(directory, 73, false)',SURFACE)
        self.assertIn('Image::from_icon_name("user-trash")',SURFACE)
        self.assertIn('"user-trash-full"',SURFACE)
    def test_optional_visibility_is_independent(self):
        config=(ROOT/"melania-config/src/lib.rs").read_text()
        settings=(ROOT/"melania-settings/src/xfce_desktop.rs").read_text()
        self.assertIn("desktop_show_trash: true",config)
        self.assertIn("desktop_show_trash={}\\n",config)
        self.assertIn("live_trash.set_visible(next.desktop_show_trash)",SURFACE)
        self.assertIn('CheckButton::with_label("Mostra il Cestino")',SURFACE)
        self.assertIn("latest.desktop_show_trash=trash_visibility.is_active()",settings)
        self.assertIn("latest.desktop_show_trash=defaults.desktop_show_trash",settings)
    def test_opens_native_recoverable_trash(self):
        self.assertIn('Command::new("melania-files").arg("trash:///")',SURFACE)
        self.assertIn('if value=="trash:///"',FILES)
        self.assertIn('create_files_window(app,Some(value.to_owned()));',FILES)
        self.assertIn('show_trash(&trash_browser,true)',FILES)
        self.assertIn('place_stack.add_named(&trash,Some("trash"))',FILES)
        trash=(ROOT/'melania-files/src/trash_tab.rs').read_text()
        self.assertIn('source.move_(&gio::File::for_path(original),gio::FileCopyFlags::NONE',trash)
    def test_real_empty_profile_and_later_files(self):
        self.assertIn('MELANIA_DESKTOP_TRASH first=true files=0',SMOKE)
        self.assertIn('MELANIA_DESKTOP_TRASH first=true files=4',SMOKE)
        self.assertIn('Cestino — Melania Files',SMOKE)
        self.assertIn('melania-first-boot-desktop.png',SMOKE)

if __name__=="__main__":
    unittest.main()
