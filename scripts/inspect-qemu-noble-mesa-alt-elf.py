"""Static ELF requirements of the exact signed alternate Mesa archives; no ELFs execute."""
import argparse
from collections import defaultdict
import hashlib
import json
from pathlib import Path, PurePosixPath
import re
import runpy
import subprocess
import tarfile
import tempfile
import threading

SRC = Path(__file__).parent
ALT = runpy.run_path(str(SRC/"check-qemu-noble-mesa-20261209-alt.py"))
C = ALT["C"]
NEED = C["need"]
TAR_LIMIT = 256 * 1024**2
STAGE_LIMIT = 320 * 1024**2
ELF_LIMIT = 160 * 1024**2
ELF_COUNT = 96
MEMBER_LIMIT = 24_000
SONAME = re.compile(r"[A-Za-z0-9._+~-]+")
LIB = "usr/lib/x86_64-linux-gnu"
EXPECTED_SONAMES = {"libEGL.so.1", "libEGL_mesa.so.0", "libGLESv2.so.2", "libgbm.so.1"}


class Capped:
    def __init__(self, source):
        self.source = source
        self.left = TAR_LIMIT
    def read(self, n):
        NEED(0 < n <= 1024**2, "invalid streaming archive read")
        data = self.source.read(min(n,self.left+1))
        NEED(len(data) <= self.left, "expanded archive over exact bounded limit")
        self.left -= len(data)
        return data


def archive_path(name):
    if name in {".","./"}:
        return None
    raw = name.removeprefix("./").removesuffix("/")
    p = PurePosixPath(raw)
    NEED(0 < len(raw) <= 512 and raw == str(p) and not p.is_absolute() and
         all(x not in {"..","."} and all(32 <= ord(y) < 127 for y in x) for x in p.parts),
         "unexpected path in authenticated archive")
    return p


def runtime_path(package, path):
    return (path.is_relative_to(LIB) or
            package == "libllvm20" and path.is_relative_to("usr/lib/llvm-20/lib"))


def source_elfs(pin, package, work, totals):
    completed = []
    members = set()
    # dpkg-deb uses only the data.tar stream. No install or maintainer scripts.
    with subprocess.Popen(["/usr/bin/dpkg-deb","--fsys-tarfile",str(package)],
                          stdout=subprocess.PIPE, stderr=subprocess.DEVNULL) as proc:
        timer = threading.Timer(65, proc.kill)
        try:
            timer.start()
            stream = Capped(proc.stdout)
            with tarfile.open(fileobj=stream,mode="r|") as tf:
                for number, member in enumerate(tf,1):
                    NEED(number <= MEMBER_LIMIT and 0 <= member.size <= ELF_LIMIT, "archive member exceeds limits")
                    p = archive_path(member.name)
                    if p is None:
                        NEED(member.isdir(), "archive root role is not a directory")
                        continue
                    NEED(p not in members,"duplicate archive path")
                    members.add(p)
                    NEED(member.isdir() or member.isfile() or member.issym() or member.islnk(),
                         "special archive member refused")
                    # Never create or follow supplied links, and never identify
                    # ownership from any path outside the allowed library roots.
                    if not member.isfile() or not runtime_path(pin["name"],p) or ".so" not in p.name:
                        continue
                    with tf.extractfile(member) as content:
                        lead = content.read(4)
                        NEED(lead == b"\x7fELF", "runtime shared-library member is not ELF")
                        totals[0] += 1
                        totals[1] += member.size
                        NEED(totals[0] <= ELF_COUNT and totals[1] <= STAGE_LIMIT, "ELF stage exceeds cap")
                        f = work/f"{totals[0]:03}.elf"
                        left = member.size - len(lead)
                        with f.open("xb") as out:
                            out.write(lead)
                            while left:
                                data = content.read(min(left,1024**2))
                                NEED(data, "truncated archive ELF")
                                out.write(data)
                                left -= len(data)
                    completed.append((str(p),f))
            while stream.read(1024**2):
                pass
            NEED(proc.wait(timeout=5) == 0, "data archive reader failed")
        finally:
            timer.cancel()
            if proc.poll() is None:
                proc.kill()
    return completed


