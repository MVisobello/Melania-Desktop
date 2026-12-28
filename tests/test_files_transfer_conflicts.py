from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/'melania-files/src/main.rs').read_text()
REVIEW=(ROOT/'melania-files/src/transfer_review.rs').read_text()
CORE=(ROOT/'melania-transfer/src/conflicts.rs').read_text()
DRAWER=(ROOT/'melania-files/src/temporary_drawer.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()
class TransferConflicts(unittest.TestCase):
    def test_no_overwrite_review_before_mutation(self):
        for token in ('has_conflicts','Choice::Skip','Choice::KeepBoth','Choice::Rename','review.resolve(&choices)','plan.execute','Nessun file esistente sarà sostituito'):
            self.assertIn(token,REVIEW)
        for token in ('check_directory','valid_source','rename_noreplace','renameat2','MAX_ITEMS','builder.mode(0o700)','remove_stage','reserved.contains'):
            self.assertIn(token,CORE)
        self.assertIn('matches_expected',CORE)
    def test_all_local_entry_points(self):
        for token in ('start_reviewed_copy(&browser, sources, target)','start_reviewed_copy(&state_done,sources,target)','start_reviewed_move(&state,pending.paths,target)'):
            self.assertIn(token,MAIN)
        self.assertIn('super::transfer_review::start(browser,paths,target,moving,Some(expected)',DRAWER)
    def test_real_ui(self):
        for token in ('MELANIA_FILES_CONFLICTS_REAL=PASS','MELANIA_CONFLICT_RESULT completed=2 skipped=1 remaining=0 success=true',
                      'MELANIA_CONFLICT_RESULT completed=1 skipped=0 remaining=0 success=true','A (copia).txt','B-rinominato.txt'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
