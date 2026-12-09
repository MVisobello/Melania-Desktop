"""One disposable VM loader verdict; never starts seatd, renderer, or a DRM test."""
import argparse
import fcntl
import hashlib
import json
import os
from pathlib import Path
import re
import stat
import struct
import tarfile
import subprocess

PAYLOAD=Path("/opt/melania-loader-only")
TRIPLE="usr/lib/x86_64-linux-gnu"
LOADER="ld-linux-x86-64.so.2"
IMAGE_BOOT=b"root=LABEL=cloudimg-rootfs ro console=tty1 console=ttyS0 drm_kms_helper.fbdev_emulation=0\n"
BASE_PREFIX=Path("/"+TRIPLE)
MESA_PREFIX=PAYLOAD/"mesa"/TRIPLE
SEAT_PREFIX=PAYLOAD/"seat"/TRIPLE
ROOT_PATHS={
    "helper":PAYLOAD/"fresh-black",
    "seatd":PAYLOAD/"seat/usr/sbin/seatd",
    "libseat":SEAT_PREFIX/"libseat.so.1",
    "egl":MESA_PREFIX/"libEGL.so.1",
    "egl_vendor":MESA_PREFIX/"libEGL_mesa.so.0",
    "gles":MESA_PREFIX/"libGLESv2.so.2",
    "gbm":MESA_PREFIX/"libgbm.so.1",
    "gbm_backend":MESA_PREFIX/"gbm/dri_gbm.so",
    "virtio_dri":MESA_PREFIX/"dri/virtio_gpu_dri.so",
    "kms_swrast":MESA_PREFIX/"dri/kms_swrast_dri.so",
    "swrast":MESA_PREFIX/"dri/swrast_dri.so",
}
HEX=re.compile(r"[a-f0-9]{64}")
SONAME=re.compile(r"[A-Za-z0-9][A-Za-z0-9_.+-]{0,127}")
INTERPRETER_ALIASES={f"/lib64/{LOADER}", f"/usr/lib64/{LOADER}",
                     f"/lib/x86_64-linux-gnu/{LOADER}",str(BASE_PREFIX/LOADER)}
RESOLVED=re.compile(r"\s*([^\s]+) => (/[^\s]+) \(0x[0-9a-f]+\)")
DIRECT=re.compile(r"\s*([^\s]+) \(0x[0-9a-f]+\)")


def need(test,why):
    if not test:
        raise ValueError(why)


def sha(path, cap=160*1024*1024):
    st=path.lstat()
    need(stat.S_ISREG(st.st_mode) and 0<st.st_size<=cap and st.st_uid==0
         and not st.st_mode & 0o022, "invalid root-owned immutable input role")
    with path.open("rb") as stream:
        return hashlib.file_digest(stream,"sha256").hexdigest()


def prove_vm():
    need(os.geteuid()==0 and Path("/proc/1/comm").read_bytes()==b"systemd\n"
         and os.environ.get("MELANIA_QEMU_LOADER_ONLY")=="YES_DISPOSABLE_QEMU"
         and Path("/sys/class/dmi/id/sys_vendor").read_text()=="QEMU\n"
         and Path("/sys/class/dmi/id/product_name").read_text()=="Melania-Noble-Loader-Only\n",
         "not the separately armed one-shot disposable guest")
    need(os.uname().release=="6.8.0-147-generic" and Path("/proc/cmdline").read_bytes()==IMAGE_BOOT
         and Path("/sys/module/drm_kms_helper/parameters/fbdev_emulation").read_bytes()==b"N\n"
         and not any(re.fullmatch(r"fb[0-9]+",p.name) for p in Path("/sys/class/graphics").iterdir())
         and {p.name for p in Path("/sys/class/net").iterdir()}=={"lo"},
         "pinned direct Noble boot or offline evidence missing")


def no_ambient_receipt(text):
    need(len(text)<=32*1024,"loader output exceeds exact diagnostic bound")
    resolved={}
    virtual=set()
    for line in text.splitlines():
        if m:=RESOLVED.fullmatch(line):
            n,raw=m.groups()
            if n in INTERPRETER_ALIASES:
                n=LOADER
        elif m:=DIRECT.fullmatch(line):
            raw=m[1]
            if raw=="linux-vdso.so.1":
                need(raw not in virtual,"repeated VDSO")
                virtual.add(raw)
                continue
            need(raw in INTERPRETER_ALIASES,
                 "unexpected bare loader row")
            n=LOADER
        else:
            raise ValueError("unexpected loader output, missing dependency or GNU version")
        path=Path(raw)
        need(SONAME.fullmatch(n) and path.is_absolute() and ".." not in path.parts
             and str(path)==raw and n not in resolved, "invalid or repeated loader role")
        resolved[n]=path
    need(0<len(resolved)<=48,"empty or excessive loader graph")
    return resolved


