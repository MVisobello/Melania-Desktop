import io
from pathlib import Path, PurePosixPath
import runpy
import subprocess
import tempfile
import unittest

SRC=Path(__file__).parent
V=runpy.run_path(str(SRC/"inspect-qemu-noble-mesa-alt-elf.py"))


class StaticElf(unittest.TestCase):
    def test_build_a_nonexecuted_deb_and_read_actual_elf_version_requirements(self):
        with tempfile.TemporaryDirectory() as work:
            w=Path(work)
            p=w/"package"
            control=p/"DEBIAN"
            libs=p/V["LIB"]
            control.mkdir(parents=True)
            libs.mkdir(parents=True)
            (control/"control").write_text("Package: test-alt-elf\nVersion: 1\nArchitecture: amd64\n"
                           "Maintainer: Test <no@example.invalid>\nDescription: static fixture\n")
            f=w/"provider.c"
            f.write_text('#include <stdio.h>\nint exported(void) { return puts("must not execute"); }\n')
            body=libs/"libfixture.so.1.0"
            subprocess.run(["cc","-Wall","-Wextra","-Werror","-fPIC","-shared","-Wl,-soname,libfixture.so.1",
                            str(f),"-o",str(body)],check=True,timeout=10)
            (libs/"libfixture.so.1").symlink_to("libfixture.so.1.0")
            output=w/"test.deb"
            subprocess.run(["/usr/bin/dpkg-deb","--build",str(p),str(output)],check=True,timeout=10,capture_output=True)
            paths=V["source_elfs"]({"name":"test-alt-elf"},output,w,[0,0])
            self.assertEqual(len(paths),1)
            self.assertEqual(paths[0][0],V["LIB"]+"/libfixture.so.1.0")
            raw=subprocess.run(["/usr/bin/readelf","--wide","-h","-l","-d","-V",str(paths[0][1])],
                               check=True,text=True,capture_output=True,timeout=10).stdout
            elf=V["read_elf"](raw)
            self.assertEqual(elf["soname"],"libfixture.so.1")
            self.assertIn("libc.so.6",elf["needed"])
            self.assertTrue(any(v.startswith("GLIBC_") for v in elf["version_needs"]["libc.so.6"]))
            with self.assertRaisesRegex(ValueError,"not in DT_NEEDED"):
                V["read_elf"](raw.replace("File: libc.so.6","File: libforged.so.6"))

    def test_paths_and_bounded_stream(self):
        for bad in ("/usr/lib/libx.so","./usr/../lib/libx.so","./usr//lib/libx.so","usr/lib/\x01evil.so"):
            with self.assertRaisesRegex(ValueError,"unexpected path"):
                V["archive_path"](bad)
        self.assertTrue(V["runtime_path"]("libllvm20",PurePosixPath("usr/lib/llvm-20/lib/libLLVM.so.20.1")))
        self.assertFalse(V["runtime_path"]("alien",PurePosixPath("usr/lib/llvm-20/lib/libLLVM.so.20.1")))
        read=V["Capped"](io.BytesIO(b"0000000"))
        read.left=5
        with self.assertRaisesRegex(ValueError,"expanded archive"):
            read.read(7)

    def test_partition_separates_external_version_requirements_and_refuses_ambiguity(self):
        records=[dict(soname=s, needed=["libc.so.6"], version_needs={"libc.so.6":["GLIBC_2.38"]},
                      package="one",sha256="0"*64) for s in V["EXPECTED_SONAMES"]]
        records[0]["needed"].append(records[1]["soname"])
        self.assertEqual(V["partition"](records),{"libc.so.6":["GLIBC_2.38"]})
        with self.assertRaisesRegex(ValueError,"multiple distinct"):
            V["partition"](records+[dict(records[0],sha256="1"*64)])


if __name__=="__main__":
    unittest.main()
