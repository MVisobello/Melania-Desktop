"""Refuse .5 renderer launch without the exact real loader-only proof."""
import hashlib
import io
import json
from pathlib import Path
import sys
import zipfile

ARCHIVE="24a3862c7a434f5853eb4d348c308c0f8f70a5aaccde6e03c99e85b4a229c141"
POLICY="5fb3a5aa38e48c3b04e1865dcf747fd24a4cf88a5555143776d30b6e619b9de8"
BUNDLE="bd9541d461cd625c5f3ab150d7c7370f2fda994c2744057d4080aa0974859358"
HELPER="09fae09d145340f123a08db250d2c75653c6fc676fe7efd73f8bee4c690234de"
IMAGE="04e8f2461a16a44e78a370284471f29616cdd9baf1893df25807b71f985b6c94"
BOOT="be82fb7b8d5bf6a8c6ad306abb93ea6aa9ce0abd4cd073e0c67459f7a528a72c"
PLAN="fcda097ed4d4bc32736120b9955fb18b272d2a81b0b8be6db0fd1ad3c19bdd78"
MEMBERS={
  "verified-loader-only.json":"9b11463facfab90fd89f59a7ba5d0d13e200b371c37a0ed61fa1b3a36b13cd4e",
  "evidence-envelope.json":"406fc23122bcf2c5b6246690fadbd2987528b97bc3707ebd3206eb55fb466bdc",
  "boot-status.json":"af528b30bb51ef9e606564508f39a86a987f07ce7454b540bb27f84af40ad886",
}
GUEST_MARKER=f"MELANIA_NOBLE_ALT_RENDERER_GUEST_LOADER_POLICY={POLICY}"
REPORT=b"noble-alt-25.2.8-0ubuntu0.24.04.5\n"
ADMITTED=f"actual .5 loader artifact=16325687790 sha={ARCHIVE} policy={POLICY}\n".encode()

def need(ok,message):
    if not ok:
        raise ValueError(message)

def sha(b):
    return hashlib.sha256(b).hexdigest()

def artifact(zip_bytes):
    need(0<len(zip_bytes)<=16*1024 and sha(zip_bytes)==ARCHIVE,"wrong exact positive actual loader archive")
    with zipfile.ZipFile(io.BytesIO(zip_bytes)) as z:
        need(len(z.namelist())==3 and set(z.namelist())==MEMBERS.keys(),"wrong actual loader archive layout")
        docs={}
        for name,digest in MEMBERS.items():
            need(0<z.getinfo(name).file_size<=65536,"unbounded actual loader proof member")
            raw=z.read(name)
            need(sha(raw)==digest,"wrong actual loader proof member")
            docs[name]=json.loads(raw)
    r,e,b=(docs[n] for n in MEMBERS)
    expected={"source_checkout":"a0970da5dc6be7904119534250132f4f66a67b42",
              "source_tree":"05f1ff47deb4c15bcd8a80f25f726c32844b6a44","measured_policy_sha":POLICY,
              "exact_bundle_sha":BUNDLE,"exact_helper_sha":HELPER,"exact_image_sha":IMAGE,
              "exact_boot_record_sha":BOOT,"verified_receipt_sha256":MEMBERS["verified-loader-only.json"],
              "serial_sha256":b["serial_sha256"]}
    need(all(e.get(k)==v for k,v in expected.items()) and b["loader_progress"]=="closures-checked"
         and b["guest_exit_count"]==b["loader_receipt_lines"]==1 and b["guest_exit_marker"]==b["qemu_exit"]==0
         and r["policy_sha256"]==POLICY and r["actual_loader_preflight_passed"] is True
         and r["gpu_seat_vt_mutation"] is False and r["package_entrypoints_invoked"] is False,
         "actual loader process/boot proof is not positive and exact")
    return r["closures"]

def approve(zip_bytes,policy_bytes):
    closure=artifact(zip_bytes)
    need(0<len(policy_bytes)<=256*1024 and sha(policy_bytes)==POLICY,"wrong exact measured loader policy")
    p=json.loads(policy_bytes)
    providers=p["providers"]
    roots=p["roots"]
    want={role:{n:{k:providers[n][k] for k in ("path","sha256")}
                for n in rec["needed_closure"]} for role,rec in roots.items()}
    need(len(roots)==len(closure)==11 and len(providers)==47 and
         {n for c in want.values() for n in c}==providers.keys()
         and p["bundle_sha256"]==BUNDLE and p["scope"]=="noble-alt-loader-only"
         and closure==want,"actual loader receipt is not the measured 11-root/47-provider closure")
    return ADMITTED

def fixed(path,limit):
    with path.open("rb") as f:
        data=f.read(limit+1)
    need(len(data)<=limit,"oversized prerequisite")
    return data

if __name__=="__main__":
    sys.stdout.buffer.write(approve(fixed(Path(sys.argv[1]),16*1024),fixed(Path(sys.argv[2]),256*1024)))
