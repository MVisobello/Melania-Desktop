"""Exercise the diagnostic archive, not installation in a real OS or login."""
from pathlib import Path
import platform
import shutil
import stat
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/package-native-diagnostic-deb.py"
PACKAGE = "melania-native-diagnostic"
PAYLOAD = {
    "usr/bin/melania-native-diagnostic",
    "usr/lib/melania-native-diagnostic/COMMIT",
    "usr/lib/melania-native-diagnostic/melania-native",
}


@unittest.skipUnless(platform.machine() == "x86_64" and shutil.which("dpkg-deb")
                     and shutil.which("dpkg"), "requires amd64 and Debian tools")
class NativeDiagnosticDeb(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.work = Path(temporary.name)

    def cli(self, binary, version, commit):
        return subprocess.run(
            [sys.executable, SCRIPT, "--binary", binary, "--version", version,
             "--commit", commit, "--output", self.work / "archives"],
            capture_output=True, text=True,
        )

    def build(self, binary, version, commit):
        result = self.cli(binary, version, commit)
        self.assertEqual(result.returncode, 0, result.stderr)
        return Path(result.stdout.splitlines()[-1])

    def test_archive_coexists_across_fixture_upgrade_and_rollback(self):
        old = self.build("/bin/true", "0.1~vm1", "1" * 40)
        new = self.build("/bin/false", "0.1~vm2", "2" * 40)
        subprocess.run(["dpkg", "--compare-versions", "0.1~vm1", "lt", "0.1~vm2"], check=True)
        for ix, archive in enumerate((old, new)):
            package = subprocess.check_output(["dpkg-deb", "-f", archive, "Package"], text=True).strip()
            self.assertEqual(package, PACKAGE)
            control = self.work / f"control{ix}"
            subprocess.run(["dpkg-deb", "--control", archive, control], check=True)
            self.assertEqual({p.name for p in control.iterdir()}, {"control"})
            record = (control / "control").read_text()
            for field in ("Conflicts:", "Replaces:", "Provides:", "Pre-Depends:"):
                self.assertNotIn(field, record)
            payload = self.work / f"payload{ix}"
            subprocess.run(["dpkg-deb", "--extract", archive, payload], check=True)
            self.assertEqual({str(p.relative_to(payload)) for p in payload.rglob("*")
                              if not p.is_dir()}, PAYLOAD)
            for path in payload.rglob("*"):
                self.assertFalse(path.is_symlink())
                self.assertEqual(path.stat().st_mode & (stat.S_ISUID | stat.S_ISGID), 0)

        root = self.work / "fixture-root"
        default = root / "etc/lightdm/lightdm.conf"
        default.parent.mkdir(parents=True)
        default.write_text("[Seat:*]\nuser-session=org.melaniadesktop.Labwc\n")
        labwc = root / "usr/share/wayland-sessions/org.melaniadesktop.Labwc.desktop"
        labwc.parent.mkdir(parents=True)
        labwc.write_text("[Desktop Entry]\nExec=labwc\n")
        original = (default.read_bytes(), labwc.read_bytes())
        installed = root / "usr/lib/melania-native-diagnostic"
        for archive, commit, facade in ((old, "1", "/bin/true"), (new, "2", "/bin/false"),
                                        (old, "1", "/bin/true")):
            subprocess.run(["dpkg-deb", "--extract", archive, root], check=True)
            self.assertEqual((installed / "COMMIT").read_text(), commit * 40 + "\n")
            self.assertEqual((installed / "melania-native").read_bytes(), Path(facade).read_bytes())
            self.assertEqual((default.read_bytes(), labwc.read_bytes()), original)
            self.assertEqual(list(labwc.parent.iterdir()), [labwc])

        launcher = root / "usr/bin/melania-native-diagnostic"
        text = launcher.read_text()
        self.assertIn('exec /usr/lib/melania-native-diagnostic/melania-native "$1"', text)
        self.assertNotIn("MELANIA_", text)
        for args in ([], ["--native-login"], ["--unlock"], ["--capabilities", "--unlock"]):
            result = subprocess.run([launcher, *args], capture_output=True)
            self.assertEqual(result.returncode, 64)

    def test_rejects_non_elf_and_metadata_injection(self):
        fake = self.work / "fake"
        fake.write_text("#!/bin/sh\nexit 0\n")
        fake.chmod(0o755)
        for args in ((fake, "0.1", "1" * 40), ("/bin/true", "0.1\nReplaces: labwc", "1" * 40),
                     ("/bin/true", "0.1", "no commit")):
            with self.subTest(args=args):
                self.assertNotEqual(self.cli(*args).returncode, 0)
        self.assertFalse((self.work / "archives").exists())


if __name__ == "__main__":
    unittest.main()
