"""ZIP commands are real local operations, not a decorative or shell-based archive launcher."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/'melania-files/src/main.rs').read_text()
TAB=(ROOT/'melania-files/src/zip_tab.rs').read_text()
CORE=(ROOT/'melania-files-core/src/zip_archive.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()
class ArchiveUI(unittest.TestCase):
    def test_explicit_worker_and_navigation(self):
        for token in ('zip_tab::uri(path)', 'zip_tab::create(path)', 'zip_tab::compress_selection(&state)', 'zip_tab::extract_selection(&state)'):
            self.assertIn(token,MAIN)
        for token in ('const PAGE:usize=200','zip_archive::inspect','zip_archive::compress','zip_archive::extract',
                      'std::thread::spawn','connect_row_activated','connect_close_request','Nessuna sovrascrittura'):
            self.assertIn(token,TAB)
        self.assertNotIn('Command::new',TAB)
    def test_bounded_safe_zip(self):
        for token in ('MAX_COMPRESSED','MAX_TOTAL','MAX_MEMBER','MAX_CENTRAL','MAX_DEPTH','MAX_ENTRIES',
                      'enclosed_name','has_duplicate_names','has_overlapping_files','entry.is_symlink()',
                      'entry.encrypted()','create_new(true)','builder.create(&stage)?','melania_transfer::rename_local(stage,name)','cancelled(stop)?'):
            self.assertIn(token,CORE)
    def test_real_ui_fixture(self):
        for token in ('MELANIA_ZIP_TAB_RENDER depth=1 count=1', 'MELANIA_ZIP_EXTRACT_REAL=PASS',
                      'MELANIA_ZIP_COMPRESS_REAL=PASS','z.testzip() is None','Prova-estratto/Cartella/Nota.txt'):
            self.assertIn(token,SMOKE)
if __name__=='__main__':unittest.main()
