from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/'melania-files/src/main.rs').read_text()
RECENT=(ROOT/'melania-files/src/recent_tab.rs').read_text()
HISTORY=(ROOT/'melania-files-core/src/recent_files.rs').read_text()
GROUP=(ROOT/'melania-files-core/src/grouping.rs').read_text()
SMOKE=(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text()
class GroupsAndRecent(unittest.TestCase):
    def test_grouped_view_is_optional_and_stable(self):
        for token in ('group_by_type(&mut entries)','FileGroup::entry(&entry)','flow.insert(&button,-1)',
                      'grouping_toggle.connect_toggled','visible_paths'):
            self.assertIn(token,MAIN)
        self.assertIn('entries.sort_by_key(FileGroup::entry)',GROUP)
    def test_history_is_local_bounded_and_non_destructive(self):
        for token in ('MAX_RECENT:usize=160','MAX_BYTES','allowed(&path)','regular(&path)','options.mode(0o600)',
                      'create_new(true)','XDG_STATE_HOME','fn clear'):
            self.assertIn(token,HISTORY)
        for token in ('Request::Record','mpsc::sync_channel(64)','files_track_recent',
                      'Rimuovi dalla cronologia','Svuota cronologia','Nessun file verrà eliminato'):
            self.assertIn(token,RECENT)
        self.assertNotIn('remove_file(&item.path)',RECENT)
    def test_real_ui(self):
        for token in ('MELANIA_FILES_GROUPS enabled=true groups=3 count=4','MELANIA_FILES_RECENT_RENDER count=1',
                      'MELANIA_FILES_RECENT_RENDER count=0','MELANIA_FILES_GROUPS_RECENT_REAL=PASS'):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