def read_elf(text):
    NEED(re.search(r"^\s*Class:\s+ELF64$",text,re.M) and "little endian" in text and
         re.search(r"^\s*Machine:\s+Advanced Micro Devices X86-64$",text,re.M) and
         re.search(r"^\s*Type:\s+DYN\b",text,re.M), "wrong ELF object ABI")
    def dynamic(tag,label):
        return re.findall(rf"\({tag}\)\s+{label}: \[([^\]]+)\]",text)
    needed = dynamic("NEEDED","Shared library")
    names = dynamic("SONAME","Library soname")
    NEED(len(names) <= 1 and len(needed) == len(set(needed)) and
         all(SONAME.fullmatch(x) for x in names+needed), "invalid or duplicate dynamic names")
    version_needs = defaultdict(set)
    current = None
    mode = False
    for line in text.splitlines():
        if line.startswith("Version needs section "):
            mode = True
        elif line.startswith("Version ") and "section " in line:
            mode = False
        if not mode:
            continue
        file = re.search(r"\bFile:\s+(\S+)",line)
        symbol = re.search(r"\bName:\s+(\S+)",line)
        if file:
            current = file[1]
            NEED(current in needed, "version-needs provider not in DT_NEEDED")
        if symbol:
            NEED(current is not None and SONAME.fullmatch(symbol[1]), "invalid version need")
            version_needs[current].add(symbol[1])
    paths = re.findall(r"\((?:RPATH|RUNPATH)\)\s+(?:Library rpath|Library runpath): \[([^\]]+)\]",text)
    ver = {k:sorted(v) for k,v in sorted(version_needs.items())}
    return {"soname":names[0] if names else None, "needed":needed, "version_needs":ver, "rpath":paths}


def inspect_archives(plan, packages):
    records = []
    totals = [0,0]
    with tempfile.TemporaryDirectory(prefix="melania-alt-elf-") as work:
        for p in plan["packages"]:
            for name, f in source_elfs(p,packages/PurePosixPath(p["path"]).name,Path(work),totals):
                proc = subprocess.run(["/usr/bin/readelf","--wide","-h","-l","-d","-V",str(f)],
                                      encoding="ascii",errors="strict",capture_output=True,check=True,
                                      env={"LC_ALL":"C","PATH":"/usr/bin:/bin"},timeout=15)
                records.append(dict(package=p["name"],path=name,sha256=C["sha"](f),**read_elf(proc.stdout)))
                f.unlink()
    return records


def partition(records):
    providers = {}
    external = defaultdict(set)
    for r in records:
        name = r["soname"]
        NEED(name not in providers or providers[name] == (r["package"],r["sha256"]),
             "multiple distinct ELF bodies advertise one additive SONAME")
        if name:
            providers[name] = (r["package"],r["sha256"])
    NEED(EXPECTED_SONAMES <= providers.keys(), "missing required EGL/GBM roles in exact additive ELF inventory")
    for r in records:
        for name in r["needed"]:
            if name not in providers:
                external[name].update(r["version_needs"].get(name, ()))
    return {name:sorted(versions) for name,versions in sorted(external.items())}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--metadata",type=Path,required=True)
    parser.add_argument("--keyring",type=Path,required=True)
    parser.add_argument("--cloud-keyring",type=Path,required=True)
    parser.add_argument("--gpg-home",type=Path,required=True)
    parser.add_argument("--packages",type=Path,required=True)
    a = parser.parse_args()
    plan = ALT["load_lock"](ALT["LOCK"])
    base = C["verify_cloud_manifest"](a.metadata,a.cloud_keyring,a.gpg_home)
    tabs, counts = ALT["signed_rows"](plan,a.metadata,a.keyring,a.gpg_home)
    count = ALT["verify_cohort"](plan,tabs,base,a.packages)
    elfs = inspect_archives(plan,a.packages)
    print(json.dumps({"profile":plan["profile"],"lock_sha256":ALT["LOCK_SHA256"],
          "source_signed_rows":counts,"verified_package_count":count,"elfs":elfs,
          "external_sonames_and_version_needs":partition(elfs),
          "additive_static_only":True,"helper_and_seat_closure_verified":False,
          "actual_image_abi_verified":False,"target_guest_ran":False},sort_keys=True))


if __name__ == "__main__":
    main()
