"""New direct actions preserve existing safe behavior and real theme glyphs."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
MAIN=(ROOT/"melania-files/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
class DirectToolbar(unittest.TestCase):
    def test_direct_visible_commands_and_selection(self):
        for token in ("actions.append(&cut_button)","actions.append(&trash_button)",
                      "actions.append(&toolbar_properties)","actions.append(&refresh_button)",
                      "actions.append(&terminal_button)","control.set_sensitive(count>0)",
                      "browser.properties_action.set_sensitive(count<=1)","update_toolbar_selection(&state)"):
            self.assertIn(token,MAIN)
        self.assertNotIn("other_choices.append(&cut_button)",MAIN)
    def test_safe_terminal_and_recoverable_trash(self):
        helper=MAIN.split("fn open_local_terminal",1)[1].split("/// File properties",1)[0]
        self.assertIn("command.current_dir(path)",helper)
        self.assertIn("glib::find_program_in_path",helper)
        self.assertIn("child.wait()",helper)
        for token in ('Command::new("sh")','sudo','pkexec'):
            self.assertNotIn(token,helper)
        self.assertIn("start_local_mutation(&state,LocalMutationKind::Trash,paths,None)",MAIN)
    def test_actual_real_tool_actions(self):
        for token in ("MELANIA_TOOLBAR_GEOMETRY","toolbar_click refresh","toolbar_click terminal",
                      "toolbar_click properties","toolbar_click cut","toolbar_click paste",
                      "toolbar_click trash","Trash/files/Toolbar.txt","MELANIA_TOOLBAR_DIRECT_REAL=PASS"):
            self.assertIn(token,SMOKE)
if __name__=="__main__":unittest.main()