def witnesses(raw, expected, pins, hash_file=sha):
    found=no_ambient_receipt(raw)
    need(found.keys()==set(expected),"unexpected, incomplete or ambient loader closure")
    receipt={}
    for n,path in found.items():
        pin=pins[n]
        canonical=Path(pin["path"])
        prefix={"base":BASE_PREFIX,"seat":SEAT_PREFIX,"mesa":MESA_PREFIX}[pin["source"]]
        need(canonical.parent==prefix and HEX.fullmatch(pin["sha256"]), "invalid canonical ELF role policy")
        aliases={prefix/n,canonical}
        if prefix==BASE_PREFIX:
            aliases|={Path("/lib")/q.relative_to("/usr/lib") for q in aliases}
            if n==LOADER:
                aliases|={Path("/lib64")/n,Path("/usr/lib64")/n}
        need(path in aliases and path.resolve(strict=True)==canonical and
             hash_file(canonical)==pin["sha256"], "loader selected an unproven path or file")
        receipt[n]={"path":str(canonical),"sha256":pin["sha256"]}
    return receipt


def probe(policy, run=subprocess.run):
    need(policy["scope"]=="noble-alt-loader-only" and set(policy["roots"])==set(ROOT_PATHS)
         and 0<len(policy["providers"])<=48, "wrong or unbounded loader plan")
    loader=(BASE_PREFIX/LOADER)
    need(sha(loader)==policy["providers"][LOADER]["sha256"],"wrong actual base loader")
    guest={}
    for role,entry in ROOT_PATHS.items():
        root=policy["roots"][role]
        terminal=entry.resolve(strict=True)
        need(terminal==Path(root["terminal"]) and terminal.is_relative_to(PAYLOAD)
             and sha(terminal)==root["sha256"],"root ELF role differs from sealed seed")
        search=str(SEAT_PREFIX) if role in ("seatd","libseat") else f"{MESA_PREFIX}:{SEAT_PREFIX}"
        result=run([str(loader),"--inhibit-cache","--glibc-hwcaps-mask","","--library-path",search,"--list",str(terminal)],
                   capture_output=True,text=True,stdin=subprocess.DEVNULL,timeout=12,check=True,
                   env={"LANG":"C","LC_ALL":"C","PATH":"/usr/bin:/bin"})
        need(not result.stderr,"unverified stderr from actual loader")
        guest[role]=witnesses(result.stdout,root["needed_closure"],policy["providers"])
    return guest


BUNDLE_SERIAL="melania-mesa-bundle"
BUNDLE_CAP=48*1024*1024


def copy_exact_stream(src,dst,length,digest):
    need(0<length<=BUNDLE_CAP and length%512==0 and HEX.fullmatch(digest),
         "invalid signed optical-independent payload bound")
    h=hashlib.sha256()
    remaining=length
    while remaining:
        block=src.read(min(remaining,128*1024))
        need(block,"short read-only signed payload")
        dst.write(block)
        h.update(block)
        remaining-=len(block)
    need(not src.read(1) and h.hexdigest()==digest,"signed payload has trailing bytes or bad SHA256")


def require_bundle_serial(raw):
    # Linux 6.8 drivers/block/virtio_blk.c serial_show() returns strlen(buf),
    # not a sysfs_emit("...\n") line. Accept exactly the enrolled bytes.
    need(raw==BUNDLE_SERIAL.encode("ascii"), "unexpected raw VirtIO serial bytes")


def stage_bundle(payload,length,digest):
    need(0<length<=BUNDLE_CAP and length%512==0 and HEX.fullmatch(digest),
         "invalid read-only payload role bounds")
    alias=Path("/dev/disk/by-id")/("virtio-"+BUNDLE_SERIAL)
    node=alias.resolve(strict=True)
    need(alias.is_symlink() and node.parent==Path("/dev") and re.fullmatch(r"vd[a-z]",node.name),
         "expected unique enrolled VirtIO bundle device")
    progress("bundle-alias-verified")
    sys=Path("/sys/class/block")/node.name
    require_bundle_serial((sys/"serial").read_bytes())
    need((sys/"device/driver").resolve(strict=True)==Path("/sys/bus/virtio/drivers/virtio_blk")
         and (sys/"ro").read_bytes()==b"1\n",
         "wrong read-only VirtIO bundle identity")
    progress("bundle-sysfs-verified")
    fd=os.open(node,os.O_RDONLY|os.O_NOFOLLOW|os.O_CLOEXEC|os.O_NONBLOCK)
    out=payload/"mesa-additions.tar"
    try:
        st=os.fstat(fd)
        need(stat.S_ISBLK(st.st_mode) and
             (sys/"dev").read_text()==f"{os.major(st.st_rdev)}:{os.minor(st.st_rdev)}\n" and
             (sys/"size").read_text()==f"{length//512}\n" and
             struct.unpack("=Q",fcntl.ioctl(fd,0x80081272,bytes(8)))[0]==length and
             struct.unpack("=i",fcntl.ioctl(fd,0x125e,bytes(4)))[0]==1,
             "wrong held read-only block size, type or identity")
        progress("bundle-fd-verified")
        with os.fdopen(os.open(out,os.O_WRONLY|os.O_CREAT|os.O_EXCL|os.O_NOFOLLOW,0o600),"wb") as target:
            # Hash through the actual held descriptor, never through an
            # arbitrary guest mount, partition table or host bind.
            with os.fdopen(os.dup(fd),"rb") as source:
                copy_exact_stream(source,target,length,digest)
    finally:
        os.close(fd)


