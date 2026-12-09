"""Static bounded seat-only extension of the signed pinned Noble base graph."""
import argparse
import json
from pathlib import Path
import runpy

SRC=Path(__file__).parent
M=runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-base-closure.py"))
V,C,NEED,LOADER=M["V"],M["C"],M["NEED"],M["LOADER"]
BASE_CLOSURE_SHA="dad3d9adaaa47fb8f41068e812d3fb8ed7cc6380efaf06dc8ab1913e6beab14d"
# Versions from the reauthenticated exact Canonical image's Noble manifest.
EXTRA={
  "libsystemd.so.0":("libsystemd0","255.4-1ubuntu8.18"),
  "libcap.so.2":("libcap2","1:2.66-5ubuntu2.4"),
  "libgcrypt.so.20":("libgcrypt20","1.10.3-2ubuntu0.2"),
  "libgpg-error.so.0":("libgpg-error0","1.47-3build2.1"),
  "liblz4.so.1":("liblz4-1","1.9.4-1build1.1"),
}
ROOT="libsystemd.so.0"
VERSIONS=("LIBSYSTEMD_209","LIBSYSTEMD_213","LIBSYSTEMD_221","LIBSYSTEMD_237","LIBSYSTEMD_238")


def reachable(base, seat):
    NEED(not set(seat)&set(base) and set(seat)<=EXTRA.keys() and ROOT in seat,
         "wrong seat-only base provider ceiling")
    known={**base,**seat}
    found=set()
    pending=[ROOT]
    while pending:
        n=pending.pop()
        if n in found:
            continue
        found.add(n)
        r=known[n]
        for dep in r["needed"]:
            NEED(dep in known, "unproved systemd loader dependency: "+dep)
            NEED(set(r["version_needs"].get(dep,[]))<=set(known[dep]["present_definitions"]),
                 "unproved systemd GNU version edge")
            pending.append(dep)
    return {n:seat[n] for n in sorted(found&seat.keys())}


def seat_observer(base, *args):
    original=V["locked_roles"]()
    scope={LOADER:original["providers"][LOADER],**{
        n:{"owner":p,"version":v,"required_versions":list(VERSIONS) if n==ROOT else []}
        for n,(p,v) in EXTRA.items()}}
    result=V["observe"]({**original,"providers":scope},*args,
                        fact=lambda p,n,v:V["elf_fact"](p,n,v,include_dynamic=M["dynamic"]),
                        cap=32*1024*1024)
    facts={r["soname"]:r for r in result["immediate_base_providers"]}
    NEED(len(result["immediate_base_providers"])==len(facts) and facts.keys()==scope.keys(),
         "incomplete exact seat role cohort")
    NEED(all(facts[LOADER][k]==base[LOADER][k] for k in ("path","sha256","owner","owner_version")),
         "seat audit loader is not the previously verified immutable loader")
    del facts[LOADER]
    return {"seat_base_providers":reachable(base,facts),"source_base_closure_sha256":BASE_CLOSURE_SHA,
            "no_elf_execution":True,"target_guest_ran":False}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("image","metadata","cloud-keyring","gpg-home","appliance-kernel","base-closure"):
        parser.add_argument("--"+name,type=Path,required=True)
    parser.add_argument("--appliance-release",required=True)
    parser.add_argument("--appliance-sha256",required=True)
    a=parser.parse_args()
    NEED(a.base_closure.is_file() and not a.base_closure.is_symlink() and
         a.base_closure.stat().st_size<=256*1024 and C["sha"](a.base_closure)==BASE_CLOSURE_SHA,
         "wrong immutable-base proof")
    original=json.loads(a.base_closure.read_text())
    manifest=C["verify_cloud_manifest"](a.metadata,a.cloud_keyring,a.gpg_home)
    NEED(original["image_after_sha256"]==C["IMAGE"] and original["signed_manifest_sha256"]==C["MANIFEST"]
         and all(manifest.get(p)==v for p,v in EXTRA.values()), "unverified exact seat package origin")
    base={r["soname"]:r for r in original["read_only_observation"]["static_base_providers"]}
    evidence=V["BASE"]["inventory"](a.image,manifest,
        appliance=(a.appliance_kernel,a.appliance_release,a.appliance_sha256),
        observe=lambda *args:seat_observer(base,*args))
    print(json.dumps({"scope":"read-only Noble seat dependency extension",
                      "signed_manifest_sha256":C["MANIFEST"],**evidence},sort_keys=True))


if __name__=="__main__":
    main()
