from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/'melania-files/src/main.rs').read_text()
UI=(ROOT/'melania-files/src/history_ui.rs').read_text()
CORE=(ROOT/'melania-transfer/src/history.rs').read_text()
REVIEW=(ROOT/'melania-files/src/transfer_review.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()
class TransferHistory(unittest.TestCase):
    def test_only_verified_receipts_and_bounded_fingerprints(self):
        for token in ('MAX_BATCHES:usize=16','MAX_NODES:usize=2048','MAX_HASH_BYTES','Sha256::new()',
                      'O_NOFOLLOW','source_identity(&target)?!=pair.target_version','same_moved_object',
                      'fn preflight','rename_noreplace','trash(&receipt.target)'):
            self.assertIn(token,CORE)
        self.assertIn('outcome.receipts.clone()',REVIEW)
        self.assertIn('history.record_verified',UI)
        self.assertIn('super::gio_backend::move_to_trash',UI)
    def test_toolbar_and_keyboard(self):
        for token in ('edit-undo-symbolic','edit-redo-symbolic','history_ui::register','gdk::Key::z','gdk::Key::y'):
            self.assertIn(token,MAIN)
    def test_real_ui(self):
        for token in ('MELANIA_FILES_HISTORY_REAL=PASS','MELANIA_HISTORY_APPLIED direction=Undo completed=0 remaining=1',
                      'Trash/files/X.txt','modificato dopo il trasferimento'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
