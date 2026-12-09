"""Offline-only provenance and isolated-loader checks; never touches a seat."""
import argparse
import hashlib
import json
import lzma
from pathlib import Path, PurePosixPath
import re
import subprocess
import tarfile

KEY = "F6ECB3762474EDA9D21B7022871920D1991BC93C"
CLOUD_KEY = "D2EB44626FDDC30B513D5BB71A5D6C4C7DB87C81"
IMAGE = "04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94"
MANIFEST = "78d7da6ab1556daa6c0f685bf4e0e3da36395f170e8fad411d7ba032f14d08c2"
INDEX_PATH = "main/binary-amd64/Packages.xz"
POCKETS = ("noble", "noble-updates", "noble-security")
TRIPLE = "usr/lib/x86_64-linux-gnu"
SONAMES = {
    "libgbm.so.1": ("gbm_create_device", "gbm_surface_lock_front_buffer"),
    "libEGL.so.1": ("eglGetPlatformDisplay", "eglCreatePlatformWindowSurface"),
    "libGLESv2.so.2": ("glReadPixels", "glClear"),
    "libEGL_mesa.so.0": ("__egl_Main",),
}
DRIVERS = {
    "virtio_gpu_dri.so": "__driDriverGetExtensions_virtio_gpu",
    "kms_swrast_dri.so": "__driDriverGetExtensions_kms_swrast",
    "swrast_dri.so": "__driDriverGetExtensions_swrast",
}


def need(ok, message):
    if not ok:
        raise ValueError(message)


