#!/usr/bin/env python3
"""Fast, dependency-free regression tests for the original Fluent vector art."""
from __future__ import annotations
import sys
from pathlib import Path
import unittest
import xml.etree.ElementTree as ET

sys.path.insert(0, str(Path(__file__).resolve().parent))
from melania_fluent_artwork import CORE, artwork
from test_melania_folder_geometry import FolderGeometry  # include in the existing icon workflow

class FluentIconsTest(unittest.TestCase):
    def test_core_icons_are_valid_and_distinct(self):
        self.assertGreaterEqual(len(CORE), 45)
        kinds = set()
        for label, name, context in CORE:
            with self.subTest(name=name,context=context):
                svg = artwork(name,context,'light',96)
                ET.fromstring(svg)
                self.assertNotIn('<script',svg.lower())
                self.assertNotIn('file://',svg.lower())
                kinds.add(svg)
        self.assertGreaterEqual(len(kinds), 40)

    def test_toolbar_appearance_changes_by_theme(self):
        for name in ('go-previous','go-next','edit-find','view-refresh','edit-copy'):
            self.assertNotEqual(artwork(name,'actions','light',16),
                                artwork(name,'actions','dark',16))

    def test_default_shapes_do_not_use_generic_icon_tiles(self):
        from melania_fluent_settings_icons import artwork as system_icon
        for name,category in [
            ('folder','places'),('folder-download','places'),('folder-projects','places'),
            ('user-trash','places'),
            ('user-trash-full','places'),('system-file-manager','apps'),
            ('applications-games','categories'),('applications-development','apps'),
            ('a-sample-app','apps'),
        ]:
            with self.subTest(name=name,category=category):
                data=artwork(name,category,'light',48)
                self.assertNotIn('<image',data)
                self.assertNotIn('height="72" rx="19"',data)
                self.assertNotIn('width="74" height="74"',data)
        symbolic=system_icon('preferences-system-notifications-symbolic','apps','dark',24)
        self.assertIn('stroke="#F5FAFF"',symbolic)
        self.assertNotIn('linearGradient',symbolic)
        self.assertNotIn('width="78"',symbolic)

    def test_start_favorites_is_an_independent_gold_star(self):
        for variant in ('light','dark'):
            for size in (16,18,24,64,96):
                star=artwork('melania-start-favorites','apps',variant,size)
                root=ET.fromstring(star)
                self.assertIn('#FFD45B',star)
                self.assertIn('M48 9 59 35 87 37',star)
                self.assertNotEqual(star,artwork('preferences-system','apps',variant,size))
                self.assertNotEqual(star,artwork('applications-system','apps',variant,size))
        path=Path(__file__).resolve().parents[1]/'branding/Melania/64x64/apps/melania-start-favorites.png'
        self.assertEqual(path.read_bytes()[:8],b"\x89PNG\r\n\x1a\n")

    def test_system_tools_and_preferences_are_different(self):
        for variant in ('light','dark'):
            for size in (16,18,24,64,96):
                system=artwork('applications-system','apps',variant,size)
                preferences=artwork('preferences-system','apps',variant,size)
                ET.fromstring(system)
                self.assertNotEqual(system,preferences)
                self.assertIn('#8EF0C8',system)
                self.assertIn('<polygon',preferences)
                self.assertNotIn('#8EF0C8',preferences)
        icons=Path(__file__).resolve().parents[1]/'branding/Melania/64x64/apps'
        self.assertNotEqual((icons/'applications-system.png').read_bytes(),(icons/'preferences-system.png').read_bytes())

    def test_projects_show_workflow_and_downloads_are_black(self):
        svg = '{http://www.w3.org/2000/svg}'
        for size in (24, 48, 96):
            for variant in ('light', 'dark'):
                with self.subTest(size=size, variant=variant):
                    projects = ET.fromstring(artwork('folder-projects', 'places', variant, size))
                    pictures = ET.fromstring(artwork('folder-pictures', 'places', variant, size))
                    # The motifs must differ in geometry, even in monochrome.
                    self.assertEqual(len(projects.findall('.//' + svg + 'rect')), 3)
                    self.assertEqual(len(projects.findall('.//' + svg + 'circle')), 0)
                    self.assertEqual(len(pictures.findall('.//' + svg + 'circle')), 1)
                    self.assertEqual(len(pictures.findall('.//' + svg + 'rect')), 0)
                    downloads = ET.fromstring(artwork('folder-download', 'places', variant, size))
                    ramp = downloads.find(f'.//{svg}linearGradient[@id="f"]')
                    colors = [stop.attrib['stop-color'] for stop in ramp]
                    self.assertEqual(colors, ['#4A4D52', '#272A2F', '#111316'])
                    arrow = downloads.find(f'.//{svg}g[@stroke="#FFFFFF"]')
                    self.assertTrue(arrow.find(svg + 'path').attrib['d'].startswith('M48 46v23'))

    def test_all_essential_sizes_render_as_valid_svg(self):
        for name,cat in (('folder','places'),('folder-download','places'),
                         ('folder-pictures','places'),('folder-projects','places'),('application-pdf','mimetypes'),
                         ('user-home','places'),('network-wireless-signal-excellent','panel')):
            for variant in ('light','dark'):
                for size in (16,24,48,96,256):
                    ET.fromstring(artwork(name,cat,variant,size))
if __name__=='__main__':
    unittest.main(verbosity=2)
