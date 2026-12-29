#!/usr/bin/env python3
"""Regression for the subtle Files folder-shell refinement.

The interior symbols are the original coordinate data, not a rescaled group.
The same shell is used by the approved Desktop/Archivio color variants.
"""
from pathlib import Path
import sys
import unittest
import xml.etree.ElementTree as ET

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / 'tools'))
from build_melania_fluent_themes import approved_ui_icon
from melania_fluent_artwork import artwork, FOLDER_COLOR

NS = '{http://www.w3.org/2000/svg}'
TAB = 'M8 26Q8 21 14 21h24l8 8h35q7 0 7 7v7H8Z'
FACE = 'M10 35h74q7 0 7 8v33q0 8-9 8H13q-8 0-8-8V42q0-7 5-7Z'
OPEN_TAB = 'M8 25h29l9 9h38v40H8Z'
OPEN_FACE = 'M16 36h75L79 85H6Z'

# Freeze the pre-refinement symbol geometry, including the stroke, not just
# glyph dimensions. Gradients are verified independently from the silhouette.
SYMBOLS = {
    'folder-documents': '<path d="M31 51h34M31 61h34M31 71h23"/>',
    'folder-download': '<path d="M48 46v23m-11-11 11 11 11-11M34 75h28"/>',
    'folder-projects': (
        '<path d="M48 54v7M32 66v-5h32v5" stroke-width="4"/>'
        '<rect x="41" y="46" width="14" height="9" rx="2.3" fill="white" stroke="none"/>'
        '<rect x="25" y="66" width="14" height="9" rx="2.3" fill="white" stroke="none"/>'
        '<rect x="57" y="66" width="14" height="9" rx="2.3" fill="white" stroke="none"/>'),
    'folder-pictures': (
        '<path d="M25 71 40 53l11 12 9-10 13 16Z" fill="white" stroke="none"/>'
        '<circle cx="65" cy="51" r="4" fill="white" stroke="none"/>'),
    'folder-music': (
        '<path d="M44 67V46l21-4v20M44 51l21-4"/>'
        '<ellipse cx="36" cy="68" rx="8" ry="5" fill="white" stroke="none"/>'
        '<ellipse cx="57" cy="64" rx="8" ry="5" fill="white" stroke="none"/>'),
    'folder-videos': (
        '<rect x="26" y="48" width="43" height="25" rx="3"/>'
        '<path d="m43 53 14 8-14 8Z" fill="white" stroke="none"/>'),
    'folder-publicshare': (
        '<circle cx="41" cy="55" r="6"/><circle cx="57" cy="55" r="6"/>'
        '<path d="M27 72q0-12 14-12t14 12M45 72q0-12 12-12t12 12"/>')
}
COLORS = {
    'folder': 'folder', 'folder-open': 'folder-open',
    'folder-documents': 'documents', 'folder-download': 'downloads',
    'folder-projects': 'projects', 'folder-pictures': 'pictures',
    'folder-music': 'music', 'folder-videos': 'videos',
    'folder-publicshare': 'public',
}

def assert_identical_symbol(case, actual, markup, stroke, width):
    expected = ET.fromstring(
        f'<g xmlns="{NS[1:-1]}" stroke="{stroke}" stroke-width="{width}" '
        f'fill="none" stroke-linejoin="round" stroke-linecap="round">{markup}</g>')
    case.assertEqual(ET.tostring(actual), ET.tostring(expected))


class FolderGeometry(unittest.TestCase):
    def assert_shell(self, root, tab=TAB, face=FACE):
        self.assertEqual(root.get('viewBox'), '0 0 96 96')
        paths = root.findall(NS+'path')
        self.assertEqual(paths[0].get('d'), tab)
        self.assertEqual(paths[1].get('d'), face)
        self.assertEqual(root.find(NS+'ellipse').get('cy'), '85')
        # All original x-coordinates, widths, and corner radii are retained
        # in TAB/FACE; the front face top moved -2 and bottom +1 units.
        self.assertFalse(any('transform' in child.attrib for child in root.iter()))

    def test_all_full_color_sizes_use_same_shell_and_original_symbols(self):
        for name, kind in COLORS.items():
            for theme in ('light', 'dark'):
                for size in (16, 24, 32, 48, 64, 96, 128, 256):
                    with self.subTest(name=name, theme=theme, size=size):
                        root = ET.fromstring(artwork(name, 'places', theme, size))
                        self.assert_shell(root, OPEN_TAB if kind == 'folder-open' else TAB,
                                          OPEN_FACE if kind == 'folder-open' else FACE)
                        ramp = root.find(f'.//{NS}linearGradient[@id="f"]')
                        self.assertEqual(tuple(stop.get('stop-color') for stop in ramp),
                                         FOLDER_COLOR[kind])
                        if name in SYMBOLS:
                            assert_identical_symbol(self, root.find(NS+'g'),
                                                    SYMBOLS[name], '#FFFFFF',
                                                    6 if size <= 24 else 4.5)
                        else:
                            self.assertIsNone(root.find(NS+'g'))

    def test_approved_semantic_icons_keep_their_symbol_and_colours(self):
        for name, color, width, stops, original in (
            ('folder-desktop', 'green', '4.5', ('#94df88','#55ae56','#2f7e39'),
             '<path d="M28 49h41v22H28Z"/><path d="M48 71v5M38 76h20"/>'),
            ('folder-archive', 'copper', '4.2', ('#e0aa88','#bb7652','#884d3a'),
             '<rect x="30" y="49" width="36" height="24" rx="3"/>'
             '<rect x="27" y="45" width="42" height="8" rx="2"/>'
             '<path d="M42 60h12"/>'),
        ):
            root = ET.fromstring(approved_ui_icon(name, 'places'))
            self.assert_shell(root)
            ramp = root.find(f'.//{NS}linearGradient[@id="{color}"]')
            self.assertEqual(tuple(stop.get('stop-color') for stop in ramp), stops)
            assert_identical_symbol(self, root.find(NS+'g'), original, '#fff', width)


if __name__ == '__main__':
    unittest.main()
