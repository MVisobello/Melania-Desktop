"""Static read-only evidence for the 16 immediate pinned Noble image ELF roles."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import runpy
import stat
import subprocess

SRC = Path(__file__).parent
BASE = runpy.run_path(str(SRC/"inventory-qemu-noble-mesa-base.py"))
NEED, C = BASE["need"], BASE["C"]
ROLE_LOCK = SRC.parent/"docs/NATIVE-QEMU-NOBLE-MESA-BASE-IMMEDIATE-ELF.json"
ROLE_LOCK_SHA = "840a991b3805674405fc03f5d720ddb19809962b1f49c5d31b80194169f0cec2"
TRIPLE = "/usr/lib/x86_64-linux-gnu"
LOADER = "ld-linux-x86-64.so.2"
OWNER_DIR = "/var/lib/dpkg/info"
MAX_LINKS = 3
FILE_CAP = 64*1024**2
TOTAL_CAP = 96*1024**2
LIST_CAP = 512*1024
TOKEN = re.compile(r"[A-Za-z0-9][A-Za-z0-9._+~-]*")


def locked_roles():
    NEED(C["sha"](ROLE_LOCK)==ROLE_LOCK_SHA,"unexpected exact immediate provider role lock")
    return json.loads(ROLE_LOCK.read_text())


def batch(command, guestfish, operations):
    args=[]
    for op in operations:
        if args:
            args.append(":")
        args.extend(op)
    return command(guestfish+args) if args else ""


def framed(command, guestfish, op, paths):
    work = []
    for i,p in enumerate(paths):
        work.extend((["echo",f"MELANIA_ELF_{i:02}"],[op,p]))
    lines=batch(command,guestfish,work).splitlines()
    out, start={},0
    for i,p in enumerate(paths):
        NEED(start<len(lines) and lines[start]==f"MELANIA_ELF_{i:02}","invalid fixed guestfish role frame")
        start+=1
        end=start
        while end<len(lines) and not lines[end].startswith("MELANIA_ELF_"):
            end+=1
        out[p]=lines[start:end]
        start=end
    NEED(start==len(lines),"unexpected trailing guestfish role output")
    return out


def role_stats(command, guestfish, paths):
    result={}
    for path,lines in framed(command,guestfish,"lstatns",list(dict.fromkeys(paths))).items():
        fields=BASE["STATNS_FIELDS"]
        NEED(len(lines)==len(fields),"incomplete stock lstatns record")
        values={}
        for line,key in zip(lines,fields):
            label=key+": "
            raw=line[len(label):] if line.startswith(label) else ""
            NEED(re.fullmatch(r"(?:0|-?[1-9][0-9]{0,18})",raw),"invalid ordered stock lstatns role field")
            values[key]=int(raw)
            NEED(-(2**63)<=values[key]<2**63,"out-of-range stock lstatns role field")
        result[path]=values
    return result


def targets(command, guestfish, paths):
    result={}
    for path,lines in framed(command,guestfish,"readlink",list(dict.fromkeys(paths))).items():
        NEED(len(lines)==1 and 0<len(lines[0])<=192,"invalid guest link text")
        result[path]=lines[0]
    return result


def canonical(path):
    if path.startswith("/lib/"):
        path="/usr"+path
    elif path.startswith("/lib64/"):
        path="/usr"+path
    return path


def approved(path, soname):
    p=PurePosixPath(path)
    NEED(str(p)==path and TOKEN.fullmatch(p.name),"noncanonical guest library path")
    NEED(str(p.parent)==TRIPLE or path==f"/usr/lib64/{LOADER}" and soname==LOADER,
         "guest library role escaped approved root")
    return path


def link_target(path, target, soname):
    if target.startswith("/"):
        NEED("/.." not in target and "/./" not in target, "unsafe absolute guest link")
        return approved(canonical(target),soname)
    parent=str(PurePosixPath(path).parent)
    if TOKEN.fullmatch(target):
        return approved(f"{parent}/{target}",soname)
    if path==f"/usr/lib64/{LOADER}" and target==f"../lib/x86_64-linux-gnu/{LOADER}":
        return f"{TRIPLE}/{LOADER}"
    raise ValueError("relative guest library link escaped approved combination")


def assert_root(stats, device):
    NEED(all(s["st_dev"]==device and s["st_nlink"]>0 for s in stats.values()),
         "guest path is outside the single verified filesystem")


def owners_from_status(data, installed, roles):
    requested={r["owner"]:r["version"] for r in roles.values()}
    names={}
    for para in data.decode("utf-8").split("\n\n"):
        top={line.partition(":")[0]:line.partition(":")[2].strip()
             for line in para.splitlines() if not line.startswith((" ","\t")) and ":" in line}
        pkg=top.get("Package")
        if pkg not in requested or not top.get("Status","").endswith(" ok installed"):
            continue
        NEED(pkg not in names and installed.get(pkg)==(requested[pkg],"amd64") and
             top.get("Version")==requested[pkg] and top.get("Architecture")=="amd64","wrong exact installed provider")
        kind=top.get("Multi-Arch","no")
        NEED(kind in {"same","foreign","allowed","no"} and TOKEN.fullmatch(pkg),"unexpected provider owner metadata")
        names[pkg]=f"{OWNER_DIR}/{pkg}{':amd64' if kind=='same' else ''}.list"
    NEED(set(names)==set(requested),"missing exact installed provider")
    return names


def resolve(command, guestfish, requests, device):
    current={name:approved(path,name.split("@",1)[0]) for name,path in requests.items()}
    lineage={k:[] for k in current}
    done={}
    for turn in range(MAX_LINKS+1):
        info=role_stats(command,guestfish,list(current.values()))
        assert_root(info,device)
        links={}
        for role,path in current.items():
            item=info[path]
            if stat.S_ISLNK(item["st_mode"]):
                NEED(turn<MAX_LINKS and path not in [r["path"] for r in lineage[role]],"guest library link loop or limit")
                links[role]=path
            else:
                NEED(stat.S_ISREG(item["st_mode"]) and 0<item["st_size"]<=FILE_CAP and item["st_rdev"]==0,
                     "library terminal is not a bounded regular file")
                done[role]=(path,item["st_size"],lineage[role])
        if not links:
            return done
        t=targets(command,guestfish,list(links.values()))
        current={}
        for role,path in links.items():
            lineage[role].append({"path":path,"target":t[path]})
            current[role]=link_target(path,t[path],role.split("@",1)[0])
    raise ValueError("guest library resolution did not finish")


def staged_blobs(command, guestfish, work, files, prefix, cap):
    NEED(sum(files.values())<=cap,"total read-only guest export exceeds approved cap")
    host={p:work/f"{prefix}-{i:03}.dat" for i,p in enumerate(files)}
    NEED(not any(f.exists() or f.is_symlink() for f in host.values()),"host evidence stage is not fresh")
    output=batch(command,guestfish,[["download",guest,str(local)] for guest,local in host.items()])
    NEED(not output.strip(),"unexpected guest download output")
    for p,f in host.items():
        s=f.stat(follow_symlinks=False)
        NEED(stat.S_ISREG(s.st_mode) and s.st_nlink==1 and s.st_size==files[p],
             "host guest-download temporary role misbound")
    return host


def elf_fact(path, name, wanted, *, include_dynamic=None):
    info=subprocess.run(["/usr/bin/readelf","--wide","-h","-d","-V",str(path)],check=True,
                        text=True,capture_output=True,timeout=12,env={"LC_ALL":"C","PATH":"/usr/bin:/bin"}).stdout
    NEED(re.search(r"^\s*Class:\s+ELF64$",info,re.M) and "little endian" in info and
         re.search(r"^\s*Machine:\s+Advanced Micro Devices X86-64$",info,re.M) and
         re.search(r"^\s*Type:\s+DYN\b",info,re.M) and
         re.findall(r"\(SONAME\)\s+Library soname: \[([^\]]+)\]",info)==[name],
         "guest provider static ELF class or SONAME differs")
    defines=set()
    within=False
    for line in info.splitlines():
        if line.startswith("Version ") and "section " in line:
            within=line.startswith("Version definition section ")
        if within:
            match=re.search(r"\bName: (\S+)",line)
            if match:
                defines.add(match[1])
    NEED(set(wanted)<=defines,f"{name}: required direct version definition missing")
    dynamic = include_dynamic(info) if include_dynamic is not None else {}
    return {**dynamic, "size":path.stat().st_size,"sha256":C["sha"](path),
            "soname":name,"required_definitions":wanted,"present_definitions":sorted(defines)}


def observe(roles, command, guestfish, work, root, status, installed, *, fact=elf_fact, cap=TOTAL_CAP):
    NEED(root=="/dev/sda1" and hashlib.sha256(status).hexdigest()==roles["expected_dpkg_status_sha256"] and
         len(installed)==664,"status or inspected root differs from exact verified inventory")
    dirs=("/", "/usr", "/usr/lib", TRIPLE, "/usr/lib64", "/var","/var/lib","/var/lib/dpkg",OWNER_DIR)
    aliases={"/lib":"usr/lib","/lib64":"usr/lib64"}
    stats=role_stats(command,guestfish,[*dirs,*aliases])
    device=stats["/"]["st_dev"]
    assert_root(stats,device)
    NEED(all(stat.S_ISDIR(stats[d]["st_mode"]) for d in dirs) and
         all(stat.S_ISLNK(stats[d]["st_mode"]) for d in aliases),"not the fixed Noble usrmerge layout")
    NEED(all(raw in {aliases[p],"/"+aliases[p]} for p,raw in targets(command,guestfish,list(aliases)).items()),
         "not the fixed Noble usrmerge targets")
    provider=roles["providers"]
    listed=owners_from_status(status,installed,provider)
    listing_stats=role_stats(command,guestfish,list(listed.values()))
    assert_root(listing_stats,device)
    NEED(all(stat.S_ISREG(v["st_mode"]) and v["st_nlink"]==1 and 0<v["st_size"]<=LIST_CAP
             for v in listing_stats.values()),"invalid dpkg ownership list role")
    list_files=staged_blobs(command,guestfish,work,{k:v["st_size"] for k,v in listing_stats.items()},
                            "owners",len(listed)*LIST_CAP)
    paths={k:f"{TRIPLE}/{k}" for k in provider}
    paths[LOADER+"@interp"]=f"/usr/lib64/{LOADER}"
    resolved=resolve(command,guestfish,paths,device)
    NEED(resolved[LOADER][:2]==resolved[LOADER+"@interp"][:2],"interpreter alias does not identify the exact loader body")
    records=[]
    for name,r in provider.items():
        target,size,links=resolved[name]
        owned={canonical(p) for p in list_files[listed[r["owner"]]].read_text().splitlines() if p.startswith("/")}
        relevant={target,paths[name],*(link["path"] for link in links)}
        if name==LOADER:
            relevant|={paths[name+"@interp"],*(link["path"] for link in resolved[name+"@interp"][2])}
        NEED(relevant<=owned, f"{name}: exact installed dpkg owner list does not own all selected roles")
    bodies=staged_blobs(command,guestfish,work,{p:s for p,s,_ in resolved.values()},"elf",cap)
    for name,r in provider.items():
        p,_length,chain=resolved[name]
        records.append(dict(path=p,owner=r["owner"],owner_version=r["version"],link_chain=chain,
                            **fact(bodies[p],name,r["required_versions"])))
    return {"immediate_base_providers":records,"interpreter_chain":resolved[LOADER+"@interp"][2],
            "pinned_additive_static_graph_sha256":roles["static_additive_graph_sha256"],
            "pinned_inventory_receipt_sha256":roles["base_inventory_receipt_sha256"],
            "immediate_version_definitions_only":True,"transitive_provider_closure_verified":False,
            "helper_or_seat_closure_verified":False,"no_elf_execution":True}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    for name in ("image","metadata","cloud-keyring","gpg-home","appliance-kernel"):
        parser.add_argument("--"+name,type=Path,required=True)
    parser.add_argument("--appliance-release",required=True)
    parser.add_argument("--appliance-sha256",required=True)
    a=parser.parse_args()
    base=C["verify_cloud_manifest"](a.metadata,a.cloud_keyring,a.gpg_home)
    roles=locked_roles()
    report=BASE["inventory"](a.image,base,appliance=(a.appliance_kernel,a.appliance_release,a.appliance_sha256),
                             observe=lambda *args:observe(roles,*args))
    print(json.dumps({"scope":"exact Noble x86_64 sixteen immediate ELF providers only",
                      "role_lock_sha256":ROLE_LOCK_SHA, "signed_manifest_sha256":C["MANIFEST"], **report},sort_keys=True))


if __name__=="__main__":
    main()
