"""Disposable CI host-only downloader; never called by the offline guest."""
import argparse
import hashlib
from concurrent.futures import ThreadPoolExecutor
import json
import math
from pathlib import Path
import runpy
import signal
import subprocess
import time
from urllib.parse import quote, unquote, urlsplit

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
IMAGE = "https://cloud-images.ubuntu.com/noble/20261017"
BASE = "https://archive.ubuntu.com/ubuntu"
SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261017T000000Z"
MAX_PACKAGE = 32 * 1024 * 1024
LOCK_HASH = "54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7"
TRANSPORT_HASH = "eba9520a6934c5fc3f687e81175f6c26a5fc85885e190ff8993d5444504effca"



ACQUISITION_SECONDS = 600
MIN_TRANSFER_SECONDS = 30
MAX_TRANSFER_SECONDS = 180
PINNED_GUEST_MANIFEST_SIZE = 21275
BYTES_PER_SECOND_RESERVE = 32 * 1024
WORKERS = 8
RELEASE_CACHE = Path(__file__).resolve().parents[1] / "tests/fixtures/qemu-noble-mesa-snapshot-20261017"
HISTORICAL_RELEASES = {
    "noble-updates": "https://snapshot.ubuntu.com/ubuntu/20261017T001000Z/dists/noble-updates/InRelease",
    "noble-security": "https://snapshot.ubuntu.com/ubuntu/20261017T060000Z/dists/noble-security/InRelease",
}


class AcquisitionExpired(SystemExit):
    pass


class StageBudget:
    """One immutable monotonic budget shared by the sequential and worker lanes."""
    def __init__(self, seconds=ACQUISITION_SECONDS, clock=time.monotonic):
        self.clock = clock
        self.deadline = clock() + seconds

    def left(self):
        return max(0.0, self.deadline - self.clock())

    def check(self):
        if self.left() < 0.1:
            raise AcquisitionExpired("shared authenticated acquisition deadline reached")


def transfer_seconds(pinned_bytes):
    # This is a conservative budget estimate, not a min-speed acceptance
    # rule. Signed SHA and exact bytes still determine acceptance.
    return min(MAX_TRANSFER_SECONDS, max(MIN_TRANSFER_SECONDS,
               15 + math.ceil(pinned_bytes / BYTES_PER_SECOND_RESERVE)))


def stage_alarm(signum, frame):
    raise AcquisitionExpired(f"shared {ACQUISITION_SECONDS}s acquisition deadline reached before target")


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
            size = rows["sizes"][kind]
            C["need"](type(size) is int and 0 < size <= (2 if kind == "release" else 16)*1024*1024,
                      "invalid pinned historical transport size")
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


def fetch(out, origins, cap, digest=None, size=None, quick=False, *, budget):
    temporary = out.with_suffix(out.suffix + ".part")
    limit = transfer_seconds(size if size is not None else cap)
    # Public inputs only. Log flight status for every bounded candidate,
    # including byte-identical-status failures; never log auth or signed URLs.
    for url in dict.fromkeys(origins):
        for attempt in range(1, 3 if quick else 2):
            temporary.unlink(missing_ok=True)
            left = budget.left()
            if left < 0.1:
                print(json.dumps({"file":out.name, "url":url, "attempt":attempt,
                                  "status":"global-deadline-before-transfer"}), flush=True)
                budget.check()
            effective = min(limit, left)
            try:
                r = subprocess.run(
                    ["curl", "-fsSL", "--proto", "=https", "--proto-redir", "=https",
                     "--connect-timeout", "{:.3f}".format(min(8.0, effective)),
                     "--max-time", "{:.3f}".format(effective),
                     "--max-filesize", str(cap), "--write-out", "%{http_code}", url, "-o", str(temporary)],
                    timeout=min(left, effective + 2), capture_output=True, text=True)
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
                              "curl_exit":rc, "bytes":length, "expected_bytes":size,
                              "timeout_s":round(effective,3), "budget_before_s":round(left,3),
                              "status":verdict}), flush=True)
            if exact:
                budget.check()
                temporary.rename(out)
                return
            temporary.unlink(missing_ok=True)
            # A receive timeout with HTTP 200 is still a failed transfer.
            # Retry a bounded candidate only from zero: never use partial data.
            transient = rc in (28, 124) or (rc != 0 and http in ("000", "500", "502", "503", "504"))
            if not transient:
                break
    budget.check()
    raise SystemExit(f"exact bounded artifact unavailable: {out.name}")


