"""Archive only public signed, frozen metadata for the exact Mesa .5 additive tuples."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import hashlib
import json
from pathlib import Path
import runpy
import subprocess
import tempfile
import time

ALT = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-20261209-alt.py")))
C = ALT["C"]
NEED = C["need"]
PROFILE = "noble-mesa-20261209-security-envelope-073303-utc-sidecar"
SECURITY = {
    "release_size":126127,
    "release_sha256":"ce768286838a65ef294721e33c4e07173de80082074bc97e7cd9c03555735e2b",
    "index_size":1309512,
    "index_sha256":"eab0e7802a18f6c0edd29e933f39479023f9295b4673f89d274c8078852c4b38",
}
ARCHIVE = "https://archive.ubuntu.com/ubuntu/dists"
SEC = "https://security.ubuntu.com/ubuntu/dists"
CLOUD = "https://cloud-images.ubuntu.com/noble/20261017"
CLOUD_INPUTS = {
    "noble.manifest": (21275, C["MANIFEST"], f"{CLOUD}/noble-server-cloudimg-amd64.manifest"),
    "noble-image-SHA256SUMS": (
        7381,"9b23b24fb44b7b6549ec732211614e6066faefd59cc28143e6692f51a1bb4187",f"{CLOUD}/SHA256SUMS"),
    "noble-image-SHA256SUMS.gpg": (
        833,"d02eea6175e0db61c9aaa76201ef24ff92dba94250ae68d4409bb3c0fb1a3266",f"{CLOUD}/SHA256SUMS.gpg"),
}
KEY_BYTES_CAP = 65536
TRANSPORT_SECONDS = 110
WORKERS = 4


def refresh():
    old = ALT["load_lock"](ALT["LOCK"])
    candidate = dict(old, metadata=dict(old["metadata"], **{"noble-security":dict(SECURITY)}))
    return old, candidate


def inputs(plan):
    result = dict(CLOUD_INPUTS)
    for pocket in C["POCKETS"]:
        pins = plan["metadata"][pocket]
        root = (SEC if pocket == "noble-security" else ARCHIVE) + "/" + pocket
        index = (f"{root}/main/binary-amd64/Packages.xz" if pocket == "noble-updates" else
                 f'{root}/main/binary-amd64/by-hash/SHA256/{pins["index_sha256"]}')
        result[pocket+".InRelease"] = pins["release_size"], pins["release_sha256"], root+"/InRelease"
        result[pocket+".main.xz"] = pins["index_size"], pins["index_sha256"], index
    return result


def exact(path, size, sha):
    ALT["fixed_file"](path, size)
    NEED(C["sha"](path) == sha, f"{path.name}: public metadata SHA256 differs from frozen sidecar")
    return path


def download(path, size, sha, url, *, deadline):
    left = deadline - time.monotonic()
    NEED(left >= 1, "shared metadata transport deadline")
    bound = min(60.0,left)
    part = path.with_suffix(path.suffix+".part")
    try:
        p = subprocess.run(["curl","-fsS","--proto","=https","--connect-timeout",str(min(12,bound)),
                            "--max-time",str(bound),"--max-filesize",str(size),"--write-out","%{http_code}",
                            url,"-o",str(part)],capture_output=True,text=True,timeout=bound+0.5)
        NEED(p.returncode == 0 and p.stdout == "200", f"{path.name}: official transport unavailable (HTTP {p.stdout})")
        if sha is not None:
            exact(part,size,sha)
        else:
            ALT["fixed_file"](part)
            NEED(0 < part.stat().st_size <= size, "official public key length exceeds bound")
        part.rename(path)
    finally:
        part.unlink(missing_ok=True)


def install_keys(work, home, *, deadline):
    for name, fpr in (("archive",C["KEY"]),("cloud",C["CLOUD_KEY"])):
        armor = work/(name+".asc")
        download(armor,KEY_BYTES_CAP,None,
                 f"https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x{fpr}",deadline=deadline)
        subprocess.run(["gpg","--no-options","--batch","--homedir",str(home),"--dearmor",
                        "--output",str(work/(name+".gpg")),str(armor)],check=True,timeout=10)


def acquire(work, table):
    deadline = time.monotonic()+TRANSPORT_SECONDS
    home = work/"gpg-home"
    home.mkdir(mode=0o700)
    def one(row):
        f, (size, sha, url) = row
        download(work/f,size,sha,url,deadline=deadline)
    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        # Metadata and key candidates are public, but every input remains
        # exact. No retry may accept a different signed publication.
        futures = [pool.submit(one,row) for row in table.items()]
        futures.append(pool.submit(install_keys,work,home,deadline=deadline))
        for f in futures:
            f.result()
    return work/"archive.gpg", work/"cloud.gpg", home


def verify(metadata, archive_key, cloud_key, home):
    original, candidate = refresh()
    table = inputs(candidate)
    for f, (size,sha,_) in table.items():
        exact(metadata/f,size,sha)
    base = C["verify_cloud_manifest"](metadata,cloud_key,home)
    tabs, counts = ALT["signed_rows"](candidate,metadata,archive_key,home)
    count = ALT["verify_cohort"](candidate,tabs,base)
    NEED(count == 20 and original["packages"] == candidate["packages"],
         "refreshed envelope did not preserve the twenty exact package tuples")
    return {"profile":PROFILE,"security_signed_date_utc":"2026-12-09T07:33:03Z",
            "canonical_archive_signer":C["KEY"],"canonical_cloud_signer":C["CLOUD_KEY"],
            "frozen_original_lock_sha256":ALT["LOCK_SHA256"],
            "original_security_pins":original["metadata"]["noble-security"],
            "candidate_security_pins":candidate["metadata"]["noble-security"],
            "image":original["image"],"signed_index_rows":counts,"exact_package_tuples":count,
            "exact_tuple_bytes":original["additive_bytes"],
            "archived_public_metadata":{f:{"size":s,"sha256":h,"official_url":u}
                                        for f,(s,h,u) in sorted(table.items())},
            "package_archive_bytes_verified":False,"actual_image_abi_verified":False,"target_guest_ran":False}


def export(metadata, out, receipt):
    # No key files, helpers, package bytes or arbitrary path joins enter the
    # archive. Rehash actual output bytes independently from scratch inodes.
    table = inputs(refresh()[1])
    declared = receipt["archived_public_metadata"]
    NEED({f:(v["size"],v["sha256"],v["official_url"]) for f,v in declared.items()} == table,
         "unexpected public metadata output")
    out.mkdir(mode=0o700)
    for f, v in declared.items():
        raw = exact(metadata/f,v["size"],v["sha256"]).read_bytes()
        NEED(len(raw) == v["size"] and hashlib.sha256(raw).hexdigest() == v["sha256"],
             "public metadata changed before export")
        with (out/f).open("xb") as target:
            target.write(raw)
        exact(out/f,v["size"],v["sha256"])
    with (out/"receipt.json").open("x") as target:
        target.write(json.dumps(receipt,sort_keys=True,indent=2)+"\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--out",type=Path,required=True)
    parser.add_argument("--metadata",type=Path,help="independently reverify an already isolated exact public input set")
    parser.add_argument("--archive-key",type=Path)
    parser.add_argument("--cloud-key",type=Path)
    parser.add_argument("--gpg-home",type=Path)
    a = parser.parse_args()
    explicit = (a.metadata,a.archive_key,a.cloud_key,a.gpg_home)
    if any(v is not None for v in explicit) and not all(v is not None for v in explicit):
        parser.error("existing metadata requires both keyring paths and a private GPG home")
    if a.metadata is not None:
        receipt = verify(*explicit)
        export(a.metadata,a.out,receipt)
    else:
        with tempfile.TemporaryDirectory(prefix="melania-noble-metadata-") as work:
            folder = Path(work)
            keys = acquire(folder,inputs(refresh()[1]))
            receipt = verify(folder,*keys)
            export(folder,a.out,receipt)
    print(f"{PROFILE}: verified 3 signed indices and 20 exact tuples; no package bytes, image, ABI or VM")


if __name__ == "__main__":
    main()
