#!/usr/bin/env python3
"""Visual design contracts for the real GTK Start panel and original tray icons."""
from __future__ import annotations

from pathlib import Path
import sys
import unittest
from xml.etree import ElementTree as ET

ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/"tools"))
from melania_shell_symbolic_icons import TRAY, artwork

DEFAULT_ICONS=(
    "melania-tray-wifi",
    "melania-tray-bluetooth",
    "melania-tray-volume",
    "melania-tray-battery",
    "melania-tray-notifications",
)


class StartTrayDesignContracts(unittest.TestCase):
    def test_start_menu_has_real_larger_icons_and_search(self):
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        css=(ROOT/"melania-panel/assets/panel.css").read_text()
        self.assertNotIn('Il tuo spazio Melania', panel)
        self.assertNotIn('root.append(&heading);', panel)
        self.assertIn('mod session_actions;', panel)
        self.assertIn('confirm_session_action(', panel)
        for phrase in ('melania-favorite-tile', 'icon.set_pixel_size(if tile {40}else{28});',
                       '"org.melaniadesktop.Settings"',
                       '"org.melaniadesktop.Files"',
                       'MELANIA_SMOKE_OPEN_START'):
            self.assertIn(phrase,panel)
        for label in ('button.melania-start',
                      '.melania-start-open',
                      '.melania-session-choices',
                      'melania-start-panel .melania-start-apps .melania-action',
                      'melania-launcher .melania-launcher-heading'):
            self.assertIn(label,css)
        self.assertIn('min-height: 47px;',css)
        self.assertIn('scroll.set_overlay_scrolling(false);',panel)
        self.assertIn('scroll.set_vexpand(true);',panel)
        self.assertIn('scroll.set_overlay_scrolling(false);',panel)
        self.assertIn('body.set_vexpand(true);',panel)
        self.assertIn('root.append(&layout);',panel)
        self.assertIn('scroll.set_propagate_natural_height(false);',panel)
        self.assertIn('window.melania-theme-light .melania-start-panel',css)
        self.assertIn('window.melania-theme-dark .melania-start-panel',css)
        self.assertIn('window.melania-theme-aero .melania-start-panel',css)

    def test_default_tray_icons_are_really_packaged_svg(self):
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        builder=(ROOT/"tools/build_melania_fluent_themes.py").read_text()
        for icon in DEFAULT_ICONS:
            with self.subTest(icon=icon):
                self.assertIn(icon,TRAY)
                if icon!="melania-tray-battery": self.assertIn(icon,panel)
                for variant in ("light","dark"):
                    source=artwork(icon,"status",variant,22)
                    self.assertIsNotNone(source)
                    ET.fromstring(source)
                    self.assertIn('viewBox="0 0 24 24"',source)
                    self.assertNotIn('currentColor',source)
                    self.assertNotIn('linearGradient',source)
                    self.assertNotIn('font',source)
                    self.assertGreaterEqual(source.count("<path")+source.count("<rect")+source.count("<circle"),2)
        for icon in DEFAULT_ICONS:
            self.assertIn(icon+"-light", TRAY)
            light_svg=artwork(icon+"-light", "status", "light", 22)
            self.assertIn('stroke="#334d67"', light_svg)
            self.assertIn('stroke="#f1f7fe"', artwork(icon, "status", "light", 22))
        self.assertIn('light_tray=',panel)
        self.assertIn('format!("{icon_name}-light")',panel)
        self.assertIn('unique.add(f"status/{size}/{name}.svg")',builder)
        self.assertNotIn('or approved_artwork(',builder)
        self.assertIn('or settings_artwork(',builder)

    def test_status_icons_22px_with_correct_semantics(self):
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        css=(ROOT/"melania-panel/assets/panel.css").read_text()
        self.assertIn('icon.set_pixel_size(22);',panel)
        self.assertIn('notice_icon.set_pixel_size(22);',panel)
        battery=(ROOT/"melania-panel/src/battery_indicator.rs").read_text()
        self.assertIn('icon.set_pixel_size(22);',battery)
        self.assertIn('melania-status-battery',battery)
        for cls in ('melania-status-wifi','melania-status-bluetooth','melania-status-volume'):
            self.assertIn(cls,panel)
        self.assertIn('.melania-bar .melania-tray-button .melania-tray-symbol',css)
        self.assertIn('min-width: 22px;',css)

    def test_qa_shows_actual_start_only_in_ci(self):
        shell=(ROOT/"scripts/smoke-full-desktop-wayland.sh").read_text()
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        self.assertIn('MELANIA_SMOKE_OPEN_START=1 MELANIA_SMOKE_OUTSIDE_CLICK=1 target/debug/melania-compositor',shell)
        self.assertIn('start.present();',panel)
        self.assertIn('std::env::var_os("MELANIA_SMOKE_OPEN_START")',panel)


if __name__=="__main__":
    unittest.main(verbosity=2)
