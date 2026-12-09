#!/usr/bin/env python3
"""Audit exact disposable Greetd idle calibration pairs from GitHub Actions."""
import argparse
import hashlib
import json
import math
from pathlib import Path
import re
import statistics
from zipfile import BadZipFile, ZipFile

MAX_ARCHIVE_BYTES = 16 * 1024 * 1024
IDENTITY = ("checkout", "cargo_lock", "cloud_image", "binary", "size", "refresh_millihz")


def unique(lines, pattern):
    got = [m for line in lines if (m := pattern.fullmatch(line))]
    if len(got) != 1:
        raise ValueError(f"expected exactly one {pattern.pattern}, got {len(got)}")
    return got[0]


def metric(value, label, low=0):
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or value < low:
        raise ValueError(f"invalid {label}")
    return value


def audit(path, signed_digest, expected_profile):
    if not re.fullmatch(r"[a-f0-9]{64}", signed_digest):
        raise ValueError("supply a GitHub Actions SHA-256 without its prefix")
    with path.open("rb") as f:
        if path.stat().st_size > MAX_ARCHIVE_BYTES or hashlib.file_digest(f, "sha256").hexdigest() != signed_digest:
            raise ValueError(f"failed artifact size or checksum: {path.name}")
    with ZipFile(path) as z:
        entries = z.infolist()
        if len(entries) > 24 or len({entry.filename for entry in entries}) != len(entries) or sum(
            entry.file_size for entry in entries
        ) > MAX_ARCHIVE_BYTES:
            raise ValueError("invalid calibration archive inventory")
        if z.testzip() is not None:
            raise ValueError("ZIP data corruption")
        commit = z.read("checkout-sha.txt").decode().strip()
        lock = z.read("cargo-lock.sha256").decode().split()[0]
        image = z.read("cloud-image.sha256").decode().strip()
        lines = z.read("serial.normalized.log").decode(errors="replace").splitlines()
    if not re.fullmatch(r"[a-f0-9]{40}",commit) or any(
        not re.fullmatch(r"[a-f0-9]{64}",v) for v in (lock,image)
    ):
        raise ValueError("invalid checkout/lock/image identity")
    if unique(lines,re.compile(r"MELANIA_QEMU_DM_IDLE_PROFILE=(poll|ready)"))[1] != expected_profile:
        raise ValueError("arm swapped or unexpected")
    for marker in (
        "MELANIA_QEMU_DM_IDLE_PRESENT_COUNT_UNCHANGED=49",
        "MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true",
        "MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true",
        "MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true",
        "MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true",
        "MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0",
    ):
        unique(lines,re.compile(re.escape(marker)))
    edges=re.compile(r"MELANIA_NATIVE_READY_WAKE_SAMPLE idle_waits=[1-9][0-9]* listener=[1-9][0-9]* client=[1-9][0-9]*")
    if expected_profile=="ready":
        unique(lines,edges)
    elif any(line.startswith("MELANIA_NATIVE_READY_WAKE_SAMPLE ") for line in lines):
        raise ValueError("poll arm woke via readiness")
    for key,count in (("MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK",49),
                      ("MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED",48)):
        frames=[int(m[1]) for line in lines if (m:=re.fullmatch(rf"{key}=(\d+)",line))]
        if frames!=list(range(1,count+1)):
            raise ValueError(f"{key} frame sequence differs from the intended cohort")
    if any(re.match(r"^MELANIA_QEMU_(INSTALLED_NATIVE_FAIL|DM_GUEST_FAIL|DM_SESSION_FAIL)=",l)
           for l in lines):
        raise ValueError("guest reported a failure")
    mode=unique(lines,re.compile(r"MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE connector=\d+ size=(\d+x\d+) refresh_millihz=(\d+)"))
    binary=unique(lines,re.compile(r"MELANIA_QEMU_DM_IDLE_BINARY_SHA256=([a-f0-9]{64})"))[1]
    row=json.loads(unique(lines,re.compile(r"MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE=(\{.*\})"))[1])
    if row["workload"]!="idle" or not 12<=metric(row["seconds"],"sample seconds")<=13:
        raise ValueError("unexpected workload or time window")
    cpu=metric(row["cpu_pct_of_one_core"],"CPU")
    hist=row["memory_window"]
    samples=hist["samples"]
    if hist["missed_interior_samples"]!=0 or hist["requested_interval_seconds"]!=3 or len(samples)!=5:
        raise ValueError("unmatched or incomplete memory cadence")
    pss=[metric(x["pss_kib"],"PSS",1) for x in samples]
    if hist["summary"]["pss_kib"]["median"]!=sorted(pss)[2]:
        raise ValueError("reported median differs from raw samples")
    return {"checkout":commit,"cargo_lock":lock,"cloud_image":image,"binary":binary,
            "size":mode[1],"refresh_millihz":int(mode[2]),"sample_s":row["seconds"],
            "cpu_pct_one_core":cpu,"pss_kib_median":sorted(pss)[2],
            "gpu_counters_available":row["drm_engine_deltas"] is not None}


def compare(poll, ready):
    differences = [key for key in IDENTITY if poll[key] != ready[key]]
    if differences:
        raise ValueError("No comparable pair; identity differs: " + ", ".join(differences))
    return {"poll":poll, "readiness":ready,
            "cpu_delta_percentage_points":ready["cpu_pct_one_core"]-poll["cpu_pct_one_core"],
            "pss_delta_kib":ready["pss_kib_median"]-poll["pss_kib_median"]}


def audit_series(input_pairs):
    if not 1 <= len(input_pairs) <= 12:
        raise ValueError("Supply 1 to 12 explicit calibration pairs")
    digests = [item for pair in input_pairs for item in (pair[1], pair[3])]
    if len(set(digests)) != len(digests):
        raise ValueError("A calibration archive must not be used twice")
    pairs = [compare(audit(Path(p), pd, "poll"), audit(Path(r), rd, "ready"))
             for p,pd,r,rd in input_pairs]
    first = pairs[0]["poll"]
    if any(pair["poll"][key] != first[key] for pair in pairs for key in IDENTITY):
        raise ValueError("Do not pool different guest images, builds, or DRM modes")
    summary = {}
    for arm in ("poll","readiness"):
        cpu = [pair[arm]["cpu_pct_one_core"] for pair in pairs]
        summary[arm] = {"cpu_pct_one_core_median":statistics.median(cpu),
                        "cpu_pct_one_core_range":[min(cpu),max(cpu)]}
    return {"scope":"Disposable QEMU idle only; not a load or physical test",
            "pairs":pairs,
            "cpu_summary":summary,
            "max_absolute_pss_difference_kib":max(abs(p["pss_delta_kib"]) for p in pairs),
            "gpu_counters_available_per_pair":[p["poll"]["gpu_counters_available"] and
                p["readiness"]["gpu_counters_available"] for p in pairs]}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--pair", nargs=4, action="append", required=True,
                        metavar=("POLL_ZIP","POLL_SHA256","READY_ZIP","READY_SHA256"))
    args = parser.parse_args()
    try:
        out = audit_series(args.pair)
    except (OSError, KeyError, ValueError, BadZipFile) as error:
        parser.exit(2, f"{error}\n")
    print(json.dumps(out,indent=2))


if __name__=="__main__":
    main()
