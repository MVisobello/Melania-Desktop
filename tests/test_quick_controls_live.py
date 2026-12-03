"""Quick controls must use live services and explicit user actions."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/"melania-panel/src/main.rs").read_text()
SERVICES=(ROOT/"melania-services/src/lib.rs").read_text()
QUICK=PANEL.split("type QuickRefresh",1)[1].split("/// Metadata-only",1)[0]

class QuickControls(unittest.TestCase):
    def test_modern_layout_keeps_real_services(self):
        for marker in ("melania-quick-tile","melania-quick-active","row.set_homogeneous(true)",
                       "details.set_child(Some(&details_body))","melania-quick-sliders"):
            self.assertIn(marker,QUICK)
        for marker in ("melania-notifications-modern","Cancella tutto","notifications-clear",
                       "CloseNotification"):
            haystack=PANEL if marker!="CloseNotification" else (ROOT/"melania-notifyctl/src/main.rs").read_text()
            self.assertIn(marker,haystack)
    def test_reads_and_writes_are_background_and_serialized_per_control(self):
        self.assertIn("quick_service_async",QUICK)
        self.assertEqual(QUICK.count("if busy.replace(true){return;}"),4)
        self.assertEqual(QUICK.count("if action_busy.replace(true){return;}"),4)
        self.assertIn("let requested=!getter()?",QUICK)
        self.assertIn("setter(requested)?",QUICK)
        self.assertIn("requested==actual",QUICK)
        self.assertIn("actual==requested",QUICK)
        self.assertIn("Aggiorna stato",QUICK)
        self.assertIn('gio::SimpleAction::new("refresh-quick-controls",None)',QUICK)
        self.assertIn('refresh_action.connect_activate',QUICK)
        self.assertIn('w.add_action(&refresh_action)',QUICK)
        self.assertIn('manual.activate(None)',QUICK)
        self.assertNotIn('w.connect_map',QUICK)
    def test_each_reveal_refreshes_but_conceal_and_already_open_do_not(self):
        reveal=PANEL.split("fn present_popup_surface(",1)[1].split("fn toggle_surface(",1)[0]
        hide=PANEL.split("fn hide_popup_surface(",1)[1].split("fn present_popup_surface(",1)[0]
        self.assertLess(reveal.index("let was_open=popup_is_open(w)"),reveal.index("w.remove_css_class"))
        self.assertLess(reveal.index("if !was_open"),reveal.index('w.lookup_action("refresh-quick-controls")'))
        self.assertIn("action.activate(None)",reveal)
        self.assertNotIn("refresh-quick-controls",hide)
        self.assertNotIn("w.set_visible(false)",reveal)
    def test_bluetooth_reads_real_connected_inventory(self):
        self.assertIn('["devices","Connected"]',SERVICES)
        self.assertIn("parse_bluetooth_inventory(&paired,&connected)",SERVICES)
        self.assertIn("eq_ignore_ascii_case(&device.id)",SERVICES)
    def test_power_and_mute_use_live_adapters(self):
        self.assertIn('["set-mute", "@DEFAULT_AUDIO_SINK@"',SERVICES)
        self.assertIn('command("powerprofilesctl", &["list"])',SERVICES)
        self.assertIn("services::available_power_profiles()?.contains(&requested)",QUICK)
        self.assertIn("services::set_power_profile(requested)?;services::power_profile()",QUICK)
        self.assertIn("services::audio_muted,services::set_audio_muted",QUICK)
        self.assertIn('.env("LC_ALL", "C")',SERVICES)
        self.assertIn('["-c", "backlight", "-m"]',SERVICES)
        self.assertNotIn("sudo",QUICK)
    def test_device_selectors_use_validated_ids_and_confirm_live_state(self):
        for getter, setter in (("wifi_profiles","activate_wifi_profile"),
                               ("paired_bluetooth_devices","connect_paired_bluetooth"),
                               ("audio_sinks","select_audio_sink")):
            self.assertIn(f"services::{getter},services::{setter}",QUICK)
        self.assertIn('choices.append(Some(&device.id),&text)',QUICK)
        self.assertIn('quick_service_async(title,move ||select(&id)',QUICK)
        self.assertIn('["--wait","2","connection","up","uuid",id]',SERVICES)
        self.assertIn('["devices","Paired"]',SERVICES)
        self.assertIn('["set-default-sink",id]',SERVICES)
        self.assertIn('Connected: yes',SERVICES)
        self.assertIn('d.id==id && d.active',SERVICES)
        self.assertIn('command("pactl",&["get-default-sink"])?!=id',SERVICES)

    def test_quiet_mode_reads_latest_preferences_and_preserves_delivery(self):
        self.assertIn("melania_config::load().and_then(|mut p|",QUICK)
        self.assertIn("p.do_not_disturb=!p.do_not_disturb",QUICK)
        self.assertIn("melania_config::save(&p)?",QUICK)
        self.assertIn("refreshers.push(dnd_refresh)",QUICK)
        self.assertIn("melania_notify_core::visible_unread_count(unread.unwrap_or(0),quiet)",PANEL)
        self.assertIn("badge.set_visible(visible>0)",PANEL)
        self.assertIn("Avvisi silenziati",PANEL)
        self.assertNotIn("notifiche non ancora integrate",QUICK)
    def test_battery_is_read_only_and_refreshed_in_worker(self):
        self.assertIn('quick_service_async("battery",services::battery_status',QUICK)
        self.assertIn("refreshers.push(battery_refresh)",QUICK)
        self.assertIn("if battery_busy.replace(true){return;}",QUICK)
        self.assertIn("Batteria · Non presente",QUICK)
        self.assertIn("Batteria · Non disponibile",QUICK)
        self.assertIn('command("upower",&["-i","/org/freedesktop/UPower/devices/DisplayDevice"])',SERVICES)
    def test_tray_battery_is_periodic_nonblocking_and_not_fake(self):
        tray=PANEL.split("fn taskbar(",1)[1].split("fn install_start_hotkey_listener(",1)[0]
        battery=(ROOT/"melania-panel/src/battery_indicator.rs").read_text()
        model=(ROOT/"melania-panel/src/battery_model.rs").read_text()
        self.assertIn('status_row.append(&battery_indicator::new',tray)
        self.assertIn('show_battery_percentage',tray)
        self.assertIn('read_system_battery(Path::new(POWER_SUPPLY))',battery)
        self.assertIn('thread::Builder::new()',battery)
        self.assertIn('row.set_visible(false)',battery)
        self.assertIn('info.icon_names()',battery)
        self.assertIn('text.set_visible(always_show_percentage)',battery)
        self.assertIn('System',model)
    def test_timed_preview_is_quiet_aware_and_uses_existing_layer(self):
        tray=PANEL.split("fn taskbar(",1)[1].split("fn install_start_hotkey_listener(",1)[0]
        self.assertIn("let suppress=quiet || center_open || snapshot.is_none()",tray)
        self.assertIn("attention.observe(snapshot,suppress)",tray)
        self.assertIn("Instant::now()+Duration::from_secs(5)",tray)
        self.assertIn("preview.set_visible(false)",tray)
        self.assertIn("present_popup_surface(&open_center)",tray)
        self.assertNotIn("notice.body",tray)
        self.assertNotIn("notice.summary",tray)
        self.assertEqual(tray.count("make_surface("),1)
    def test_unavailable_state_is_visible_and_retryable(self):
        self.assertIn("Non disponibile",QUICK)
        self.assertIn("Da verificare",QUICK)
        self.assertIn("set_tooltip_text(Some(&error.to_string()))",QUICK)
        self.assertIn("gtk::ScrolledWindow::new()",QUICK)

if __name__=="__main__":
    unittest.main()
