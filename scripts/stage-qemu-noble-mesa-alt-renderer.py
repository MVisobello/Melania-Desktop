"""Prepare the exact .5 additive seed; no target or image execution."""
import argparse
import json
import os
from pathlib import Path
import re
import runpy
import stat
import subprocess
import tempfile

HERE = Path(__file__).parent
ALT = runpy.run_path(str(HERE/"check-qemu-noble-mesa-20261209-alt.py"))
BC = runpy.run_path(str(HERE/"inventory-qemu-noble-mesa-base-closure.py"))
C, NEED = ALT["C"], ALT["C"]["need"]
STATIC = "f7efd84a7d78b40f1dd58d6b4bd8229cc13bdf0899a6eaded81342d917fd7757"
BASE = "dad3d9adaaa47fb8f41068e812d3fb8ed7cc6380efaf06dc8ab1913e6beab14d"
ORIGIN = "770b25b24a0ba185e3f49a19b98ea857ef6b5178c2df4f119f3386d068deef43"
FIXTURE_TREE = "670e4a0b7c1bf7f83db0435424b0c68e8718626a"
SECURITY = {"release_size":126127,
            "release_sha256":"ce768286838a65ef294721e33c4e07173de80082074bc97e7cd9c03555735e2b",
            "index_size":1309512,
            "index_sha256":"eab0e7802a18f6c0edd29e933f39479023f9295b4673f89d274c8078852c4b38"}
LLVM = f'{C["TRIPLE"]}/libLLVM.so.20.1'
SEAT = {
    "seatd.deb": "63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a",
    "libseat1.deb": "d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f",
}


def pinned_json(path, digest):
    NEED(0 < ALT["fixed_file"](path).stat().st_size <= 256*1024 and C["sha"](path)==digest,
         "unexpected exact prerequisite artifact member")
    return json.loads(path.read_text())


def authenticate_retained_metadata(metadata, graph, keyring, cloud_keyring, home, packages=None):
    original=ALT["load_lock"](ALT["LOCK"])
    NEED(metadata.is_dir() and not metadata.is_symlink(), "wrong retained fixture directory")
    declaration=pinned_json(metadata/"ORIGIN.json",ORIGIN)
    identity=graph["exact_signed_metadata_identity"]
    NEED(graph["fixture_origin_sha256"]==ORIGIN and graph["fixture_tree"]==FIXTURE_TREE
         and identity["frozen_original_lock_sha256"]==ALT["LOCK_SHA256"]
         and identity["original_security_pins"]==original["metadata"]["noble-security"]
         and identity["candidate_security_pins"]==SECURITY
         and identity["security_signed_date_utc"]=="2026-12-09T07:33:03Z"
         and identity["exact_package_tuples"]==20 and identity["exact_tuple_bytes"]==41987966,
         "unexpected signed fixture identity in static graph")
    files=declaration["files"]
    archived=identity["archived_public_metadata"]
    NEED(len(files)==9 and files.keys()==archived.keys() and
         {p.name for p in metadata.iterdir()}==files.keys()|{"ORIGIN.json"},
         "unexpected retained fixture members")
    for n,r in files.items():
        NEED((r["size"],r["sha256"])==(archived[n]["size"],archived[n]["sha256"]),
             "retained metadata provenance differs from exact static evidence")
        source=ALT["fixed_file"](metadata/n,r["size"])
        NEED(C["sha"](source)==r["sha256"], f"{n}: retained signed metadata hash mismatch")

    # The original lock's complete package set and the other pockets never
    # change. The sole substitution is the already archived fixed envelope,
    # independently reauthenticated below against today's input bytes.
    candidate={**original,"metadata":{**original["metadata"],"noble-security":dict(SECURITY)}}
    cloud=C["verify_cloud_manifest"](metadata,cloud_keyring,home)
    tables,counts=ALT["signed_rows"](candidate,metadata,keyring,home)
    count=ALT["verify_cohort"](candidate,tables,cloud,packages)
    NEED(count==20 and counts==identity["signed_index_rows"], "wrong authenticated retained cohort")
    return candidate


def proof_pair(static, base):
    obs=base["read_only_observation"]
    NEED(static["original_lock_sha256"]==ALT["LOCK_SHA256"] and static["verified_package_count"]==20
         and static["verified_package_bytes"]==41987966 and static["package_content_executed"] is False
         and static["target_guest_ran"] is False, "wrong additive static evidence")
    NEED(base["image_before_sha256"]==base["image_after_sha256"]==C["IMAGE"]
         and base["signed_manifest_sha256"]==C["MANIFEST"]
         and base["installed_manifest_exact"] is True and base["target_guest_ran"] is False
         and obs["pinned_additive_static_graph_sha256"]==STATIC and obs["no_elf_execution"] is True
         and obs["static_transitive_base_version_closure_verified"] is True, "wrong base static evidence")
    providers={r["soname"]:r for r in obs["static_base_providers"]}
    NEED(len(providers)==24 and len(obs["edges"])==47, "wrong proven base cohort")
    for n,versions in static["external_sonames_and_version_needs"].items():
        NEED(n in providers and set(versions)<=set(providers[n]["present_definitions"]),
             "static requirements differ from proven base")
    return providers


