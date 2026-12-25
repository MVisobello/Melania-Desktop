#!/usr/bin/env python3
"""Attach verified physical DRM presentation timestamps to an existing capture.

Use the actual native process's journal/stdout from the same boot. Never
infer a frame from a Wayland callback, an idle sample, a monitor's nominal
refresh rate, or an incomplete trace. Select one connector and CRTC.
"""
import argparse
import importlib.util
import json
from pathlib import Path
import re

spec = importlib.util.spec_from_file_location("measure", Path(__file__).with_name("native-session-measure.py"))
measure = importlib.util.module_from_spec(spec)
spec.loader.exec_module(measure)

BEGIN = re.compile(r"MELANIA_NATIVE_PHYSICAL_KMS_TRACE_BEGIN pid=([1-9][0-9]*) epoch=([1-9][0-9]*)$")
CHUNK = re.compile(r"MELANIA_NATIVE_PHYSICAL_KMS_TIMESTAMPS pid=([1-9][0-9]*) epoch=([1-9][0-9]*) connector=([1-9][0-9]*) crtc=([1-9][0-9]*) ns=([1-9][0-9]*(?:,[1-9][0-9]*){0,127})$")
END = re.compile(r"MELANIA_NATIVE_PHYSICAL_KMS_TRACE_END pid=([1-9][0-9]*) epoch=([1-9][0-9]*) samples=([0-9]+) lost=([0-9]+)$")
CAP = 65_536


def parse_trace(lines, pid, epoch):
    """Return a complete single-acquisition trace or refuse metric use."""
    started = False
    finished = False
    total = 0
    points = {}
    for line in lines:
        line = line.rstrip("\r\n")
        for marker, kind in ((BEGIN, "begin"), (CHUNK, "chunk"), (END, "end")):
            match = marker.search(line)
            if not match or (int(match[1]), int(match[2])) != (pid, epoch):
                continue
            if kind == "begin":
                if started or finished:
                    raise ValueError("duplicate physical trace start")
                started = True
            elif kind == "chunk":
                if not started or finished:
                    raise ValueError("physical trace chunk outside its acquisition")
                key = int(match[3]), int(match[4])
                samples = [int(x) for x in match[5].split(",")]
                values = points.setdefault(key, [])
                if (values and samples[0] <= values[-1] or
                        any(b <= a for a, b in zip(samples, samples[1:]))):
                    raise ValueError("nonmonotonic physical presentation timestamps")
                total += len(samples)
                if total > CAP:
                    raise ValueError("physical trace exceeded bounded complete collection")
                values.extend(samples)
            else:
                if not started or finished or int(match[3]) != total or int(match[4]) != 0:
                    raise ValueError("physical trace incomplete, dropped samples or count mismatch")
                finished = True
    if not started or not finished:
        raise ValueError("missing complete retired physical acquisition trace")
    return points, total


def attach(capture, lines, epoch, connector, crtc):
    if (capture.get("schema") != 1 or capture.get("label") != "melania-native" or
            capture.get("executable_basename") != "melania-native"):
        raise ValueError("use an exact existing Melania physical-process capture")
    pid = capture.get("pid")
    start = capture.get("sampling_start_monotonic_ns")
    end = capture.get("sampling_end_monotonic_ns")
    if (not all(isinstance(x, int) and not isinstance(x,bool) and x > 0
                for x in (pid, epoch, connector, crtc,start,end)) or end <= start):
        raise ValueError("invalid physical capture identity or monotonic window")
    if capture.get("summary", {}).get("frame_pacing") is not None:
        raise ValueError("will not replace an existing frame-pacing measurement")
    points, total = parse_trace(lines, pid, epoch)
    if (connector,crtc) not in points:
        raise ValueError("selected connector/CRTC has no verified physical presentation timestamps")
    window = [ns for ns in points[(connector,crtc)] if start <= ns <= end]
    pacing = measure.frame_pacing_times(window,start,end)
    capture["summary"]["frame_pacing"] = pacing
    capture["frame_pacing_evidence"] = {
        "source": "verified_drm_page_flip_monotonic",
        "pid": pid, "epoch": epoch, "connector": connector, "crtc": crtc,
        "trace_total": total, "window_presentations": len(window),
        "insufficient_presentations": pacing is None
    }
    return capture


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--capture", type=Path, required=True)
    parser.add_argument("--log", type=Path, required=True)
    parser.add_argument("--epoch", type=int, required=True)
    parser.add_argument("--connector", type=int, required=True)
    parser.add_argument("--crtc", type=int, required=True)
    parser.add_argument("--output", type=Path, required=True)
    args = parser.parse_args()
    try:
        # A separate output preserves the original process measurement.
        if args.output.exists() or args.output.is_symlink():
            raise ValueError("output must be a new capture file")
        capture = json.loads(args.capture.read_text())
        with args.log.open() as lines:
            result = attach(capture,lines,args.epoch,args.connector,args.crtc)
        with args.output.open("x") as out:
            json.dump(result,out,indent=2)
            out.write("\n")
    except (OSError,ValueError,TypeError,KeyError) as error:
        parser.exit(1,f"physical frame metric refused: {error}\n")


if __name__ == "__main__":
    main()
