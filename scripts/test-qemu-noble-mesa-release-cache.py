import contextlib
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
LOAD = runpy.run_path(str(SRC / "fetch-qemu-noble-mesa-inputs.py"))
FAKE = (b"-----BEGIN PGP SIGNED MESSAGE-----\n"
        b"Hash: SHA512\n\nSuite: noble-security\n"
        b"-----BEGIN PGP SIGNATURE-----\nnot-an-authentic-signature\n"
        b"-----END PGP SIGNATURE-----\n")
SHA = hashlib.sha256(FAKE).hexdigest()
POCKET = "noble-security"


class Cache(unittest.TestCase):
    def test_exact_published_envelopes_remain_pinned(self):
        plan = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json").read_text())
        route = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-TRANSPORT.json").read_text())
        for pocket in LOAD["HISTORICAL_RELEASES"]:
            f = LOAD["RELEASE_CACHE"]/(pocket+".InRelease")
            original = f.read_bytes()
            self.assertEqual(len(original), route["metadata"][pocket]["sizes"]["release"])
            self.assertEqual(hashlib.sha256(original).hexdigest(), plan["metadata"][pocket]["release_sha256"])
            self.assertFalse(f.is_symlink())

    def test_missing_corrupted_or_unarmored_cache_is_never_copied(self):
        with tempfile.TemporaryDirectory() as work:
            folder = Path(work)
            cache = folder/"cache"
            cache.mkdir()
            fake = cache/(POCKET+".InRelease")
            target = folder/(POCKET+".InRelease")
            with self.assertRaisesRegex(ValueError, "missing or wrong size"):
                LOAD["acquire_release"](target, POCKET, [], len(FAKE), SHA,
                                        budget=LOAD["StageBudget"](), cache=cache)
            fake.write_bytes(FAKE.replace(b"Suite", b"SuiTe"))
            with self.assertRaisesRegex(ValueError, "differ from pinned"):
                LOAD["acquire_release"](target, POCKET, [], len(FAKE), SHA,
                                        budget=LOAD["StageBudget"](), cache=cache)
            fake.write_bytes(b"file is not armored")
            with self.assertRaisesRegex(ValueError, "envelope missing"):
                LOAD["acquire_release"](target, POCKET, [], fake.stat().st_size,
                                        hashlib.sha256(fake.read_bytes()).hexdigest(),
                                        budget=LOAD["StageBudget"](), cache=cache)
            self.assertFalse(target.exists())

    def test_structural_cache_never_substitutes_for_existing_signature_check(self):
        with tempfile.TemporaryDirectory() as work, contextlib.redirect_stdout(io.StringIO()):
            folder = Path(work)
            cache = folder/"cache"
            cache.mkdir()
            (cache/(POCKET+".InRelease")).write_bytes(FAKE)
            calls = []
            def fake_fetch(out, *args, **kw):
                calls.append("download exact index")
                self.assertEqual((folder/(POCKET+".InRelease")).read_bytes(), FAKE)
            def rejected(*args):
                calls.append("unchanged canonical sig/index verifier")
                raise ValueError("untrusted signature")
            global_scope = LOAD["acquire_signed_index"].__globals__
            with patch.dict(global_scope, {"fetch":fake_fetch}), patch.dict(LOAD["C"], {"signed_index":rejected}):
                with self.assertRaisesRegex(ValueError, "untrusted signature"):
                    LOAD["acquire_signed_index"](folder, POCKET, {"release":[], "index":[],
                        "sizes":{"release":len(FAKE),"index":32}}, {"release_sha256":SHA,"index_sha256":"a"*64},
                        budget=LOAD["StageBudget"](), cache=cache)
            self.assertEqual(calls, ["download exact index", "unchanged canonical sig/index verifier"])


if __name__ == "__main__":
    unittest.main()
