#!/usr/bin/env python3
"""Application identities must be resolved from installed application artwork."""
from pathlib import Path
import sys
import tempfile
import unittest
ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'tools'))
from build_melania_fluent_themes import build, THEMES, split_app_icon_paths, paths_from_inventory

class ApplicationIcons(unittest.TestCase):
    def test_all_major_product_identifiers_are_delegated(self):
        apps=('firefox','firefox-esr','org.mozilla.firefox','google-chrome',
              'google-chrome-stable','chromium','microsoft-edge','htop','cmake',
              'libreoffice-writer','libreoffice-calc','libreoffice-impress','gimp',
              'inkscape','vlc','thunderbird','spotify','steam','code','org.gnome.Terminal',
              'org.gnome.Nautilus','nemo','org.kde.dolphin','com.example.NewApp')
        paths={f'apps/scalable/{name}.svg' for name in apps}
        retained={'apps/scalable/web-browser.svg','apps/scalable/org.melaniadesktop.Files.svg',
                  'apps/scalable/org.melaniadesktop.Settings.svg','apps/scalable/melania.svg',
                  'apps/scalable/applications-internet.svg','apps/scalable/computer.svg',
                  'places/scalable/folder.svg'}
        paths.add('panel/24/firefox.svg')
        generated,delegated=split_app_icon_paths(paths|retained)
        self.assertEqual(generated,retained)
        self.assertEqual(delegated,paths)
        with tempfile.TemporaryDirectory() as tmp:
            out=Path(tmp)/'theme'
            report=build(out, sorted(paths|retained), extra_sizes=False, colors=False)
            self.assertEqual(report['paths_per_theme']+report['delegated_application_paths'],report['reference_paths'])
            for theme in THEMES:
                for name in paths:
                    self.assertFalse((out/theme/name).exists(),name)
                for name in retained:
                    self.assertTrue((out/theme/name).is_file(),name)
                self.assertIn('Inherits=Adwaita,hicolor',(out/theme/'index.theme').read_text())
    def test_all_inventory_names_are_accounted_for(self):
        paths=set(paths_from_inventory()); generated,delegated=split_app_icon_paths(paths)
        self.assertEqual(paths,generated|delegated)
        self.assertFalse(generated&delegated)
        self.assertGreaterEqual(len(generated),12000)
        self.assertGreater(len(delegated),5000)
        self.assertTrue(all(p.startswith(('apps/','panel/')) for p in delegated))
        self.assertIn('apps/scalable/firefox.svg',delegated)
        self.assertIn('apps/scalable/google-chrome.svg',delegated)
        self.assertIn('apps/scalable/htop.svg',delegated)
    def test_real_panel_desktop_entry_icon_lookup(self):
        panel=(ROOT/'melania-panel/src/main.rs').read_text()
        self.assertIn('icons.lookup_by_gicon(&app_icon',panel)
        self.assertIn('seen.insert(bytes)',panel)
        self.assertIn('MELANIA_APPROVED_APP_ICON={name}',panel)
        self.assertIn('Self::Installed(app)=>app.icon().map(|v|Image::from_gicon(&v))',panel)
        self.assertIn('if let Some(icon)=cached {return Image::from_gicon(&icon);}',panel)

if __name__=='__main__': unittest.main()
