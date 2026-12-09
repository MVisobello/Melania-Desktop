import hashlib
import json
from pathlib import Path
import runpy
import stat
import subprocess
import tempfile
import unittest

SRC = Path(__file__).parent
V = runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-base.py"))
DB = (b"Package: libc6\nStatus: install ok installed\nVersion: 2.39-0ubuntu8.9\nArchitecture: amd64\n"
      b"Conffiles:\n /etc/example 278fa\n\n"
      b"Package: ca-certificates\nStatus: hold ok installed\nVersion: 20240203\nArchitecture: all\n\n"
      b"Package: removed\nStatus: deinstall ok config-files\n")
MANIFEST = {"libc6":"2.39-0ubuntu8.9", "ca-certificates":"20240203"}


class Inventory(unittest.TestCase):
    def setUp(self):
        self.home = Path(self.enterContext(tempfile.TemporaryDirectory()))
        self.image = self.home/"fixture.qcow2"
        self.data = b"mock QCOW2 bytes, never booted"
        self.image.write_bytes(self.data)
        self.wanted = hashlib.sha256(self.data).hexdigest()
        self.zero = []
        self.backing = None
        self.parent_mode = stat.S_IFDIR | 0o755
        self.status_mode = stat.S_IFREG | 0o644
        self.length = len(DB)
        self.host_link = False
        self.extra_root = False
        self.mutate = False
        self.during = None

    def fake_tools(self, argv, **kw):
        self.zero.append((argv,kw))
        work = kw["cwd"]
        self.assertEqual(kw["env"]["LIBGUESTFS_BACKEND_SETTINGS"], "force_tcg")
        self.assertEqual(Path(kw["env"]["LIBGUESTFS_CACHEDIR"]), work)
        self.assertEqual(Path(kw["env"]["LIBGUESTFS_TMPDIR"]), work)
        self.assertFalse("--network" in argv)
        self.assertGreater(kw["timeout"],0)
        self.assertLessEqual(kw["timeout"],180)
        if argv[0] == V["QEMU_IMG"]:
            self.assertEqual(argv[1:5],["info","--output=json","-f","qcow2"])
            held = Path(argv[-1])
            self.assertEqual(held.read_bytes(), self.data)
            if self.during == "pathname-replaced":
                self.image.rename(self.image.with_name("original-renamed"))
                self.image.write_bytes(b"untrusted replacement")
            info = {"format":"qcow2","virtual-size":8000}
            if self.backing is not None:
                info["format-specific"]={"data":self.backing}
            return subprocess.CompletedProcess(argv,0,json.dumps(info),"")
        self.assertEqual(argv[:4],[V["GUESTFISH"],"--ro","--format=qcow2","-a"])
        self.assertEqual(argv[5],"-i")
        self.assertEqual(Path(argv[4]).read_bytes(), self.data)
        if "lstatns" in argv:
            self.assertEqual([argv[i+1] for i,v in enumerate(argv) if v=="lstatns"],list(V["ROLE_PATHS"]))
            lines=["MELANIA_INSPECT_ROOT","/dev/sda1"]
            if self.extra_root: lines.append("/dev/sdb1")
            for i,tag in enumerate(V["ROLE_TAGS"]):
                mode=self.status_mode if i==3 else self.parent_mode if i==2 else stat.S_IFDIR | 0o755
                size=self.length if i==3 else 4096
                lines.extend((tag,f"st_mode: {mode}",f"st_size: {size}",f"st_nlink: {1 if i==3 else 2}"))
            return subprocess.CompletedProcess(argv,0,"\n".join(lines)+"\n","")
        self.assertEqual(argv[6:8],["download","/var/lib/dpkg/status"])
        self.assertEqual(Path(argv[8]).parent,work)
        dest=Path(argv[8])
        if self.host_link:
            dest.symlink_to(self.image)
        else:
            dest.write_bytes(DB)
        if self.mutate:
            self.image.write_bytes(b"z"*len(self.data))
        return subprocess.CompletedProcess(argv,0,"","")

    def inspect(self, manifest=MANIFEST):
        return V["inventory"](self.image,manifest,run=self.fake_tools,expected=self.wanted)

    def test_exact_roles_and_inventory_use_pinned_image_fd_only(self):
        r=self.inspect()
        self.assertEqual(r["image_before_sha256"],r["image_after_sha256"])
        self.assertEqual(r["installed_count"],2)
        self.assertTrue(r["installed_manifest_exact"])
        self.assertFalse(r["actual_image_abi_verified"])
        self.assertFalse(r["target_guest_ran"])
        self.assertEqual(len(self.zero),3)

    def test_fails_before_appliance_for_wrong_sha_symlink_or_device(self):
        self.image.write_bytes(b"wrong image")
        with self.assertRaisesRegex(ValueError, "before appliance"):
            self.inspect()
        self.image.unlink()
        self.image.symlink_to("/dev/null")
        with self.assertRaises(OSError):
            self.inspect()
        with self.assertRaisesRegex(ValueError, "bounded regular"):
            V["inventory"](Path("/dev/null"),MANIFEST,run=self.fake_tools,expected=self.wanted)
        self.assertFalse(self.zero)

    def test_reject_backing_external_data_or_encrypted_before_guestfish(self):
        for info in ({"backing-filename":"/tmp/data"}, {"data-file":"/var/tmp/qcow2-data"}, {"encrypt":True}):
            self.backing=info
            self.zero=[]
            with self.assertRaisesRegex(ValueError, "references another file"):
                self.inspect()
            self.assertEqual(len(self.zero),1)

    def test_role_rejects_nonregular_or_symlink_parent_extra_root_and_cap(self):
        for flags, problem in (
                ({"status_mode":stat.S_IFLNK|0o777},"single regular"),
                ({"status_mode":stat.S_IFIFO|0o600},"single regular"),
                ({"parent_mode":stat.S_IFLNK|0o777},"not an actual directory"),
                ({"length":V["STATUS_CAP"]+1},"bounded single regular"),
                ({"extra_root":True},"unexpected role marker")):
            saved={k:getattr(self,k) for k in flags}
            for k,val in flags.items(): setattr(self,k,val)
            self.zero=[]
            with self.subTest(problem=problem), self.assertRaisesRegex(ValueError,problem):
                self.inspect()
            self.assertEqual(len(self.zero),2)
            for k,val in saved.items(): setattr(self,k,val)

    def test_rehash_refuses_image_mutation_and_path_replacement_cannot_redirect(self):
        self.mutate=True
        with self.assertRaisesRegex(ValueError,"changed during"):
            self.inspect()
        self.image.write_bytes(self.data)
        self.mutate=False
        self.during="pathname-replaced"
        # The same anchored inode remains inspectable, but its ctime changed
        # on rename and ending custody therefore emits no admitted receipt.
        with self.assertRaisesRegex(ValueError,"changed during"):
            self.inspect()

    def test_actual_status_has_exact_versions_and_status_role_cannot_be_substituted(self):
        for bad in ({"libc6":"2.39-wrong","ca-certificates":"20240203"},
                    {"libc6":"2.39-0ubuntu8.9"},
                    dict(MANIFEST,unexpected="1")):
            with self.assertRaisesRegex(ValueError,"differs from signed manifest"):
                self.inspect(bad)
        self.host_link=True
        with self.assertRaises(OSError):
            self.inspect()

    def test_reject_ambiguous_malformed_or_half_installed_records(self):
        for changed in (
                DB.replace(b"Architecture: amd64",b"Architecture: arm64"),
                DB.replace(b"install ok installed",b"install ok half-configured"),
                DB.replace(b"Version: 2.39",b"Version: 1\nVersion: 2.39"),
                DB+b"\nPackage: libc6\nStatus: install ok installed\nVersion: 2.39-0ubuntu8.9\nArchitecture: amd64\n"):
            with self.assertRaises(ValueError):
                V["parse_status"](changed)


if __name__ == "__main__":
    unittest.main()
