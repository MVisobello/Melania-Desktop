from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/'melania-panel/src/main.rs').read_text()
INDEX=(ROOT/'melania-panel/src/file_index.rs').read_text()
UI=(ROOT/'melania-panel/src/start_file_search.rs').read_text()
CONFIG=(ROOT/'melania-config/src/lib.rs').read_text()
SETTINGS=(ROOT/'melania-settings/src/gnome_pages.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()
class StartFileIndex(unittest.TestCase):
    def test_scoped_bounded_no_contents(self):
        for token in ('MAX_ENTRIES:usize=30_000','MAX_DIRS:usize=3_000','MAX_VISITED:usize=100_000',
                      'MAX_DEPTH:usize=12','MAX_SCAN_TIME','mount_id(path)','AT_SYMLINK_NOFOLLOW',
                      'meta.file_type().is_symlink()','starts_with(\'.\')','relative.as_os_str().is_empty()',
                      'local_fs','configured_dir','validate_activation','MAX_MATCHES:usize=30'):
            self.assertIn(token,INDEX)
        self.assertNotIn('Command::new',INDEX)
    def test_default_opt_out_live_settings_and_unchanged_catalog(self):
        self.assertIn('start_file_search:false,start_file_scopes:1',CONFIG)
        self.assertIn('start_file_scopes&bit',SETTINGS)
        self.assertIn('Abilita ricerca file nel menu Start',SETTINGS)
        self.assertIn('FileResults::new(&w,&apps_box,&empty,&prefs)',MAIN)
        self.assertIn('file_for_enter.first()',MAIN)
        self.assertIn('cache=None',UI)
        self.assertIn('Condvar',UI)
        self.assertIn('crate::start_file_search::configure(prefs)',(ROOT/'melania-panel/src/panel_preferences.rs').read_text())
    def test_real_ui(self):
        for token in ('MELANIA_START_FILE_INDEX_REAL=PASS','MELANIA_SETTINGS_INDEX_CONTROL','caffe-progetto-indice',
                      'nascondizefiro','fuorizefiro','start_file_search=false','index-opened'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
