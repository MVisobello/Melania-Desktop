#!/usr/bin/env python3
"""Attach deterministic-client callback cadence to an existing load capture.

This metric is application callback receipt, not physical presentation,
and must never populate the frame_pacing field.
"""
import argparse
import hashlib
import json
import math
import pathlib
import statistics

FIELDS=('width','height','requested_fps','requested_seconds','start_ns','end_ns','submitted','completed')
SCOPE='application_callback_receipt_not_presentation'


def parse(path):
    data=path.read_bytes()
    if len(data)>512*1024:
        raise ValueError('unbounded callback file')
    lines=data.decode('ascii').splitlines()
    if len(lines)<11 or lines[0]!='scope='+SCOPE or lines[9]!='callback_monotonic_ns':
        raise ValueError('unknown callback capture scope or header')
    values={}
    for line,key in zip(lines[1:9],FIELDS):
        prefix=key+'='
        if not line.startswith(prefix) or not line[len(prefix):].isdigit():
            raise ValueError('invalid callback metadata')
        values[key]=int(line[len(prefix):])
    if (values['width'],values['height'])!=(640,480) or not 10<=values['requested_fps']<=60 or not 5<=values['requested_seconds']<=120:
        raise ValueError('unsupported workload dimensions or duration')
    if not 0<values['completed']<=values['submitted']<=14400 or len(lines[10:])!=values['completed']:
        raise ValueError('callback count mismatch')
    if not all(x.isdigit() for x in lines[10:]):
        raise ValueError('invalid callback timestamp')
    points=[int(x) for x in lines[10:]]
    if any(b<=a for a,b in zip(points,points[1:])) or any(not values['start_ns']<=t<=values['end_ns'] for t in points):
        raise ValueError('nonmonotonic or out-of-window callback timestamps')
    runtime=values['end_ns']-values['start_ns']
    if not values['requested_seconds']*10**9<=runtime<(values['requested_seconds']+2)*10**9:
        raise ValueError('workload did not run for its exact fixed duration')
    return values,points,hashlib.sha256(data).hexdigest()


def attach(report, paths):
    if report.get('schema')!=1 or report.get('phase')!='load' or report.get('label') not in ('labwc','melania-native'):
        raise ValueError('expected an existing load capture')
    if not 1<=len(paths)<=4:
        raise ValueError('expect one to four fixed workload client files')
    summary=report['summary']
    if 'application_callback_cadence' in summary:
        raise ValueError('will not overwrite existing application cadence')
    start,end=report['sampling_start_monotonic_ns'],report['sampling_end_monotonic_ns']
    if not isinstance(start,int) or not isinstance(end,int) or end<=start:
        raise ValueError('invalid existing measurement window')
    entries=[]
    seen=set()
    fps=None
    duration=None
    for path in paths:
        meta,points,digest=parse(path)
        if digest in seen:
            raise ValueError('duplicate client capture')
        seen.add(digest)
        if not meta['start_ns']<=start<end<=meta['end_ns']:
            raise ValueError('workload must cover the entire measurement window')
        if fps is None:
            fps,duration=meta['requested_fps'],meta['requested_seconds']
        elif (fps,duration)!=(meta['requested_fps'],meta['requested_seconds']):
            raise ValueError('mixed application workload protocols')
        window=[t for t in points if start<=t<=end]
        if len(window)<2:
            raise ValueError('application did not produce two callbacks during capture')
        gaps=[(b-a)/1e6 for a,b in zip(window,window[1:])]
        # Count callback receipts, not presented frames or latency. Large
        # uncovered margins at measurement boundaries remain separately visible.
        entries.append({'sha256':digest,'callbacks':len(window),
                        'median_ms':statistics.median(gaps),
                        'p95_ms':sorted(gaps)[math.ceil(.95*len(gaps))-1],
                        'max_gap_ms':max(gaps),
                        'start_margin_ms':(window[0]-start)/1e6,
                        'end_margin_ms':(end-window[-1])/1e6})
    summary['application_callback_cadence']={
        'scope':SCOPE,'client_count':len(entries),'width':640,'height':480,
        'requested_fps':fps,'requested_seconds':duration,
        'callbacks_total':sum(x['callbacks'] for x in entries),
        'worst_client_p95_ms':max(x['p95_ms'] for x in entries),
        'worst_client_gap_ms':max(x['max_gap_ms'] for x in entries),
        'clients':entries}
    return report


def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--capture',required=True,type=pathlib.Path)
    parser.add_argument('--clients',required=True,nargs='+',type=pathlib.Path)
    parser.add_argument('--output',required=True,type=pathlib.Path)
    args=parser.parse_args()
    try:
        report=attach(json.loads(args.capture.read_text()),args.clients)
        with args.output.open('x') as out:
            json.dump(report,out,indent=2,allow_nan=False)
            out.write('\n')
    except (OSError,ValueError,TypeError,KeyError) as error:
        parser.exit(1,f'application measurement refused: {error}\n')


if __name__=='__main__':
    main()
