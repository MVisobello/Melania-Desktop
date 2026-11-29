"""Debian preview ordering must not depend on numeric Git hash fragments."""
import importlib.util
from pathlib import Path
import subprocess
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
spec=importlib.util.spec_from_file_location("package_labwc_deb",ROOT/"scripts/package-labwc-deb.py")
package=importlib.util.module_from_spec(spec)
spec.loader.exec_module(package)

class PreviewVersionTests(unittest.TestCase):
    def test_revision_order_and_legacy_migration(self):
        with patch.object(package.subprocess,"check_output",return_value="1795986000\n"):
            older=package.preview_version("f"*40,True)
        with patch.object(package.subprocess,"check_output",return_value="1795986001\n"):
            newer=package.preview_version("0"*40,True)
        self.assertTrue(newer.endswith("~mint22"))
        self.assertLess(older,newer)
        for low,high in [(older,newer),("1.0~alpha0+gitffffffffffff~mint22",older)]:
            if __import__("shutil").which("dpkg"):
                subprocess.run(["dpkg","--compare-versions",low,"lt",high],check=True)
    def test_invalid_revision_rejected(self):
        with self.assertRaises(ValueError):
            package.preview_version("not-a-commit",True)

if __name__=="__main__":
    unittest.main()
