"""Verify the offline importer on temporary fake artifact and checkout trees."""
import hashlib
import importlib.util
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "labwc_import", ROOT / "scripts/import-melania-labwc-binaries.py")
MODULE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(MODULE)


class LabwcImportTests(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        base = Path(self.temp.name)
        self.source = base / "artifact"
        self.source.mkdir()
        self.checkout = base / "checkout"
        self.checkout.mkdir()
        self.sha = "a" * 40
        for name in MODULE.BINARIES:
            (self.source / name).write_bytes(b"\x7fELF" + name.encode())
        (self.source / "COMMIT").write_text(self.sha + "\n")
        self.refresh()

    def refresh(self):
        (self.source / "SHA256SUMS").write_text("".join(
            hashlib.sha256((self.source / name).read_bytes()).hexdigest() +
            "  " + name + "\n" for name in sorted(MODULE.EXPECTED)))

    def test_import_only_into_fresh_build_and_make_executable(self):
        dest = MODULE.import_binaries(self.source, self.checkout, self.sha)
        self.assertEqual(set(p.name for p in dest.iterdir()), set(MODULE.BINARIES))
        for name in MODULE.BINARIES:
            self.assertEqual((dest / name).read_bytes(), (self.source / name).read_bytes())
            self.assertEqual((dest / name).stat().st_mode & 0o777, 0o755)
        with self.assertRaises(FileExistsError):
            MODULE.import_binaries(self.source, self.checkout, self.sha)

    def test_wrong_commit_and_bad_checksum_do_not_create_build(self):
        with self.assertRaisesRegex(ValueError, "commit does not match"):
            MODULE.import_binaries(self.source, self.checkout, "b" * 40)
        (self.source / MODULE.BINARIES[0]).write_bytes(b"corrupt")
        with self.assertRaisesRegex(ValueError, "Checksum mismatch"):
            MODULE.import_binaries(self.source, self.checkout, self.sha)
        self.assertFalse((self.checkout / "target").exists())

    def test_manifest_rejects_duplicate_and_unknown_names(self):
        sums = self.source / "SHA256SUMS"
        original = sums.read_text()
        for addition in (original.splitlines()[0] + "\n", "a" * 64 + "  unrelated\n"):
            sums.write_text(original + addition)
            with self.assertRaisesRegex(ValueError, "Unexpected or duplicate"):
                MODULE.import_binaries(self.source, self.checkout, self.sha)

    def test_release_build_and_symlink_are_not_replaced(self):
        target = self.checkout / "target"
        target.mkdir()
        release = target / "release"
        release.mkdir()
        (release / "existing").write_text("keep")
        with self.assertRaisesRegex(ValueError, "fresh checkout"):
            MODULE.import_binaries(self.source, self.checkout, self.sha)
        self.assertEqual((release / "existing").read_text(), "keep")
        original = self.source / MODULE.BINARIES[0]
        saved = self.source / "saved"
        original.rename(saved)
        original.symlink_to(saved)
        with self.assertRaisesRegex(ValueError, "Not a regular"):
            MODULE.import_binaries(self.source, self.checkout, self.sha)

    def test_non_elf_with_valid_checksum_is_rejected(self):
        (self.source / MODULE.BINARIES[0]).write_bytes(b"not ELF")
        self.refresh()
        with self.assertRaisesRegex(ValueError, "Not an ELF"):
            MODULE.import_binaries(self.source, self.checkout, self.sha)
        self.assertFalse((self.checkout / "target").exists())


if __name__ == "__main__":
    unittest.main()
