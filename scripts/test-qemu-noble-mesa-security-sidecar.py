import hashlib
from pathlib import Path
import runpy
import subprocess
import tempfile
import time
import unittest
from unittest.mock import patch

SRC=Path(__file__).parent
V=runpy.run_path(str(SRC/"qemu-noble-mesa-security-sidecar.py"))


class Sidecar(unittest.TestCase):
    def test_exact_refreshed_envelope_does_not_replace_original_packages_or_two_original_pockets(self):
        old,new=V["refresh"]()
        self.assertEqual(len(old["packages"]),20)
        self.assertEqual(old["packages"],new["packages"])
        self.assertEqual(sum(p["size"] for p in new["packages"]),41987966)
        self.assertEqual([p for p in old["metadata"] if old["metadata"][p]!=new["metadata"][p]],["noble-security"])
        self.assertEqual(new["metadata"]["noble-security"],V["SECURITY"])
        table=V["inputs"](new)
        self.assertEqual(len(table),9)
        self.assertFalse(any(f.endswith((".deb",".img",".gpg.key")) for f in table))
        self.assertTrue(table["noble-security.main.xz"][2].endswith("/"+V["SECURITY"]["index_sha256"]))
        self.assertTrue(table["noble-updates.main.xz"][2].endswith("/Packages.xz"))

    def test_same_length_wrong_bytes_and_negative_transport_never_stage(self):
        fn=V["download"]
        with tempfile.TemporaryDirectory() as work:
            folder=Path(work)
            out=folder/"input.InRelease"
            digest=hashlib.sha256(b"lock").hexdigest()
            def wrong(argv,**kw):
                self.assertIn("--max-filesize",argv)
                self.assertEqual(argv[argv.index("--max-filesize")+1],"4")
                self.assertNotIn("-L",argv)
                Path(argv[-1]).write_bytes(b"evil")
                return subprocess.CompletedProcess(argv,0,"200","")
            with patch.object(V["subprocess"],"run",wrong):
                with self.assertRaisesRegex(ValueError,"differs from frozen"):
                    fn(out,4,digest,"https://security.ubuntu.com/fixed",deadline=time.monotonic()+10)
                self.assertFalse(list(folder.iterdir()))
                with self.assertRaisesRegex(ValueError,"shared metadata transport deadline"):
                    fn(out,4,digest,"https://security.ubuntu.com/fixed",deadline=time.monotonic()-10)

    def test_signed_gates_are_invoked_before_package_rows_or_export(self):
        calls=[]
        fn=V["verify"]
        def cloud(*argv):
            calls.append("cloud exact authenticator")
            return {}
        def archive(*argv):
            calls.append("signed release to index link")
            raise ValueError("untrusted signature")
        with patch.dict(fn.__globals__,exact=lambda *a:None), patch.dict(V["C"],verify_cloud_manifest=cloud), \
             patch.dict(V["ALT"],signed_rows=archive):
            with self.assertRaisesRegex(ValueError,"untrusted signature"):
                fn(Path("."),Path("."),Path("."),Path("."))
        self.assertEqual(calls,["cloud exact authenticator","signed release to index link"])

    def test_allowlisted_archive_never_exports_local_keys_or_package_bytes(self):
        with tempfile.TemporaryDirectory() as work:
            d=Path(work)
            (d/"official").write_bytes(b"data")
            (d/"cloud.gpg").write_bytes(b"not archived")
            (d/"also.deb").write_bytes(b"not archived")
            checksum=hashlib.sha256(b"data").hexdigest()
            urls="https://security.ubuntu.com/official"
            row=dict(size=4,sha256=checksum,official_url=urls)
            fn=V["export"]
            with patch.dict(fn.__globals__,inputs=lambda _ :{"official":(4,checksum,urls)}):
                with self.assertRaisesRegex(ValueError,"unexpected public metadata output"):
                    fn(d,d/"bad",{"archived_public_metadata":{"official":row,"also.deb":row}})
                self.assertFalse((d/"bad").exists())
                fn(d,d/"public",{"archived_public_metadata":{"official":row}})
            self.assertEqual({f.name for f in (d/"public").iterdir()},{"official","receipt.json"})


if __name__=="__main__":
    unittest.main()
