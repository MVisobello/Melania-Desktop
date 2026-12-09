import json
from pathlib import Path
import runpy
import tempfile
import unittest
from unittest.mock import patch

SRC=Path(__file__).parent
S=runpy.run_path(str(SRC/"stage-qemu-noble-mesa-alt-renderer.py"))
C=S["C"]


class StageContracts(unittest.TestCase):
    def test_only_retained_security_pair_is_used_and_all_packages_stay_frozen(self):
        plan=S["ALT"]["load_lock"](S["ALT"]["LOCK"])
        with tempfile.TemporaryDirectory() as work:
            folder=Path(work)
            files={}
            for name in ("noble.InRelease","noble-updates.InRelease","noble-security.InRelease",
                         "noble.main.xz","noble-updates.main.xz","noble-security.main.xz",
                         "noble.manifest","noble-image-SHA256SUMS","noble-image-SHA256SUMS.gpg"):
                p=folder/name
                p.write_bytes(name.encode())
                files[name]=dict(size=len(name),sha256=C["sha"](p))
            (folder/"ORIGIN.json").write_text(json.dumps({"files":files}))
            origin=C["sha"](folder/"ORIGIN.json")
            identity=dict(frozen_original_lock_sha256=S["ALT"]["LOCK_SHA256"],
                          original_security_pins=plan["metadata"]["noble-security"],
                          candidate_security_pins=S["SECURITY"],
                          security_signed_date_utc="2026-12-09T07:33:03Z",
                          exact_package_tuples=20,exact_tuple_bytes=41987966,
                          signed_index_rows={"fixture":20},archived_public_metadata=files)
            graph=dict(fixture_origin_sha256=origin,fixture_tree=S["FIXTURE_TREE"],exact_signed_metadata_identity=identity)
            def signed(candidate,*_):
                self.assertEqual(candidate["packages"],plan["packages"])
                self.assertEqual(candidate["metadata"],{**plan["metadata"],"noble-security":S["SECURITY"]})
                return {},{"fixture":20}
            def verify(candidate,_tables,base,packages):
                self.assertEqual(candidate["packages"],plan["packages"])
                self.assertEqual(base,{"signed":"base"})
                self.assertEqual(packages,Path("/exact-debs"))
                return 20
            check=S["authenticate_retained_metadata"]
            with patch.dict(check.__globals__,ORIGIN=origin), \
                    patch.dict(S["ALT"],signed_rows=signed,verify_cohort=verify), \
                    patch.dict(C,verify_cloud_manifest=lambda *_:{"signed":"base"}):
                result=check(folder,graph,None,None,None,Path("/exact-debs"))
                self.assertEqual(result["packages"],plan["packages"])
                identity["candidate_security_pins"]=plan["metadata"]["noble-security"]
                with self.assertRaisesRegex(ValueError,"unexpected signed fixture identity"):
                    check(folder,graph,None,None,None,Path("/exact-debs"))
                identity["candidate_security_pins"]=S["SECURITY"]
                (folder/"noble-security.InRelease").write_bytes(b"x"*len("noble-security.InRelease"))
                with self.assertRaisesRegex(ValueError,"metadata hash mismatch"):
                    check(folder,graph,None,None,None,Path("/exact-debs"))

    def test_isolated_llvm_egl_gbm_dri_routes_and_shadow_refusal(self):
        with tempfile.TemporaryDirectory() as work:
            root=Path(work)
            llvm=S["LLVM"]
            gbm=f'{C["TRIPLE"]}/gbm/dri_gbm.so'
            dri=f'{C["TRIPLE"]}/dri/libdril_dri.so'
            rows=[]
            names=list(C["SONAMES"])
            for rel in (llvm,gbm,dri,*(f'{C["TRIPLE"]}/{n}' for n in names),
                        *(f'{C["TRIPLE"]}/libfixture-{i}.so' for i in range(18-len(names)))):
                p=root/rel
                p.parent.mkdir(parents=True,exist_ok=True)
                p.write_bytes(rel.encode())
                rows.append(dict(path=rel,soname=p.name,sha256=C["sha"](p),rpath=["$ORIGIN/../lib"] if rel==llvm else []))
            for alias in C["DRIVERS"]:
                (root/C["TRIPLE"]/"dri"/alias).symlink_to("libdril_dri.so")
            graph={"elf_bodies":rows}
            with patch.dict(C,verify_prefix=lambda p:self.assertEqual(p,root),
                            exported_symbols=lambda p:{"gbmint_get_backend"} if p==root/gbm else set()):
                self.assertIn("libLLVM.so.20.1",S["inspect_prefix"](root,graph))
                shadow=root/"usr/lib/lib"
                shadow.symlink_to("missing")
                with self.assertRaisesRegex(ValueError,"origin may shadow"):
                    S["inspect_prefix"](root,graph)
                shadow.unlink()
                with patch.dict(C,exported_symbols=lambda _:set()):
                    with self.assertRaisesRegex(ValueError,"GBM DRI backend"):
                        S["inspect_prefix"](root,graph)
                alias=root/C["TRIPLE"]/"dri"/next(iter(C["DRIVERS"]))
                alias.unlink()
                (alias.parent/"not-enrolled.so").write_bytes(b"bad")
                alias.symlink_to("not-enrolled.so")
                with self.assertRaisesRegex(ValueError,"DRI alias not in"):
                    S["inspect_prefix"](root,graph)
                (root/llvm).write_bytes(b"wrong")
                with self.assertRaisesRegex(ValueError,"wrong additive ELF body"):
                    S["inspect_prefix"](root,graph)

    def test_exact_noble_seat_paths_do_not_fall_back_to_usr_bin(self):
        with tempfile.TemporaryDirectory() as work:
            prefix=Path(work)
            wrong=prefix/"usr/bin/seatd"
            wanted=prefix/"usr/sbin/seatd"
            library=prefix/C["TRIPLE"]/"libseat.so.1"
            for p in (wrong,wanted,library):
                p.parent.mkdir(parents=True,exist_ok=True)
            wrong.touch()
            library.touch()
            with self.assertRaises(FileNotFoundError):
                S["seat_runtime_roles"](prefix)
            wanted.symlink_to("../bin/seatd")
            with self.assertRaisesRegex(ValueError,"unexpected exact Noble seat payload role"):
                S["seat_runtime_roles"](prefix)
            wanted.unlink()
            wanted.touch()
            self.assertEqual(S["seat_runtime_roles"](prefix),(wanted,library))

    def test_static_readelf_of_existing_program_never_executes_it(self):
        receipt=S["static_role"](Path("/usr/bin/true"),elf_program=True)
        self.assertIn("libc.so.6",receipt["needed"])
        self.assertEqual(len(receipt["sha256"]),64)
        with self.assertRaisesRegex(ValueError,"wrong helper/seat static loader role"):
            S["static_role"](Path("/usr/bin/true"),elf_program=False)

    def test_prerequisite_pins_refuse_drift_and_symlink(self):
        with tempfile.TemporaryDirectory() as work:
            p=Path(work)/"receipt"
            p.write_text("{}")
            actual=C["sha"](p)
            self.assertEqual(S["pinned_json"](p,actual),{})
            with self.assertRaisesRegex(ValueError,"unexpected exact prerequisite"):
                S["pinned_json"](p,S["STATIC"])
            linked=Path(work)/"link"
            linked.symlink_to(p)
            with self.assertRaisesRegex(ValueError,"not regular"):
                S["pinned_json"](linked,actual)


if __name__=="__main__":
    unittest.main()