def inspect_prefix(prefix, graph):
    bodies=graph["elf_bodies"]
    NEED(len(bodies)==21 and len({r["path"] for r in bodies})==21, "wrong additive ELF body cohort")
    paths = {}
    for item in bodies:
        path=C["confined"](prefix,item["path"])
        NEED(path==prefix/item["path"] and C["sha"](path)==item["sha256"],
             "wrong additive ELF body or terminal")
        if item["soname"] is not None:
            NEED(item["soname"] not in paths, "ambiguous additive SONAME")
            paths[item["soname"]]=path
    NEED([(r["path"],r["rpath"]) for r in bodies if r["rpath"]]==[(LLVM,["$ORIGIN/../lib"])],
         "wrong exact LLVM origin rule")
    # LLVM is opened through the canonical triplet, hence $ORIGIN/../lib =
    # <additive prefix>/usr/lib/lib, not the host, seat or default guest root.
    ordinary=prefix/"usr/lib"
    unwanted=ordinary/"lib"
    NEED(ordinary.resolve(strict=True)==ordinary and not unwanted.exists() and not unwanted.is_symlink(),
         "LLVM origin may shadow a verified provider")
    C["verify_prefix"](prefix)  # static architecture/SONAME/export/vendor checks only
    gbm = C["confined"](prefix,f'{C["TRIPLE"]}/gbm/dri_gbm.so')
    NEED(gbm==prefix/C["TRIPLE"]/"gbm/dri_gbm.so" and
         "gbmint_get_backend" in C["exported_symbols"](gbm), "wrong isolated GBM DRI backend")
    admitted=set(prefix/r["path"] for r in bodies)
    NEED(gbm in admitted, "GBM DRI backend not in the signed static body graph")
    for name in C["SONAMES"]:
        NEED(C["confined"](prefix,f'{C["TRIPLE"]}/{name}')==paths.get(name),
             "GLVND/GBM SONAME alias not in the signed static body graph")
    for name in C["DRIVERS"]:
        target=C["confined"](prefix,f'{C["TRIPLE"]}/dri/{name}')
        NEED(target in admitted, "DRI alias not in the signed static body graph")
    return paths


def static_role(path, *, elf_program, soname=None):
    raw=subprocess.run(["/usr/bin/readelf","--wide","-h","-l","-d","-V",str(path)],check=True,
                       capture_output=True,text=True,timeout=12,env={"LANG":"C","LC_ALL":"C","PATH":"/usr/bin:/bin"}).stdout
    NEED(re.search(r"^\s*Class:\s+ELF64$",raw,re.M) and "little endian" in raw
         and re.search(r"^\s*Machine:\s+Advanced Micro Devices X86-64$",raw,re.M), "wrong helper/seat ELF ABI")
    interpreters=re.findall(r"Requesting program interpreter: ([^\]]+)",raw)
    names=re.findall(r"\(SONAME\)\s+Library soname: \[([^\]]+)\]",raw)
    NEED(interpreters==(["/lib64/ld-linux-x86-64.so.2"] if elf_program else []) and
         names==([soname] if soname else []), "wrong helper/seat static loader role")
    return {"sha256":C["sha"](path),**BC["dynamic"](raw)}


def seat_runtime_roles(prefix):
    daemon=prefix/"usr/sbin/seatd"
    library=prefix/C["TRIPLE"]/"libseat.so.1"
    NEED(C["confined"](prefix,"usr/sbin/seatd")==daemon and
         C["confined"](prefix,f'{C["TRIPLE"]}/libseat.so.1')==library,
         "unexpected exact Noble seat payload role")
    return daemon,library


def seat_and_helper(scratch, seat, helper):
    NEED(stat.S_ISREG(helper.lstat().st_mode) and helper.stat().st_size<=2*1024**2, "wrong isolated helper file")
    files=[]
    for name,digest in SEAT.items():
        path=ALT["fixed_file"](seat/name)
        NEED(0<path.stat().st_size<=128*1024 and C["sha"](path)==digest,"wrong isolated seat archive")
        files.append(path)
    prefix=scratch/"seat"
    C["extract_archive_files"](files,prefix)
    seatd,api=seat_runtime_roles(prefix)
    result={"renderer_helper":static_role(helper,elf_program=True),
            "seatd":static_role(seatd,elf_program=True),"libseat":static_role(api,elf_program=False,soname="libseat.so.1")}
    NEED(set(result["renderer_helper"]["needed"])=={"libdrm.so.2","libseat.so.1","libgbm.so.1","libEGL.so.1",
                                                    "libGLESv2.so.2","libc.so.6"},
         "renderer helper was not linked to the exact direct probe cohort")
    return result


def main():
    os.umask(0o077)
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("metadata","packages","keyring","cloud-keyring","gpg-home","static-graph",
                 "base-closure","seat","helper","bundle"):
        parser.add_argument("--"+name,type=Path,required=True)
    a=parser.parse_args()
    graph,base=pinned_json(a.static_graph,STATIC),pinned_json(a.base_closure,BASE)
    providers=proof_pair(graph,base)
    plan=authenticate_retained_metadata(a.metadata,graph,a.keyring,a.cloud_keyring,a.gpg_home,a.packages)
    archives=[a.packages/Path(r["path"]).name for r in plan["packages"]]
    with tempfile.TemporaryDirectory(prefix="melania-alt-seed-") as work:
        scratch=Path(work)
        staged=scratch/"additive"
        C["extract_archive_files"](archives,staged)
        additive=inspect_prefix(staged,graph)
        helper=seat_and_helper(scratch,a.seat,a.helper)
        outside=sorted({n for r in helper.values() for n in r["needed"]}-
                       additive.keys()-providers.keys()-{"libseat.so.1"})
        C["write_bundle"](a.bundle,archives)
    print(json.dumps({"profile":plan["profile"],"profile_sha256":ALT["LOCK_SHA256"],
                      "static_graph_sha256":STATIC,"base_closure_sha256":BASE,
                      "bundle_sha256":C["sha"](a.bundle),"helper_seat_static_only":helper,
                      "helper_seat_immediate_outside_mesa_graph":outside,
                      "llvm_origin_shadow_absent":True,"actual_loader_preflight_passed":False,
                      "target_guest_ran":False},sort_keys=True))


if __name__=="__main__":
    main()
