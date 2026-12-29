"""Offline source-level guard for the redesigned notification center.

The companion smoke must still run real Wayland/GTK; these are integration
wiring/geometry/appearance contracts, not rendered pixel claims.
"""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/'melania-panel/src/main.rs').read_text()
CENTER=PANEL.split('fn notification_center_size(',1)[1].split('/// Gregorian month rules',1)[0]
CSS=(ROOT/'melania-panel/assets/panel.css').read_text().split('/* Notification center: the history alone scrolls',1)[1]

class NotificationCenterLayout(unittest.TestCase):
    def test_compact_geometry_adapts_to_output_and_notice_count(self):
        for marker in ('0=>258,1=>336,2=>414,_=>470','(width-24).max(1)','panel_height.clamp(52,96)+74','(height-reserved).max(1)',
                       '380.min(available_width),desired_height.min(available_height)',
                       '.monitor_at_surface(&s)','w.set_default_size(width,height)',
                       'w.connect_map(move |surface|fit_notification_center(',
                       'fit_notification_center(&window,total,panel_height)'):
            self.assertIn(marker,CENTER)
    def test_header_dnd_and_footer_outside_history(self):
        child_order=['root.append(&header)','root.append(&quiet_row)','root.append(&scroll)','root.append(&toolbar)']
        self.assertEqual(sorted(child_order,key=CENTER.index),child_order)
        self.assertIn('scroll.set_child(Some(&entries))',CENTER)
        self.assertIn('scroll.set_overlay_scrolling(false)',CENTER)
        self.assertIn('toolbar.set_homogeneous(true)',CENTER)
        self.assertIn('toolbar.set_visible(total>0)',CENTER)
        self.assertIn('notification_center_placeholder("Nessuna notifica"',CENTER)
        self.assertNotIn('CheckButton::with_label("Non disturbare")',CENTER)
    def test_exact_existing_actions_and_failure_states(self):
        for marker in ('Switch::new()','quiet.connect_active_notify','if guard.get(){return;}','quiet_sync.set(true);quiet.set_active(quiet_mode);quiet_sync.set(false)',
                       'p.do_not_disturb=check.is_active();melania_config::save(&p)', 'Avvisi silenziati',
                       'quiet.set_sensitive(preference.is_ok())','app_command("melania-settings").and_then(|mut cmd|cmd.arg("notifications").spawn())',
                       'Command::new("melania-notifyctl").arg("mark-read").spawn()',
                       'mark_read.set_sensitive(unread>0)', 'clear.set_sensitive(!clear_busy.get()',
                       '.take(melania_notify_core::MAX_HISTORY)', '.args(["8s","melania-notifyctl","close-all"]).args(ids)',
                       '.arg("close").arg(id.to_string()).spawn()', 'Servizio notifiche non disponibile'):
            self.assertIn(marker,CENTER)
    def test_sources_and_text_are_plain_bounded_and_identified(self):
        for marker in ('snapshot.notifications.iter().filter(|n|n.unread).count()', 'snapshot.notifications.into_iter().take(30)',
                       'Some(snapshot.generation)', 'notice.verified_executable.as_deref()',
                       'Non verificata · {}','Eseguibile verificato:', 'Nome dichiarato dall\'origine non verificata:',
                       'from_unix_local','title.set_lines(2)','content.set_lines(3)',
                       'title.set_tooltip_text(Some(&notice.summary))','content.set_tooltip_text(Some(&notice.body))',
                       'melania-notification-unread-dot'):
            self.assertIn(marker,CENTER)
        self.assertNotIn('set_markup',CENTER)
        self.assertNotIn('taskbar_app_icon(&notice.app)',CENTER)
        self.assertNotIn('Image::from_file',CENTER)
    def test_css_is_scoped_with_theme_contrast_and_keyboard_focus(self):
        self.assertIn('window.melania-theme-light .melania-notifications-modern .melania-notice-app',CSS)
        self.assertIn('window.melania-theme-aero:not(.melania-high-contrast) .melania-notifications-modern',CSS)
        self.assertIn('window.melania-high-contrast .melania-notifications-modern',CSS)
        self.assertIn('switch.melania-notification-switch:focus-visible',CSS)
        self.assertIn('button.melania-notification-action:disabled',CSS)
        self.assertNotIn('.melania-quick-modern',CSS)
        self.assertNotIn('.melania-start-panel',CSS)
        self.assertNotIn('.melania-bar',CSS)
    def test_smoke_audit_only_reports_geometry_and_state(self):
        audit=CENTER.split('if std::env::var_os("MELANIA_SMOKE_NOTIFICATION_LAYOUT")',1)[1]
        for marker in ('popup_is_open(&window)', 'header.compute_bounds(&root)', 'toolbar.compute_bounds(&root)',
                       'scroll.vadjustment()', 'MELANIA_NOTIFICATION_LAYOUT notices='):
            self.assertIn(marker,audit)
        self.assertNotIn('notice.summary',audit)
        self.assertNotIn('notice.body',audit)

if __name__=='__main__': unittest.main()
