"""Post-VM quick-settings layout and service-state regression contract."""
from pathlib import Path
import re
import unittest
import xml.etree.ElementTree as ET
ROOT=Path(__file__).resolve().parents[1]
PANEL=(ROOT/'melania-panel/src/main.rs').read_text()
CSS=(ROOT/'melania-panel/assets/panel.css').read_text()
QUICK=PANEL.split('type QuickRefresh',1)[1].split('/// Metadata-only',1)[0]

class QuickSettingsLayout(unittest.TestCase):
    def test_fixed_header_and_footer_wrap_only_body(self):
        self.assertIn('root.append(&tabs)',QUICK)
        self.assertIn('scroll.set_child(Some(&body));root.append(&scroll)',QUICK)
        self.assertIn('root.append(&footer)',QUICK)
        self.assertIn('w.set_child(Some(&root))',QUICK)
        self.assertNotIn('scroll.set_child(Some(&root))',QUICK)
        self.assertIn('scroll.set_propagate_natural_height(false)',QUICK)
        self.assertIn('scroll.set_vexpand(true)',QUICK)
        self.assertIn('scroll.set_policy(gtk::PolicyType::Never,gtk::PolicyType::Automatic)',QUICK)

    def test_geometry_respects_logical_monitor_and_narrow_details(self):
        self.assertIn('monitor.geometry()',QUICK)
        self.assertIn('(geometry.width()-24).max(200)',QUICK)
        self.assertIn('(geometry.height()-panel-24).max(180)',QUICK)
        self.assertIn('width<310',QUICK)
        self.assertIn('quick_fit_device_rows(&root,width<350)',QUICK)
        self.assertIn('MELANIA_QUICK_LAYOUT_ACTUAL',QUICK)

    def test_original_icons_valid_xml_and_shared_tile(self):
        body=QUICK.split('fn quick_glyph(',1)[1].split('let svg=format!',1)[0]
        variants=dict(re.findall(r'"(\w+)"=>r##"(.*?)"##',body))
        for name in ('wifi','bluetooth','mute','volume','brightness','dnd','battery','refresh','bell','settings'):
            self.assertIn(name,variants)
            ET.fromstring('<svg>'+variants[name]+'</svg>')
        self.assertEqual(len(set(variants.values())),len(variants))
        self.assertIn('quick_tile("Non disturbare","dnd")',QUICK)
        self.assertIn('quick_tile_state(&button,&caption',QUICK)
        self.assertNotIn('Button::with_label("Non disturbare")',QUICK)

    def test_sliders_do_not_present_fake_zero_when_unavailable(self):
        slider=QUICK.split('fn slider(',1)[1].split('fn quick_device_controls(',1)[0]
        self.assertIn('scale.set_draw_value(false)',slider)
        self.assertIn('format!("{value}%")',slider)
        self.assertIn('actual.set(None);scale.set_sensitive(false);apply.set_sensitive(false)',slider)
        self.assertIn('controls.set_visible(false)',slider)
        self.assertIn('controls.set_visible(true);scale.set_sensitive(true);apply.set_sensitive(false)',slider)
        self.assertIn('quick_service_async(title,move ||{set(value)?;get()}',slider)
        self.assertIn('requested!=value',slider)

    def test_details_are_grouped_without_changing_service_ids(self):
        for heading in ('Rete e Bluetooth','Audio','Alimentazione'):
            self.assertIn(f'quick_section(&details_body,"{heading}"',QUICK)
        self.assertIn('quick_device_label(title,&device.label,index)',QUICK)
        self.assertIn('choices.append(Some(&device.id),&text)',QUICK)
        self.assertIn('selection.active_id()',QUICK)
        self.assertIn('alsa_output.',QUICK)
        self.assertIn('Stereo analogico',QUICK)
        self.assertIn('controls.set_visible(false)',QUICK)

    def test_panel_css_scope_and_themes(self):
        redesign=CSS.split('/* Quick Settings: a compact, separately scoped control center.',1)[1].split('/* Notification center:',1)[0]
        for selector in ('melania-theme-light','melania-theme-aero','melania-high-contrast','melania-qs-unavailable',
                         'melania-qs-select','melania-qs-apply','melania-quick-active','scrollbar.vertical slider'):
            self.assertIn(selector,redesign)
        # Every selector belongs to this panel; no leakage into Start or notifications.
        for selector in re.findall(r'([^{}]+){',redesign):
            selector=re.sub(r'/\*.*?\*/','',selector,flags=re.S)
            if selector.strip(): self.assertIn('melania-qs-redesign',selector)

if __name__=='__main__': unittest.main()
