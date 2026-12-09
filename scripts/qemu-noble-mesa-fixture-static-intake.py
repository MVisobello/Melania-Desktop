"""Use the exact frozen public fixture to examine only signed additive ELF metadata."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import runpy
import subprocess
import tempfile
import time

SRC = Path(__file__).parent
FIXED = runpy.run_path(str(SRC/"qemu-noble-mesa-security-sidecar.py"))
ELF = runpy.run_path(str(SRC/"inspect-qemu-noble-mesa-alt-elf.py"))
ALT, C, NEED = FIXED["ALT"], FIXED["C"], FIXED["NEED"]
FIXTURE = SRC.parent/"tests/fixtures/qemu-noble-mesa-20261209-public-signed"
ORIGIN_SHA = "770b25b24a0ba185e3f49a19b98ea857ef6b5178c2df4f119f3386d068deef43"
FIXTURE_TREE = "670e4a0b7c1bf7f83db0435424b0c68e8718626a"
STATIC_OBSERVER = "6a43ac8fd36d580aeeee5f3982a528fa7b52c738"
PACKAGE_SECONDS = 400
WORKERS = 7


def fixture_auth(root, archive_key, cloud_key, home):
    NEED(root.is_dir() and not root.is_symlink(), "not the fixed repository fixture directory")
    path = root/"ORIGIN.json"
    ALT["fixed_file"](path)
    NEED(C["sha"](path)==ORIGIN_SHA, "not the exact retained public signed fixture origin")
    declaration = json.loads(path.read_text())
    _, plan = FIXED["refresh"]()
    expected = FIXED["inputs"](plan)
    files = declaration["files"]
    NEED(not root.is_symlink() and set(files)==set(expected) and
         {p.name for p in root.iterdir()}==set(expected)|{"ORIGIN.json"},
         "unexpected fixture members")
    for f, (size, sha, _) in expected.items():
        NEED((files[f]["size"],files[f]["sha256"])==(size,sha),"fixture origin pin mismatch")
        b = FIXED["exact"](root/f,size,sha).read_bytes()
        NEED(len(b)==size and hashlib.sha256(b).hexdigest()==sha and
             hashlib.sha1(f"blob {size}\0".encode()+b).hexdigest()==files[f]["git_blob"],
             "fixture object mismatch")
    receipt = FIXED["verify"](root,archive_key,cloud_key,home)
    NEED(receipt["exact_package_tuples"]==20 and receipt["exact_tuple_bytes"]==41987966,
         "unexpected frozen additive cohort")
    return plan,receipt


def routes(pin):
    p=pin["path"]
    NEED(pin["pocket"] in C["POCKETS"] and pin["arch"]=="amd64" and
         re.fullmatch(r"pool/main/(?:[a-z0-9]|lib[a-z0-9])/[a-z0-9][a-z0-9.+-]*/[A-Za-z0-9][A-Za-z0-9._+~:-]*\.deb",p),
         "unreviewed exact archive route")
    archive,security="https://archive.ubuntu.com/ubuntu/","https://security.ubuntu.com/ubuntu/"
    if pin["pocket"]=="noble-security":
        return [security+p,archive+p]
    if pin["name"]=="mesa-libgallium":
        return [security+p,archive+p]  # Verified same signed .5 pool bytes.
    return [archive+p]


def download(pin, dest, deadline):
    name=pin["name"]
    tmp=dest.with_suffix(".part")
    failures=[]
    for url in routes(pin):
        left=deadline-time.monotonic()
        NEED(left>1,"shared official package acquisition deadline")
        cap=min(left,115 if pin["size"]>=1024**2 else 55)
        try:
            r=subprocess.run(["curl","-fsS","--proto","=https","--connect-timeout",str(min(12,cap)),
                 "--max-time",str(cap),"--max-filesize",str(pin["size"]),"--write-out","%{http_code}",
                 url,"-o",str(tmp)],capture_output=True,text=True,timeout=cap+0.5)
            if r.returncode==0 and r.stdout=="200":
                FIXED["exact"](tmp,pin["size"],pin["sha256"])
                tmp.rename(dest)
                return {"name":name,"size":pin["size"],"sha256":pin["sha256"],"official_url":url}
            failures.append("http-"+r.stdout if re.fullmatch(r"[0-9]{3}",r.stdout) else "transport-failed")
        except subprocess.TimeoutExpired:
            failures.append("transfer-timeout")
        except (ValueError,FileNotFoundError):
            failures.append("wrong-length-or-sha256")
        finally:
            tmp.unlink(missing_ok=True)
    raise ValueError(f"{name}: exact official package unavailable ({', '.join(failures)})")


def acquire(plan, directory):
    directory.mkdir(mode=0o700)
    deadline=time.monotonic()+PACKAGE_SECONDS
    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        return list(pool.map(lambda p:download(p,directory/PurePosixPath(p["path"]).name,deadline),
                             plan["packages"]))


def static_report(plan, metadata, keys, packages, receipt):
    archive_key,cloud_key,home=keys
    base=C["verify_cloud_manifest"](metadata,cloud_key,home)
    tabs,_=ALT["signed_rows"](plan,metadata,archive_key,home)
    NEED(ALT["verify_cohort"](plan,tabs,base,packages)==20,"not a complete exact package archive cohort")
    bodies=ELF["inspect_archives"](plan,packages)
    return {"scope":"frozen alternate .5 additive archives: static ELF only","fixture_tree":FIXTURE_TREE,
            "fixture_origin_sha256":ORIGIN_SHA,"static_observer_source":STATIC_OBSERVER,
            "original_lock_sha256":ALT["LOCK_SHA256"],"verified_package_count":20,
            "verified_package_bytes":41987966,"exact_signed_metadata_identity":receipt,
            "elf_bodies":bodies,"external_sonames_and_version_needs":ELF["partition"](bodies),
            "helper_and_seat_closure_verified":False,"actual_image_abi_verified":False,
            "package_content_executed":False,"target_guest_ran":False}


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,required=True)
    parser.add_argument("--packages",type=Path,help="read-only exact local cohort instead of private acquisition")
    args=parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="melania-noble-static-intake-") as tmp:
        work=Path(tmp)
        home=work/"gpg-home"; home.mkdir(mode=0o700)
        FIXED["install_keys"](work,home,deadline=time.monotonic()+75)
        keys=(work/"archive.gpg",work/"cloud.gpg",home)
        plan,receipt=fixture_auth(FIXTURE,*keys)
        packages=args.packages or work/"exact-archives"
        fetched=acquire(plan,packages) if args.packages is None else None
        report=static_report(plan,FIXTURE,keys,packages,receipt)
        report["official_package_transport"]=fetched
        with args.out.open("x") as f:
            f.write(json.dumps(report,indent=2,sort_keys=True)+"\n")
        print(f"20 signed package archives, {len(report['elf_bodies'])} additive ELF bodies; nothing executed")


if __name__=="__main__":
    main()
