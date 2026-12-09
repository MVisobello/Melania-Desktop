"""Build exact per-root loader graph from separately verified artifacts, without launch."""
import argparse
import json
from pathlib import Path
import runpy

SRC=Path(__file__).parent
G=runpy.run_path(str(SRC/"qemu-noble-alt-loader-only-guest.py"))
S=runpy.run_path(str(SRC/"stage-qemu-noble-mesa-alt-renderer.py"))
N=runpy.run_path(str(SRC/"inventory-qemu-noble-loader-seat-closure.py"))
C,NEED=S["C"],S["NEED"]
PAYLOAD,LOADER=G["PAYLOAD"],G["LOADER"]


def graph_closure(entry,table):
    found=set()
    todo=list(entry["needed"])
    while todo:
        n=todo.pop()
        if n in found:
            continue
        NEED(n in table,"unproved loader dependency: "+n)
        found.add(n)
        todo.extend(table[n]["needed"])
    return sorted(found)


def policy(static,base,seat,seed,refs,helper):
    audited=S["proof_pair"](static,base)
    NEED(seat["image_before_sha256"]==seat["image_after_sha256"]==C["IMAGE"]
         and seat["signed_manifest_sha256"]==C["MANIFEST"]
         and seat["dpkg_status_sha256"]==base["dpkg_status_sha256"]
         and seat["installed_manifest_exact"] is True and seat["target_guest_ran"] is False,
         "wrong seat-only base image receipt")
    extra=seat["read_only_observation"]
    extra_p=extra["seat_base_providers"]
    NEED(extra["source_base_closure_sha256"]==S["BASE"] and extra["no_elf_execution"] is True
         and N["reachable"](audited,extra_p)==extra_p,"unproven seat-only provider set")
    known={n:{**r,"source":"base"} for n,r in {**audited,**extra_p}.items()}
    prefix=refs/"mesa"
    staged=S["inspect_prefix"](prefix,static)
    for r in static["elf_bodies"]:
        n=r["soname"]
        if n is not None and (prefix/r["path"]).parent==prefix/C["TRIPLE"]:
            NEED(n not in known and staged[n]==prefix/r["path"],"additive SONAME shadows immutable base")
            known[n]={**r,"path":str(PAYLOAD/"mesa"/r["path"]),"source":"mesa"}
    published=seed["helper_seat_static_only"]
    local={p:S["static_role"](f,elf_program=e,soname=n) for p,f,e,n in (
        ("renderer_helper",helper,True,None),
        ("seatd",refs/"seat/usr/sbin/seatd",True,None),
        ("libseat",refs/"seat"/C["TRIPLE"]/"libseat.so.1",False,"libseat.so.1"))}
    NEED(local==published and G["HEX"].fullmatch(seed["bundle_sha256"]),
         "incorrect staged helper/seat evidence")
    known["libseat.so.1"]={**local["libseat"],"path":str(G["SEAT_PREFIX"]/"libseat.so.1"),"source":"seat"}
    bodies={r["path"]:r for r in static["elf_bodies"]}
    out={}
    for role,entry in G["ROOT_PATHS"].items():
        if role=="helper":
            terminal,r=entry,local["renderer_helper"]
        elif role in {"seatd","libseat"}:
            terminal,r=entry,local[role]
        else:
            local_path=(refs/entry.relative_to(PAYLOAD)).resolve(strict=True)
            rel=str(local_path.relative_to(prefix))
            terminal,r=PAYLOAD/"mesa"/rel,bodies[rel]
        closure=graph_closure(r,known)
        NEED(LOADER in closure,"loader itself not proved in required cohort")
        out[role]={"terminal":str(terminal),"sha256":r["sha256"],"needed_closure":closure}
    return {"scope":"noble-alt-loader-only","roots":out,"bundle_sha256":seed["bundle_sha256"],
            "providers":{n:{k:known[n][k] for k in ("path","sha256","source")}
                         for n in sorted({n for d in out.values() for n in d["needed_closure"]})}}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for n in ("static-graph","base-closure","seat-closure","seed","private-extracted","helper"):
        parser.add_argument("--"+n,type=Path,required=True)
    for n in ("seat-closure-sha","seed-sha"):
        parser.add_argument("--"+n,required=True)
    a=parser.parse_args()
    args=[S["pinned_json"](a.static_graph,S["STATIC"]),S["pinned_json"](a.base_closure,S["BASE"]),
          S["pinned_json"](a.seat_closure,a.seat_closure_sha), S["pinned_json"](a.seed,a.seed_sha),
          a.private_extracted.resolve(strict=True),a.helper]
    print(json.dumps(policy(*args),sort_keys=True))


if __name__=="__main__":
    main()
