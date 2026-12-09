from pathlib import Path
import runpy
import tempfile
import unittest

CHECK = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))


class MesaPayload(unittest.TestCase):
    def test_exact_runtime_versions_and_predeps(self):
        rows = [{"Package":"mesa", "Version":"25.2.8-4", "Depends":"libglvnd (>= 1.7), gallium (= 25.2.8-4)",
                 "Pre-Depends":"libc6 (>= 2.38)"},
                {"Package":"gallium", "Version":"25.2.8-4"}]
        CHECK["deps_complete"](rows, {"libc6":"2.39", "libglvnd":"1.7.0"})
        for base in [{"libc6":"2.37", "libglvnd":"1.7.0"}, {"libc6":"2.39"}]:
            with self.assertRaises(ValueError):
                CHECK["deps_complete"](rows, base)
        rows[1]["Version"] = "25.2.8-5"
        with self.assertRaises(ValueError):
            CHECK["deps_complete"](rows, {"libc6":"2.39", "libglvnd":"1.7.0"})

    def test_no_base_replacements(self):
        with self.assertRaises(ValueError):
            CHECK["deps_complete"]([{"Package":"libc6", "Version":"2.40"}], {"libc6":"2.39"})

    def test_pin_mismatch_rejected_before_public_key_or_package_use(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            (folder/"noble.InRelease").write_text("Fake Release")
            (folder/"noble.main.xz").write_text("Fake packages")
            plan = {"release_sha256":"a"*64, "index_sha256":"b"*64}
            with self.assertRaisesRegex(ValueError, "pinned Release/index digest"):
                CHECK["signed_index"](folder, "noble", folder/"unopened-key", folder, plan)

    def test_prefix_symlink_never_escapes(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            prefix = folder/"prefix"
            prefix.mkdir()
            (folder/"outside.so").touch()
            (prefix/"bad.so").symlink_to("../outside.so")
            with self.assertRaises(ValueError):
                CHECK["confined"](prefix, "bad.so")
            (prefix/"good.so").touch()
            (prefix/"safe.so").symlink_to("good.so")
            self.assertEqual(CHECK["confined"](prefix, "safe.so"), prefix/"good.so")


if __name__ == "__main__":
    unittest.main()
