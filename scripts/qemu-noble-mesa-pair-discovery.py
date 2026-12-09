"""One-shot discovery of public signed Noble update/security metadata, never a package/VM stage."""
import argparse
from concurrent.futures import ThreadPoolExecutor
from datetime import datetime, timedelta, timezone
from email.utils import parsedate_to_datetime
import hashlib
import json
import lzma
from pathlib import Path
import re
import runpy
import subprocess
import tempfile
import time

FIXED = runpy.run_path(str(Path(__file__).with_name("qemu-noble-mesa-security-sidecar.py")))
ALT = FIXED["ALT"]
C = FIXED["C"]
NEED = C["need"]
PROFILE = "noble-mesa-pair-discovery-20261209-only"
DISCOVERY_ROOTS = {
    "noble-updates":"https://archive.ubuntu.com/ubuntu/dists/noble-updates",
    "noble-security":"https://security.ubuntu.com/ubuntu/dists/noble-security",
}
INDEX_PATH = "main/binary-amd64/Packages.xz"
WINDOW_FROM = datetime(2026,12,9,tzinfo=timezone.utc)
WINDOW_UNTIL = WINDOW_FROM+timedelta(days=1)
RELEASE_CAP = 256*1024
INDEX_CAP = 2*1024**2
INDEX_CLEAR_CAP = 32*1024**2
TRANSPORT_SECONDS = 130
KEY = C["KEY"]


def field(lines, name, optional=False):
    found=[line[len(name)+2:] for line in lines if line.startswith(name+": ")]
    same=[line for line in lines if line.startswith(name+":")]
    NEED(len(found)==len(same) and (len(found)==1 or optional and not found),
         f"missing, malformed or duplicate signed {name}")
    return found[0] if found else None


def signed_date(value):
    NEED(value and re.fullmatch(r"[A-Za-z]{3}, [0-9]{1,2} [A-Za-z]{3} [0-9]{4} +[0-9]{1,2}:[0-9]{2}:[0-9]{2} UTC",value),
         "signed date must name UTC explicitly")
    return parsedate_to_datetime(value)


def scope_signed_release(pocket, clear, signature_utc, now):
    NEED(pocket in DISCOVERY_ROOTS, "not an approved discovery pocket")
    NEED(0 < len(clear.encode("utf-8")) <= RELEASE_CAP, "signed Release cleartext out of bounds")
    lines=clear.splitlines()
    for key,want in {"Suite":pocket,"Codename":"noble","Origin":"Ubuntu","Label":"Ubuntu","Acquire-By-Hash":"yes"}.items():
        NEED(field(lines,key)==want,f"wrong signed {key} for {pocket}")
    arches=field(lines,"Architectures").split()
    NEED("amd64" in arches and len(arches)==len(set(arches)) and
         set(arches)<={"amd64","arm64","armhf","i386","ppc64el","riscv64","s390x","all"},
         "unreviewed signed architecture policy")
    parts=field(lines,"Components").split()
    NEED("main" in parts and len(parts)==len(set(parts)) and set(parts)<={"main","restricted","universe","multiverse"},
         "unreviewed signed component policy")
    date=signed_date(field(lines,"Date"))
    NEED(WINDOW_FROM <= date <= signature_utc < WINDOW_UNTIL and
         signature_utc-date <= timedelta(minutes=15) and
         signature_utc <= now+timedelta(minutes=5) and now-date <= timedelta(hours=36),
         "signature/release outside the exact fresh Dec 9 UTC aperture")
    expires=field(lines,"Valid-Until",optional=True)
    if expires is not None:
        end=signed_date(expires)
        NEED(date < end and now < end <= date+timedelta(days=15), "signed Release is expired or has invalid expiry")
    sections=[i for i,line in enumerate(lines) if line.startswith("SHA256:")]
    NEED(len(sections)==1 and lines[sections[0]]=="SHA256:", "missing or ambiguous signed SHA256 section")
    candidates=[]
    for line in lines[sections[0]+1:]:
        if not line.startswith(" "):
            break
        pieces=line.split()
        if pieces and pieces[-1]==INDEX_PATH:
            candidates.append(pieces)
    NEED(len(candidates)==1 and len(candidates[0])==3, "missing or ambiguous exact signed main amd64 index")
    digest,size,_=candidates[0]
    NEED(re.fullmatch(r"[a-f0-9]{64}",digest) and re.fullmatch(r"[1-9][0-9]{0,6}",size) and int(size)<=INDEX_CAP,
         "unbounded or malformed exact signed main amd64 index")
    return {"index_sha256":digest,"index_size":int(size)},date.isoformat(),expires


