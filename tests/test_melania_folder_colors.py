#!/usr/bin/env python3
"""Verify exactly the original yellow Places artwork gets color overlays."""
from pathlib import Path
import re
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from build_melania_fluent_themes import build, THEMES
from melania_fluent_artwork import FOLDER_PALETTES, YELLOW_FOLDER_RAMPS, recolor_yellow_folder

CHANGED = ['places/scalable/' + name + '.svg' for name in
           ('folder', 'folder-open', 'inode-directory', 'folder-yellow', 'folder-publicshare')]
INHERITED = ['places/scalable/' + name + '.svg' for name in
             ('folder-documents', 'folder-pictures', 'folder-projects', 'folder-download', 'folder-music', 'folder-symbolic', 'user-trash', 'user-trash-full')]
INHERITED += ['apps/scalable/org.melaniadesktop.Files.svg',
              'apps/scalable/org.melaniadesktop.Settings.svg', 'mimetypes/scalable/application-pdf.svg']


class FolderColors(unittest.TestCase):
    def test_exact_parent_assets_and_only_palette_stops_change(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp) / 'themes'
            report = build(root, CHANGED + INHERITED, extra_sizes=False)
            self.assertEqual(len(report['folder_overlays']), 18)
            for theme in THEMES:
                original = root / theme
                for color, (_, ramp) in FOLDER_PALETTES.items():
                    overlay = root / f'{theme}-folders-{color}'
                    self.assertIn(f'\nInherits={theme}\n', (overlay / 'index.theme').read_text())
                    for rel in CHANGED:
                        source = (original / rel).read_text()
                        expected = recolor_yellow_folder(source, color)
                        self.assertIsNotNone(expected, rel)
                        result = (overlay / rel).read_text()
                        self.assertEqual(result, expected)
                        original_ramp = next(r for r in YELLOW_FOLDER_RAMPS if all(v in source for v in r))
                        for old, new in zip(original_ramp, ramp):
                            result = result.replace(f'stop-color="{new}"', f'stop-color="{old}"')
                        self.assertEqual(result, source, rel)
                    for rel in INHERITED:
                        self.assertTrue((original / rel).is_file(), rel)
                        self.assertFalse((overlay / rel).exists(), rel)

    def test_color_does_not_depend_on_appearance_control(self):
        cfg = (ROOT / 'melania-config/src/lib.rs').read_text()
        settings = (ROOT / 'melania-settings/src/main.rs').read_text()
        self.assertIn('folder_color: FolderColor::Yellow', cfg)
        ids = re.findall(r'Self::\w+ => "([a-z]+)"', cfg)
        self.assertEqual(set(ids), {'yellow', *FOLDER_PALETTES})
        callback = settings.split('appearance_picker.connect_selected_notify',1)[1].split('appearance_row.append',1)[0]
        self.assertNotIn('latest.folder_color', callback)
        self.assertNotIn('latest.icon_theme', callback)


if __name__ == '__main__':
    unittest.main()
