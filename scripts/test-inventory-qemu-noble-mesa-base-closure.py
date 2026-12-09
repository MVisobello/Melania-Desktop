import os
from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
S = runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-base-closure.py"))
L = S["LOADER"]


def record(name, needed=(), version_needs=None, definitions=()):
    return dict(soname=name, size=1, needed=list(needed), version_needs=version_needs or {},
                present_definitions=list(definitions))


class ClosureContracts(unittest.TestCase):
    def test_real_static_readelf_of_generated_so_with_versioned_dependency(self):
        with tempfile.TemporaryDirectory() as work:
            w = Path(work)
            (w/"target.c").write_text("int local_fixture_symbol(void) {return 1;}\n")
            (w/"caller.c").write_text("extern int local_fixture_symbol(void); int fixture(void) {return local_fixture_symbol();}\n")
            (w/"exports").write_text("FIXTURE_1 { global: local_fixture_symbol; };\n")
            subprocess.run(["cc","-shared","-fPIC","-Wl,-soname,libtarget.so.1",
                            "-Wl,--version-script=exports","-o","libtarget.so.1","target.c"],
                           cwd=w,check=True,timeout=12)
            subprocess.run(["cc","-shared","-fPIC","-Wl,-soname,libcaller.so.1","-o","libcaller.so.1",
                            "caller.c","-L.","-l:libtarget.so.1"],cwd=w,check=True,timeout=12)
            report = S["V"]["elf_fact"](w/"libcaller.so.1","libcaller.so.1",[],include_dynamic=S["dynamic"])
            self.assertIn("libtarget.so.1",report["needed"])
            self.assertEqual(report["version_needs"]["libtarget.so.1"],["FIXTURE_1"])
            output=subprocess.check_output(["/usr/bin/readelf","--wide","-d","-V",str(w/"libcaller.so.1")],
                                           text=True, timeout=12,env={**os.environ,"LC_ALL":"C"})
            for bad in (output.replace("Shared library: [libtarget.so.1]","Shared library: [/ambient/libtarget.so.1]"),
                        output.replace("File: libtarget.so.1","File: libunknown.so.1"),
                        output.replace("Name: FIXTURE_1", "Name: BAD/PATH"),
                        " 0x000000000000000f (RPATH) Library rpath: [$ORIGIN]\n"+output,
                        output.replace("Flags: none  Version:","Flags: WEAK  Version:")):
                with self.assertRaises(ValueError):
                    S["dynamic"](bad)

    def test_optional_probe_uses_one_fixed_boolean_batch(self):
        def batch(_command,_guestfish,ops):
            expected=[V for n in sorted(S["EXTRA"]) for V in
                      ([op,f'{S["V"]["TRIPLE"]}/{n}'] for op in ("is-symlink","exists"))]
            self.assertEqual(ops,expected)
            response=["false"]*len(ops)
            response[0]="true"   # dangling symlink must be validated, not ignored
            response[-1]="true"  # ordinary existing optional provider
            return "\n".join(response)+"\n"
        with patch.dict(S["V"],batch=batch):
            self.assertEqual(S["optional_present"](None,None),
                             {sorted(S["EXTRA"])[0],sorted(S["EXTRA"])[-1]})
        for malformed in ("true", "false\n"*23+"maybe\n", "true\n"*25):
            with patch.dict(S["V"],batch=lambda *_: malformed):
                with self.assertRaisesRegex(ValueError,"boolean transcript"):
                    S["optional_present"](None,None)

    def test_one_extraction_reachable_only_cycle_and_missing_or_wrong_versions(self):
        roles=S["V"]["locked_roles"]()
        actual = {name:record(name) for name in roles["providers"]}
        actual["libedit.so.2"]=record("libedit.so.2",["libbsd.so.0"],{"libbsd.so.0":["LIBBSD_A"]})
        actual["libbsd.so.0"]=record("libbsd.so.0",["libmd.so.0"],definitions=["LIBBSD_A"])
        actual["libmd.so.0"]=record("libmd.so.0",[L])
        actual["libpthread.so.0"]=record("libpthread.so.0")
        def go(present, *, omit=None):
            calls=[]
            def extract(scope,*args,**kwargs):
                self.assertTrue(args[2].is_dir())
                self.assertEqual(kwargs["cap"], S["V"]["TOTAL_CAP"])
                calls.append(scope["providers"])
                return dict(interpreter_chain=["same"],immediate_base_providers=
                            [actual[n] for n in scope["providers"] if n!=omit])
            with tempfile.TemporaryDirectory() as w, patch.dict(S["V"], observe=extract), \
                    patch.dict(S["observe"].__globals__, optional_present=lambda *_:present):
                try:
                    got=S["observe"](roles,None,None,Path(w),None,None,None)
                finally:
                    self.assertEqual(len(calls),1)
            return got,calls[0]
        present=set(actual)&S["EXTRA"].keys()
        got,scope=go(present)
        self.assertEqual(set(scope),roles["providers"].keys()|present)
        self.assertEqual(scope["libbsd.so.0"]["version"],"0.12.1-1build1.1")
        self.assertEqual(scope["libpthread.so.0"]["version"],"2.39-0ubuntu8.9")
        self.assertEqual({p["soname"] for p in got["static_base_providers"]},set(actual)-{"libpthread.so.0"})
        self.assertTrue(got["static_transitive_base_version_closure_verified"])
        self.assertFalse(got["runtime_loader_resolution_verified"])
        self.assertFalse(got["additive_rpath_route_verified"])
        self.assertEqual(got,go(present-{"libpthread.so.0"})[0])
        with self.assertRaisesRegex(ValueError,"missing reachable Noble"):
            go(present-{"libbsd.so.0"})
        with self.assertRaisesRegex(ValueError,"missing, extraneous or duplicate"):
            go(present,omit=L)
        actual["libbsd.so.0"]["present_definitions"]=[]
        with self.assertRaisesRegex(ValueError,"missing required"):
            go(present)
        actual["libbsd.so.0"]["present_definitions"]=["LIBBSD_A"]
        actual["libmd.so.0"]["needed"].append("libsystemd.so.0")
        with self.assertRaisesRegex(ValueError,"outside exact Noble"):
            go(present)


if __name__=="__main__":
    unittest.main()
