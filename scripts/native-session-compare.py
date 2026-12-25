#!/usr/bin/env python3
"""Compare 3+ runs per compositor and phase, preserving missing evidence."""
import argparse
import json
import math
import pathlib
import statistics

LABELS = ('labwc', 'melania-native')
PHASES = ('idle', 'load')
METRICS = {
    'cpu_mean_percent_one_core': ('cpu_mean_percent_one_core',),
    'rss_median_kib': ('rss_kib', 'median'),
    'pss_median_kib': ('pss_kib', 'median'),
    'frame_p95_interval_ms': ('frame_pacing', 'p95_interval_ms'),
    'presented_frames': ('frame_pacing', 'presented_frames'),
    'application_callbacks_total': ('application_callback_cadence','callbacks_total'),
    'application_worst_client_p95_ms': ('application_callback_cadence','worst_client_p95_ms'),
    'application_worst_client_gap_ms': ('application_callback_cadence','worst_client_gap_ms'),
}


def number(value):
    return isinstance(value, (int, float)) and not isinstance(value, bool) and math.isfinite(value) and value >= 0


def value_at(mapping, keys):
    for key in keys:
        if not isinstance(mapping, dict) or key not in mapping:
            return None
        mapping = mapping[key]
    return mapping if number(mapping) else None


def verify_capture(report):
    if report.get('schema') != 1 or report.get('label') not in LABELS or report.get('phase') not in PHASES:
        raise ValueError('unsupported capture schema, label or phase')
    if report.get('executable_basename') != report['label']:
        raise ValueError('capture executable does not match compositor label')
    n, interval = report.get('sample_count'), report.get('expected_interval_s')
    if not isinstance(n, int) or isinstance(n, bool) or n < 60 or not number(interval) or interval < .2:
        raise ValueError('at least 60 samples and valid interval required')
    rows = report.get('samples')
    if not isinstance(rows, list) or len(rows) != n:
        raise ValueError('sample count mismatch')
    start, end = report.get('sampling_start_monotonic_ns'), report.get('sampling_end_monotonic_ns')
    if not isinstance(start, int) or not isinstance(end, int) or end <= start:
        raise ValueError('invalid monotonic measurement window')
    duration = (end - start) / 1e9
    if abs(duration - n * interval) > max(interval, n * interval * .05):
        raise ValueError('measurement window differs materially from requested duration')
    if any(not isinstance(row, dict) or not number(row.get('interval_s')) or row['interval_s'] <= 0 for row in rows):
        raise ValueError('invalid sample time')
    if abs(sum(row['interval_s'] for row in rows) - duration) > .01:
        raise ValueError('sample times and reported window disagree')
    if not isinstance(report.get('summary'), dict) or not number(report['summary'].get('cpu_mean_percent_one_core')):
        raise ValueError('missing CPU summary')
    kernel, cores = report.get('kernel'), report.get('cpu_logical_count')
    if not isinstance(kernel, str) or not kernel or not isinstance(cores, int) or cores < 1:
        raise ValueError('missing platform metadata')
    return kernel, cores, n, interval


def distribution(values):
    if not values or any(v is None or not number(v) for v in values):
        return None
    return {'min': min(values), 'median': statistics.median(values), 'max': max(values)}


def compare_values(left, right):
    a, b = distribution(left), distribution(right)
    delta = b['median'] - a['median'] if a is not None and b is not None else None
    return {'labwc': a, 'melania-native': b, 'native_minus_labwc': delta,
            'relative_change_percent': 100 * delta / a['median'] if delta is not None and a['median'] > 0 else None}


def gpu_metrics(groups):
    all_runs = groups['labwc'] + groups['melania-native']
    counters = [r['summary'].get('gpu_busy_equivalent_percent_one_engine') for r in all_runs]
    if any(not isinstance(c, dict) or not c or r['summary'].get('gpu_unavailable_intervals') != 0
           for r, c in zip(all_runs, counters)):
        return None
    keys = counters[0].keys()
    if any(c.keys() != keys for c in counters):
        return None
    result = {}
    for key in sorted(keys):
        values = {label: [value_at(r['summary'], ('gpu_busy_equivalent_percent_one_engine', key, 'median'))
                          for r in groups[label]] for label in LABELS}
        if any(v is None for group in values.values() for v in group):
            return None
        result[key] = compare_values(values['labwc'], values['melania-native'])
    return result


