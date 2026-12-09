import hashlib
import json
import os
from pathlib import Path
import runpy
import stat
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SRC = Path(__file__).parent
V = runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-base.py"))
DB = (b"Package: libc6\nStatus: install ok installed\nVersion: 2.39-0ubuntu8.9\nArchitecture: amd64\n"
      b"Conffiles:\n /etc/example 278fa\n\n"
      b"Package: ca-certificates\nStatus: hold ok installed\nVersion: 20240203\nArchitecture: all\n\n"
      b"Package: removed\nStatus: deinstall ok config-files\n")
MANIFEST = {"libc6":"2.39-0ubuntu8.9", "ca-certificates":"20240203"}
# Tagged official v1.52.0 generator/structs.ml schema and generator/c.ml
# signed-int printf shape, with synthetic numeric values; no target data.
STOCK = SRC.parent/"tests/fixtures/qemu-noble-inventory/libguestfs-v1.52.0-lstatns.txt"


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
                change = {"st_mode":mode,"st_size":size,"st_nlink":1 if i==3 else 2}
                lines.append(tag)
                lines.extend(f"{field}: {change.get(field, 0)}" for field in V["STATNS_FIELDS"])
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

    def test_tagged_stock_format_and_strict_failure_records(self):
        tagged_format = STOCK.read_text()
        self.assertEqual(V["role_status"](tagged_format), ("/dev/sda1",1038847))
        for bad in (
                tagged_format.replace("st_spare1: 0", "st_fake1: 0", 1),
                tagged_format.replace("st_spare2: 0", "st_spare1: 0", 1),
                tagged_format.replace("st_spare6: 0", "st_spare6: 0\nst_spare7: 0", 1),
                tagged_format.replace("st_spare6: 0\n", "", 1),
                tagged_format.replace("st_spare3: 0", "st_spare3: 9223372036854775808", 1),
                tagged_format.replace("st_spare4: 0", "st_spare4:  0", 1),
                tagged_format.replace("st_spare5: 0", "st_spare5: 0 suffix", 1),
                tagged_format.replace("st_spare1: 0\nst_spare2: 0", "st_spare2: 0\nst_spare1: 0", 1)):
            with self.assertRaises(ValueError):
                V["role_status"](bad)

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

    def test_explicit_copied_appliance_requires_matching_kernel_header_path_hash(self):
        release = "6.8.0-148-generic"
        work = self.home/"private"
        work.mkdir(mode=0o700)
        kernel = work/f"vmlinuz-{release}"
        payload = bytearray(2048)
        payload[0x1f1]=2
        payload[0x202:0x206]=b"HdrS"
        payload[0x20e:0x210]=(0x100).to_bytes(2,"little")
        identity = release.encode()+b" (test)\0"
        payload[0x300:0x300+len(identity)] = identity
        kernel.write_bytes(payload)
        kernel.chmod(0o600)
        digest = hashlib.sha256(payload).hexdigest()
        modules = self.home/"module-root"
        (modules/release).mkdir(parents=True)
        binding=V["appliance_binding"]
        for item, pattern in (((kernel,release,"0"*64),"hash differs"),
                ((kernel,"../6.8.0-148-generic",digest),"release/hash"),
                ((kernel,release+"x",digest),"release/hash"),
                ((kernel,release.replace("148","149"),digest),"fixed private")):
            with self.assertRaisesRegex(ValueError,pattern):
                binding(item,modules)
        moved=work/"vmlinuz-6.8.0-149-generic"
        moved.write_bytes(payload)
        moved.chmod(0o600)
        with self.assertRaisesRegex(ValueError,"modules release differ"):
            binding((moved,"6.8.0-149-generic",digest),modules)
        os.link(kernel,work/"external-link")
        with self.assertRaisesRegex(ValueError,"single regular file"):
            binding((kernel,release,digest),modules)
        (work/"external-link").unlink()
        if os.getuid()==0:
            env,_=binding((kernel,release,digest),modules)
            self.assertEqual(env["SUPERMIN_MODULES"],str(modules/release))

    def test_only_guestfish_gets_explicit_verified_appliance_vars(self):
        appliance=(self.home/"staged/vmlinuz-6.8.0-148-generic","6.8.0-148-generic","a"*64)
        env={"SUPERMIN_KERNEL":str(appliance[0]),"SUPERMIN_KERNEL_VERSION":appliance[1],
             "SUPERMIN_MODULES":"/lib/modules/6.8.0-148-generic"}
        inv=V["inventory"]
        def commands(argv,**kw):
            if argv[0]==V["GUESTFISH"]:
                self.assertEqual({k:v for k,v in kw["env"].items() if k.startswith("SUPERMIN_")},env)
            else:
                self.assertFalse(any(k.startswith("SUPERMIN_") for k in kw["env"]))
            return self.fake_tools(argv,**kw)
        with patch.dict(inv.__globals__,appliance_binding=lambda arg:(env,(1,2,3))):
            r=inv(self.image,MANIFEST,run=commands,expected=self.wanted,appliance=appliance)
        self.assertEqual(r["appliance_kernel_sha256"],appliance[2])
        self.assertEqual(r["appliance_kernel_release"],appliance[1])


if __name__ == "__main__":
    unittest.main()
