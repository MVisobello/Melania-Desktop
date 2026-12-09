import contextlib
from datetime import datetime, timezone, timedelta
import hashlib
import io
import json
from pathlib import Path
import runpy
import tempfile
import time
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
V = runpy.run_path(str(SRC/"qemu-noble-mesa-pair-discovery.py"))
SHA = "1234abcd"*8
CLEAR = f"""Origin: Ubuntu
Label: Ubuntu
Suite: noble-security
Codename: noble
Date: Wed, 09 Dec 2026  7:33:03 UTC
Architectures: amd64 arm64 armhf i386 ppc64el riscv64 s390x
Components: main restricted universe multiverse
Acquire-By-Hash: yes
SHA256:
 {SHA}          1309512 main/binary-amd64/Packages.xz
"""
SIGNATURE = datetime(2026,12,9,7,33,47,tzinfo=timezone.utc)
NOW = SIGNATURE+timedelta(minutes=30)
STATUS = f"[GNUPG:] VALIDSIG {V['KEY']} 2026-12-09 {int(SIGNATURE.timestamp())} 0 4 0 1 10 01 {V['KEY']}\n"


class Discovery(unittest.TestCase):
    def test_strict_scope_and_link(self):
        self.assertEqual(V["scope_signed_release"]("noble-security",CLEAR,SIGNATURE,NOW),(
            {"index_sha256":SHA,"index_size":1309512},"2026-12-09T07:33:03+00:00",None))
        for bad in (
                CLEAR.replace("noble-security","noble-updates"),
                CLEAR.replace("Codename: noble","Codename: resolute"),
                CLEAR.replace("Origin: Ubuntu","Origin: Other"),
                CLEAR.replace("amd64 ",""),
                CLEAR.replace("i386 ","amd64 "),
                CLEAR.replace("main restricted","restricted"),
                CLEAR.replace("Acquire-By-Hash: yes","Acquire-By-Hash: no"),
                CLEAR.replace("09 Dec","08 Dec"),
                CLEAR.replace("09 Dec","10 Dec"),
                CLEAR.replace("Date: Wed","Date: Wed").replace(" UTC"," GMT"),
                CLEAR.replace("1309512","4000000"),
                CLEAR.replace("Packages.xz","Packages.gz"),
                CLEAR.replace("main/binary-amd64","main/binary-arm64"),
                CLEAR+f" {SHA} 1309512 main/binary-amd64/Packages.xz\n",
                CLEAR+"SHA256:\n",
                CLEAR.replace("SHA256:", "Valid-Until: Wed, 09 Dec 2026  7:45:00 UTC\nSHA256:")):
            with self.assertRaises(ValueError):
                V["scope_signed_release"]("noble-security",bad,SIGNATURE,NOW)
        for sig,clock in ((SIGNATURE+timedelta(minutes=20),NOW),
                          (SIGNATURE,NOW+timedelta(hours=40)),
                          (SIGNATURE,SIGNATURE-timedelta(minutes=6))):
            with self.assertRaisesRegex(ValueError,"outside"):
                V["scope_signed_release"]("noble-security",CLEAR,sig,clock)

    def test_authentication_precedes_cleartext_and_rejects_wrong_keys_or_revocations(self):
        with tempfile.TemporaryDirectory() as work:
            folder=Path(work)
            p=folder/"noble-security.InRelease"
            p.write_bytes(b"fixture")
            source=[]
            def exact(argv):
                source.append(argv[-2])
                return STATUS if argv[-2]=="--verify" else CLEAR
            with patch.dict(V["C"],run=exact):
                pin,_,_,_=V["discover_release"]("noble-security",p,folder/"key",folder,now=NOW)
            self.assertEqual(source,["--verify","--decrypt"])
            self.assertEqual(pin["index_sha256"],SHA)
            for bad in (STATUS.replace(V["KEY"],"a"*40,1),
                        STATUS.replace(" "+V["KEY"]+"\n"," "+"b"*40+"\n"),
                        STATUS+STATUS, STATUS+"[GNUPG:] REVKEYSIG fixture\n",
                        STATUS+"[GNUPG:] EXPKEYSIG fixture\n"):
                source.clear()
                def reject(argv):
                    source.append(argv[-2])
                    return bad
                with patch.dict(V["C"],run=reject), self.assertRaises(ValueError):
                    V["discover_release"]("noble-security",p,folder/"key",folder,now=NOW)
                self.assertEqual(source,["--verify"])

    def test_only_exact_byhash_mirror_then_exact_natural_with_same_signed_values(self):
        seen=[]
        private="dummy-secret/raw-response can never appear"
        def fetch(path,size,sha,url,**kw):
            seen.append((path.name,size,sha,url,kw))
            if len(seen)==1:
                raise ValueError(f"{path.name}.part: official transport unavailable (HTTP 503)")
            if len(seen)==2:
                raise ValueError(f"{path.name}.part: public metadata SHA256 differs from frozen sidecar")
            raise ValueError(private)
        pins={"index_size":9000,"index_sha256":SHA}
        buf=io.StringIO()
        with contextlib.redirect_stdout(buf), patch.dict(V["FIXED"],download=fetch):
            with self.assertRaisesRegex(ValueError,"fixed paths exhausted"):
                V["fetch_index"]("noble-security",Path("."),pins,30)
        self.assertEqual([(n,s,h,d) for n,s,h,u,d in seen],
                         [("noble-security.main.xz",9000,SHA,{"deadline":30})]*3)
        self.assertEqual([u for n,s,h,u,d in seen], [
            V["DISCOVERY_ROOTS"]["noble-security"]+"/main/binary-amd64/by-hash/SHA256/"+SHA,
            "https://archive.ubuntu.com/ubuntu/dists/noble-security/main/binary-amd64/by-hash/SHA256/"+SHA,
            V["DISCOVERY_ROOTS"]["noble-security"]+"/main/binary-amd64/Packages.xz"])
        lines=[json.loads(line) for line in buf.getvalue().splitlines()]
        self.assertEqual([(r["route"],r["result"]) for r in lines],[
            ("primary-by-hash","http-503"),("archive-by-hash","sha256-mismatch"),
            ("primary-fixed-path","transfer-rejected")])
        self.assertNotIn(private,buf.getvalue())
        with self.assertRaisesRegex(ValueError,"not an exact signed index"):
            V["index_routes"]("noble-security",dict(pins,index_sha256="../something"))

    def test_trust_failure_precludes_any_index_or_mirror_even_if_updates_is_valid(self):
        seen=[]
        def fetch(path,*a,**kw):
            seen.append(path.name)
        def auth(pocket,*a):
            if pocket=="noble-security":
                raise ValueError("wrong or ambiguous exact Canonical Archive signature")
            return {"index_sha256":SHA,"index_size":1},"date","signature",None
        fn=V["collect"]
        with tempfile.TemporaryDirectory() as work, patch.dict(V["FIXED"],download=fetch,install_keys=lambda *a,**kw:None), \
                patch.dict(fn.__globals__,discover_release=auth,fetch_index=lambda *a: self.fail("unsigned request")):
            with self.assertRaisesRegex(ValueError,"wrong or ambiguous"):
                fn(Path(work))
        self.assertNotIn("noble-security.main.xz",seen)
        self.assertNotIn("noble-updates.main.xz",seen)

    def test_separate_pocket_scope_and_official_transport_cannot_cross(self):
        updates=CLEAR.replace("noble-security","noble-updates")
        self.assertEqual(V["scope_signed_release"]("noble-updates",updates,SIGNATURE,NOW)[0]["index_sha256"],SHA)
        with self.assertRaisesRegex(ValueError,"wrong signed Suite"):
            V["scope_signed_release"]("noble-updates",CLEAR,SIGNATURE,NOW)
        with self.assertRaisesRegex(ValueError,"not an approved discovery pocket"):
            V["scope_signed_release"]("noble",CLEAR,SIGNATURE,NOW)
        seen=[]
        def fetch(path,size,digest,url,**kw):
            seen.append((path.name,size,digest,url))
        with patch.dict(V["FIXED"],download=fetch):
            V["fetch_index"]("noble-updates",Path("."),{"index_size":9000,"index_sha256":SHA},30)
        self.assertEqual(seen,[("noble-updates.main.xz",9000,SHA,
            "https://archive.ubuntu.com/ubuntu/dists/noble-updates/main/binary-amd64/by-hash/SHA256/"+SHA)])

    def test_complete_pair_authentication_precedes_both_index_fetches_and_other_pockets_stay_fixed(self):
        events=[]
        def keys(*args,**kwargs): pass
        def fetch(path,size,digest,url,**kwargs): events.append(("before-auth",path.name,digest))
        def discover(pocket,*args):
            events.append(("auth",pocket))
            return {"index_sha256":SHA,"index_size":1},"date","signature",None
        def index(pocket,*args):
            events.append(("index",pocket))
            return "exact official " + pocket
        def verify(work,table,original,admitted,home):
            self.assertEqual(set(admitted),{"noble-updates","noble-security"})
            self.assertEqual(len(original["packages"]),20)
            frozen=set(V["FIXED"]["CLOUD_INPUTS"])|{"noble.InRelease","noble.main.xz"}
            self.assertEqual(set(table),frozen)
            return "metadata-only"
        fn=V["collect"]
        with tempfile.TemporaryDirectory() as work, patch.dict(V["FIXED"],download=fetch,install_keys=keys), \
                patch.dict(fn.__globals__,discover_release=discover,fetch_index=index,verify_public=verify):
            self.assertEqual(fn(Path(work)),"metadata-only")
        auth=[i for i,e in enumerate(events) if e[0]=="auth"]
        request=[i for i,e in enumerate(events) if e[0]=="index"]
        self.assertEqual(len(auth),2)
        self.assertEqual(len(request),2)
        self.assertLess(max(auth),min(request))
        any_unpinned={e[1] for e in events if e[0]=="before-auth" and e[2] is None}
        self.assertEqual(any_unpinned,{"noble-updates.InRelease","noble-security.InRelease"})

    def test_public_export_is_atomic_and_does_not_follow_unapproved_input_names(self):
        with tempfile.TemporaryDirectory() as tmp:
            d=Path(tmp)
            data=b"safe public input"
            checksum=hashlib.sha256(data).hexdigest()
            for f in ["public","public2"]:
                (d/f).write_bytes(data)
            (d/"key.gpg").write_bytes(b"key never makes it")
            rows={f:{"size":len(data),"sha256":checksum} for f in ["public","public2"]}
            rec={"archived_public_metadata":rows}
            with patch.dict(V["FIXED"],inputs=lambda _: {"public":None,"public2":None}):
                (d/"public2").write_bytes(b"same length bad!!")
                with self.assertRaises(ValueError):
                    V["export"](d,d/"not-admitted",rec)
                self.assertFalse((d/"not-admitted").exists())
                rows["key.gpg"] = rows["public"]
                with self.assertRaisesRegex(ValueError,"unexpected public metadata"):
                    V["export"](d,d/"not-admitted",rec)
                del rows["key.gpg"]
                (d/"public2").write_bytes(data)
                V["export"](d,d/"admitted",rec)
                self.assertEqual({p.name for p in (d/"admitted").iterdir()},{"public","public2","receipt.json"})
                with self.assertRaisesRegex(ValueError,"new directory"):
                    V["export"](d,d/"admitted",rec)


if __name__=="__main__":
    unittest.main()