def discover_release(pocket, path, archive_key, home, *, now=None):
    NEED(pocket in DISCOVERY_ROOTS and path.name == pocket+".InRelease", "wrong envelope file role")
    info=ALT["fixed_file"](path).stat()
    NEED(0 < info.st_size <= RELEASE_CAP, "discovered public Release outside size limit")
    opts=["gpg","--no-options","--batch","--homedir",str(home),"--no-default-keyring","--keyring",str(archive_key)]
    status=C["run"](opts+["--status-fd","1","--verify",str(path)])
    records=[l.split() for l in status.splitlines() if l.startswith("[GNUPG:] VALIDSIG ")]
    rejected={"BADSIG","ERRSIG","EXPSIG","EXPKEYSIG","REVKEYSIG","KEYEXPIRED","SIGEXPIRED"}
    NEED(not any(l.split()[1] in rejected for l in status.splitlines()
                 if l.startswith("[GNUPG:] ") and len(l.split())>1), "expired, invalid or revoked Canonical signature")
    NEED(len(records)==1 and len(records[0])>=12 and records[0][2]==KEY and records[0][-1]==KEY and
         re.fullmatch(r"[0-9]{10}",records[0][4]), "wrong or ambiguous exact Canonical Archive signature")
    signature=datetime.fromtimestamp(int(records[0][4]),timezone.utc)
    clear=C["run"](opts+["--decrypt",str(path)])
    index,date,expires=scope_signed_release(pocket,clear,signature,now or datetime.now(timezone.utc))
    return dict(index,release_sha256=C["sha"](path),release_size=info.st_size),date,signature.isoformat(),expires


def index_routes(pocket, pins):
    NEED(pocket in DISCOVERY_ROOTS, "not an approved index transport pocket")
    digest,size=pins["index_sha256"],pins["index_size"]
    NEED(isinstance(digest,str) and re.fullmatch(r"[a-f0-9]{64}",digest) and
         type(size) is int and 0<size<=INDEX_CAP, "not an exact signed index digest/size")
    base=f"{DISCOVERY_ROOTS[pocket]}/main/binary-amd64"
    routes=[("primary-by-hash",f"{base}/by-hash/SHA256/{digest}")]
    if pocket=="noble-security":
        mirror="https://archive.ubuntu.com/ubuntu/dists/noble-security/main/binary-amd64"
        routes.append(("archive-by-hash",f"{mirror}/by-hash/SHA256/{digest}"))
    routes.append(("primary-fixed-path",f"{base}/Packages.xz"))
    return routes


def transfer_category(exc):
    if isinstance(exc,subprocess.TimeoutExpired):
        return "transfer-timeout"
    m=re.fullmatch(r"[A-Za-z0-9.-]+: official transport unavailable \(HTTP ([0-9]{3})\)",str(exc))
    if m:
        return "http-"+m[1]
    if str(exc).endswith("public metadata SHA256 differs from frozen sidecar"):
        return "sha256-mismatch"
    if str(exc).endswith("not regular bytes of exact signed size"):
        return "size-or-file-type"
    if str(exc)=="shared metadata transport deadline":
        return "shared-deadline"
    return "transfer-rejected"


def diagnostic(event, pocket, **fields):
    # Only caller-authenticated public pins/dates and fixed route/category
    # enums are emitted, never response bodies, headers or curl exceptions.
    print(json.dumps({"event":event,"pocket":pocket,**fields},sort_keys=True),flush=True)


def fetch_index(pocket, work, pins, deadline):
    for role,url in index_routes(pocket,pins):
        try:
            FIXED["download"](work/(pocket+".main.xz"),pins["index_size"],pins["index_sha256"],url,deadline=deadline)
        except (ValueError,subprocess.TimeoutExpired) as exc:
            diagnostic("index-transport",pocket,route=role,result=transfer_category(exc))
        else:
            diagnostic("index-transport",pocket,route=role,result="exact-sha-and-length")
            return url
    raise ValueError(f"{pocket}: unavailable exact authentically signed index (fixed paths exhausted)")


