#!/usr/bin/env python3
"""Assemble original QEMU paired resource reports; never infer pacing from markers."""
import argparse
import base64
import json
from pathlib import Path
import re


def assemble(text, before, after):
    if (before == after or not all(re.fullmatch(r"[a-f0-9]{40}", sha) for sha in (before, after))):
        raise ValueError("two different exact source commits are required")
    if len(re.findall(r"^MELANIA_QEMU_FOCUSED_RESOURCE_PAIRED_PASS=true$",text,re.M)) != 1:
        raise ValueError("missing completed paired guest run and rollback")
    kernels = re.findall(r"^MELANIA_QEMU_RESOURCE_PAIRED_KERNEL=([a-zA-Z0-9._+~-]+)$",text,re.M)
    if len(kernels) != 1:
        raise ValueError("missing unique paired guest kernel label")
    builds = {"before": before, "after": after}
    pairs, evidence = {}, {}
    for mode, count in (("idle", 0), ("active", 24)):
        rows = []
        for trial in range(1, 5):
            item = {"id": f"{mode}-{trial}", "order": "before-first" if trial % 2 else "after-first"}
            for arm in ("before", "after"):
                tag = f"{mode}_{trial}_{arm}"
                if len(re.findall(rf"^MELANIA_QEMU_RESOURCE_PAIRED_WINDOW_VERIFIED capture={tag} scenes={count}$",
                                  text,re.M)) != 1:
                    raise ValueError(f"{tag}: missing unique verified window marker")
                reports = re.findall(rf"^MELANIA_QEMU_RESOURCE_REPORT_{tag}=([A-Za-z0-9+/=]+)$",text,re.M)
                traces = re.findall(rf"^MELANIA_QEMU_RESOURCE_TRACE_{tag}=([A-Za-z0-9+/=]+)$",text,re.M)
                if len(reports) != 1 or len(traces) != 1:
                    raise ValueError(f"{tag}: missing or duplicate report/trace")
                sample, trace = (base64.b64decode(raw[0], validate=True) for raw in (reports, traces))
                if json.loads(sample)["workload"] != mode:
                    raise ValueError(f"{tag}: resource workload disagrees with its identity")
                res_name, trace_name = f"{tag}-resources.json", f"{tag}-receipts.log"
                evidence[res_name], evidence[trace_name] = sample, trace
                item[arm] = {"source_sha": builds[arm], "resource_report": res_name, "receipt_log": trace_name}
            rows.append(item)
        pairs[mode] = rows
    environment = {"kind": "qemu", "backend": "native DRM/GBM mixed-density SHM",
                   "kernel": kernels[0], "driver": "QEMU VirtIO GPU",
                   "outputs": "1280x800 at 100%, 1024x768 at 150%",
                   "idle_scene": "two warmed SHM windows unchanged",
                   "active_workload": "24 alternating real XDG SHM updates at 1.25 seconds"}
    return {"version":1,"environment":environment,"builds":builds,"seconds":30,"receipt_contract":"mixed-shm-30s-v2",
            "memory_interval_seconds":2,"active_expected_frames":24,"pairs":pairs}, evidence


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("serial", type=Path)
    parser.add_argument("report", type=Path)
    parser.add_argument("before_sha")
    parser.add_argument("after_sha")
    args = parser.parse_args()
    try:
        plan, evidence = assemble(args.serial.read_text(errors="replace"), args.before_sha, args.after_sha)
        args.report.mkdir(parents=True, exist_ok=True)
        for name, blob in evidence.items():
            (args.report / name).write_bytes(blob)
        (args.report / "paired-manifest.json").write_text(json.dumps(plan, indent=2)+"\n")
    except (OSError, KeyError, ValueError, TypeError) as error:
        parser.exit(1, f"invalid native paired guest report: {error}\n")


if __name__ == "__main__":
    main()
