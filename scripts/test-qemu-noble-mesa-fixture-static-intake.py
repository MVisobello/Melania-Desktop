import hashlib
from pathlib import Path
import runpy
import subprocess
import sys
import tempfile
import time
import unittest
from unittest.mock import patch

SRC=Path(__file__).parent
V=runpy.run_path(str(SRC/"qemu-noble-mesa-fixture-static-intake.py"))


class Intake(unittest.TestCase):
    def test_only_exact_candidate_pool_roles(self):
        plan=V["FIXED"]["refresh"]()[1]
        self.assertEqual(len(plan["packages"]),20)
        routes={p["name"]:V["routes"](p) for p in plan["packages"]}
        self.assertEqual(len(routes["mesa-libgallium"]),2)
        self.assertTrue(routes["mesa-libgallium"][0].startswith("https://security.ubuntu.com/"))
        self.assertIn("0ubuntu0.24.04.5_amd64.deb",routes["mesa-libgallium"][0])
        self.assertEqual({name for name,src in routes.items() if src[0].startswith("https://security.ubuntu.com/")},
                         {"libdrm-intel1","libllvm20","libx11-xcb1","mesa-libgallium"})
        p=plan["packages"][0]
        for changed in (dict(p,path="pool/main/libd/../wrong.deb"),dict(p,path="/tmp/package.deb"),
                        dict(p,arch="arm64"),dict(p,pocket="noble-proposed")):
            with self.assertRaisesRegex(ValueError,"unreviewed exact archive route"):
                V["routes"](changed)

    def test_same_size_wrong_bytes_are_not_exposed_and_archive_does_not_follow_redirects(self):
        pin=dict(V["FIXED"]["refresh"]()[1]["packages"][0],size=4,sha256=hashlib.sha256(b"good").hexdigest())
        urls=[]
        def deliver(args,**kw):
            self.assertNotIn("-L",args)
            self.assertEqual(args[args.index("--max-filesize")+1],"4")
            urls.append(args[-3])
            Path(args[-1]).write_bytes(b"evil")
            return subprocess.CompletedProcess(args,0,"200","")
        with tempfile.TemporaryDirectory() as work, patch.object(V["subprocess"],"run",deliver):
            dest=Path(work)/"exact.deb"
            with self.assertRaisesRegex(ValueError,"wrong-length-or-sha256"):
                V["download"](pin,dest,time.monotonic()+10)
            self.assertFalse(list(Path(work).iterdir()))
        self.assertEqual(urls,V["routes"](pin))

    def test_static_main_never_acquires_if_fixture_authentication_fails(self):
        fn=V["main"]
        def deny(*a):
            raise ValueError("metadata authentication rejected")
        with patch.object(sys,"argv",["static","--out","no-output.json"]), \
             patch.dict(V["FIXED"],install_keys=lambda *a,**k:None), \
             patch.dict(fn.__globals__,fixture_auth=deny,acquire=lambda *a: self.fail("unauthenticated download")):
            with self.assertRaisesRegex(ValueError,"authentication rejected"):
                fn()


if __name__=="__main__":
    unittest.main()
