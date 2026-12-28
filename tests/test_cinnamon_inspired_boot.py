"""Cinnamon-inspired boot phases and on-demand Start app catalog tests."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/"melania-panel/src/main.rs").read_text()
COMPOSITOR=(ROOT/"melania-compositor/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-full-desktop-wayland.sh").read_text()

class PhasedSessionAndStartTests(unittest.TestCase):
    def test_start_installed_catalog_is_not_eagerly_created(self):
        start=PANEL[PANEL.index("fn start_window("):PANEL.index("fn quick_window(")]
        self.assertIn("let once=Cell::new(false)",start)
        self.assertIn('if !surface.is_visible() || once.replace(true){return;}',start)
        self.assertIn('Duration::from_millis(75)',start)
        self.assertIn('gio::AppInfo::all().into_iter()',start)
        self.assertIn('VecDeque::from(all)',start)
        self.assertIn('for _ in 0..12{',start)
        self.assertIn('Duration::from_millis(16)',start)
        self.assertIn('rows.append(&button);',start)
        self.assertIn('searchable.borrow_mut().push((button,name,keywords,Some(app.category()),id))',start)
        self.assertLess(start.index('scroll.set_child(Some(&apps_box))'),start.index('gio::AppInfo::all()'))

    def test_existing_search_filter_and_actions_remain_live(self):
        self.assertIn('query.connect_changed(move |q|',PANEL)
        self.assertIn('let rows=searchable.borrow();',PANEL)
        self.assertIn('for (index,(button,name,keywords,kind,id)) in rows.iter().enumerate()',PANEL)
        self.assertIn('let first=first_for_enter.borrow().clone()',PANEL)
        self.assertIn('if let Some(button)=first {button.emit_clicked();}',PANEL)
        self.assertIn('start_history::record_launch(id);',PANEL)
        self.assertIn('start_app_context(&button,id,',PANEL)
        self.assertIn('hide_start_surface(window);',PANEL)

    def test_cold_gtk_processes_start_sequentially_only_after_shell(self):
        self.assertIn('VecDeque<OsString>',COMPOSITOR)
        self.assertIn('next_application_start:Option<Instant>=None;',COMPOSITOR)
        self.assertIn('MELANIA_BOOT_APP_STARTED_MS=',COMPOSITOR)
        for marker in ("MELANIA_BOOT_APP_STARTED_MS", "MELANIA_BOOT_APPLICATIONS_RELEASED_MS",
                       "MELANIA_BOOT_SHELL_FRAME_MS", "MELANIA_CLIENT_STARTED"):
            self.assertIn(f'emit_startup_record(format!("{marker}', COMPOSITOR)
            self.assertNotIn(f'eprintln!("{marker}', COMPOSITOR)
        self.assertIn('applications.pop_front()',COMPOSITOR)
        self.assertIn('Duration::from_millis(180)',COMPOSITOR)
        self.assertIn('if stage_shell {',COMPOSITOR)
        self.assertIn('fallback=!shell_frame_painted',COMPOSITOR)
        self.assertIn('started[1]-started[0]>=150',SMOKE)

if __name__ == "__main__":
    unittest.main()
