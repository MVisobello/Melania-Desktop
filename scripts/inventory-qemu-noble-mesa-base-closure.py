"""Static bounded base DT_NEEDED closure; not loader, helper, seat or runtime ABI evidence."""
import argparse
import json
from pathlib import Path
import re
import runpy

V = runpy.run_path(str(Path(__file__).with_name("inventory-qemu-noble-mesa-immediate-elf.py")))
NEED, C, LOADER = V["NEED"], V["C"], V["LOADER"]
# Exact owner/version ceiling, from the independently pinned base_abi_packages in
# eb6dfa424c0a72c3126d65b9b6a7058b30621352 (not an ambient package lookup).
EXTRA = {
    "libbsd.so.0": ("libbsd0", "0.12.1-1build1.1"),
    "libcrypt.so.1": ("libcrypt1", "1:4.4.36-4build1"),
    "libicuuc.so.74": ("libicu74", "74.2-1ubuntu3.1"),
    "libicudata.so.74": ("libicu74", "74.2-1ubuntu3.1"),
    "liblzma.so.5": ("liblzma5", "5.6.1+really5.4.5-1ubuntu0.3"),
    "libmd.so.0": ("libmd0", "1.1.0-2build1.1"),
    "libtinfo.so.6": ("libtinfo6", "6.4+20240113-1ubuntu2.2"),
    "libXau.so.6": ("libxau6", "1:1.0.9-1build6"),
    "libXdmcp.so.6": ("libxdmcp6", "1:1.1.3-0ubuntu6"),
    **{s: ("libc6", "2.39-0ubuntu8.9") for s in ("libpthread.so.0", "libdl.so.2", "librt.so.1")},
}
NAME = r"[A-Za-z0-9][A-Za-z0-9._+~-]{0,127}"
FORBIDDEN = {"RPATH", "RUNPATH", "FILTER", "AUXILIARY", "AUDIT", "DEPAUDIT",
             "CONFIG", "USED", "POSFLAG_1", "FEATURE_1"}


def dynamic(info):
    tags = re.findall(r"^\s*0x[0-9a-f]+\s+\(([^)]+)\)\s+(.*)$", info, re.M)
    NEED(not FORBIDDEN.intersection(t for t, _ in tags), "unapproved base ELF dynamic search/delegation")
    needed = []
    for tag, value in tags:
        if tag == "NEEDED":
            m = re.fullmatch(r"Shared library: \[(" + NAME + r")\]", value.strip())
            NEED(m and m[1] not in needed, "invalid, ambient or repeated DT_NEEDED")
            needed.append(m[1])
    NEED(len(needed) <= 28, "base ELF DT_NEEDED count exceeds ceiling")
    lines = info.splitlines()
    headers = [i for i, line in enumerate(lines) if line.startswith("Version needs section ")]
    NEED(len(headers) <= 1, "duplicate GNU version requirements section")
    versions = {}
    if headers:
        start = headers[0]
        head = re.fullmatch(r"Version needs section '\.gnu\.version_r' contains ([0-9]+) entr(?:y|ies):", lines[start])
        NEED(head and 0 < int(head[1]) <= len(needed), "unexpected GNU version needs header")
        rest = lines[start + 1:]
        NEED(rest and re.fullmatch(r" Addr: 0x[0-9a-f]+\s+Offset: 0x[0-9a-f]+\s+Link: [0-9]+ \(\.dynstr\)", rest[0]),
             "unexpected GNU version needs location")
        rest = rest[1:]
        while rest and rest[0].strip():
            row = re.fullmatch(r"\s*(?:0x)?[0-9a-f]+: Version: 1\s+File: (" + NAME + r")\s+Cnt: ([0-9]+)", rest.pop(0))
            NEED(row and row[1] in needed and row[1] not in versions and 0 < int(row[2]) <= 512,
                 "unbound or duplicate GNU dependency record")
            names = []
            for _ in range(int(row[2])):
                item = re.fullmatch(r"\s*(?:0x)?[0-9a-f]+:\s+Name: (" + NAME +
                                    r")\s+Flags: none\s+Version: [0-9]+", rest.pop(0)) if rest else None
                NEED(item and item[1] not in names, "malformed or unsupported GNU version requirement")
                names.append(item[1])
            versions[row[1]] = sorted(names)
        NEED(len(versions) == int(head[1]) and all(not row.strip() for row in rest),
             "incomplete or trailing GNU version needs evidence")
    pointers = [v for t,v in tags if t=="VERNEED"]
    counts = [v for t,v in tags if t=="VERNEEDNUM"]
    NEED(len(headers)==len(pointers)==len(counts) and
         (not headers or counts[0].strip()==str(len(versions))), "missing or unlinked GNU needs section")
    return {"needed": needed, "version_needs": versions}