def sha(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def run(args, **kw):
    p = subprocess.run(args, text=True, capture_output=True, check=True, timeout=90, **kw)
    return p.stdout


def signed_index(directory, pocket, keyring, home, expected):
    release = directory / (pocket + ".InRelease")
    index = directory / (pocket + ".main.xz")
    opts = ["gpg", "--no-options", "--batch", "--homedir", str(home),
            "--no-default-keyring", "--keyring", str(keyring)]
    # The checked historical Release/index hash is fixed in the reviewed
    # plan. Do not disable freshness for a dynamic or unreviewed archive.
    need(sha(release) == expected["release_sha256"] and sha(index) == expected["index_sha256"],
         f"{pocket}: pinned Release/index digest mismatch")
    status = run(opts + ["--status-fd", "1", "--verify", str(release)])
    keys = [l.split()[2] for l in status.splitlines() if l.startswith("[GNUPG:] VALIDSIG ")]
    need(keys == [KEY], f"{pocket}: wrong exact Ubuntu archive signer")
    signed = run(opts + ["--decrypt", str(release)])
    need(f"Suite: {pocket}" in signed.splitlines() and "Codename: noble" in signed.splitlines(),
         f"{pocket}: wrong target archive")
    section = re.search(r"^SHA256:\n((?: [^\n]+\n)+)", signed, re.M)
    need(section is not None, f"{pocket}: missing signed SHA256 section")
    entries = [l.split() for l in section[1].splitlines()]
    need([r for r in entries if r[2] == INDEX_PATH] == [[sha(index), str(index.stat().st_size), INDEX_PATH]],
         f"{pocket}: package index not bound to signed Release")
    with lzma.open(index, "rt", encoding="utf-8") as handle:
        return package_rows(handle.read())


def package_rows(text):
    for paragraph in text.split("\n\n"):
        parsed = dict(l.split(": ", 1) for l in paragraph.splitlines()
                      if l and not l.startswith((" ", "\t")) and ": " in l)
        if parsed.get("Architecture") in ("amd64", "all") and "Package" in parsed:
            yield parsed


def verify_cloud_manifest(metadata, keyring, home):
    checksums = metadata / "noble-image-SHA256SUMS"
    signed = metadata / "noble-image-SHA256SUMS.gpg"
    status = run(["gpg", "--no-options", "--batch", "--homedir", str(home),
                  "--no-default-keyring", "--keyring", str(keyring),
                  "--status-fd", "1", "--verify", str(signed), str(checksums)])
    keys = [l.split()[2] for l in status.splitlines() if l.startswith("[GNUPG:] VALIDSIG ")]
    need(keys == [CLOUD_KEY], "wrong Canonical Cloud Image signer")
    expected = [l for l in checksums.read_text().splitlines() if
                any(l.endswith(" *noble-server-cloudimg-amd64." + ext) for ext in ("img", "manifest"))]
    need(set(expected) == {f"{IMAGE} *noble-server-cloudimg-amd64.img",
                           f"{MANIFEST} *noble-server-cloudimg-amd64.manifest"} and len(expected) == 2,
         "Canonical image manifest not bound to exact trusted base")
    return base_versions(metadata / "noble.manifest")


def base_versions(manifest):
    need(sha(manifest) == MANIFEST, "not the exact Canonical 20261017 AMD64 manifest")
    out = {}
    for row in manifest.read_text().splitlines():
        p, v = row.split()
        name, _, arch = p.partition(":")
        if arch in ("", "amd64", "all"):
            need(name not in out, "ambiguous manifest package")
            out[name] = v
    return out


def dependency_ok(term, versions):
    m = re.fullmatch(r"([a-z0-9][a-z0-9+.-]*)(?::(?:any|native|amd64))?(?: \((>=|<=|=|<<|>>) ([^() ]+)\))?",
                     term.strip())
    need(m, f"unreviewed or virtual dependency syntax: {term}")
    name, compare, expected = m.groups()
    actual = versions.get(name)
    return bool(actual and (not compare or subprocess.run(
        ["dpkg", "--compare-versions", actual, compare, expected], timeout=5).returncode == 0))


def deps_complete(rows, base):
    versions = dict(base)
    planned = {r["Package"]: r["Version"] for r in rows}
    need(len(planned) == len(rows) and not planned.keys() & base.keys(), "dependency plan overwrites image package")
    versions.update(planned)
    for r in rows:
        for field in ("Depends", "Pre-Depends"):
            for conjunct in filter(None, r.get(field, "").split(",")):
                need(any(dependency_ok(option, versions) for option in conjunct.split("|")),
                     f"{r['Package']}: unsatisfied {field}: {conjunct}")


def matches_packages(pins, tabs, directory):
    verified = []
    for pin in pins:
        name, version, arch, path = (pin["name"], pin["version"], pin["arch"], pin["path"])
        label = PurePosixPath(path)
        need(label.parts[0] == "pool" and ".." not in label.parts and label.suffix == ".deb", "invalid signed package path")
        title = Path(directory) / label.name
        row = tabs[pin["pocket"]].get((name, version, arch, path))
        need(row and pin["sha256"] == row["SHA256"] == sha(title) and title.stat().st_size == int(row["Size"]),
             f"{name}: package bytes differ from signed plan")
        verified.append((row, title))
    return verified


def verify_payload(plan, metadata, packages, keyring, cloud_keyring, home, abi=None):
    needed = {"libgbm1", "libegl1", "libegl-mesa0", "libgles2", "libgl1-mesa-dri"}
    pins = plan["packages"]
    need(needed <= {r["name"] for r in pins}, "incomplete signed graphics runtime")
    meta = plan["metadata"]
    need(set(meta) == set(POCKETS), "missing required signed archive metadata")
    base = verify_cloud_manifest(metadata, cloud_keyring, home)
    tabs = {}
    for pocket in POCKETS:
        tabs[pocket] = {(r["Package"], r["Version"], r["Architecture"], r.get("Filename")): r
                        for r in signed_index(metadata, pocket, keyring, home, meta[pocket])}
    verified = matches_packages(pins, tabs, packages)
    deps_complete([row for row, _ in verified], base)
    base_abi = []
    if abi is not None:
        checked = matches_packages(plan["base_abi_packages"], tabs, abi)
        need(checked and all(base.get(r["Package"]) == r["Version"] for r, _ in checked),
             "loader reference package does not match exact image manifest")
        base_abi = [p for _, p in checked]
    return [p for _, p in verified], base_abi


def confined(root, file):
    actual = (root / file).resolve(strict=True)
    need(actual.is_relative_to(root) and actual.is_file(), f"escaped isolated prefix: {file}")
    return actual


def exported_symbols(elf):
    table = run(["readelf", "--wide", "--dyn-syms", str(elf)])
    return {f[7].split("@", 1)[0] for l in table.splitlines() if len(f := l.split()) > 7
            and f[0].endswith(":") and f[6] != "UND" and f[4] in ("GLOBAL", "WEAK")}


def verify_prefix(root, base=None):
    root = root.resolve(strict=True)
    vendor = confined(root, "usr/share/glvnd/egl_vendor.d/50_mesa.json")
    v = json.loads(vendor.read_text())
    need(v.get("ICD", {}).get("library_path") == "libEGL_mesa.so.0", "not exact Mesa EGL vendor route")
    targets = []
    for soname, syms in SONAMES.items():
        elf = confined(root, f"{TRIPLE}/{soname}")
        info = run(["readelf", "--wide", "-h", "-d", str(elf)])
        need("Advanced Micro Devices X86-64" in info and f"Library soname: [{soname}]" in info and
             set(syms) <= exported_symbols(elf), f"{soname}: wrong SONAME, ELF ABI or exports")
        targets.append(elf)
    for name, sym in DRIVERS.items():
        elf = confined(root, f"{TRIPLE}/dri/{name}")
        need(sym in exported_symbols(elf), f"{name}: missing driver export")
        targets.append(elf)
    if base is not None:
        base = base.resolve(strict=True)
        loader = confined(base, "usr/lib/x86_64-linux-gnu/ld-linux-x86-64.so.2")
        search = f"{root / TRIPLE}:{base / TRIPLE}"
        for elf in targets:
            tree = run([str(loader), "--inhibit-cache", "--library-path", search, "--list", str(elf)],
                       env={"LANG":"C"})
            for line in tree.strip().splitlines():
                if "=>" not in line:
                    continue
                addr = line.split("=>", 1)[1].strip().split()[0]
                need(addr != "not", f"unresolved ELF dependency: {line}")
                real = Path(addr).resolve(strict=True)
                need(real.is_relative_to(root) or real.is_relative_to(base), f"unexpected ambient loader path: {line}")
    return vendor


def write_bundle(path, packages):
    # Deterministic USTAR, only verified additive archive bytes. No store of
    # installed/reference ABI packages in the guest payload.
    with tarfile.open(path, mode="x", format=tarfile.USTAR_FORMAT) as tar:
        for deb in packages:
            info = tar.gettarinfo(deb, arcname=deb.name)
            need(info.isfile(), "bundle member is not a regular package file")
            info.uid = info.gid = info.mtime = 0
            info.mode = 0o600
            info.uname = info.gname = ""
            with deb.open("rb") as f:
                tar.addfile(info, f)


def extract_archive_files(packages, prefix):
    prefix.mkdir(mode=0o700)
    for deb in packages:
        # File extraction only. No package install, triggers, maintainer
        # scripts, /dev mounts, system linker config or live driver access.
        subprocess.run(["dpkg-deb", "-x", str(deb), str(prefix)], check=True, timeout=60)


if __name__ == "__main__":
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--plan", type=Path, required=True)
    p.add_argument("--metadata", type=Path, required=True)
    p.add_argument("--packages", type=Path, required=True)
    p.add_argument("--keyring", type=Path, required=True)
    p.add_argument("--cloud-keyring", type=Path, required=True)
    p.add_argument("--gpg-home", type=Path, required=True)
    p.add_argument("--new-prefix", type=Path, required=True)
    p.add_argument("--base-abi-packages", type=Path)
    p.add_argument("--new-base-abi-prefix", type=Path)
    p.add_argument("--write-bundle", type=Path)
    a = p.parse_args()
    if (a.base_abi_packages is None) != (a.new_base_abi_prefix is None):
        p.error("isolated ABI mode requires both matching base package input and fresh prefix")
    if a.write_bundle is not None and a.base_abi_packages is None:
        p.error("bundle production also requires signed exact-version ABI lane")
    packages, base = verify_payload(json.loads(a.plan.read_text()), a.metadata, a.packages,
                                    a.keyring.resolve(strict=True), a.cloud_keyring.resolve(strict=True),
                                    a.gpg_home.resolve(strict=True), a.base_abi_packages)
    extract_archive_files(packages, a.new_prefix)
    if base:
        extract_archive_files(base, a.new_base_abi_prefix)
    print("Validated offline EGL vendor:", verify_prefix(a.new_prefix, a.new_base_abi_prefix))
    if a.write_bundle is not None:
        write_bundle(a.write_bundle, packages)
        print("Verified additive bundle SHA256:", sha(a.write_bundle))
    print("Validation mode:", "static + signed base ABI loader paths" if base else "static only; no base ABI loader paths")
