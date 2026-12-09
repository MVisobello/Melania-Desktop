"""Disposable CI host-only downloader; never called by the offline guest."""
import argparse
import hashlib
from concurrent.futures import ThreadPoolExecutor
import json
import math
import os
from pathlib import Path
import runpy
import signal
import stat
import subprocess
import time
from urllib.parse import quote, unquote, urlsplit

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
IMAGE = "https://cloud-images.ubuntu.com/noble/20261017"
BASE = "https://archive.ubuntu.com/ubuntu"
SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261017T000000Z"
FOUR_PACKAGE_SNAPSHOT = "https://snapshot.ubuntu.com/ubuntu/20261017T060000Z"
FOUR_PACKAGE_RECORDS = {
    # These are transport-only eligibility tuples, not replacement pins.
    "libegl-mesa0": (
        "noble-updates", "25.2.8-0ubuntu0.24.04.4", "amd64",
        "pool/main/m/mesa/libegl-mesa0_25.2.8-0ubuntu0.24.04.4_amd64.deb",
        117224, "2b8363cb29868603c827cb569a19373a45bebb29bdca5cd34de42dce2f3c9419"),
    "libgl1-mesa-dri": (
        "noble-updates", "25.2.8-0ubuntu0.24.04.4", "amd64",
        "pool/main/m/mesa/libgl1-mesa-dri_25.2.8-0ubuntu0.24.04.4_amd64.deb",
        37950, "2dabbe4292b201ca07b38c0672352f68dbfc55b5850f96f89ef54d3b4b6c8a59"),
    "libelf1t64": (
        "noble-security", "0.190-1.1ubuntu0.1", "amd64",
        "pool/main/e/elfutils/libelf1t64_0.190-1.1ubuntu0.1_amd64.deb",
        57810, "b4aee123a37472d213647594b4f7d4a0d13615b0ca2a6fd33926b768d6b232c2"),
    "libexpat1": (
        "noble-security", "2.6.1-2ubuntu0.6", "amd64",
        "pool/main/e/expat/libexpat1_2.6.1-2ubuntu0.6_amd64.deb",
        98940, "494b8e672f722130c6bca6a7bc4cc31a43ca891a31d60d868bfdd699a3c20b13"),
}
DIRECT_PACKAGE_SECONDS = 115
DIRECT_PACKAGE_FILES = {
    # Immutable Launchpad publication IDs observed for these exact signed rows.
    "libgl1-mesa-dri": "878938916",
    "libelf1t64": "782402155",
    "libexpat1": "877863681",
}
MAX_PACKAGE = 32 * 1024 * 1024
LOCK_HASH = "54576f4bd25579bcd70e336bde3a11f35e76a76b8bdd4de816f235307b92ceb7"
TRANSPORT_HASH = "eba9520a6934c5fc3f687e81175f6c26a5fc85885e190ff8993d5444504effca"



ACQUISITION_SECONDS = 600
MIN_TRANSFER_SECONDS = 30
MAX_TRANSFER_SECONDS = 180
PINNED_GUEST_MANIFEST_SIZE = 21275
BYTES_PER_SECOND_RESERVE = 32 * 1024
WORKERS = 8
LOCKED_FILE_COUNT = 42
LOCKED_PACKAGE_BYTES = 58_922_842
MAX_CACHE_BYTES = 64 * 1024 * 1024
RELEASE_CACHE = Path(__file__).resolve().parents[1] / "tests/fixtures/qemu-noble-mesa-snapshot-20261017"
SECURITY_INDEX = ("noble-security", 1_143_768,
                  "b7be9a8de79bb585c392b22793d20c1e13eca0db3257c031823142c896d76228")
SECURITY_INDEX_UPSTREAM = ("https://snapshot.ubuntu.com/ubuntu/20261017T060000Z/"
                           "dists/noble-security/main/binary-amd64/Packages.xz")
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


