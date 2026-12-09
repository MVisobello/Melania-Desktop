import contextlib
import hashlib
import io
import json
import os
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
LOAD = runpy.run_path(str(SRC/"fetch-qemu-noble-mesa-inputs.py"))
PLAN = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-PAYLOAD.json").read_text())
ROUTES = json.loads((SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-TRANSPORT.json").read_text())["metadata"]
POCKET, LENGTH, HASH = LOAD["SECURITY_INDEX"]
CACHE = LOAD["RELEASE_CACHE"]
INDEX = "noble-security.main.xz"


class Fixture(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.budget = LOAD["StageBudget"]()
        self.enterContext(contextlib.redirect_stdout(io.StringIO()))

    def use_fixture(self, cache=CACHE, pocket=POCKET, length=LENGTH, digest=HASH):
        return LOAD["acquire_security_index_fixture"](
            self.home/INDEX, pocket, length, digest, budget=self.budget, cache=cache)

    def test_exact_official_fixture_matches_transport_size_signed_row_and_existing_lock(self):
        original = (CACHE/INDEX).read_bytes()
        self.assertEqual(len(original), LENGTH)
        self.assertEqual(hashlib.sha256(original).hexdigest(), HASH)
        self.assertEqual(ROUTES[POCKET]["sizes"]["index"], LENGTH)
        self.assertEqual(PLAN["metadata"][POCKET]["index_sha256"], HASH)
        self.assertEqual((CACHE/f"{POCKET}.InRelease").read_text().splitlines().count(
            f" {HASH}          {LENGTH} main/binary-amd64/Packages.xz"), 1)
        self.use_fixture()
        self.assertEqual((self.home/INDEX).read_bytes(), original)

    def test_wrong_pocket_size_or_hash_stops_before_touching_fixture(self):
        for case in (dict(pocket="noble-updates"), dict(length=LENGTH+1), dict(digest="0"*64)):
            with self.subTest(case=case), self.assertRaisesRegex(ValueError, "wrong pocket or pin"):
                self.use_fixture(cache=self.home/"absent", **case)
        self.assertFalse((self.home/INDEX).exists())

    def test_missing_short_tampered_symlink_and_nonregular_are_denied(self):
        cache = self.home/"fixture"
        cache.mkdir()
        src = cache/INDEX
        with self.assertRaisesRegex(ValueError, "fixture missing"):
            self.use_fixture(cache)
        src.write_bytes(b"short")
        with self.assertRaisesRegex(ValueError, "exact signed size"):
            self.use_fixture(cache)
        exact = (CACHE/INDEX).read_bytes()
        src.write_bytes(bytes([exact[0]^1])+exact[1:])
        with self.assertRaisesRegex(ValueError, "pinned SHA256"):
            self.use_fixture(cache)
        src.unlink()
        src.symlink_to(CACHE/INDEX)
        with self.assertRaisesRegex(ValueError, "symlink"):
            self.use_fixture(cache)
        src.unlink()
        os.mkfifo(src)
        with self.assertRaisesRegex(ValueError, "not a regular file"):
            self.use_fixture(cache)
        indirect = self.home/"indirect"
        indirect.symlink_to(CACHE, target_is_directory=True)
        with self.assertRaisesRegex(ValueError, "symlink"):
            self.use_fixture(indirect)
        self.assertFalse((self.home/INDEX).exists())

    def test_exact_fixture_bytes_still_fail_unsigned_or_unbound_and_never_fetch_fallback(self):
        fn = LOAD["acquire_signed_index"]
        calls = []
        def block_origin(*a, **k):
            self.fail("explicit exact security fixture must not run a transport fallback")
        def bad_signature(out, pocket, keyring, home, pins):
            calls.append(pocket)
            self.assertEqual((out/INDEX).read_bytes(), (CACHE/INDEX).read_bytes())
            raise ValueError("wrong exact Ubuntu archive signer")
        with patch.dict(fn.__globals__, fetch=block_origin), patch.dict(LOAD["C"], signed_index=bad_signature):
            with self.assertRaisesRegex(ValueError, "wrong exact Ubuntu archive signer"):
                fn(self.home, POCKET, ROUTES[POCKET], PLAN["metadata"][POCKET], budget=self.budget,
                   security_index_fixture=True)
        self.assertEqual(calls, [POCKET])

    def test_other_metadata_uses_unchanged_fetcher_and_signature_gate(self):
        fn = LOAD["acquire_signed_index"]
        calls = []
        def outgoing(path, *a, **k):
            calls.append(path.name)
        def signature(out, pocket, keyring, home, pins):
            self.assertEqual(pocket, "noble-updates")
            raise ValueError("unchanged authentication gate")
        with patch.dict(fn.__globals__, fetch=outgoing), patch.dict(LOAD["C"], signed_index=signature):
            with self.assertRaisesRegex(ValueError, "unchanged authentication gate"):
                fn(self.home, "noble-updates", ROUTES["noble-updates"], PLAN["metadata"]["noble-updates"],
                   budget=self.budget, security_index_fixture=False)
        self.assertEqual(calls, ["noble-updates.main.xz"])


if __name__ == "__main__":
    unittest.main()
