#!/usr/bin/env python3
import importlib.util
import pathlib
import unittest

spec=importlib.util.spec_from_file_location("stage",pathlib.Path(__file__).with_name("stage-native-gtk-layer-shell.py"))
stage=importlib.util.module_from_spec(spec)
spec.loader.exec_module(stage)

class PrivateLayerPatch(unittest.TestCase):
    def test_exact_callback_and_only_guard(self):
        src="/* original */\nstatic void monitors_changed(int a) {\n  remap();\n}\nstatic void next() {}\n"
        changed=stage.apply(src)
        self.assertIn(stage.GUARD,changed)
        self.assertEqual(changed.replace(stage.GUARD,""),src)
        self.assertIn('g_getenv("MELANIA_DISPLAY_PREVIEW_SOCKET")',stage.GUARD)

    def test_missing_duplicate_and_repeat_rejected(self):
        for src in ["", "static void monitors_changed(int a) {}\nstatic void monitors_changed(int b) {}",stage.apply("static void monitors_changed(int a) {}")]:
            with self.assertRaises(ValueError):
                stage.apply(src)

if __name__=="__main__":
    unittest.main()