def direct_package_window(pin, filename, origin, cap, length, digest):
    if pin is None:
        return None
    file_id = DIRECT_PACKAGE_FILES.get(pin["name"])
    if file_id is None:
        return None
    review = FOUR_PACKAGE_RECORDS[pin["name"]]
    eligible = (pin["pocket"], pin["version"], pin["arch"], pin["path"], length, digest)
    basename = Path(review[3]).name
    if eligible != review or pin["sha256"] != digest or cap != length or filename != basename:
        return None
    exact = f"https://launchpadlibrarian.net/{file_id}/{basename}"
    if origin == exact and official_url(origin, {"launchpadlibrarian.net"}):
        return DIRECT_PACKAGE_SECONDS
    return None


def fetch(out, origins, cap, digest=None, size=None, quick=False, *, budget, direct_package=None):
    temporary = out.with_suffix(out.suffix + ".part")
    default_limit = transfer_seconds(size if size is not None else cap)
    # Public inputs only. Log flight status for every bounded candidate,
    # including byte-identical-status failures; never log auth or signed URLs.
    for url in dict.fromkeys(origins):
        limit = direct_package_window(direct_package, out.name, url, cap, size, digest) or default_limit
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


def acquire_security_index_fixture(out, pocket, size, digest, *, budget, cache):
    # This is public compressed metadata, not trusted cache state. Both
    # identities are checked before opening any candidate; the ordinary
    # signed-index verifier below still authenticates the extracted bytes.
    C["need"]((pocket, size, digest) == SECURITY_INDEX, "wrong pocket or pin for security index fixture")
    budget.check()
    try:
        folder = os.open(cache, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        try:
            fd = os.open("noble-security.main.xz", os.O_RDONLY | os.O_NONBLOCK | os.O_NOFOLLOW, dir_fd=folder)
        finally:
            os.close(folder)
        with os.fdopen(fd, "rb") as source:
            st = os.fstat(source.fileno())
            C["need"](stat.S_ISREG(st.st_mode) and st.st_size == size,
                      "security index fixture is not a regular file of the exact signed size")
            raw = source.read(size+1)
    except OSError as exc:
        raise ValueError("security index fixture missing, symlink, or unreadable") from exc
    C["need"](len(raw) == size and hashlib.sha256(raw).hexdigest() == digest,
              "security index fixture bytes differ from pinned SHA256 or signed size")
    budget.check()
    with out.open("xb") as target:
        target.write(raw)
    print(json.dumps({"file":out.name, "upstream":SECURITY_INDEX_UPSTREAM, "bytes":size,
                      "status":"exact-security-index-fixture-pending-signature"}), flush=True)


def acquire_signed_index(out, pocket, route, pins, *, budget, cache=RELEASE_CACHE,
                         security_index_fixture=False):
    budget.check()
    acquire_release(out/(pocket + ".InRelease"), pocket, route["release"],
                    route["sizes"]["release"], pins["release_sha256"], budget=budget, cache=cache)
    index = out/(pocket + ".main.xz")
    if security_index_fixture:
        acquire_security_index_fixture(index, pocket, route["sizes"]["index"],
                                       pins["index_sha256"], budget=budget, cache=cache)
    else:
        fetch(index, route["index"], route["sizes"]["index"], pins["index_sha256"],
              route["sizes"]["index"], quick=True, budget=budget)
    budget.check()
    rows = {}
    for r in C["signed_index"](out, pocket, out/"ubuntu-archive-2018.gpg", out/"gpg-home", pins):
        ident = (r["Package"], r["Version"], r["Architecture"], r.get("Filename"))
        C["need"](ident not in rows or rows[ident] == r, f"{pocket}: conflicting exact signed package row")
        rows[ident] = r
    C["need"](rows, f"{pocket}: empty verified index")
    print(json.dumps({"pocket":pocket, "packages":len(rows),
                      "status":"canonical-signature-and-signed-index-verified"}), flush=True)
    return rows


def bind_packages(plan, approved, rows, base):
    """Bind the whole lock to freshly authenticated indexes before consulting cache."""
    records = {}
    tasks = [(pin, "debs") for pin in plan["packages"]] + [(pin, "base-debs") for pin in plan["base_abi_packages"]]
    for pin, folder in tasks:
        name, version, arch, path = (pin["name"], pin["version"], pin["arch"], pin["path"])
        signed = rows[pin["pocket"]].get((name, version, arch, path))
        C["need"](signed is not None, f"{name}: missing exact freshly signed package row")
        signed_size = int(signed["Size"])
        C["need"](0 < signed_size <= MAX_PACKAGE and pin["sha256"] == signed["SHA256"],
                  f"{name}: unreviewed size/pin")
        C["need"](folder != "base-debs" or base.get(name) == version, f"{name}: base ABI version drift")
        audited = approved["packages"][name]
        C["need"](audited["size"] == signed_size, f"{name}: transport report does not match signed size")
        basename = Path(path).name
        C["need"](basename not in records, f"{name}: ambiguous cache filename")
        records[basename] = (pin, folder, signed_size, audited["exact_url"])
    C["need"](len(records) == LOCKED_FILE_COUNT and
              sum(r[2] for r in records.values()) == LOCKED_PACKAGE_BYTES <= MAX_CACHE_BYTES,
              "unexpected count/total bytes for the exact Mesa package cache")
    return records


def cache_log(status, **extra):
    print(json.dumps({"package_cache":status, **extra}), flush=True)


class PackageCache:
    """Transport only: a raw restored namespace and a newly written, vetted union."""
    def __init__(self, path, out, records, budget, *, restored_ok=True):
        self.budget = budget
        self.reader = None
        self.members = frozenset()
        self.writer = path
        self.ready = out/"package-cache-export-ready"
        incoming = out/"untrusted-package-cache"
        try:
            # Cache actions must use the same path for restore and save. Move the
            # raw entry without following symlinks, then create a fresh output.
            path.rename(incoming)
        except FileNotFoundError:
            pass
        path.mkdir(mode=0o700)
        if not restored_ok:
            cache_log("cold-restore-failed")
            return
        try:
            fd = os.open(incoming, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        except OSError:
            cache_log("cold-no-regular-cache-directory")
            return
        names, count, size = set(), 0, 0
        try:
            with os.scandir(fd) as entries:
                for entry in entries:
                    budget.check()
                    count += 1
                    if count > LOCKED_FILE_COUNT or entry.name not in records or entry.name in names:
                        raise ValueError("unexpected member or count")
                    current = entry.stat(follow_symlinks=False)
                    size += current.st_size
                    if (not stat.S_ISREG(current.st_mode) or current.st_nlink != 1
                            or current.st_size != records[entry.name][2] or size > MAX_CACHE_BYTES):
                        raise ValueError("member kind, link or size mismatch")
                    names.add(entry.name)
        except (OSError, ValueError):
            os.close(fd)
            cache_log("cold-malformed-cache-namespace")
            return
        except BaseException:
            os.close(fd)
            raise
        self.reader, self.members = fd, frozenset(names)
        cache_log("subset-awaiting-byte-validation", files=count, bytes=size)

    def close(self):
        if self.reader is not None:
            os.close(self.reader)
            self.reader = None

    def copy_valid(self, dest, length, digest):
        if dest.name not in self.members:
            return False
        stage = dest.with_suffix(".deb.cache-part")
        try:
            self.budget.check()
            raw = os.open(dest.name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK, dir_fd=self.reader)
            with os.fdopen(raw, "rb") as source:
                st = os.fstat(source.fileno())
                if not stat.S_ISREG(st.st_mode) or st.st_nlink != 1 or st.st_size != length:
                    return False
                hashed, left = hashlib.sha256(), length
                with stage.open("xb") as target:
                    while left:
                        self.budget.check()
                        block = source.read(min(left, 1024 * 1024))
                        if not block:
                            return False
                        target.write(block)
                        hashed.update(block)
                        left -= len(block)
                if source.read(1) or hashed.hexdigest() != digest:
                    cache_log("member-digest-rejected", file=dest.name)
                    return False
            self.budget.check()
            stage.rename(dest)
            cache_log("member-exact-signed-bytes", file=dest.name, bytes=length)
            return True
        except OSError:
            cache_log("member-unreadable-cold", file=dest.name)
            return False
        finally:
            stage.unlink(missing_ok=True)

    def preserve(self, dest, *, export=True):
        self.budget.check()
        # Separate, fresh namespace, populated only after exact copy/hash or
        # exact origin download. No speculative objects or unverified links.
        os.link(dest, self.writer/dest.name, follow_symlinks=False)
        if export:
            self.ready.touch()
        cache_log("member-authenticated-in-staging", file=dest.name)


def package_origins(pin, basename, length, audited_url, *, four_package_snapshot=False):
    encoded = quote(pin["path"], safe="/~")
    existing = [audited_url, f"{BASE}/{encoded}",
                "https://launchpad.net/ubuntu/+archive/primary/+files/" + quote(basename, safe="~"),
                f"{SNAPSHOT}/{encoded}"]
    extra = FOUR_PACKAGE_RECORDS.get(pin["name"]) if four_package_snapshot else None
    if extra is None:
        return existing
    eligible = (pin["pocket"], pin["version"], pin["arch"], pin["path"], length, pin["sha256"])
    C["need"](eligible == extra and basename == Path(extra[3]).name,
              "06:00 package route refused for a different verified tuple or filename")
    origin = f"{FOUR_PACKAGE_SNAPSHOT}/{extra[3]}"
    C["need"](official_url(origin, {"snapshot.ubuntu.com"}) and
              urlsplit(origin).path == f"/ubuntu/20261017T060000Z/{extra[3]}",
              "unreviewed 06:00 official package route")
    return [origin, *existing]


def acquire_packages(out, records, *, budget, cache=None, four_package_snapshot=False):
    missing = []
    reused = 0
    for item in records.items():
        basename, (pin, folder, length, _) = item
        dest = out/folder/basename
        if cache is not None and cache.copy_valid(dest, length, pin["sha256"]):
            cache.preserve(dest, export=False)
            reused += 1
        else:
            missing.append(item)
    if reused:
        # Never publish a smaller "newest" subset by running out of time
        # while validating the previous one. Finish reading it before network.
        budget.check()
        cache.ready.touch()
    cache_log("restore-validation-complete", reused=reused, missing=len(missing))

    def deb(item):
        basename, (pin, folder, length, audited_url) = item
        name, version = pin["name"], pin["version"]
        dest = out/folder/basename
        fetch(dest, package_origins(pin, basename, length, audited_url,
                                    four_package_snapshot=four_package_snapshot),
              length, pin["sha256"], length, budget=budget,
              direct_package=pin if four_package_snapshot else None)
        if cache is not None:
            cache.preserve(dest)
        print(f"Verified package bytes: {name} {version}", flush=True)

    with ThreadPoolExecutor(max_workers=WORKERS) as pool:
        # Keep collecting independent completions even if another mirror fails,
        # without admitting a partially successful cohort.
        failures = []
        for future in [pool.submit(deb, item) for item in missing]:
            try:
                future.result()
            except (OSError, ValueError, SystemExit) as exc:
                failures.append(str(exc))
        if failures:
            raise SystemExit(f"incomplete exact acquisition ({len(failures)}): " + "; ".join(failures))


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--plan", type=Path, required=True)
    parser.add_argument("--new-inputs", type=Path, required=True)
    parser.add_argument("--transport", type=Path, required=True)
    parser.add_argument("--four-package-snapshot", action="store_true")
    parser.add_argument("--security-index-fixture", action="store_true")
    parser.add_argument("--package-cache", type=Path)
    parser.add_argument("--cold-package-cache", action="store_true")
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
        rows[pocket] = acquire_signed_index(out, pocket, approved["metadata"][pocket], p, budget=budget,
                                           security_index_fixture=a.security_index_fixture and pocket == SECURITY_INDEX[0])
    records = bind_packages(plan, approved, rows, base)
    cache = (PackageCache(a.package_cache, out, records, budget, restored_ok=not a.cold_package_cache)
             if a.package_cache is not None else None)
    try:
        acquire_packages(out, records, budget=budget, cache=cache,
                         four_package_snapshot=a.four_package_snapshot)
    finally:
        if cache is not None:
            cache.close()
    budget.check()
    signal.setitimer(signal.ITIMER_REAL, 0)
    print(f"Complete authenticated acquisition: {len(records)} fixed files", flush=True)


if __name__ == "__main__":
    main()