def optional_present(command, guestfish):
    """Fixed-path presence discovery only; admission uses the guarded extractor."""
    paths = {name: f'{V["TRIPLE"]}/{name}' for name in sorted(EXTRA)}
    ops = [[op,path] for path in paths.values() for op in ("is-symlink","exists")]
    values = V["batch"](command, guestfish, ops).splitlines()
    NEED(len(values)==2*len(paths) and all(v in ("true","false") for v in values),
         "unexpected optional guestfish boolean transcript")
    # Keep dangling symlinks in scope so they fail the existing lineage checks,
    # rather than silently treating a substituted link as an absent candidate.
    return {name for i,name in enumerate(paths) if "true" in values[2*i:2*i+2]}


def observe(roles, *args):
    initial = roles["providers"]
    extras = optional_present(*args[:2])
    scope = {**initial, **{n: dict(owner=EXTRA[n][0], version=EXTRA[n][1], required_versions=[])
                           for n in sorted(extras)}}
    # Exactly one guarded extraction for the fixed, present ceiling. This
    # deduplicates all dpkg lists, lineage stats/links and exports in one pass
    # instead of paying a full TCG appliance startup for each wave of each.
    result = V["observe"]({**roles, "providers":scope}, *args,
                          fact=lambda p,n,w: V["elf_fact"](p,n,w,include_dynamic=dynamic),
                          cap=V["TOTAL_CAP"])
    facts = result["immediate_base_providers"]
    all_providers = {p["soname"]:p for p in facts}
    NEED(len(facts)==len(scope) and all_providers.keys()==scope.keys(),
         "missing, extraneous or duplicate ELF provider witness")
    observed, edges, queue = {}, [], sorted(initial)
    while queue:
        n = queue.pop()
        if n in observed:
            continue
        item = observed[n] = all_providers[n]
        for dep in item["needed"]:
            NEED(dep in initial or dep in EXTRA, f"outside exact Noble base SONAME ceiling: {dep}")
            NEED(dep in all_providers, f"missing reachable Noble base provider: {dep}")
            needs = item["version_needs"].get(dep, [])
            NEED(set(needs)<=set(all_providers[dep]["present_definitions"]), f"{n}: missing required {dep} version")
            edges.append({"from":n,"to":dep,"required_definitions":needs})
            if dep not in observed:
                queue.append(dep)
    return {"static_base_providers":[observed[n] for n in sorted(observed)],
            "edges":sorted(edges,key=lambda e:(e["from"],e["to"])),"immediate_roots":sorted(initial),
            "interpreter_chain":result["interpreter_chain"],
            "pinned_additive_static_graph_sha256":roles["static_additive_graph_sha256"],
            "pinned_inventory_receipt_sha256":roles["base_inventory_receipt_sha256"],
            "static_transitive_base_version_closure_verified":True,
            "additive_rpath_route_verified":False,"helper_or_seat_closure_verified":False,
            "runtime_loader_resolution_verified":False,"no_elf_execution":True}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    for name in ("image","metadata","cloud-keyring","gpg-home","appliance-kernel"):
        parser.add_argument("--"+name,type=Path,required=True)
    parser.add_argument("--appliance-release",required=True)
    parser.add_argument("--appliance-sha256",required=True)
    a = parser.parse_args()
    base = C["verify_cloud_manifest"](a.metadata,a.cloud_keyring,a.gpg_home)
    roles = V["locked_roles"]()
    data = V["BASE"]["inventory"](a.image,base,appliance=(a.appliance_kernel,a.appliance_release,a.appliance_sha256),
                                 observe=lambda *args: observe(roles,*args))
    print(json.dumps({"scope":"exact Noble x86_64 static base ELF closure only",
                      "signed_manifest_sha256":C["MANIFEST"],"role_lock_sha256":V["ROLE_LOCK_SHA"],**data},
                     sort_keys=True))


if __name__=="__main__":
    main()
