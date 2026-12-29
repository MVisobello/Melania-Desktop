"""Source regression guards alongside Rust geometry and the real GTK smoke.
These checks do not claim that a real GTK allocation has been measured."""
import re
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
PANEL = (ROOT / "melania-panel/src/main.rs").read_text()
CSS = (ROOT / "melania-panel/assets/panel.css").read_text()
FIT = (ROOT / "melania-panel/src/start_layout.rs").read_text()
START = PANEL.split("fn start_window(", 1)[1].split("/// Work on D-Bus", 1)[0]


class StartResponsiveLayout(unittest.TestCase):
    def test_logical_output_and_panel_zone_are_used_without_double_scaling(self):
        fit = PANEL.split("fn fit_start_surface(", 1)[1].split("fn start_window", 1)[0]
        self.assertIn("monitor_at_surface(&surface)", fit)
        self.assertIn("monitor.geometry()", fit)
        self.assertIn("geometry.width(),geometry.height(),panel_height", fit)
        self.assertNotIn("scale_factor", fit)
        self.assertIn("set_default_size(fit.width,fit.height)", fit)
        self.assertIn("fit_start_surface(w);", PANEL.split("fn present_start_surface", 1)[1].split("// Smithay", 1)[0])
        self.assertIn("connect_items_changed", START)
        self.assertIn("saturating_sub(panel_height.max(0)).saturating_sub(18)", FIT)

    def test_independent_scrolls_prevent_overfull_content_forcing_window_height(self):
        for name in ("category_scroll", "favorites_scroll", "scroll"):
            self.assertRegex(START, rf"{name}\.set_policy\(gtk::PolicyType::Never,gtk::PolicyType::Automatic\)")
            self.assertIn(f"{name}.set_overlay_scrolling(false);", START)
            self.assertIn(f"{name}.set_propagate_natural_height(false);", START)
            self.assertIn(f'{name}.add_css_class("melania-launcher-scroll")', START)
        self.assertNotIn("set_max_content_height(260)", START)
        self.assertNotIn("set_max_content_height(290)", START)
        self.assertIn(".melania-launcher-scroll scrollbar slider", CSS)
        self.assertIn("scroll.vadjustment().set_value(0.0);", START)
        self.assertIn("search_scroll.vadjustment().set_value(0.0);", START)
        self.assertIn("reopen_categories.vadjustment().set_value(0.0);", START)

    def test_header_profile_and_compact_rules_keep_two_columns(self):
        self.assertIn("query.set_margin_end(90);", START)
        self.assertNotIn("query.set_size_request(278", START)
        self.assertIn("query.set_halign(gtk::Align::Fill);", START)
        self.assertLess(START.index("layout.append(&nav);"), START.index("layout.append(&body);"))
        self.assertIn("account.set_size_request(60,60);", START)
        self.assertIn("account.set_margin_end(22);", START)
        self.assertIn("melania-launcher-compact", CSS)
        self.assertIn("melania-launcher-narrow", CSS)
        # Compact mode takes padding/density away rather than shrinking text.
        compact = CSS.split("/* On short displays", 1)[1].split("/* Quick Settings:", 1)[0].split("/* Notification center:", 1)[0]
        self.assertNotIn("font-size:", compact)
        self.assertIn("min-width: 134px;", compact)

    def test_search_placeholder_contrast(self):
        def luminance(rgb):
            srgb = [int(rgb[i:i+2],16)/255 for i in (0,2,4)]
            linear = [v/12.92 if v<=0.04045 else ((v+0.055)/1.055)**2.4 for v in srgb]
            return sum(c*w for c,w in zip(linear,(0.2126,0.7152,0.0722)))
        def contrast(a,b):
            L=sorted([luminance(a),luminance(b)])
            return (L[1]+0.05)/(L[0]+0.05)
        for bg,fg in (("254768","d3e2f1"),("39434f","d3e2f1"),("ffffff","49627c")):
            self.assertIn("#"+bg, CSS)
            self.assertIn("#"+fg, CSS)
            self.assertGreaterEqual(contrast(bg,fg),4.5)

    def test_orb_state_follows_concealment_not_only_visibility(self):
        code=PANEL.split("fn taskbar(",1)[1]
        self.assertIn('for property in ["visible","opacity"]',code)
        self.assertIn('!surface.has_css_class("melania-start-concealed")',code)
        self.assertIn('start_button.remove_css_class("melania-start-open")',code)

    def test_runtime_evidence_records_actual_allocations_only_for_opt_in(self):
        self.assertIn('std::env::var_os("MELANIA_SMOKE_START_LAYOUT").is_some()',START)
        self.assertIn("MELANIA_START_LAYOUT_ALLOC menu={}x{}",START)
        self.assertIn("surface.width(),surface.height(),header.width(),categories.height()",START)


if __name__=="__main__":
    unittest.main()
