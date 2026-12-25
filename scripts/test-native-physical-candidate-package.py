#!/usr/bin/env python3
"""Check sideload candidate packaging without running a native executable."""
import hashlib
import importlib.util
from pathlib import Path
import struct
import subprocess
import tempfile
import unittest

spec = importlib.util.spec_from_file_location("packager", Path(__file__).with_name("package-native-diagnostic-deb.py"))
packager = importlib.util.module_from_spec(spec)
spec.loader.exec_module(packager)
COMMIT = "a" * 40
VERSION = f"0.1~vm2+g{COMMIT}+physical1"
PORTAL = ("[preferred]\ndefault=gtk\n"
          "org.freedesktop.impl.portal.Screenshot=none\n"
          "org.freedesktop.impl.portal.ScreenCast=none\n"
          "org.freedesktop.impl.portal.RemoteDesktop=none\n"
          "org.freedesktop.impl.portal.InputCapture=none\n")
STAGED = b"--packaged-session-generic-display-xwayland-preview"

class CandidatePackaging(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.root = Path(self.temp.name)
        self.portal = self.root / "portals.conf"
        self.portal.write_text(PORTAL)
        self.normal = self.binary("normal", False)
        self.candidate = self.binary("candidate", True)
        self.output = self.root / "out"

    def tearDown(self):
        self.temp.cleanup()

    def binary(self, name, candidate):
        target = self.root / name
        header = bytearray(20)
        header[:6] = b"\x7fELF\x02\x01"
        struct.pack_into("<H", header, 18, 62)
        target.write_bytes(header + STAGED + (b"\x00" + packager.PHYSICAL_ENTRY if candidate else b""))
        target.chmod(0o755)
        return target

    def test_explicit_scope_only(self):
        with self.assertRaises(ValueError):
            packager.build(self.candidate, "0.1~vm2", COMMIT, self.output, self.portal, True)
        with self.assertRaises(ValueError):
            packager.build(self.normal, VERSION, COMMIT, self.output, self.portal, True, True)
        with self.assertRaises(ValueError):
            packager.build(self.candidate, "0.1~vm2", COMMIT, self.output, self.portal, True, True)
        with self.assertRaises(ValueError):
            packager.build(self.candidate, VERSION, COMMIT, self.output, self.portal, False, True)
        with self.assertRaises(ValueError):
            packager.build(self.candidate, VERSION, COMMIT, self.output, None, True, True)

    def test_candidate_package_identity_and_no_session_install(self):
        deb = packager.build(self.candidate, VERSION, COMMIT, self.output, self.portal, True, True)
        subprocess.run(["dpkg", "--compare-versions", VERSION, "gt", "0.1~vm2"], check=True)
        fields = subprocess.check_output(["dpkg-deb", "-f", deb, "Depends"], text=True)
        for dependency in (f"melania-native-lock-support (= {VERSION})",
                           f"melania-packaged-preview-fixture (= {VERSION})", "xwayland"):
            self.assertIn(dependency, fields)
        extracted = self.root / "extracted"
        control = self.root / "control"
        subprocess.run(["dpkg-deb", "-x", deb, extracted], check=True)
        subprocess.run(["dpkg-deb", "-e", deb, control], check=True)
        root = extracted / "usr/lib/melania-native-diagnostic"
        manifest = (root / "PHYSICAL-CANDIDATE").read_text()
        self.assertEqual(manifest, f"commit={COMMIT}\nsha256={hashlib.sha256(self.candidate.read_bytes()).hexdigest()}\n")
        self.assertEqual((root / "COMMIT").read_text(), COMMIT + "\n")
        self.assertEqual((root / "melania-native").read_bytes(), self.candidate.read_bytes())
        self.assertIn(packager.PHYSICAL_ENTRY.decode(), (extracted / "usr/bin/melania-native-diagnostic").read_text())
        self.assertTrue((root / "physical-test-session").is_file())
        self.assertTrue((root / "native-physical-permit.py").is_file())
        subprocess.run(["bash", "-n", root / "physical-test-session"], check=True)
        self.assertEqual(sorted(path.name for path in control.iterdir()), ["control"])
        self.assertFalse((extracted / "usr/share/wayland-sessions").exists())
        self.assertFalse((extracted / "etc").exists())

    def test_ordinary_staged_package_stays_non_candidate(self):
        deb = packager.build(self.normal, "0.1~vm2", COMMIT, self.output, self.portal, True)
        fields = subprocess.check_output(["dpkg-deb", "-f", deb, "Depends"], text=True)
        self.assertNotIn("melania-native-lock-support", fields)
        extracted = self.root / "ordinary"
        subprocess.run(["dpkg-deb", "-x", deb, extracted], check=True)
        self.assertFalse((extracted / "usr/lib/melania-native-diagnostic/PHYSICAL-CANDIDATE").exists())
        self.assertNotIn(packager.PHYSICAL_ENTRY.decode(), (extracted / "usr/bin/melania-native-diagnostic").read_text())

if __name__ == "__main__":
    unittest.main()
