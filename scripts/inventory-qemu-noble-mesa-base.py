"""Inventory only the exact pinned offline Noble image through a private read-only appliance."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import runpy
import stat
import subprocess
import tempfile
import time

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
IMAGE_CAP = 1024**3
STATUS_CAP = 3 * 1024**2
INSPECTION_SECONDS = 340
ROLE_PATHS = ("/var", "/var/lib", "/var/lib/dpkg", "/var/lib/dpkg/status")
ROLE_TAGS = ("MELANIA_STAT_VAR", "MELANIA_STAT_LIB", "MELANIA_STAT_DPKG", "MELANIA_STAT_STATUS")
GUESTFISH = "/usr/bin/guestfish"
QEMU_IMG = "/usr/bin/qemu-img"


def need(condition, message):
    if not condition:
        raise ValueError(message)


def parse_status(raw):
    need(0 < len(raw) <= STATUS_CAP and b"\0" not in raw and b"\r" not in raw, "invalid dpkg status bytes")
    installed = {}
    seen = set()
    for block in raw.decode("utf-8").strip().split("\n\n"):
        fields = {}
        for line in block.splitlines():
            if line.startswith((" ", "\t")):
                continue
            key, sep, value = line.partition(":")
            need(sep and re.fullmatch(r"[A-Za-z0-9][A-Za-z0-9-]*", key) and key not in fields,
                 "malformed or duplicate dpkg field")
            fields[key] = value.strip()
        need("Status" in fields and "Package" in fields, "missing dpkg status/name")
        status = fields["Status"].split()
        need(len(status) == 3, "malformed package status")
        if status[2] != "installed":
            need(status[2] in {"not-installed", "config-files"}, "partially configured package in base")
            continue
        need(status[0] in {"install", "hold"} and status[1] == "ok", "not a clean installed package")
        package, version, arch = fields["Package"], fields.get("Version", ""), fields.get("Architecture", "")
        need(re.fullmatch(r"[a-z0-9][a-z0-9+.-]*", package) and
             re.fullmatch(r"[0-9A-Za-z.+:~_-]+", version) and arch in {"all", "amd64"},
             "invalid package, version, or foreign architecture in base")
        need(package not in seen, "ambiguous installed package in base")
        seen.add(package)
        installed[package] = (version, arch)
    need(installed, "empty installed base inventory")
    return installed


def role_status(output):
    """Parse only framed lstatns records for fixed guest paths; never follow links."""
    lines = output.splitlines()
    need(lines[:1] == ["MELANIA_INSPECT_ROOT"] and len(lines) >= 2 and
         re.fullmatch(r"/dev/sd[a-z][1-9][0-9]*", lines[1]), "one inspected disk root required")
    root = lines[1]
    index = 2
    sizes = []
    for pos, tag in enumerate(ROLE_TAGS):
        need(index < len(lines) and lines[index] == tag, "unexpected role marker/inspection roots")
        index += 1
        vals = {}
        while index < len(lines) and not lines[index].startswith("MELANIA_"):
            m = re.fullmatch(r"st_([a-z_]+):\s*(-?[0-9]+)", lines[index])
            need(m and m[1] not in vals, "invalid or duplicate lstatns field")
            vals[m[1]] = int(m[2])
            index += 1
        need({"mode", "size", "nlink"} <= vals.keys() and vals["nlink"] > 0, "missing guest stat fields")
        if pos < len(ROLE_TAGS)-1:
            need(stat.S_ISDIR(vals["mode"]), "guest role parent is not an actual directory")
        else:
            need(stat.S_ISREG(vals["mode"]) and vals["nlink"] == 1 and
                 0 < vals["size"] <= STATUS_CAP, "guest dpkg status is not a bounded single regular file")
        sizes.append(vals["size"])
    need(index == len(lines), "extra guestfish inspection output")
    return root, sizes[-1]


def snapshot(st):
    need(stat.S_ISREG(st.st_mode) and 0 < st.st_size <= IMAGE_CAP, "base image is not a bounded regular file")
    return (st.st_dev, st.st_ino, st.st_size, st.st_mtime_ns, st.st_ctime_ns)


def streamed_sha(fd, length):
    os.lseek(fd, 0, os.SEEK_SET)
    hashed = hashlib.sha256()
    remaining = length
    while remaining:
        block = os.read(fd, min(4 * 1024**2, remaining))
        need(block, "base image truncated while hashing")
        hashed.update(block)
        remaining -= len(block)
    need(not os.read(fd, 1), "base image grew while hashing")
    return hashed.hexdigest()


def standalone_qcow2(value, length):
    need(isinstance(value, dict) and value.get("format") == "qcow2" and
         type(value.get("virtual-size")) is int and value["virtual-size"] >= length,
         "unexpected QEMU disk format or virtual size")
    def check(obj):
        if isinstance(obj, dict):
            for key, child in obj.items():
                need(not any(word in key for word in ("backing", "data-file", "encrypt")) or
                     child is None or child is False or child == "", "qcow2 references another file or encrypted data")
                check(child)
        elif isinstance(obj, list):
            for child in obj:
                check(child)
    check(value)


def private_env(work):
    return {"PATH":"/usr/bin:/bin", "LC_ALL":"C", "HOME":str(work), "TMPDIR":str(work),
            "LIBGUESTFS_CACHEDIR":str(work), "LIBGUESTFS_TMPDIR":str(work),
            "LIBGUESTFS_BACKEND":"direct", "LIBGUESTFS_BACKEND_SETTINGS":"force_tcg",
            "LIBGUESTFS_HV":"/usr/bin/qemu-system-x86_64"}


def inventory(image, manifest, *, run=subprocess.run, expected=C["IMAGE"]):
    """Use only the held source FD. Injectable run/expected exist for local tests, not CLI."""
    fd = os.open(image, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        initial = snapshot(os.fstat(fd))
        first = streamed_sha(fd, initial[2])
        need(first == expected and snapshot(os.fstat(fd)) == initial, "base image SHA256 before appliance does not match")
        # Child/appliance reopens the held descriptor through the calling
        # process, never the untrusted filesystem name supplied by caller.
        held = f"/proc/{os.getpid()}/fd/{fd}"
        deadline = time.monotonic()+INSPECTION_SECONDS
        with tempfile.TemporaryDirectory(prefix="melania-noble-base-") as dirname:
            work = Path(dirname)
            def command(argv):
                left = deadline-time.monotonic()
                need(left > 0, "read-only inventory appliance deadline")
                return run(argv, cwd=work, env=private_env(work), timeout=min(180,left),
                           text=True, capture_output=True, check=True).stdout
            try:
                raw_info = command([QEMU_IMG, "info", "--output=json", "-f", "qcow2", held])
                standalone_qcow2(json.loads(raw_info), initial[2])
                guestfish = [GUESTFISH, "--ro", "--format=qcow2", "-a", held, "-i"]
                inspector = ["echo", "MELANIA_INSPECT_ROOT", ":", "inspect-get-roots"]
                for tag, path in zip(ROLE_TAGS, ROLE_PATHS):
                    inspector += [":", "echo", tag, ":", "lstatns", path]
                root, length = role_status(command(guestfish+inspector))
                stage = work/"dpkg-status"
                need(not stage.exists(), "stale host inventory stage")
                need(not command(guestfish+["download", ROLE_PATHS[-1], str(stage)]).strip(),
                     "unexpected guestfish download stdout")
                statusfd = os.open(stage, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
                with os.fdopen(statusfd, "rb") as f:
                    info = os.fstat(f.fileno())
                    need(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size == length,
                         "misbound guest status host stage")
                    data = f.read(length+1)
                need(len(data) == length, "guest status byte length differs from lstatns")
                installed = parse_status(data)
                got = {p:v[0] for p,v in installed.items()}
                want = set(manifest)
                need(got == manifest, "installed status differs from signed manifest: "
                     f"missing={len(want-got.keys())}, extra={len(got.keys()-want)}, "
                     f"version_drift={sum(got[p]!=manifest[p] for p in want & got.keys())}")
            finally:
                # Rehash even when the appliance failed. An exception above
                # does not suppress these mandatory ending custody checks.
                last = streamed_sha(fd, initial[2])
                need(last == first and snapshot(os.fstat(fd)) == initial,
                     "base image SHA256 or held inode changed during read-only inventory")
        return {"image_before_sha256":first, "image_after_sha256":last, "bytes":initial[2],
                "guest_inspected_root":root, "source_role":"guest:/var/lib/dpkg/status",
                "dpkg_status_sha256":hashlib.sha256(data).hexdigest(),
                "dpkg_status_bytes":len(data), "installed_manifest_exact":True,
                "installed_count":len(installed), "actual_image_abi_verified":False,
                "target_guest_ran":False}
    finally:
        os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--metadata", type=Path, required=True)
    parser.add_argument("--cloud-keyring", type=Path, required=True)
    parser.add_argument("--gpg-home", type=Path, required=True)
    args = parser.parse_args()
    base = C["verify_cloud_manifest"](args.metadata, args.cloud_keyring, args.gpg_home)
    receipt = inventory(args.image, base)
    print(json.dumps({"profile":"noble-20261017-base-inventory-only",
                      "signed_manifest_sha256":C["MANIFEST"], **receipt}, sort_keys=True))


if __name__ == "__main__":
    main()
