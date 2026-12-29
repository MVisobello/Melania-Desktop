#!/usr/bin/env python3
"""The Luna A / green Desktop / copper Archivio art approved on 28 December."""
from pathlib import Path
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from build_melania_fluent_themes import build, THEMES, approved_ui_icon
from melania_fluent_artwork import FOLDER_PALETTES

class ApprovedMelaniaIcons(unittest.TestCase):
    def test_exact_assets_in_every_theme_and_size(self):
        mapping={'apps': {'melania':'melania-start', 'melania-start':'melania-start', 'start-here':'melania-start'},
                 'places': {'folder-desktop':'folder-desktop','user-desktop':'folder-desktop',
                            'folder-archive':'folder-archive','folder-archivio':'folder-archive'}}
        with tempfile.TemporaryDirectory() as tmp:
            out=Path(tmp)/'theme'
            build(out,['places/scalable/folder.svg'],extra_sizes=False)
            for theme in THEMES:
                for category,names in mapping.items():
                    for name,asset in names.items():
                        original=(ROOT/'branding/icons/approved'/f'{asset}.svg').read_text()
                        self.assertEqual(approved_ui_icon(name,category),original)
                        self.assertEqual(ET.fromstring(original).tag,'{http://www.w3.org/2000/svg}svg')
                        for size in ('scalable','16x16','24x24','32x32','48x48','64x64','96x96','128x128','256x256'):
                            rel=f'{category}/{size}/{name}.svg'
                            self.assertEqual((out/theme/rel).read_text(),original,rel)
                            for color in FOLDER_PALETTES:
                                self.assertFalse((out/f'{theme}-folders-{color}'/rel).exists(),rel)
                self.assertNotEqual((out/theme/'places/scalable/folder-desktop.svg').read_text(),(out/theme/'places/scalable/folder-archive.svg').read_text())
                self.assertNotEqual((out/theme/'apps/scalable/melania.svg').read_text(),(out/theme/'apps/scalable/melania-classic.svg').read_text())
    def test_logo_has_only_outer_rim_moon_and_dot(self):
        svg=ET.parse(ROOT/'branding/icons/approved/melania-start.svg').getroot()
        ns='{http://www.w3.org/2000/svg}'
        circles=svg.findall(ns+'circle');paths=svg.findall(ns+'path')
        self.assertEqual(len(circles),2)
        self.assertEqual(circles[0].attrib['r'],'44')
        self.assertEqual(circles[0].attrib['stroke'],'#77c6fa')
        self.assertEqual(circles[1].attrib['r'],'6.4')
        self.assertEqual(len(paths),1)
        self.assertEqual(paths[0].attrib['fill'],'url(#silver)')
        self.assertNotIn('stroke',paths[0].attrib)
    def test_both_desktop_and_files_choose_semantic_icons(self):
        for path in ('melania-files/src/main.rs','melania-desktop-surface/src/main.rs'):
            source=(ROOT/path).read_text()
            self.assertIn('"archivio"|"archive"|"archives" => "folder-archive"',source)
            self.assertIn('"desktop"|"scrivania" => "folder-desktop"',source)
        panel=(ROOT/'melania-panel/src/main.rs').read_text()
        self.assertIn('theme.lookup_icon("melania-start"',panel)
        self.assertIn('bytes.as_slice()==approved.as_slice()',panel)
        self.assertIn('Image::from_gicon(&gio::FileIcon::new(&file))',panel)
        self.assertIn('include_bytes!("../assets/start-luna-a.png")',panel)
        self.assertIn('MELANIA_APPROVED_START_LOOKUP=LunaA',panel)

if __name__=='__main__': unittest.main()