def collect(work):
    original=ALT["load_lock"](ALT["LOCK"])
    table=FIXED["inputs"](original)
    for pocket in DISCOVERY_ROOTS:
        del table[pocket+".InRelease"],table[pocket+".main.xz"]
    home=work/"gpg-home"
    home.mkdir(mode=0o700)
    deadline=time.monotonic()+TRANSPORT_SECONDS
    def fixed(row):
        f,(size,h,url)=row
        FIXED["download"](work/f,size,h,url,deadline=deadline)
    with ThreadPoolExecutor(max_workers=FIXED["WORKERS"]) as pool:
        futures=[pool.submit(FIXED["install_keys"],work,home,deadline=deadline)]
        futures.extend(pool.submit(FIXED["download"],work/(pocket+".InRelease"),RELEASE_CAP,None,
                                   f"{root}/InRelease",deadline=deadline)
                       for pocket,root in DISCOVERY_ROOTS.items())
        futures.extend(pool.submit(fixed,row) for row in table.items())
        for f in futures:
            f.result()
        # Authenticate the two envelope roles separately before submitting
        # any candidate index request. A mismatch fails the whole attempt.
        admitted={}
        for pocket in DISCOVERY_ROOTS:
            pins,date,signature,expires=discover_release(pocket,work/(pocket+".InRelease"),work/"archive.gpg",home)
            admitted[pocket]={"pins":pins,"signed_date":date,"signature_time":signature,"valid_until":expires}
        for pocket,v in admitted.items():
            diagnostic("signed-envelope-admitted",pocket,date=v["signed_date"],**v["pins"])
        pending={pocket:pool.submit(fetch_index,pocket,work,v["pins"],deadline)
                 for pocket,v in admitted.items()}
        for pocket,f in pending.items():
            admitted[pocket]["index_url"]=f.result()
    return verify_public(work,table,original,admitted,home)


def verify_public(work, table, original, admitted, home):
    NEED(set(admitted)==set(DISCOVERY_ROOTS), "both approved discovery pockets must be present")
    full=dict(table)
    meta=dict(original["metadata"])
    for pocket,v in admitted.items():
        pins=v["pins"]
        root=DISCOVERY_ROOTS[pocket]
        full[pocket+".InRelease"]=(pins["release_size"],pins["release_sha256"],root+"/InRelease")
        url=v["index_url"]
        NEED(url in {candidate for _,candidate in index_routes(pocket,pins)},
             "unapproved package index output source")
        full[pocket+".main.xz"]=(pins["index_size"],pins["index_sha256"],url)
        meta[pocket]=pins
    for name,(size,digest,_) in full.items():
        FIXED["exact"](work/name,size,digest)
    # Bound expanded candidates before the unchanged signature/link/row
    # verifier reads any one of them. Noble base remains hard pinned.
    for pocket in admitted:
        with lzma.open(work/(pocket+".main.xz"),"rb") as f:
            NEED(len(f.read(INDEX_CLEAR_CAP+1))<=INDEX_CLEAR_CAP, "signed index exceeds expanded size limit")
    candidate=dict(original,metadata=meta)
    base=C["verify_cloud_manifest"](work,work/"cloud.gpg",home)
    tabs,counts=ALT["signed_rows"](candidate,work,work/"archive.gpg",home)
    NEED(ALT["verify_cohort"](candidate,tabs,base)==20 and original["packages"]==candidate["packages"],
         "authentic new metadata does not preserve all twenty exact tuples")
    return {"profile":PROFILE,"original_frozen_lock_sha256":ALT["LOCK_SHA256"],
            "discovered_pockets":admitted,"canonical_archive_signer":KEY,"canonical_cloud_signer":C["CLOUD_KEY"],
            "signed_index_rows":counts,"exact_package_tuples":20,"exact_tuple_bytes":original["additive_bytes"],
            "archived_public_metadata":{f:{"size":s,"sha256":h,"official_url":u}
                                        for f,(s,h,u) in sorted(full.items())},
            "metadata_discovery_only":True,"promoted_for_runtime":False,
            "package_archive_bytes_verified":False,"actual_image_abi_verified":False,"target_guest_ran":False}


def export(work,out,receipt):
    public=receipt["archived_public_metadata"]
    NEED(set(public)==set(FIXED["inputs"](ALT["load_lock"](ALT["LOCK"]))), "unexpected public metadata output")
    NEED(not out.exists() and not out.is_symlink(), "output must be a new directory")
    with tempfile.TemporaryDirectory(prefix="melania-noble-public-",dir=out.parent) as tmp:
        stage=Path(tmp)/"verified"
        stage.mkdir(mode=0o700)
        for f,v in public.items():
            raw=FIXED["exact"](work/f,v["size"],v["sha256"]).read_bytes()
            NEED(len(raw)==v["size"] and hashlib.sha256(raw).hexdigest()==v["sha256"],
                 "metadata changed during export")
            with (stage/f).open("xb") as target:
                target.write(raw)
            FIXED["exact"](stage/f,v["size"],v["sha256"])
        with (stage/"receipt.json").open("x") as target:
            target.write(json.dumps(receipt,sort_keys=True,indent=2)+"\n")
        NEED(not out.exists() and not out.is_symlink(), "metadata output appeared before export")
        stage.rename(out)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,required=True)
    args=parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="melania-noble-discovery-") as tmp:
        work=Path(tmp)
        receipt=collect(work)
        export(work,args.out,receipt)
    print(f"{PROFILE}: attested 20 exact package tuples; candidate public metadata only")


if __name__=="__main__":
    main()