def acquire_release(out, pocket, routes, size, digest, *, budget, cache=RELEASE_CACHE):
    if pocket not in HISTORICAL_RELEASES:
        return fetch(out, routes, size, digest, size, quick=True, budget=budget)
    # This is public signed metadata carried byte-for-byte, not a bypass of
    # the authoritative Ubuntu signature, archive hash or expiry policy.
    budget.check()
    source = cache / f"{pocket}.InRelease"
    C["need"](source.is_file() and not source.is_symlink() and source.stat().st_size == size,
              f"{pocket}: cached signed Release missing or wrong size")
    with source.open("rb") as f:
        raw = f.read(size+1)
    C["need"](len(raw) == size and raw.startswith(b"-----BEGIN PGP SIGNED MESSAGE-----\n") and
              b"\n-----BEGIN PGP SIGNATURE-----\n" in raw and raw.endswith(b"-----END PGP SIGNATURE-----\n"),
              f"{pocket}: cached OpenPGP envelope missing or malformed")
    C["need"](hashlib.sha256(raw).hexdigest() == digest, f"{pocket}: cached bytes differ from pinned Release")
    with out.open("xb") as file:
        file.write(raw)
    print(json.dumps({"file":out.name, "source":"public Canonical signed Release fixture",
                      "upstream":HISTORICAL_RELEASES[pocket], "bytes":size, "status":"exact-cache-pending-signature"}),
          flush=True)


def acquire_signed_index(out, pocket, route, pins, *, budget, cache=RELEASE_CACHE):
    budget.check()
    acquire_release(out/(pocket + ".InRelease"), pocket, route["release"],
                    route["sizes"]["release"], pins["release_sha256"], budget=budget, cache=cache)
    fetch(out/(pocket + ".main.xz"), route["index"],
          route["sizes"]["index"], pins["index_sha256"], route["sizes"]["index"],
          quick=True, budget=budget)
    budget.check()
    rows = {(r["Package"], r["Version"], r["Architecture"], r.get("Filename")): r
            for r in C["signed_index"](out, pocket, out/"ubuntu-archive-2018.gpg",
                                       out/"gpg-home", pins)}
    C["need"](rows, f"{pocket}: empty verified index")
    print(json.dumps({"pocket":pocket, "packages":len(rows),
                      "status":"canonical-signature-and-signed-index-verified"}), flush=True)
    return rows


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--new-inputs", type=Path, required=True)
    parser.add_argument("--transport", type=Path, required=True)
    a = parser.parse_args()
    budget = StageBudget()
    signal.signal(signal.SIGALRM, stage_alarm)
    signal.setitimer(signal.ITIMER_REAL, ACQUISITION_SECONDS)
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
        fetch(armored, [f"https://keyserver.ubuntu.com/pks/lookup?op=get&search=0x{fpr}"], 65536, quick=True, budget=budget)
        subprocess.run(["gpg", "--no-options", "--batch", "--homedir", str(out/"gpg-home"),
                        "--dearmor", "--output", str(out/(name + ".gpg")), str(armored)],
                       check=True, timeout=30)
    for ready, remote, digest in (
        ("noble.manifest", "noble-server-cloudimg-amd64.manifest", C["MANIFEST"]),
        ("noble-image-SHA256SUMS", "SHA256SUMS", None),
        ("noble-image-SHA256SUMS.gpg", "SHA256SUMS.gpg", None),
    ):
        fetch(out/ready, [f"{IMAGE}/{remote}"], 65536, digest,
              PINNED_GUEST_MANIFEST_SIZE if ready == "noble.manifest" else None,
              quick=True, budget=budget)
    budget.check()
    base = C["verify_cloud_manifest"](out, out/"ubuntu-cloud-image.gpg", out/"gpg-home")
    rows = {}
    for pocket, p in plan["metadata"].items():
        rows[pocket] = acquire_signed_index(out, pocket, approved["metadata"][pocket], p, budget=budget)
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
              signed_size, pin["sha256"], signed_size, budget=budget)
        print(f"Verified package bytes: {name} {version}", flush=True)
    tasks = [(pin, "debs") for pin in plan["packages"]] + [(pin, "base-debs") for pin in plan["base_abi_packages"]]
    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        list(pool.map(deb, tasks))
    budget.check()
    signal.setitimer(signal.ITIMER_REAL, 0)
    print(f"Complete authenticated acquisition: {len(tasks)} fixed files", flush=True)


if __name__ == "__main__":
    main()