PLAN_SHA="fcda097ed4d4bc32736120b9955fb18b272d2a81b0b8be6db0fd1ad3c19bdd78"
SEAT_PINS={"seatd.deb":"63e1380bc564cb5e55e730e811d62b08bb6d1f9e5a4bb04ae22760dbc78adf6a",
           "libseat1.deb":"d6b1e6f19609044a6fc5f69a01305f3b869b588927ab3074e8a1dcea8d1c394f"}


def extract(payload,policy,bundle_sha):
    bundle=payload/"mesa-additions.tar"
    plan=payload/"mesa-plan.json"
    need(HEX.fullmatch(bundle_sha) and bundle_sha==policy["bundle_sha256"]
         and sha(bundle,48*1024*1024)==bundle_sha and sha(plan,65536)==PLAN_SHA,
         "wrong root-approved additive archives")
    pins={Path(p["path"]).name:p for p in json.loads(plan.read_text())["packages"]}
    need(len(pins)==20,"unexpected additive role count")
    inputs=payload/"deb-stage"
    inputs.mkdir(mode=0o700)
    prefixes={k:payload/k for k in ("mesa","seat")}
    for d in prefixes.values():
        d.mkdir(mode=0o700)
    seen=set()
    with tarfile.open(bundle,"r:") as entries:
        for member in entries:
            n=member.name
            need(n in pins and member.isfile() and n not in seen and member.size==pins[n]["size"],
                 "unexpected additive archive member")
            with entries.extractfile(member) as src,(inputs/n).open("xb") as dst:
                while data:=src.read(128*1024):
                    dst.write(data)
            need(sha(inputs/n,32*1024*1024)==pins[n]["sha256"],"wrong actual signed package role")
            seen.add(n)
    need(seen==pins.keys(),"incomplete locked archive cohort")
    for n,d in SEAT_PINS.items():
        need(sha(payload/n,128*1024)==d,"wrong exact seat package")
    for q,d in [(inputs/n,prefixes["mesa"]) for n in sorted(pins)]+[
                 (payload/n,prefixes["seat"]) for n in sorted(SEAT_PINS)]:
        subprocess.run(["/usr/bin/dpkg-deb","-x",str(q),str(d)], check=True,timeout=16,
                       stdin=subprocess.DEVNULL,env={"LANG":"C","PATH":"/usr/bin:/bin"})


def progress(value):
    print("MELANIA_NOBLE_ALT_LOADER_STAGE="+value,flush=True)


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--policy-sha",required=True)
    parser.add_argument("--bundle-sha",required=True)
    parser.add_argument("--bundle-bytes",type=int,required=True)
    a=parser.parse_args()
    prove_vm()
    progress("vm-admitted")
    path=PAYLOAD/"policy.json"
    need(HEX.fullmatch(a.policy_sha) and sha(path,256*1024)==a.policy_sha,
         "wrong root-approved sealed loader policy")
    policy=json.loads(path.read_text())
    need(a.bundle_sha==policy["bundle_sha256"],"wrong private signed bundle pin")
    progress("reading-bundle")
    stage_bundle(PAYLOAD,a.bundle_bytes,a.bundle_sha)
    progress("extracting-seed")
    extract(PAYLOAD,policy,a.bundle_sha)
    progress("listing-dependencies")
    # No ELF other than the immutable loader is executed. --list verifies the
    # dynamic paths; neither the helper nor the daemon's entry point is entered.
    results=probe(policy)
    progress("closures-checked")
    print("MELANIA_NOBLE_ALT_LOADER_ONLY="+json.dumps({
        "policy_sha256":a.policy_sha,"closures":results,"actual_loader_preflight_passed":True,
        "package_entrypoints_invoked":False,"gpu_seat_vt_mutation":False},sort_keys=True),flush=True)


if __name__=="__main__":
    main()
