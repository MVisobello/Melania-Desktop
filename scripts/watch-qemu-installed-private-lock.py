#!/usr/bin/env python3
"""Disposable host optical proof, never a guest session unlock.

See the exact root-audited live-lock marker, capture both outputs twice
while the native owner remains held, then quit this QEMU process only.
"""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import signal
import socket
import subprocess
import sys
import time

READY=re.compile(rb"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_BLACK_CAPTURE_READY=([A-Za-z0-9]{1,64}) pid=([1-9][0-9]{0,9}) reader=([0-9a-f]{16}) cookie=([0-9a-f]{16})")
FORBIDDEN=re.compile(rb"^MELANIA_(?:NATIVE_WAYLAND_SOCKET_READY=|NATIVE_QEMU_GREETD_TAGGED_(?:RETURNED_BOOT|QUARANTINED|ORIGINAL_CONSOLE_RELEASED)=|QEMU_DM_TERMINAL_TAGGED_ROOT_(?:RETURN|RETIRE)=|QEMU_DM_FRESH_LABWC|QEMU_DM_GREETD_.*LABWC_PASS=|QEMU_DM_GUEST_FAIL=)",re.M)
DIMS=((1280,800),(1024,768))


def exact_marker(data):
    if FORBIDDEN.search(data): raise ValueError("premature device retirement, release or fallback marker")
    matches=[READY.fullmatch(line) for line in data.splitlines()]
    hits=[match for match in matches if match]
    if len(hits)>1: raise ValueError("duplicate root live-lock capture marker")
    if not hits: return None
    ids=hits[0].groups()
    if ids[2]==ids[3] or b"0000000000000000" in ids[2:]:
        raise ValueError("invalid root wire phase identity")
    return ids


def verify_black(path,expected):
    w,h=expected
    header=f"P6\n{w} {h}\n255\n".encode()
    with path.open("rb") as f:
        data=f.read(len(header)+3*w*h+1)
    if not data.startswith(header) or len(data)!=len(header)+3*w*h or any(data[len(header):]):
        raise ValueError(f"{path.name}: not exact opaque black {w}x{h}")
    return hashlib.sha256(data).hexdigest()


class Qmp:
    def __init__(self,path):
        self.socket=socket.socket(socket.AF_UNIX)
        self.socket.settimeout(2)
        self.socket.connect(str(path))
        self.reader=self.socket.makefile("rb")
        self.sequence=0
        if "QMP" not in self.receive(): raise ValueError("missing QMP greeting")
        self.command("qmp_capabilities")

    def receive(self):
        data=self.reader.readline(16385)
        if not data or len(data)>16384: raise ValueError("missing or oversized QMP response")
        return json.loads(data)

    def command(self,name,arguments=None):
        self.sequence+=1
        entry={"execute":name,"id":self.sequence}
        if arguments is not None: entry["arguments"]=arguments
        self.socket.sendall((json.dumps(entry)+"\r\n").encode())
        for _ in range(32):
            reply=self.receive()
            if "event" in reply: continue
            if reply.get("id")!=self.sequence or "return" not in reply:
                raise ValueError(f"QMP rejected exact diagnostic {name}: {reply!r}")
            return
        raise ValueError("too many asynchronous QMP records")

    def close(self):
        self.reader.close()
        self.socket.close()


def serial_bytes(serial):
    with serial.open("rb") as f: data=f.read(4*1024*1024+1)
    if len(data)>4*1024*1024: raise ValueError("oversized serial evidence")
    return data


def run(serial,qmp,report,command):
    if qmp.exists() or qmp.is_symlink(): raise ValueError("QMP socket already present")
    child=subprocess.Popen(command,start_new_session=True)
    monitor=None
    try:
        until=time.monotonic()+1500
        while time.monotonic()<until:
            if child.poll() is not None:
                raise ValueError("disposable VM exited before live-lock capture")
            if serial.is_file():
                evidence=exact_marker(serial_bytes(serial))
                if evidence: break
            time.sleep(.025)
        else: raise ValueError("external optical watcher deadline exceeded")
        capture_deadline=time.monotonic()+5
        monitor=Qmp(qmp)
        hashes={}
        for attempt in range(2):
            for head,dims in enumerate(DIMS):
                if time.monotonic()>=capture_deadline or child.poll() is not None or exact_marker(serial_bytes(serial))!=evidence:
                    raise ValueError("live wire proof changed during capture")
                path=report/f"private-wire-black-{attempt}-{head}.ppm"
                if path.exists() or path.is_symlink(): raise ValueError("capture destination already exists")
                monitor.command("screendump",{"device":"melania-dual-greetd","head":head,
                    "filename":str(path.resolve()),"format":"ppm"})
                hashes[path.name]=verify_black(path,dims)
            if attempt==0: time.sleep(.15)
        if exact_marker(serial_bytes(serial))!=evidence or time.monotonic()>=capture_deadline:
            raise ValueError("did not preserve until external VM termination")
        monitor.command("quit")
        if child.wait(timeout=8)!=0 or exact_marker(serial_bytes(serial))!=evidence:
            raise ValueError("isolated QEMU termination/evidence not verified")
        receipt={"scope":[part.decode("ascii") for part in evidence],"ppm_sha256":hashes,"qmp_exit":0}
        (report/"private-wire-optical-receipt.json").write_text(json.dumps(receipt,sort_keys=True)+"\n")
        return 0
    finally:
        if monitor is not None: monitor.close()
        if child.poll() is None:
            os.killpg(child.pid,signal.SIGTERM)
            try: child.wait(timeout=8)
            except subprocess.TimeoutExpired:
                os.killpg(child.pid,signal.SIGKILL)
                child.wait(timeout=8)


def main():
    parser=argparse.ArgumentParser()
    for arg in ("serial","qmp","report"): parser.add_argument("--"+arg,type=Path,required=True)
    parser.add_argument("command",nargs=argparse.REMAINDER)
    args=parser.parse_args()
    if len(args.command)<2 or args.command[0]!="--": parser.error("expected exact QEMU command")
    return run(args.serial,args.qmp,args.report,args.command[1:])


if __name__=="__main__":
    try: raise SystemExit(main())
    except (OSError,ValueError,subprocess.TimeoutExpired) as error:
        print(f"Installed private wire host proof failed: {error}",file=sys.stderr)
        raise SystemExit(78)
