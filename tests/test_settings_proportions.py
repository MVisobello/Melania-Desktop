"""Focused regression contracts; actual GTK evidence is a separate audit."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
SETTINGS = ROOT / "melania-settings"


def contents(path):
    return (SETTINGS / path).read_text()


def luminance(color):
    channels = [int(color[n:n + 2], 16) / 255 for n in (1, 3, 5)]
    linear = [n / 12.92 if n <= .04045 else ((n + .055) / 1.055) ** 2.4 for n in channels]
    return sum(c * w for c, w in zip(linear, (.2126, .7152, .0722)))


def contrast(first, second):
    bright, dark = sorted(map(luminance, (first, second)), reverse=True)
    return (bright + .05) / (dark + .05)


class SettingsProportions(unittest.TestCase):
    def test_description_typography_is_not_overridden_to_tiny_fixed_pixels(self):
        style, secondary = contents("assets/style.css"), contents("assets/gnome-overview.css")
        self.assertRegex(style, r"\.settings-row-description\s*\{\s*font-size:\s*0\.96em;")
        self.assertRegex(style, r"\.settings-heading \{\s*font-size: 1\.65em;")
        self.assertNotRegex(secondary, r"\.settings-row-description\s*\{[^}]*font-size:")
        self.assertNotRegex(style + secondary, r"font-size:\s*(?:10|11)px\b")
        self.assertGreaterEqual(contrast("#526275", "#fafbfc"), 4.5)
        self.assertGreaterEqual(contrast("#b7c4d2", "#2c323b"), 4.5)

    def test_eager_lazy_and_legacy_pages_share_exact_heading_geometry(self):
        layout = contents("src/layout.rs")
        self.assertIn('heading.add_css_class("settings-page-heading")', layout)
        self.assertIn('label.add_css_class("settings-heading")', layout)
        self.assertIn('GtkBox::new(Orientation::Vertical, PAGE_SPACING)', layout)
        self.assertIn('layout::page(title, icon)', contents("src/main.rs"))
        self.assertIn('crate::layout::page(title, icon)', contents("src/gnome_pages.rs"))
        for path, n in (("xfce_desktop.rs", 1), ("xfce_panel.rs", 1),
                        ("xfce_autostart.rs", 1), ("xfce_defaults.rs", 2)):
            with self.subTest(path=path):
                self.assertEqual(contents("src/" + path).count('crate::layout::page('), n)
                self.assertNotIn('add_css_class("settings-body")', contents("src/" + path))

    def test_all_switches_share_non_stretched_geometry(self):
        layout = contents("src/layout.rs")
        self.assertIn('toggle.add_css_class("settings-switch")', layout)
        self.assertIn('control.set_valign(Align::Center)', layout)
        self.assertIn('control.set_vexpand(false)', layout)
        self.assertIn('toggle.set_hexpand(false)', layout)
        for source in (SETTINGS / "src").glob("*.rs"):
            text = source.read_text()
            switches = len(re.findall(r"Switch::builder\(\)", text))
            if switches:
                self.assertEqual(switches, text.count("layout::prepare_switch("), source.name)

    def test_compact_geometry_and_scroll_do_not_depend_on_hidden_pages(self):
        main, layout = contents("src/main.rs"), contents("src/layout.rs")
        self.assertIn('sidebar.set_size_request(layout::SIDEBAR_WIDTH, -1)', main)
        self.assertIn('const SIDEBAR_WIDTH: i32 = 222', layout)
        self.assertIn('stack.set_hhomogeneous(false)', main)
        self.assertIn('stack.set_vhomogeneous(false)', main)
        self.assertIn('layout::initial_size(rect.width(), rect.height())', main)
        self.assertIn('sidebar_revealer.set_reveal_child(layout::show_sidebar_initially(initial_width))', main)
        self.assertIn('scroll.set_policy(gtk::PolicyType::Automatic, gtk::PolicyType::Automatic)', main)
        self.assertIn('scroll_on_navigation.vadjustment().set_value(0.0)', main)
        self.assertIn('scroll_on_navigation.hadjustment().set_value(0.0)', main)

    def test_gtk_allocation_audit_is_opt_in_and_covers_all_themes(self):
        audit = (ROOT / 'scripts/audit-settings-proportions-gtk.sh').read_text()
        layout = contents("src/layout.rs")
        self.assertIn('std::env::var_os("MELANIA_SETTINGS_LAYOUT_AUDIT").is_none()', layout)
        for scenario in ('1024x600 light', '1024x600 dark', '1024x600 aero', '800x600 aero', '1280x800 aero'):
            self.assertIn(scenario, audit)
        self.assertIn('dbus-run-session -- xvfb-run', audit)
        self.assertIn('xdotool key ctrl+b', audit)
        self.assertIn('headings=1', audit)
        self.assertIn('hscroll<=2', audit)


if __name__ == '__main__':
    unittest.main()
