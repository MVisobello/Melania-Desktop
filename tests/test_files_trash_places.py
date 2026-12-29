"""Virtual Trash and localized Places integration guard."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
UI=(ROOT/"melania-files/src/main.rs").read_text()
TRASH=(ROOT/"melania-files/src/trash_tab.rs").read_text()
CSS=(ROOT/"melania-files/assets/style.css").read_text()


class VirtualTrash(unittest.TestCase):
    def test_sidebar_switches_the_existing_tab_and_history_handles_both_places(self):
        self.assertIn('enum Place { Local(PathBuf), Trash }', UI)
        self.assertIn('show_trash(&trash_browser,true)', UI)
        self.assertIn('Place::Trash=>show_trash(browser,false)', UI)
        self.assertIn('place_stack.add_named(&trash,Some("trash"))', UI)
        self.assertNotIn('fn open_trash_window(', UI)
        self.assertIn('create_files_window(app,Some(value.to_owned()))',UI)
        self.assertIn('if uri==trash_tab::URI',UI)
        self.assertIn('super::navigate_history(&local,true)',TRASH)

    def test_trash_uses_gio_and_no_ordinary_file_mutations(self):
        self.assertIn('pub const URI:&str="trash:///"',TRASH)
        self.assertIn('trash.enumerate_children',TRASH)
        self.assertIn('original_path(&live).as_ref()!=Some(original)',TRASH)
        self.assertIn('gio::FileCopyFlags::NONE',TRASH)
        self.assertIn('gio::FileQueryInfoFlags::NOFOLLOW_SYMLINKS',TRASH)
        for marker in ('attach_drop(', 'attach_drag(', 'remove_file(', 'remove_dir_all(', 'FileCopyFlags::OVERWRITE', 'local/share/Trash/files'):
            self.assertNotIn(marker,TRASH)

    def test_modes_real_and_selection_restore_only(self):
        for mode in ('SmallIcons','MediumIcons','LargeIcons','List','Details'):
            self.assertIn('FilesViewMode::'+mode,TRASH)
        self.assertIn('super::apply_files_view_layout',TRASH)
        self.assertIn('selected.contains(&i.uri)&&i.original.is_some()',TRASH)
        self.assertIn('gdk::Key::Delete|gdk::Key::F2',TRASH)
        self.assertIn('restore_item(&item)',TRASH)
        self.assertIn('std::thread::spawn',TRASH)

    def test_live_monitor_does_not_render_same_snapshot(self):
        self.assertIn('*state.items.borrow()!=items',TRASH)
        self.assertIn('if changed{render(&state);}',TRASH)
        self.assertIn('monitor.cancel()',TRASH)
        self.assertIn('state.generation.get()==generation',TRASH)


class LocalizedPlaces(unittest.TestCase):
    def test_config_preserves_missing_localized_dir(self):
        self.assertIn('configured_xdg_dir(&text,kind,&user_home)',UI)
        self.assertIn('if let Some(path)=configured_xdg_dir',UI)
        self.assertNotIn('if path.is_dir() { return path; }',UI)
        self.assertIn('query_info_async("standard::type"',UI)
        self.assertIn('state.place_request.get()!=ticket',UI)
        self.assertIn('Cartella non disponibile:',UI)
        self.assertNotIn('fs::create_dir_all(&target)',UI)

    def test_semantic_icon_everywhere(self):
        self.assertIn('if let Some(icon)=semantic_directory_icon(path)',UI)
        self.assertIn('browser.preview_icon.set_icon_name(Some(entry_icon(&dir,true)))',UI)
        self.assertIn('state.preview_icon.set_icon_name(Some(entry_icon(&selected_path, folder)))',UI)
        self.assertIn('browser.location_icon.set_icon_name(Some(place_icon))',UI)
        self.assertIn('Some(path) if path.starts_with(\'/\')=>entry_icon(Path::new(path),true)',UI)
        self.assertIn('files-place-active',CSS)
        self.assertIn('let sidebar = GtkBox::new(Orientation::Vertical, 2)',UI)


if __name__=="__main__":
    unittest.main()
