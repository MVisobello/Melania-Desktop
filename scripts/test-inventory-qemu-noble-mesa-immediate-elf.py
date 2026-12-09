import contextlib
import io
import json
import os
from pathlib import Path
import runpy
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest.mock import patch

SRC=Path(__file__).parent
V=runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-immediate-elf.py"))
L=V["LOADER"]
T=V["TRIPLE"]


class ImmediateElf(unittest.TestCase):
    def test_cli_receipt_matches_exact_workflow_postcheck(self):
        main=V["main"]
        roles=V["locked_roles"]()
        verifier=SRC.parent/".github/workflows/qemu-noble-mesa-base-immediate-elf.yml"
        wrapper=verifier.read_text().split("<<'PY'\n          import json, os, sys\n")[-1]
        postcheck="import json, os, sys\n"+"\n".join(line[10:] for line in
                                                    wrapper.split("\n          PY\n",1)[0].splitlines())
        contract=dict(installed_manifest_exact=True,installed_count=664,
                      dpkg_status_sha256=roles["expected_dpkg_status_sha256"],
                      image_before_sha256=V["C"]["IMAGE"],image_after_sha256=V["C"]["IMAGE"],
                      appliance_kernel_release="fixture-kernel",appliance_kernel_sha256="a"*64,
                      target_guest_ran=False,actual_image_abi_verified=False,
                      read_only_observation=dict(
                          immediate_base_providers=[dict(soname=k,owner=v["owner"],owner_version=v["version"],
                                                        required_definitions=v["required_versions"],
                                                        present_definitions=v["required_versions"])
                                                    for k,v in roles["providers"].items()],
                          pinned_additive_static_graph_sha256=roles["static_additive_graph_sha256"],
                          pinned_inventory_receipt_sha256=roles["base_inventory_receipt_sha256"],
                          immediate_version_definitions_only=True,no_elf_execution=True,
                          transitive_provider_closure_verified=False,helper_or_seat_closure_verified=False))
        argv=["probe","--image","/image","--metadata","/metadata","--cloud-keyring","/keys","--gpg-home","/gpg",
              "--appliance-kernel","/kernel","--appliance-release","fixture-kernel","--appliance-sha256","a"*64]
        captured=io.StringIO()
        with patch.object(sys,"argv",argv), contextlib.redirect_stdout(captured), \
                patch.dict(V["C"],verify_cloud_manifest=lambda *args:{"approved": "fixture"}), \
                patch.dict(V["BASE"],inventory=lambda _image,base,**_:
                           contract if base=={"approved": "fixture"} else self.fail("unsigned base passed")):
            main()
        receipt=json.loads(captured.getvalue())
        with tempfile.TemporaryDirectory() as work:
            output=Path(work)/"receipt.json"
            env={**os.environ,"PINNED_IMAGE_SHA256":V["C"]["IMAGE"],
                 "PINNED_MANIFEST_SHA256":"78d7da6ab1556daa6c0f685bf4e0e3da36395f170e8fad411d7ba032f14d08c2"}
            def check(doc):
                output.write_text(json.dumps(doc))
                return subprocess.run([sys.executable,"-c",postcheck,str(output),"fixture-kernel","a"*64],
                                      capture_output=True,text=True,cwd=SRC.parent,env=env,timeout=10)
            valid=check(receipt)
            self.assertEqual(valid.returncode,0,valid.stderr)
            missing={k:v for k,v in receipt.items() if k!="signed_manifest_sha256"}
            self.assertIn("KeyError: 'signed_manifest_sha256'",check(missing).stderr)
            self.assertIn("AssertionError",check({**receipt,"signed_manifest_sha256":"0"*64}).stderr)
        rejected=io.StringIO()
        def bad_manifest(*_args):
            raise ValueError("unverified signature")
        with patch.object(sys,"argv",argv), contextlib.redirect_stdout(rejected), \
                patch.dict(V["C"],verify_cloud_manifest=bad_manifest), \
                patch.dict(V["BASE"],inventory=lambda *args,**kwargs:self.fail("unsigned path reached")):
            with self.assertRaisesRegex(ValueError,"unverified signature"):
                main()
        self.assertEqual(rejected.getvalue(),"")

    def test_exact_loader_and_usrmerge_alias_policy(self):
        resolve=V["link_target"]
        self.assertEqual(resolve(f"/usr/lib64/{L}",f"../lib/x86_64-linux-gnu/{L}",L),f"{T}/{L}")
        self.assertEqual(resolve(f"/usr/lib64/{L}",f"/lib/x86_64-linux-gnu/{L}",L),f"{T}/{L}")
        self.assertEqual(resolve(f"{T}/libz.so.1","libz.so.1.3.0","libz.so.1"),f"{T}/libz.so.1.3.0")
        for bad in ("/etc/passwd","../../usr/lib/x86_64-linux-gnu/libz.so.1","/usr/local/lib/libz.so.1",
                    "/usr/lib64/other","/usr/lib/x86_64-linux-gnu/path/../libz.so.1",
                    "../../../proc/self/fd/1","libz\n"):
            with self.assertRaises(ValueError):
                resolve(f"{T}/libz.so.1",bad,"libz.so.1")

    def test_batched_link_resolution_never_downloads_outside_or_escapes_held_device(self):
        a,b=f"{T}/libz.so.1",f"{T}/libz.so.1.3.0"
        stat_values={a:(stat.S_IFLNK,1,7), b:(stat.S_IFREG,100,7)}
        def st(_command,_appliance,paths):
            return {p:dict(st_mode=stat_values[p][0],st_size=stat_values[p][1],
                           st_dev=stat_values[p][2],st_nlink=1,st_rdev=0) for p in paths}
        fn=V["resolve"]
        with patch.dict(fn.__globals__,role_stats=st,targets=lambda *a:{a[-1][0]:"libz.so.1.3.0"}):
            self.assertEqual(fn(None,[],{"libz.so.1":a},7)["libz.so.1"],(b,100,[{"path":a,"target":"libz.so.1.3.0"}]))
            stat_values[b]=(stat.S_IFREG,100,8)
            with self.assertRaisesRegex(ValueError,"outside the single"):
                fn(None,[],{"libz.so.1":a},7)
        with patch.dict(fn.__globals__,role_stats=st,targets=lambda *args:{a:"libz.so.1"}):
            with self.assertRaisesRegex(ValueError,"loop or limit"):
                fn(None,[],{"libz.so.1":a},7)

    def test_status_binding_stops_before_reading_any_new_role_and_exact_dpkg_owner(self):
        with self.assertRaisesRegex(ValueError,"differs from exact verified inventory"):
            V["observe"](V["locked_roles"](),lambda *args: self.fail("unattested guest read"),
                         [],None,"/dev/sda1",b"wrong-status",{})
        installed={"libz1":("1.2","amd64")}
        status=b"Package: libz1\nVersion: 1.2\nArchitecture: amd64\nMulti-Arch: same\nStatus: install ok installed\n"
        s={"libz.so.1":{"owner":"libz1","version":"1.2"}}
        self.assertEqual(V["owners_from_status"](status,installed,s),{"libz1":"/var/lib/dpkg/info/libz1:amd64.list"})
        with self.assertRaisesRegex(ValueError,"wrong exact installed provider"):
            V["owners_from_status"](status.replace(b"1.2",b"1.3"),installed,s)

    def test_actual_static_readelf_of_nonexecuted_versioned_fixture(self):
        with tempfile.TemporaryDirectory() as work:
            w=Path(work)
            (w/"synthetic.c").write_text("int safe_test_symbol(void) { return 7; }\n")
            (w/"symbols").write_text("FIXTURE_1.0 { global: safe_test_symbol; local: *; };\n")
            p=w/"libfixture.so.1"
            subprocess.run(["cc","-Wall","-Wextra","-Werror","-fPIC","-shared","-Wl,-soname,libfixture.so.1",
                            "-Wl,--version-script="+str(w/"symbols"),str(w/"synthetic.c"),"-o",str(p)],
                            check=True,timeout=12)
            r=V["elf_fact"](p,"libfixture.so.1",["FIXTURE_1.0"])
            self.assertIn("FIXTURE_1.0",r["present_definitions"])
            with self.assertRaisesRegex(ValueError,"static ELF class or SONAME"):
                V["elf_fact"](p,"libunexpected.so.1",[])
            with self.assertRaisesRegex(ValueError,"required direct version"):
                V["elf_fact"](p,"libfixture.so.1",["FIXTURE_2.0"])

    def test_bounded_guest_download_staging_refuses_substituted_symlink(self):
        with tempfile.TemporaryDirectory() as work:
            d=Path(work)
            target=d/"outside"
            target.write_bytes(b"abc")
            def fake(command,guestfish,ops):
                self.assertEqual(ops,[["download",f"{T}/libz.so.1",str(d/"elf-000.dat")]])
                (d/"elf-000.dat").symlink_to(target)
                return ""
            fn=V["staged_blobs"]
            with patch.dict(fn.__globals__,batch=fake):
                with self.assertRaisesRegex(ValueError,"temporary role misbound"):
                    fn(None,[],d,{f"{T}/libz.so.1":3},"elf",10)
                with self.assertRaisesRegex(ValueError,"exceeds approved cap"):
                    fn(None,[],d,{f"{T}/libz.so.1":11},"elf",10)
            self.assertEqual(target.read_bytes(),b"abc")


if __name__=="__main__":
    unittest.main()
