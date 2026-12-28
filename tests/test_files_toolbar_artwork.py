#!/usr/bin/env python3
"""Dedicated Files toolbar outlines must survive actual theme lookup."""
from pathlib import Path
import sys
import tempfile
import unittest
import xml.etree.ElementTree as ET
ROOT=Path(__file__).resolve().parents[1]
sys.path.insert(0,str(ROOT/'tools'))
from melania_shell_symbolic_icons import FILES_COMMANDS, FILES_TOOLBAR_NAMES, artwork
from build_melania_fluent_themes import build, THEMES

class FilesToolbar(unittest.TestCase):
    def test_artwork_is_original_distinct_and_color_is_explicit(self):
        self.assertEqual(len(FILES_COMMANDS),14)
        self.assertEqual(len(set(FILES_COMMANDS.values())),14)
        self.assertEqual(len(FILES_TOOLBAR_NAMES),42)
        for name in FILES_TOOLBAR_NAMES:
            self.assertFalse(name.endswith('-symbolic'))
            for size in (16,24,96):
                svg=artwork(name,'actions','light',size)
                root=ET.fromstring(svg)
                self.assertEqual(root.attrib['viewBox'],'0 0 24 24')
                self.assertIn('fill="none"',svg)
                self.assertIn('stroke-width="2"',svg)
                self.assertNotIn('currentColor',svg)
                self.assertNotIn('<text',svg)
                self.assertNotIn('linearGradient',svg)
            self.assertEqual(artwork(name,'actions','light',24),artwork(name,'actions','dark',24))
    def test_all_theme_variants_package_every_toolbar_glyph(self):
        with tempfile.TemporaryDirectory() as tmp:
            out=Path(tmp)/'theme'
            build(out,['places/scalable/folder.svg'],extra_sizes=False,colors=False)
            for theme in THEMES:
                for name in FILES_TOOLBAR_NAMES:
                    for size in ('16x16','24x24','scalable'):
                        self.assertTrue((out/theme/'actions'/size/(name+'.svg')).is_file())
    def test_gtk_widgets_resolve_named_glyphs_and_keep_callbacks(self):
        files=(ROOT/'melania-files/src/main.rs').read_text()
        for marker in ('files_toolbar_icon_name(', 'image.set_pixel_size(22)',
                       'rename_menu.set_child(Some(&files_toolbar_icon(',
                       'sort_menu.set_child(Some(&files_toolbar_icon(',
                       'MELANIA_FILES_TOOLBAR_GLYPHS=14', 'copy_button.connect_clicked',
                       'paste_button.connect_clicked','rename_button.connect_clicked'):
            self.assertIn(marker,files)
        self.assertIn('MELANIA_FILES_TOOLBAR_GLYPHS=14',(ROOT/'scripts/smoke-approved-icons-wayland.sh').read_text())
if __name__=='__main__':unittest.main()