def comparable_frame_scope(group):
    # Do not silently compare kernel page-flip timestamps to a different
    # externally sourced measurement or the Wayland callback cadence.
    evidence=[r.get('frame_pacing_evidence') for r in group]
    if any(not isinstance(e,dict) or e.get('source')!='verified_drm_page_flip_monotonic' for e in evidence):
        return False
    return all((e.get('connector'),e.get('crtc'))==(evidence[0].get('connector'),evidence[0].get('crtc'))
               for e in evidence) and all(isinstance(evidence[0].get(k),int) and evidence[0][k]>0 for k in ('connector','crtc'))


def comparable_callback_scope(group):
    entries=[r['summary'].get('application_callback_cadence') for r in group]
    if any(not isinstance(e,dict) for e in entries):
        return False
    def protocol(e):
        return tuple(e.get(k) for k in ('scope','client_count','width','height','requested_fps','requested_seconds'))
    reference=protocol(entries[0])
    if reference[0]!='application_callback_receipt_not_presentation' or reference[2:4]!=(640,480):
        return False
    if any(protocol(e)!=reference for e in entries):
        raise ValueError('application benchmark protocol differs between captures')
    return True


def compare(reports):
    if not reports:
        raise ValueError('no captures')
    groups = {(label, phase): [] for label in LABELS for phase in PHASES}
    platform = None
    seen = set()
    for r in reports:
        fingerprint = verify_capture(r)
        if platform is None:
            platform = fingerprint
        if fingerprint != platform:
            raise ValueError('captures differ in kernel, CPU count or sampling protocol')
        key = (r['label'], r['phase'], r.get('pid'),
               r['sampling_start_monotonic_ns'], r['sampling_end_monotonic_ns'])
        if key in seen:
            raise ValueError('duplicate capture')
        seen.add(key)
        groups[r['label'], r['phase']].append(r)
    counts = {len(group) for group in groups.values()}
    if len(counts) != 1 or min(counts) < 3:
        raise ValueError('require equally many, at least three, independent runs per compositor and phase')
    result = {}
    for phase in PHASES:
        g = {label: groups[label, phase] for label in LABELS}
        all_runs=g['labwc']+g['melania-native']
        frame_scope=comparable_frame_scope(all_runs)
        callback_scope=comparable_callback_scope(all_runs)
        metrics={}
        for metric,keys in METRICS.items():
            if (keys[0]=='frame_pacing' and not frame_scope or
                    keys[0]=='application_callback_cadence' and not callback_scope):
                metrics[metric]=compare_values([None],[None])
            else:
                metrics[metric]=compare_values(
                    [value_at(r['summary'], keys) for r in g['labwc']],
                    [value_at(r['summary'], keys) for r in g['melania-native']])
        result[phase] = {
            'metrics': metrics,
            'comparable_drm_presentation_scope': frame_scope,
            'comparable_application_callback_scope': callback_scope,
            'gpu_busy_equivalent_percent_one_engine': gpu_metrics(g),
        }
    return {'schema': 1, 'source': 'compositor_process_only',
            'hardware_and_workload_equivalence_requires_manual_confirmation': True,
            'kernel': platform[0], 'cpu_logical_count': platform[1],
            'sample_count': platform[2], 'interval_s': platform[3],
            'runs_per_compositor_phase': counts.pop(),
            'results': result,
            'note': 'Null means missing or non-comparable evidence, never zero. Application callback cadence is not screen presentation; neither is input latency.'}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('captures', nargs='+', type=pathlib.Path)
    parser.add_argument('--output', required=True, type=pathlib.Path)
    args = parser.parse_args()
    try:
        reports = [json.loads(p.read_text()) for p in args.captures]
        result = compare(reports)
        with args.output.open('x') as out:
            json.dump(result, out, indent=2, allow_nan=False)
            out.write('\n')
    except (OSError, ValueError, TypeError, KeyError) as error:
        parser.exit(1, f'comparison refused: {error}\n')


if __name__ == '__main__':
    main()
