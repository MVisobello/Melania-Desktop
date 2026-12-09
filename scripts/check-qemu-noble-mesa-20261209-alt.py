"""Read-only admission of the separately frozen Dec 9 Noble Mesa .5 metadata."""
import argparse
import json
from pathlib import Path, PurePosixPath
import runpy
import stat

C = runpy.run_path(str(Path(__file__).with_name("check-qemu-noble-mesa-payload.py")))
LOCK = Path(__file__).resolve().parents[1] / "docs/NATIVE-QEMU-NOBLE-MESA-20261209-ALT.json"
LOCK_SHA256 = "fcda097ed4d4bc32736120b9955fb18b272d2a81b0b8be6db0fd1ad3c19bdd78"
MESA_SPLIT = {"libegl-mesa0", "libgbm1", "libgl1-mesa-dri", "mesa-libgallium"}
MESA_VERSION = "25.2.8-0ubuntu0.24.04.5"


def fixed_file(path, size=None):
    info = path.stat(follow_symlinks=False)
    C["need"](stat.S_ISREG(info.st_mode) and (size is None or info.st_size == size),
              f"{path.name}: not regular bytes of exact signed size")
    return path


def load_lock(path):
    C["need"](C["sha"](fixed_file(path)) == LOCK_SHA256, "not the separately reviewed Dec 9 profile lock")
    plan = json.loads(path.read_text())
    C["need"](plan["image"] == {"build":"20261017","sha256":C["IMAGE"],"manifest_sha256":C["MANIFEST"]},
              "base image or admitted manifest changed")
    C["need"](set(plan["metadata"]) == set(C["POCKETS"]) and len(plan["packages"]) == 20
              and sum(p["size"] for p in plan["packages"]) == plan["additive_bytes"] == 41987966,
              "profile cohort size/count differs")
    C["need"]({p["name"] for p in plan["packages"] if p["pocket"] == "noble-updates"
               and p["version"] == MESA_VERSION} == MESA_SPLIT, "Mesa split is not the reviewed exact cohort")
    return plan


def row_identity(row):
    return row["Package"], row["Version"], row["Architecture"], row.get("Filename")


def signed_rows(plan, metadata, keyring, home):
    tabs = {}
    counts = {}
    for pocket in C["POCKETS"]:
        pins = plan["metadata"][pocket]
        fixed_file(metadata/f"{pocket}.InRelease", pins["release_size"])
        fixed_file(metadata/f"{pocket}.main.xz", pins["index_size"])
        rows = list(C["signed_index"](metadata, pocket, keyring, home, pins))
        C["need"](rows, f"{pocket}: empty exact signed index")
        table = {}
        for row in rows:
            key = row_identity(row)
            C["need"](key not in table or row == table[key], f"{pocket}: conflicting exact signed row")
            table[key] = row
        tabs[pocket] = table
        counts[pocket] = len(rows)
    return tabs, counts


def verify_cohort(plan, tabs, base, directory=None):
    chosen = []
    filenames = set()
    for pin in plan["packages"]:
        name, version, arch, path = (pin["name"], pin["version"], pin["arch"], pin["path"])
        f = PurePosixPath(path)
        row = tabs[pin["pocket"]].get((name, version, arch, path))
        C["need"](row is not None and row["SHA256"] == pin["sha256"] and int(row["Size"]) == pin["size"],
                  f"{name}: not the exact signed package tuple")
        C["need"](f.parts[0] == "pool" and ".." not in f.parts and f.suffix == ".deb" and f.name not in filenames,
                  f"{name}: invalid or ambiguous archive path")
        filenames.add(f.name)
        chosen.append(row)
    C["deps_complete"](chosen, base)
    if directory is not None:
        C["need"](directory.is_dir() and not directory.is_symlink() and
                  {p.name for p in directory.iterdir()} == filenames, "package directory is not the exact additive cohort")
        for pin in plan["packages"]:
            f = fixed_file(directory/PurePosixPath(pin["path"]).name, pin["size"])
            C["need"](C["sha"](f) == pin["sha256"], f"{f.name}: bytes differ from signed package")
    return len(chosen)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata", type=Path, required=True)
    parser.add_argument("--keyring", type=Path, required=True)
    parser.add_argument("--cloud-keyring", type=Path, required=True)
    parser.add_argument("--gpg-home", type=Path, required=True)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--metadata-only", action="store_true")
    mode.add_argument("--packages", type=Path, help="directory holding exactly the twenty locked DEB files")
    args = parser.parse_args()
    plan = load_lock(LOCK)
    for f in ("noble.manifest", "noble-image-SHA256SUMS", "noble-image-SHA256SUMS.gpg"):
        fixed_file(args.metadata/f)
    base = C["verify_cloud_manifest"](args.metadata, args.cloud_keyring, args.gpg_home)
    tabs, counts = signed_rows(plan, args.metadata, args.keyring, args.gpg_home)
    count = verify_cohort(plan, tabs, base, args.packages)
    print(json.dumps({"profile":plan["profile"], "lock_sha256":LOCK_SHA256, "image":plan["image"],
                      "verified_signed_index_rows":counts, "signed_cohort_count":count,
                      "signed_cohort_bytes":plan["additive_bytes"], "metadata":plan["metadata"],
                      "packages":plan["packages"], "package_archive_bytes_verified":args.packages is not None,
                      "actual_image_abi_verified":False, "target_guest_ran":False}, sort_keys=True))


if __name__ == "__main__":
    main()
