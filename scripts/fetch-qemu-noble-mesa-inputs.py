"""Disposable CI host-only downloader; never called by the offline guest."""
import argparse
from concurrent.futures import ThreadPoolExecutor
import json
from pathlib import Path
import runpy
import subprocess
from urllib.parse import quote, unquote, urlsplit

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
IMAGE = "https://cloud-images.ubuntu.com/noble/20261017"
BASE = "https://archive.ubuntu.com/ubuntu"
SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261017T000000Z"
MAX_PACKAGE = 32 * 1024 * 1024
LOCK_HASH = "54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7"
TRANSPORT_HASH = "dc7fa26ded4d18d232738f11add680abae01765cb568413f977ae3582561cf24"



def official_url(url, hosts):
    parsed = urlsplit(url)
    return (parsed.scheme == "https" and parsed.netloc in hosts and not
            (parsed.query or parsed.fragment or parsed.username or parsed.password))


def checked_routes(plan, transport):
    packages = plan["packages"] + plan["base_abi_packages"]
    by_name = transport["packages"]
    C["need"](set(by_name) == {r["name"] for r in packages} and len(packages) == len(by_name),
              "transport cohort does not match package lock")
    for p in packages:
        src = by_name[p["name"]]
        url = src["exact_url"]
        C["need"](official_url(url, {"archive.ubuntu.com", "launchpad.net", "launchpadlibrarian.net"}),
                  "unreviewed historical binary transport")
        parsed = urlsplit(url)
        path = unquote(parsed.path)
        basename = Path(p["path"]).name
        if parsed.hostname == "archive.ubuntu.com":
            good = path == "/ubuntu/" + p["path"]
        elif parsed.hostname == "launchpad.net":
            good = path == "/ubuntu/+archive/primary/+files/" + basename
        else:
            good = path.split("/")[1:2] and path.split("/")[1].isdigit() and path.split("/")[2:] == [basename]
        C["need"](good and 0 < src["size"] <= MAX_PACKAGE and src["sha256"] == p["sha256"],
                  "source does not serve the exact pinned package filename/hash")
    C["need"](set(plan["metadata"]) == set(transport["metadata"]), "wrong metadata lane")
    for pocket, pin in plan["metadata"].items():
        rows = transport["metadata"][pocket]
        for kind in ("release", "index"):
            options = rows[kind]
            C["need"](0 < len(options) <= 4 and len(set(options)) == len(options), "unbounded metadata routes")
            for url in options:
                C["need"](official_url(url, {"snapshot.ubuntu.com", "archive.ubuntu.com"}),
                          "unreviewed metadata host")
                parsed = urlsplit(url)
                suffix = parsed.path.split(f"/dists/{pocket}/", 1)
                C["need"](len(suffix) == 2 and suffix[0] in
                          {"/ubuntu", "/ubuntu/20261016T235900Z", "/ubuntu/20261017T000000Z",
                           "/ubuntu/20261017T001000Z", "/ubuntu/20261017T020000Z"},
                          "unpinned metadata path")
                C["need"]((parsed.hostname == "archive.ubuntu.com") == (suffix[0] == "/ubuntu") and
                          (parsed.hostname != "archive.ubuntu.com" or pocket == "noble"),
                          "mutable updates/security metadata refused")
                expected = ([ "InRelease" ] if kind == "release" else
                            [C["INDEX_PATH"], "main/binary-amd64/by-hash/SHA256/" + pin["index_sha256"]])
                C["need"](suffix[1] in expected, "index URL does not name this pinned index")
    return transport


