#!/usr/bin/env python3
"""Sample a disposable guest's compositor around one fixed two-window workload."""
import argparse
import importlib.util
import json
import os
from pathlib import Path
import re
import sys
import time

NS = 1_000_000_000
WINDOW_SECONDS = 5
STEADY_ACTIVE_SECONDS = 20
STEADY_WARMUP_SECONDS = 1
TARGET_MILLIHZ = 2000
READY = "MELANIA_QEMU_RESOURCE_IDLE_WINDOWS_READY=true"
TRACE = re.compile(
    r"MELANIA_NATIVE_SCENE_PRESENTATION frame=(\d+) monotonic_ns=(\d+) "
    r"connector=(\d+) crtc=(\d+) fb=(\d+) vblank=(\d+)"
)


def collector():
    spec = importlib.util.spec_from_file_location(
        "resource_collector", Path(__file__).with_name("measure-native-resources.py"))
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def wait_ready(log):
    deadline = time.monotonic() + 40
    while time.monotonic() < deadline:
        if log.exists() and READY + "\n" in log.read_text(errors="replace"):
            return
        time.sleep(0.03)
    raise TimeoutError("two verified Wayland windows never reached the idle barrier")


def voluntary_switches(proc):
    for line in (proc / "status").read_text().splitlines():
        # /proc/PID/status is the group leader: this counter is for
        # the compositor main thread, not a sum across render workers.
        if line.startswith("voluntary_ctxt_switches:"):
            return int(line.split(":", 1)[1])
    return None


def sample(pid, client_log, release, steady=False):
    m = collector()
    wait_ready(client_log)
    proc = Path("/proc") / str(pid)
    baseline = None
    data = {}
    def start_active():
        fd = os.open(release, os.O_CREAT | os.O_EXCL | os.O_WRONLY | os.O_NOFOLLOW, 0o600)
        os.close(fd)

    for state in ("idle", "active"):
        if state == "active" and steady:
            # Exclude gate release, first buffer upload and initial flip
            # latency from the repeated steady-state CPU comparison.
            start_active()
            time.sleep(STEADY_WARMUP_SECONDS)
        start, first = m.snapshot(proc)
        if baseline is not None and first[0] != baseline:
            raise ValueError("the compositor changed between sample windows")
        baseline = first[0]
        switch_first = voluntary_switches(proc)
        if state == "active" and not steady:
            start_active()
        window = STEADY_ACTIVE_SECONDS if state == "active" and steady else WINDOW_SECONDS
        time.sleep(window)
        end, last = m.snapshot(proc)
        seconds = (end - start) / NS
        switch_last = voluntary_switches(proc)
        voluntary = (None if switch_first is None or switch_last is None or switch_last < switch_first
                     else switch_last - switch_first)
        if not window <= seconds <= window + 0.10:
            raise ValueError("the guest measurement window missed the fixed duration")
        data[state] = {"pid": pid, "workload": state, "clock": "CLOCK_MONOTONIC",
                       "start_ns": start, "end_ns": end,
                       "main_thread_voluntary_context_switches": voluntary,
                       **m.result(first, last, seconds, os.sysconf("SC_CLK_TCK"))}
    return data


def pair(data, log, steady=False):
    rows = [tuple(map(int, match.groups())) for line in log.splitlines()
            if (match := TRACE.fullmatch(line))]
    last = 50 if steady else 16
    if [r[0] for r in rows] != list(range(2, last + 1)) or not all(
        a[1] < b[1] and a[2:4] == b[2:4] and a[4] != b[4] for a, b in zip(rows, rows[1:])
    ):
        raise ValueError("missing or inconsistent real CRTC scene timeline")
    if log.splitlines().count(f"MELANIA_NATIVE_SCENE_TIMELINE_CLOCK=CLOCK_MONOTONIC samples={last - 1}") != 1:
        raise ValueError("the guest did not complete its bounded trace")
    if data["idle"]["end_ns"] > data["active"]["start_ns"] or data["idle"]["pid"] != data["active"]["pid"]:
        raise ValueError("independent windows must measure one live compositor")
    if rows[0][1] > data["idle"]["start_ns"]:
        raise ValueError("both windows must already be on the CRTC when sampling begins")
    connector = str(rows[0][2])
    paired = {}
    for state in ("idle", "active"):
        resource = data[state]
        start, end = resource["start_ns"], resource["end_ns"]
        if resource["clock"] != "CLOCK_MONOTONIC" or resource["workload"] != state:
            raise ValueError("the process sample and scene trace do not share the guest clock")
        frames = [r[1] for r in rows if start <= r[1] < end]
        if state == "idle" and frames:
            raise ValueError("the compositor presented new scene content during idle")
        if state == "active":
            window = STEADY_ACTIVE_SECONDS if steady else WINDOW_SECONDS
            expected = window * TARGET_MILLIHZ // 1000
            if (not expected - 1 <= len(frames) <= expected + 1
                or not any(r[1] >= end for r in rows)):
                raise ValueError("active workload did not sustain the 2 Hz target through the window")
            if steady and not any(data["idle"]["end_ns"] < r[1] < start for r in rows):
                raise ValueError("steady measurement began before an actual warm-up frame")
            gaps = [frames[0] - start, end - frames[-1]]
            if max(gaps) > NS * 0.85 or any(
                not 0.35 * NS <= after - before <= 0.65 * NS
                for before, after in zip(frames, frames[1:])
            ):
                raise ValueError("active frame pacing was too irregular")
        paired[state] = {"resources": resource, "scene_presentations_ns": {connector: frames}}
    return {"environment": "qemu", "target_millihz": TARGET_MILLIHZ,
            "seconds": STEADY_ACTIVE_SECONDS if steady else WINDOW_SECONDS, "idle_seconds": WINDOW_SECONDS,
            "resolution": [1024, 768], "samples": paired}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    sub = parser.add_subparsers(dest="action", required=True)
    capture = sub.add_parser("sample")
    capture.add_argument("pid", type=int)
    capture.add_argument("client_log", type=Path)
    capture.add_argument("release", type=Path)
    validate = sub.add_parser("pair")
    validate.add_argument("data", type=Path)
    validate.add_argument("server_log", type=Path)
    validate.add_argument("--strategy", choices=("polling", "readiness"), required=True)
    validate.add_argument("--refresh-millihz", type=int, required=True)
    for action in (capture, validate):
        action.add_argument("--steady", action="store_true")
    args = parser.parse_args()
    try:
        if args.action == "sample":
            if args.pid <= 0 or args.release.parent != args.client_log.parent:
                raise ValueError("invalid guest fixture process or gate")
            report = sample(args.pid, args.client_log, args.release, args.steady)
        else:
            report = pair(json.loads(args.data.read_text()), args.server_log.read_text(errors="replace"), args.steady)
            report["strategy"] = args.strategy
            if args.refresh_millihz <= 0:
                raise ValueError("invalid guest refresh")
            report["refresh_millihz"] = args.refresh_millihz
    except (OSError, KeyError, ValueError, TimeoutError) as error:
        print(f"guest sample rejected: {error}", file=sys.stderr)
        return 1
    print(json.dumps(report, separators=(",", ":"), allow_nan=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
