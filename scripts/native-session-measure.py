#!/usr/bin/env python3
"""Read-only Linux compositor measurement; no privilege, GPU tuning, or test workload.

DRM fdinfo format: https://docs.kernel.org/gpu/drm-usage-stats.html
GPU counters can be absent, sampled late, or decrease transiently. A missing
or reset measurement is not a zero, nor evidence of hardware acceleration.
"""
from __future__ import annotations

import argparse
import json
import math
import os
import pathlib
import statistics
import time

PROC = pathlib.Path('/proc')
HZ = os.sysconf('SC_CLK_TCK')
PAGE_KIB = os.sysconf('SC_PAGE_SIZE') // 1024


def stat_from_text(text):
    # comm can contain spaces and closing parentheses; fields after its last
    # closing parenthesis start at proc stat field 3 (state).
    rest = text[text.rfind(')') + 2:].split()
    return {'cpu_ticks': int(rest[11]) + int(rest[12]),
            'start_ticks': int(rest[19]), 'rss_kib': int(rest[21])*PAGE_KIB}


def get_stat(pid):
    return stat_from_text((PROC / str(pid) / 'stat').read_text())


def pss_kib(path):
    try:
        for line in path.read_text().splitlines():
            if line.startswith('Pss:'):
                value, unit = line.split()[1:]
                return int(value) if unit == 'kB' else None
    except (OSError, ValueError):
        pass
    return None


def parse_fdinfo(text):
    keys = dict((k.strip(), v.strip()) for line in text.splitlines()
                if ':' in line for k, v in [line.split(':', 1)])
    if not keys.get('drm-driver') or not keys.get('drm-client-id', '').isdigit():
        return None
    identity = (keys['drm-driver'], keys.get('drm-pdev', ''), keys['drm-client-id'])
    engines = {}
    for key, value in keys.items():
        if not key.startswith('drm-engine-') or key.startswith('drm-engine-capacity-'):
            continue
        values = value.split()
        if len(values) == 2 and values[0].isdigit() and values[1] == 'ns':
            engines[key.removeprefix('drm-engine-')] = int(values[0])
    return identity, engines


def collect_engines(pid):
    clients = {}
    try:
        paths = list((PROC / str(pid) / 'fdinfo').iterdir())
    except OSError:
        return None
    for path in paths:
        try:
            item = parse_fdinfo(path.read_text())
        except (OSError, UnicodeError):
            continue
        if item is None:
            continue
        identity, engines = item
        for name, value in engines.items():
            # Dup/shared fd: one client, not one counter per descriptor. Use
            # the maximum observation in this sample, not the sum.
            key = (*identity, name)
            clients[key] = max(clients.get(key, 0), value)
    return clients or None


def summarize_engine_interval(before, after, duration):
    # A changed set of clients means engine deltas are not comparable over
    # that interval. Do not silently drop newly opened or vanished clients.
    if before is None or after is None or before.keys() != after.keys() or duration <= 0:
        return None
    if any(after[k] < before[k] for k in before):
        return None  # transient counter regression: no fake zero
    result = {}
    for key, old in before.items():
        # Per client busy time / wall time, aggregated by driver/device/engine.
        # An engine group or parallel clients may exceed 100% of one engine;
        # do not label this percent of total GPU capacity or clamp it.
        name = '/'.join((key[0], key[1] or 'unspecified-device', key[3]))
        result[name] = result.get(name, 0.0) + (after[key]-old)/duration/1e9*100
    return result


def snapshot(pid, start):
    before = get_stat(pid)
    if before['start_ticks'] != start:
        raise RuntimeError('PID identity changed')
    pss = pss_kib(PROC / str(pid) / 'smaps_rollup')
    engines = collect_engines(pid)
    after = get_stat(pid)
    if after['start_ticks'] != start:
        raise RuntimeError('PID identity changed while sampling')
    return time.monotonic_ns(), after, pss, engines


def describe(xs):
    return {'min': min(xs), 'median': statistics.median(xs), 'max': max(xs)} if xs else None


def frame_pacing(path, sampling_start_ns, sampling_end_ns):
    """Optional independently collected actual presentation timestamps.

    File: one CLOCK_MONOTONIC timestamp in nanoseconds per presented frame,
    on the same host and during this particular capture. The collector does
    not claim Wayland callbacks are physical presentation receipts.
    """
    times = [int(x) for x in path.read_text().splitlines() if x.strip()]
    return frame_pacing_times(times,sampling_start_ns,sampling_end_ns)


