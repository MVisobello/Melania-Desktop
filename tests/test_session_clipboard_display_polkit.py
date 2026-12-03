"""Guard explicit clipboard, compositor output tests and Polkit isolation."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/"melania-panel/src/main.rs").read_text()
CLIP=(ROOT/"melania-panel/src/clipboard_history.rs").read_text()
DISPLAY=(ROOT/"melania-settings/src/display_controls.rs").read_text()
GUARD=(ROOT/"melania-settings/src/display_confirmation.rs").read_text()
SERVICES=(ROOT/"melania-services/src/lib.rs").read_text()
SUPERVISOR=(ROOT/"melania-services/src/supervisor.rs").read_text()
AUTOSTART=(ROOT/"melania-settings/src/autostart_main.rs").read_text()

class IntegrationPolicy(unittest.TestCase):
    def test_explicit_clipboard_is_memory_only_and_bounded(self):
        for marker in ('MAX_ITEMS:usize=20','MAX_BYTES:usize=8192',
                       'read_all_async(vec![0u8;MAX_BYTES+1]',
                       'capture.connect_clicked','clipboard.set_text',
                       'items.clear()','token.cancel()'):
            self.assertIn(marker,CLIP)
        self.assertNotIn('std::fs',CLIP)
        self.assertNotIn('connect_changed(',CLIP)
        self.assertIn('("clipboard",vec![clipboard_item.upcast()])',PANEL)
    def test_output_changes_are_verified_and_reverted_without_confirmation(self):
        self.assertIn('display.monitors()',DISPLAY)
        self.assertIn('connect_items_changed',DISPLAY)
        self.assertIn('services::test_display_mode',DISPLAY)
        self.assertIn('DISPLAY_CONFIRM_TIMEOUT: Duration = Duration::from_secs(50)',GUARD)
        self.assertIn('rx.recv_timeout(deadline.saturating_duration_since(Instant::now()))',GUARD)
        self.assertIn('keep_decision(io::stdin(), deadline)',GUARD)
        self.assertIn('display_confirmation::supervise',DISPLAY)
        self.assertIn('connect_close_request',DISPLAY)
        self.assertIn('update_countdown(prompt,*deadline)',DISPLAY)
        self.assertIn('set_default_response(gtk::ResponseType::Cancel)',DISPLAY)
        self.assertIn('rotation.active_id()',DISPLAY)
        self.assertIn('melania_services::restore_display_mode(&old)',GUARD)
        apply=SERVICES.split("pub fn apply_display_mode(",1)[1].split("pub fn restore_display_mode",1)[0]
        self.assertIn('sleep_session_allowed',apply)
        self.assertIn('"--dryrun"',apply)
        self.assertIn('previous.modes.iter()',apply)
        self.assertNotIn('"--off"',apply)
        self.assertIn('o.transform.is_some()',apply)
        self.assertIn('o.transform.as_deref()==Some(transform)',apply)
        restore=SERVICES.split("pub fn restore_display_mode",1)[1].split("pub fn parse_audio_sinks",1)[0]
        self.assertIn('"--transform",transform',restore)
        self.assertIn('o.transform.as_deref()==Some(transform)',restore)
    def test_polkit_is_supervised_without_launching_in_previews(self):
        self.assertIn("if nested||!authorized{return None;}",SUPERVISOR)
        self.assertIn('Service::new("polkit-agent"',SUPERVISOR)
        self.assertIn('autostart.polkit_managed=managed',SUPERVISOR)
        self.assertIn("MELANIA_SUPERVISED_POLKIT",AUTOSTART)
        self.assertIn("info.executable()",AUTOSTART)
        self.assertIn("polkit_is_never_started_in_preview_or_without_authorization",SUPERVISOR)

if __name__=="__main__":
    unittest.main()
