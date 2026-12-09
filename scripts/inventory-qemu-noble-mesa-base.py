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
# Ordered libguestfs 1.52.0 statns ABI as printed by stock guestfish.
STATNS_FIELDS = (
    "st_dev", "st_ino", "st_mode", "st_nlink", "st_uid", "st_gid", "st_rdev", "st_size",
    "st_blksize", "st_blocks", "st_atime_sec", "st_atime_nsec", "st_mtime_sec", "st_mtime_nsec",
    "st_ctime_sec", "st_ctime_nsec", "st_spare1", "st_spare2", "st_spare3", "st_spare4",
    "st_spare5", "st_spare6",
)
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
        for field in STATNS_FIELDS:
            label = field + ": "
            value = lines[index][len(label):] if index < len(lines) and lines[index].startswith(label) else ""
            need(re.fullmatch(r"(?:0|-?[1-9][0-9]{0,18})", value),
                 f"{tag}: missing, reordered or invalid stock lstatns field {field}")
            number = int(value)
            need(-(2**63) <= number < 2**63, f"{tag}: stock lstatns field {field} exceeds int64")
            vals[field[3:]] = number
            index += 1
        need(vals["nlink"] > 0, "missing guest stat link")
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


def appliance_binding(appliance, modules_root=Path("/lib/modules")):
    kernel, release, want = appliance
    need(re.fullmatch(r"[0-9]+\.[0-9]+\.[0-9]+-[0-9]+-generic", release)
         and re.fullmatch(r"[0-9a-f]{64}", want), "invalid private appliance release/hash")
    need(kernel.is_absolute() and kernel.resolve(strict=True) == kernel
         and kernel.name == f"vmlinuz-{release}", "not the fixed private appliance kernel path")
    home = kernel.parent.stat(follow_symlinks=False)
    need(stat.S_ISDIR(home.st_mode) and home.st_uid == os.getuid() and stat.S_IMODE(home.st_mode) == 0o700,
         "appliance kernel staging is not private")
    fd = os.open(kernel, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK)
    try:
        info = os.fstat(fd)
        need(stat.S_ISREG(info.st_mode) and info.st_uid == os.getuid() and info.st_nlink == 1
             and stat.S_IMODE(info.st_mode) == 0o600 and 0x300 <= info.st_size <= 64*1024**2,
             "appliance kernel is not an owned, bounded single regular file")
        s = snapshot(info)
        header = os.pread(fd, 0x210, 0)
        need(header[0x202:0x206] == b"HdrS", "appliance is not a Linux x86 bzImage")
        offset = int.from_bytes(header[0x20e:0x210],"little")
        limit = (header[0x1f1] or 4)*0x200
        need(0 < offset < limit and (limit-offset) >= len(release)+2, "invalid bzImage release pointer")
        actual, sep, _ = os.pread(fd, min(256,limit-offset), 0x200+offset).partition(b"\0")
        need(sep and actual.split(b" ",1)[0] == release.encode("ascii"), "kernel bytes and modules release differ")
        need(streamed_sha(fd, info.st_size) == want and snapshot(os.fstat(fd)) == s,
             "private copied appliance kernel hash differs")
    finally:
        os.close(fd)
    modules = modules_root/release
    m = modules.stat(follow_symlinks=False)
    need(stat.S_ISDIR(m.st_mode) and m.st_uid == 0 and not m.st_mode & 0o022 and
         modules.resolve(strict=True) == modules_root.resolve(strict=True)/release,
         "appliance modules are not the fixed distro directory")
    return {"SUPERMIN_KERNEL":str(kernel), "SUPERMIN_MODULES":str(modules),
            "SUPERMIN_KERNEL_VERSION":release}, s


def inventory(image, manifest, *, run=subprocess.run, expected=C["IMAGE"], appliance=None, observe=None):
    """Use only the held source FD. Injectable run/expected exist for local tests, not CLI."""
    supermin, boot_state = appliance_binding(appliance) if appliance else ({}, None)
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
                env = private_env(work)
                if argv[0] == GUESTFISH:
                    env.update(supermin)
                return run(argv, cwd=work, env=env, timeout=min(180,left),
                           text=True, capture_output=True, check=True).stdout
            observation = {}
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
                if observe is not None:
                    observation = {"read_only_observation":observe(command,guestfish,work,root,data,installed)}
            finally:
                # Rehash even when the appliance failed. An exception above
                # does not suppress these mandatory ending custody checks.
                last = streamed_sha(fd, initial[2])
                need(last == first and snapshot(os.fstat(fd)) == initial,
                     "base image SHA256 or held inode changed during read-only inventory")
                if appliance:
                    need(appliance_binding(appliance)[1] == boot_state, "private appliance kernel changed")
        return {"image_before_sha256":first, "image_after_sha256":last, "bytes":initial[2],
                "guest_inspected_root":root, "source_role":"guest:/var/lib/dpkg/status",
                "dpkg_status_sha256":hashlib.sha256(data).hexdigest(),
                "dpkg_status_bytes":len(data), "installed_manifest_exact":True,
                "installed_count":len(installed), "actual_image_abi_verified":False,
                "appliance_kernel_sha256":appliance[2] if appliance else None,
                "appliance_kernel_release":appliance[1] if appliance else None,
                "target_guest_ran":False, **observation}
    finally:
        os.close(fd)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=Path, required=True)
    parser.add_argument("--metadata", type=Path, required=True)
    parser.add_argument("--cloud-keyring", type=Path, required=True)
    parser.add_argument("--gpg-home", type=Path, required=True)
    parser.add_argument("--appliance-kernel", type=Path)
    parser.add_argument("--appliance-release")
    parser.add_argument("--appliance-sha256")
    args = parser.parse_args()
    appliance = (args.appliance_kernel, args.appliance_release, args.appliance_sha256)
    if any(v is not None for v in appliance) and not all(v is not None for v in appliance):
        parser.error("private appliance kernel, release and SHA256 must be provided together")
    base = C["verify_cloud_manifest"](args.metadata, args.cloud_keyring, args.gpg_home)
    receipt = inventory(args.image, base, appliance=appliance if all(appliance) else None)
    print(json.dumps({"profile":"noble-20261017-base-inventory-only",
                      "signed_manifest_sha256":C["MANIFEST"], **receipt}, sort_keys=True))


if __name__ == "__main__":
    main()