def frame_pacing_times(times,sampling_start_ns,sampling_end_ns):
    """Use only the actual timestamps already verified by the collector."""
    if any(x < sampling_start_ns or x > sampling_end_ns for x in times):
        raise ValueError('frame timestamp lies outside measurement window')
    if any(b <= a for a, b in zip(times, times[1:])):
        raise ValueError('frame timestamps must be strictly increasing')
    gaps = [(b-a)/1e6 for a, b in zip(times, times[1:])]
    if not gaps:
        return None
    sorted_gaps = sorted(gaps)
    return {'presented_frames': len(times), 'interval_ms': describe(gaps),
            'p95_interval_ms': sorted_gaps[math.ceil(0.95*len(gaps))-1]}


def measure(args):
    start = get_stat(args.pid)['start_ticks']
    executable = pathlib.Path(os.readlink(PROC / str(args.pid) / 'exe')).name
    initial = snapshot(args.pid, start)
    prior = initial
    rows = []
    origin = time.monotonic()
    for step in range(1, args.samples+1):
        target = origin + step*args.interval
        time.sleep(max(0.0, target-time.monotonic()))
        current = snapshot(args.pid, start)
        seconds = (current[0]-prior[0])/1e9
        if seconds <= 0 or current[1]['cpu_ticks'] < prior[1]['cpu_ticks']:
            raise RuntimeError('nonmonotonic CPU or wall-time sample')
        rows.append({'elapsed_s': (current[0]-initial[0])/1e9,
                     'interval_s': seconds,
                     'cpu_percent_one_core': (current[1]['cpu_ticks']-prior[1]['cpu_ticks'])/HZ/seconds*100,
                     'rss_kib': current[1]['rss_kib'], 'pss_kib': current[2],
                     'gpu_busy_equivalent_percent_one_engine': summarize_engine_interval(prior[3],current[3],seconds)})
        prior = current
    gpu = {}
    valid = [r['gpu_busy_equivalent_percent_one_engine'] for r in rows]
    if all(v is not None for v in valid) and all(v.keys()==valid[0].keys() for v in valid):
        gpu = {k: describe([v[k] for v in valid]) for k in valid[0]}
    pacing = frame_pacing(args.frames, initial[0], prior[0]) if args.frames else None
    return {'schema': 1, 'label': args.label, 'phase': args.phase,
            'pid': args.pid, 'executable_basename': executable,
            'kernel': os.uname().release, 'cpu_logical_count': os.cpu_count(),
            'sampling_start_monotonic_ns': initial[0], 'sampling_end_monotonic_ns': prior[0],
            'expected_interval_s': args.interval, 'sample_count': args.samples,
            'summary': {'cpu_percent_one_core': describe([r['cpu_percent_one_core'] for r in rows]),
                        'cpu_mean_percent_one_core': (prior[1]['cpu_ticks']-initial[1]['cpu_ticks'])/HZ/((prior[0]-initial[0])/1e9)*100,
                        'rss_kib': describe([r['rss_kib'] for r in rows]),
                        'pss_kib': describe([r['pss_kib'] for r in rows]) if all(r['pss_kib'] is not None for r in rows) else None,
                        'gpu_busy_equivalent_percent_one_engine': gpu or None,
                        'gpu_unavailable_intervals': sum(v is None for v in valid),
                        'frame_pacing': pacing}, 'samples': rows}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--pid', required=True, type=int, help='exact compositor process PID (same user)')
    parser.add_argument('--label', required=True, choices=['labwc', 'melania-native'])
    parser.add_argument('--phase', required=True, choices=['idle', 'load'])
    parser.add_argument('--samples', type=int, default=60)
    parser.add_argument('--interval', type=float, default=1.0)
    parser.add_argument('--frames',type=pathlib.Path,help='optional genuine presented-frame CLOCK_MONOTONIC ns file')
    parser.add_argument('--output', type=pathlib.Path, required=True)
    args = parser.parse_args()
    if not 1 <= args.samples <= 3600 or not 0.2 <= args.interval <= 60 or args.pid <= 1:
        parser.error('expected 1..3600 samples, .2..60 s interval, explicit PID >1')
    try:
        result = measure(args)
        # Protect an earlier capture; never overwrite it by accident.
        with args.output.open('x') as output:
            json.dump(result, output, indent=2, allow_nan=False)
            output.write('\n')
    except (OSError, ValueError, RuntimeError) as error:
        parser.exit(1, f'measurement failed: {error}\n')


if __name__ == '__main__':
    main()
