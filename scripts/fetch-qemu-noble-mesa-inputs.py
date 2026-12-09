"""Disposable CI host-only downloader; never called by the offline guest."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import runpy
import subprocess
from urllib.parse import quote

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
IMAGE = "https://cloud-images.ubuntu.com/noble/20261017"
BASE = "https://archive.ubuntu.com/ubuntu"
SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261017T000000Z"
MAX_PACKAGE = 32 * 1024 * 1024
LOCK_HASH = "54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7"


def fetch(out, origins, cap, digest=None, size=None):
    temporary = out.with_suffix(out.suffix + ".part")
    for url in origins:
        r = subprocess.run(
            ["curl", "-fsSL", "--proto", "=https", "--proto-redir", "=https",
             "--connect-timeout", "10", "--max-time", "120",
             "--max-filesize", str(cap), url, "-o", str(temporary)], timeout=125, capture_output=True)
        if r.returncode or not temporary.is_file():
            temporary.unlink(missing_ok=True)
            continue
        length = temporary.stat().st_size
        if not (0 < length <= cap and (size is None or length == size) and
                (digest is None or C["sha"](temporary) == digest)):
            temporary.unlink(missing_ok=True)
            continue
        temporary.rename(out)
        return
    raise SystemExit(f"exact bounded artifact unavailable: {out.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--new-inputs", type=Path, required=True)
    a = parser.parse_args()
    C["need"](C["sha"](a.plan) == LOCK_HASH, "unexpected Mesa lock")
    plan = json.loads(a.plan.read_text())
    out = a.new_inputs.resolve()
    out.mkdir(mode=0o700)
    for name in ("debs", "base-debs", "gpg-home"):
        (out/name).mkdir(mode=0o700)
    for name, fpr in (("ubuntu-archive-2018", C["KEY"]), ("ubuntu-cloud-image", C["CLOUD_KEY"])):
        armored = out / (name + ".asc")
        fetch(armored, [f"https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x{fpr}"], 65536)
        subprocess.run(["gpg", "--no-options", "--batch", "--homedir", str(out/"gpg-home"),
                        "--dearmor", "--output", str(out/(name + ".gpg")), str(armored)],
                       check=True, timeout=30)
    for ready, remote, digest in (
        ("noble.manifest", "noble-server-cloudimg-amd64.manifest", C["MANIFEST"]),
        ("noble-image-SHA256SUMS", "SHA256SUMS", None),
        ("noble-image-SHA256SUMS.gpg", "SHA256SUMS.gpg", None),
    ):
        fetch(out/ready, [f"{IMAGE}/{remote}"], 65536, digest)
    base = C["verify_cloud_manifest"](out, out/"ubuntu-cloud-image.gpg", out/"gpg-home")
    rows = {}
    for pocket, p in plan["metadata"].items():
        urls = [SNAPSHOT, BASE] if pocket == "noble" else [SNAPSHOT]
        fetch(out/(pocket + ".InRelease"), [f"{b}/dists/{pocket}/InRelease" for b in urls],
              2 * 1024 * 1024, p["release_sha256"])
        name = C["INDEX_PATH"]
        fetch(out/(pocket + ".main.xz"), [f"{b}/dists/{pocket}/{name}" for b in urls],
              16 * 1024 * 1024, p["index_sha256"])
        rows[pocket] = {(r["Package"], r["Version"], r["Architecture"], r.get("Filename")): r
                        for r in C["signed_index"](out, pocket, out/"ubuntu-archive-2018.gpg",
                                                   out/"gpg-home", p)}
    def deb(task):
        pin, folder = task
        name, version, arch, path = (pin["name"], pin["version"], pin["arch"], pin["path"])
        r = rows[pin["pocket"]][(name, version, arch, path)]
        signed_size = int(r["Size"])
        C["need"](0 < signed_size <= MAX_PACKAGE and pin["sha256"] == r["SHA256"],
                  "unreviewed size/pin")
        C["need"](folder != "base-debs" or base.get(name) == version, "base ABI version drift")
        name_only = Path(path).name
        encoded = quote(path, safe="/~")
        launchpad = "https://launchpad.net/ubuntu/+archive/primary/+files/"
        fetch(out/folder/name_only,
              [f"{BASE}/{encoded}", launchpad + quote(name_only, safe="~"), f"{SNAPSHOT}/{encoded}"],
              signed_size, pin["sha256"], signed_size)
        print(f"Verified package bytes: {name} {version}", flush=True)
    tasks = [(pin, "debs") for pin in plan["packages"]] + [(pin, "base-debs") for pin in plan["base_abi_packages"]]
    with ThreadPoolExecutor(max_workers=8) as pool:
        list(pool.map(deb, tasks))


if __name__ == "__main__":
    main()
