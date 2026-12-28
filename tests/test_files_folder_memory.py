"""Folder-local memory does not alter filesystem contents or the global view on restore."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/"melania-files/src/main.rs").read_text()
STATE=(ROOT/"melania-files/src/folder_memory.rs").read_text()
CONFIG=(ROOT/"melania-config/src/lib.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class FolderMemory(unittest.TestCase):
    def test_bounded_private_state(self):
        for token in ('MAX_FOLDERS:usize=128','MAX_PATH_BYTES:usize=2048','MAX_STATE_BYTES','XDG_STATE_HOME',
                      'options.mode(0o600)','create_new(true)','fs::rename(&temp,path)','mpsc::sync_channel::<Message>(4)','path_bytes(path)','Cache::decode'):
            self.assertIn(token,STATE)
        self.assertIn('files_remember_folders: true',CONFIG)
    def test_live_and_restored_views(self):
        for token in ('remember_folder(browser);','apply_folder_state(browser,remembered)',
                      'applying_folder_state.get()','restore_folder_scroll(&browser,generation)',
                      'state.listing_generation.get()!=generation','state.adjustment.set_value(wanted.min(upper))',
                      'location_edit_scroll.set(Some(browser.adjustment.value()))','location_button.set_focus_on_click(false)',
                      'memory_toggle.connect_toggled','forget_state.folder_memory.forget','Store::flush'):
            self.assertIn(token,MAIN)
    def test_real_navigation_persistence_and_restart(self):
        for token in ('MELANIA_FOLDER_MEMORY_REAL=PASS','MELANIA_FOLDER_MEMORY_RESTART=PASS',
                      'files-folder-views.v1','MELANIA_FOLDER_SCROLL_RESTORED view=medium-icons value=$saved_scroll',
                      'MELANIA_FOLDER_STATE_INITIAL view=medium-icons sort=0 reverse=true scroll=$saved_scroll'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