def fetch(out, origins, cap, digest=None, size=None, quick=False):
    temporary = out.with_suffix(out.suffix + ".part")
    limit = 22 if quick else 115
    # Public inputs only. Log flight status for every bounded candidate,
    # including byte-identical-status failures; never log auth or signed URLs.
    for url in dict.fromkeys(origins):
        for attempt in range(1, 3 if quick else 2):
            temporary.unlink(missing_ok=True)
            try:
                r = subprocess.run(
                    ["curl", "-fsSL", "--proto", "=https", "--proto-redir", "=https",
                     "--connect-timeout", "8", "--max-time", str(limit),
                     "--max-filesize", str(cap), "--write-out", "%{http_code}", url, "-o", str(temporary)],
                    timeout=limit + 3, capture_output=True, text=True)
                http = r.stdout.strip()[-3:]
                rc = r.returncode
            except subprocess.TimeoutExpired:
                http, rc = "000", 124
            length = temporary.stat().st_size if temporary.is_file() else 0
            exact = rc == 0 and 0 < length <= cap and (size is None or length == size) and (
                digest is None or C["sha"](temporary) == digest)
            verdict = ("exact-bytes" if exact and digest else "structure-pending-signature" if exact else
                       "transport" if rc != 0 else "wrong-digest-or-length")
            print(json.dumps({"file":out.name, "url":url, "attempt":attempt, "http":http,
                              "curl_exit":rc, "bytes":length, "status":verdict}), flush=True)
            if exact:
                temporary.rename(out)
                return
            temporary.unlink(missing_ok=True)
            if rc == 0 or http not in ("000", "500", "502", "503", "504"):
                break
    raise SystemExit(f"exact bounded artifact unavailable: {out.name}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--new-inputs", type=Path, required=True)
    parser.add_argument("--transport", type=Path, required=True)
    a = parser.parse_args()
    C["need"](C["sha"](a.plan) == LOCK_HASH, "unexpected Mesa lock")
    plan = json.loads(a.plan.read_text())
    C["need"](C["sha"](a.transport) == TRANSPORT_HASH, "unexpected public transport plan")
    approved = checked_routes(plan, json.loads(a.transport.read_text()))
    out = a.new_inputs.resolve()
    out.mkdir(mode=0o700)
    for name in ("debs", "base-debs", "gpg-home"):
        (out/name).mkdir(mode=0o700)
    for name, fpr in (("ubuntu-archive-2018", C["KEY"]), ("ubuntu-cloud-image", C["CLOUD_KEY"])):
        armored = out / (name + ".asc")
        fetch(armored, [f"https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x{fpr}"], 65536, quick=True)
        subprocess.run(["gpg", "--no-options", "--batch", "--homedir", str(out/"gpg-home"),
                        "--dearmor", "--output", str(out/(name + ".gpg")), str(armored)],
                       check=True, timeout=30)
    for ready, remote, digest in (
        ("noble.manifest", "noble-server-cloudimg-amd64.manifest", C["MANIFEST"]),
        ("noble-image-SHA256SUMS", "SHA256SUMS", None),
        ("noble-image-SHA256SUMS.gpg", "SHA256SUMS.gpg", None),
    ):
        fetch(out/ready, [f"{IMAGE}/{remote}"], 65536, digest, quick=True)
    base = C["verify_cloud_manifest"](out, out/"ubuntu-cloud-image.gpg", out/"gpg-home")
    rows = {}
    for pocket, p in plan["metadata"].items():
        route = approved["metadata"][pocket]
        fetch(out/(pocket + ".InRelease"), route["release"],
              2 * 1024 * 1024, p["release_sha256"], quick=True)
        fetch(out/(pocket + ".main.xz"), route["index"],
              16 * 1024 * 1024, p["index_sha256"], quick=True)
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
        audited = approved["packages"][name]
        C["need"](audited["size"] == signed_size, "transport report does not match signed size")
        fetch(out/folder/name_only,
              [audited["exact_url"], f"{BASE}/{encoded}", launchpad + quote(name_only, safe="~"),
               f"{SNAPSHOT}/{encoded}"],
              signed_size, pin["sha256"], signed_size)
        print(f"Verified package bytes: {name} {version}", flush=True)
    tasks = [(pin, "debs") for pin in plan["packages"]] + [(pin, "base-debs") for pin in plan["base_abi_packages"]]
    with ThreadPoolExecutor(max_workers=8) as pool:
        list(pool.map(deb, tasks))
    print(f"Complete authenticated acquisition: {len(tasks)} fixed files", flush=True)


if __name__ == "__main__":
    main()
