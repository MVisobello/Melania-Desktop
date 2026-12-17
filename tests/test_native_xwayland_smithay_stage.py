"""Contract checks for the optional native XWayland adapter build input."""

import hashlib
import importlib.util
import io
from pathlib import Path
import tarfile
import tempfile
import unittest
from unittest.mock import patch


SCRIPT = Path(__file__).resolve().parents[1] / "scripts" / "stage-native-xwayland-smithay.py"
SPEC = importlib.util.spec_from_file_location("native_xwayland_smithay", SCRIPT)
assert SPEC is not None and SPEC.loader is not None
stage_module = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(stage_module)


class StageContract(unittest.TestCase):
    def setUp(self):
        self.temp = tempfile.TemporaryDirectory()
        self.addCleanup(self.temp.cleanup)
        self.root = Path(self.temp.name)
        self.archive = self.root / "source.crate"
        self.output = self.root / "adapted"
        self.patch_path = self.root / "adapter.patch"
        self.patch_path.write_text(
            "--- a/src/xwayland/xserver.rs\n"
            "+++ b/src/xwayland/xserver.rs\n"
            "@@ -1 +1 @@\n"
            "-original\n"
            "+adapter\n"
        )

    def make_archive(self, include_license=True, link=False):
        with tarfile.open(self.archive, "w:gz") as packed:
            entries = {"src/xwayland/xserver.rs": b"original\n"}
            if include_license:
                entries["LICENSE.txt"] = b"upstream license\n"
            for rel, data in entries.items():
                member = tarfile.TarInfo(f"{stage_module.SOURCE_ROOT}/{rel}")
                member.size = len(data)
                member.mode = 0o644
                packed.addfile(member, io.BytesIO(data))
            if link:
                member = tarfile.TarInfo(f"{stage_module.SOURCE_ROOT}/unexpected-link")
                member.type = tarfile.SYMTYPE
                member.linkname = "LICENSE.txt"
                packed.addfile(member)
        return hashlib.sha256(self.archive.read_bytes()).hexdigest()

    def stage(self, digest):
        with patch.object(stage_module, "ARCHIVE_SHA256", digest), \
             patch.object(stage_module, "PATCH", self.patch_path):
            stage_module.stage(self.archive, self.output)

    def test_exact_archive_retains_license_and_applies_one_patch(self):
        self.stage(self.make_archive())
        self.assertEqual((self.output / "LICENSE.txt").read_text(), "upstream license\n")
        self.assertEqual((self.output / stage_module.SOURCE_FILE).read_text(), "adapter\n")
        self.assertEqual(self.output.stat().st_mode & 0o077, 0)

    def test_mismatch_and_existing_target_do_not_write(self):
        correct = self.make_archive()
        with self.assertRaisesRegex(ValueError, "digest"):
            self.stage("0" * 64)
        self.assertFalse(self.output.exists())
        self.output.mkdir()
        (self.output / "keep").touch()
        with self.assertRaisesRegex(ValueError, "must be new"):
            self.stage(correct)
        self.assertTrue((self.output / "keep").is_file())

    def test_rejects_unsupported_archive_entry_and_cleans_output(self):
        with self.assertRaisesRegex(ValueError, "unsupported entry"):
            self.stage(self.make_archive(link=True))
        self.assertFalse(self.output.exists())

    def test_missing_license_cleans_output(self):
        with self.assertRaisesRegex(ValueError, "license"):
            self.stage(self.make_archive(include_license=False))
        self.assertFalse(self.output.exists())


if __name__ == "__main__":
    unittest.main()
