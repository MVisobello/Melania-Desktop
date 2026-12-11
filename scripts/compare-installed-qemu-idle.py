#!/usr/bin/env python3
"""Compare process-only idle metrics from two fresh, identical QEMU guests."""
import json
import math
import re
import sys
from pathlib import Path


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def sample(root, arm):
    raw = (root / arm / "serial.log").read_bytes()
    text = raw.decode("utf-8", errors="replace").replace("\r\n", "\n")
    for marker in (f"MELANIA_QEMU_DM_IDLE_ARM={arm}",
                   "MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true",
                   "MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true",
                   "MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true",
                   "MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0"):
        require(text.split("\n").count(marker) == 1, f"{arm}: missing or repeated {marker}")
    acks = re.findall(r"^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=(\d+)$", text, re.M)
    callbacks = re.findall(r"^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=(\d+)$", text, re.M)
    require(list(map(int, acks)) == list(range(1, 50)) and
            list(map(int, callbacks)) == list(range(1, 49)), f"{arm}: incomplete presentation")
    wakes = re.findall(r"^MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_SAMPLE idle_waits=(\d+) "
                       r"listener=(\d+) client=(\d+) client_wakes_while_idle=(\d+)$", text, re.M)
    require((arm == "poll" and not wakes) or
            (arm == "ready" and len(wakes) == 1 and int(wakes[0][0]) >= 20 and int(wakes[0][3]) > 0),
            f"{arm}: wrong idle behavior")
    rows = re.findall(r"^MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE=(\{.*\})$", text, re.M)
    require(len(rows) == 1, f"{arm}: missing or duplicate idle measurement")
    sample = json.loads(rows[0])
    window = sample["window_monotonic_ns"]
    seconds = (window["end"] - window["start"]) / 1e9
    require(sample["workload"] == "idle" and 12 <= seconds <= 13 and
            abs(seconds - sample["seconds"]) < 1e-6 and
            sample["pid"] == window["domain"]["pid"] and window["domain"]["start_ticks"] > 0,
            f"{arm}: unbound measurement window")
    cpu = sample["cpu_pct_of_one_core"]
    require(type(cpu) in (int, float) and math.isfinite(cpu) and cpu >= 0, f"{arm}: CPU unavailable")
    memory = sample["memory_window"]
    pss = memory["summary"]["pss_kib"]
    require(memory["requested_interval_seconds"] == 3 and memory["missed_interior_samples"] == 0 and
            pss["observed"] == 5 and pss["median"] > 0, f"{arm}: different memory workload")
    hashes = {}
    for line in (root / arm / "payload.sha256").read_text().splitlines():
        hash_, name = line.split()
        hashes[name] = hash_
    return {"cpu_pct_of_one_core": cpu, "pss_kib_median": pss["median"],
            "gpu_accounting_available": sample["drm_engine_deltas"] is not None,
            "client_wakes_while_idle": int(wakes[0][3]) if wakes else None,
            "guest_boot": window["domain"]["boot"], "presented_app_frames": len(callbacks),
            "settled_frames": len(acks), "package_sha": hashes["candidate.deb"],
            "client_sha": hashes["client"], "image_sha": (root / arm / "cloud-image.sha256").read_text().strip()}


def compare(root):
    order = (root / "order.txt").read_text().split()
    require(order in (["poll", "ready"], ["ready", "poll"]), "invalid pair order")
    poll, ready = (sample(root, arm) for arm in ("poll", "ready"))
    require(all(poll[k] == ready[k] for k in ("package_sha", "client_sha", "image_sha")),
            "binary or cloud image differs between arms")
    require(poll["guest_boot"] != ready["guest_boot"], "both arms reused a guest")
    return {"scope": "matched QEMU idle; not physical, active-load or latency evidence", "order": order,
            "poll": poll, "ready": ready,
            "cpu_percentage_point_delta": ready["cpu_pct_of_one_core"] - poll["cpu_pct_of_one_core"],
            "median_pss_kib_delta": ready["pss_kib_median"] - poll["pss_kib_median"]}


if __name__ == "__main__":
    try:
        print(json.dumps(compare(Path(sys.argv[1])), indent=2, allow_nan=False))
    except (OSError, ValueError, KeyError, TypeError, IndexError) as error:
        sys.exit(f"Invalid installed idle pair: {error}")
