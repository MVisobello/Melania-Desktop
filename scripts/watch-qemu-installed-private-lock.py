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
OPTICAL = re.compile(rb"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_(CHALLENGE|ECHO_ACCEPTED)=([A-Za-z0-9]{1,64}) pid=([1-9][0-9]{0,9}) reader=([0-9a-f]{16}) cookie=([0-9a-f]{16}) nonce=([0-9a-f]{64})")


def optical_phase(data, evidence):
    """Only exact, ordered root phases for the *currently* pinned tuple."""
    from melania_private_wire_echo import frame
    stamps=[]
    capture_ready=False
    for line in data.split(b"\n")[:-1]:
        line=line.removesuffix(b"\r")
        if (ready:=READY.fullmatch(line)) is not None and ready.groups()==evidence:
            capture_ready=True
        if line.startswith(b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_WORKER_CONSUMED="):
            continue
        if not line.startswith(b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_"):
            continue
        match=OPTICAL.fullmatch(line)
        if not capture_ready or match is None or match.groups()[1:5]!=evidence:
            raise ValueError("foreign or malformed optical echo phase")
        stamps.append((match[1],match[6]))
        frame(match[6])
    if not stamps: return None, False
    if stamps[0][0]!=b"CHALLENGE" or len(stamps)>2:
        raise ValueError("repeated or misordered optical challenge")
    nonce=stamps[0][1]
    if len(stamps)==2 and stamps[1]!=(b"ECHO_ACCEPTED",nonce):
        raise ValueError("mismatched or misordered optical echo acceptance")
    return nonce, len(stamps)==2



def worker_consumed(data,evidence,nonce):
    prefix=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_WORKER_CONSUMED="
    lines=[line.removesuffix(b"\r") for line in data.split(b"\n")[:-1]]
    markers=[line for line in lines if line.startswith(prefix)]
    if not markers: return False
    session,pid,reader,cookie=evidence
    exact=prefix+session+b" pid="+pid+b" reader="+reader+b" cookie="+cookie+b" nonce="+nonce
    accepted=exact.replace(b"_WORKER_CONSUMED=",b"_ECHO_ACCEPTED=",1)
    if markers!=[exact] or accepted not in lines or lines.index(accepted)>=lines.index(exact):
        raise ValueError("foreign, duplicate or unsequenced optical worker consumption")
    return True


def exact_denial_phase(data,evidence,nonce):
    prefix=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_PROTECTED_"
    formats=(prefix+b"KEYBOARD_ARMED=",prefix+b"PAM_WRONG_PASSWORD_HELD=")
    session,pid,reader,cookie=evidence
    scoped=session+b" pid="+pid+b" reader="+reader+b" cookie="+cookie+b" nonce="+nonce
    lines=[line.removesuffix(b"\r") for line in data.split(b"\n")[:-1]]
    seen=[line for line in lines if line.startswith(prefix)]
    if not seen: return 0
    expected=[p+scoped for p in formats]
    if seen!=expected[:len(seen)] or len(seen)>len(expected):
        raise ValueError("foreign, duplicate or unsequenced protected PAM root marker")
    consumed=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_WORKER_CONSUMED="+scoped
    if consumed not in lines or lines.index(consumed)>=lines.index(seen[0]):
        raise ValueError("protected keyboard marker precedes worker optical witness")
    return len(seen)


def send_protected_negative_canary(monitor,deadline):
    # This impossible fixture candidate cannot match the lower-hex guest
    # credential. No actual password goes to QMP or appears in its artefact.
    def pair(code):
        return [{"type":"key","data":{"down":down,"key":{"type":"qcode","data":code}}}
                for down in (True,False)]
    for _ in range(12):
        if time.monotonic()>=deadline:
            raise ValueError("protected non-secret canary deadline expired")
        monitor.command("input-send-event",{"events":pair("z")*4})
        time.sleep(.025)
    if time.monotonic()>=deadline:
        raise ValueError("protected non-secret submit deadline expired")
    monitor.command("input-send-event",{"events":pair("ret")})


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


def run(serial,qmp,report,command,optical_echo=None,protected_denial=False):
    if protected_denial and optical_echo is None:
        raise ValueError("protected denial requires same-run optical echo")
    if qmp.exists() or qmp.is_symlink(): raise ValueError("QMP socket already present")
    if optical_echo is not None and (optical_echo.exists() or optical_echo.is_symlink()):
        raise ValueError("optical echo socket already present")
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
        if optical_echo is not None:
            from melania_private_wire_echo import send_once
            nonce=None
            while time.monotonic()<capture_deadline:
                data=serial_bytes(serial)
                if child.poll() is not None or exact_marker(data)!=evidence:
                    raise ValueError("live wire vanished before optical echo")
                nonce,accepted=optical_phase(data,evidence)
                if accepted: raise ValueError("optical echo already accepted before host operation")
                if nonce: break
                time.sleep(.025)
            if nonce is None: raise ValueError("optical challenge was not issued")
            send_once(optical_echo,nonce,capture_deadline)
            while time.monotonic()<capture_deadline:
                data=serial_bytes(serial)
                if child.poll() is not None or exact_marker(data)!=evidence:
                    raise ValueError("live wire vanished while waiting for optical echo")
                if optical_phase(data,evidence)==(nonce,True) and worker_consumed(data,evidence,nonce): break
                time.sleep(.025)
            else: raise ValueError("optical echo was not accepted and consumed by the live worker")
            for head,dims in enumerate(DIMS):
                if time.monotonic()>=capture_deadline:
                    raise ValueError("post-echo optical receipt expired")
                path=report/f"private-wire-black-accepted-{head}.ppm"
                if path.exists() or path.is_symlink(): raise ValueError("capture destination already exists")
                monitor.command("screendump",{"device":"melania-dual-greetd","head":head,
                    "filename":str(path.resolve()),"format":"ppm"})
                hashes[path.name]=verify_black(path,dims)
            data=serial_bytes(serial)
            if (time.monotonic()>=capture_deadline or child.poll() is not None or
                    exact_marker(data)!=evidence or optical_phase(data,evidence)!=(nonce,True) or
                    not worker_consumed(data,evidence,nonce)):
                raise ValueError("post-echo live lock proof no longer current")
        if protected_denial:
            def protected_data():
                data=serial_bytes(serial)
                if (child.poll() is not None or exact_marker(data)!=evidence or
                        optical_phase(data,evidence)!=(nonce,True) or not worker_consumed(data,evidence,nonce)):
                    raise ValueError("protected PAM lost live optical/worker scope")
                return exact_denial_phase(data,evidence,nonce)
            while time.monotonic()<capture_deadline:
                phase=protected_data()
                if phase==2: raise ValueError("unexpected rejection occurred before the non-secret canary")
                if phase==1: break
                time.sleep(.025)
            else: raise ValueError("protected keyboard did not arm after current witness")
            send_protected_negative_canary(monitor,capture_deadline)
            while time.monotonic()<capture_deadline:
                phase=protected_data()
                if phase==2: break
                if phase!=1: raise ValueError("protected keyboard root phase disappeared")
                time.sleep(.025)
            else: raise ValueError("exact real protected PAM rejection not observed")
            for head,dims in enumerate(DIMS):
                if time.monotonic()>=capture_deadline: raise ValueError("post-PAM black witness expired")
                path=report/f"private-wire-black-pam-rejected-{head}.ppm"
                if path.exists() or path.is_symlink(): raise ValueError("capture destination already exists")
                monitor.command("screendump",{"device":"melania-dual-greetd","head":head,
                    "filename":str(path.resolve()),"format":"ppm"})
                hashes[path.name]=verify_black(path,dims)
            if time.monotonic()>=capture_deadline or protected_data()!=2:
                raise ValueError("protected PAM black witness no longer current")
        monitor.command("quit")
        if child.wait(timeout=8)!=0 or exact_marker(serial_bytes(serial))!=evidence:
            raise ValueError("isolated QEMU termination/evidence not verified")
        receipt={"scope":[part.decode("ascii") for part in evidence],"ppm_sha256":hashes,"qmp_exit":0}
        if optical_echo is not None:
            data=serial_bytes(serial)
            if optical_phase(data,evidence)!=(nonce,True) or not worker_consumed(data,evidence,nonce):
                raise ValueError("optical phase changed before VM exit")
            receipt["same_run_optical_echo"]=nonce.decode("ascii")
            receipt["same_run_worker_witness"]=True
        if protected_denial:
            if exact_denial_phase(serial_bytes(serial),evidence,nonce)!=2:
                raise ValueError("protected PAM witness changed before VM exit")
            receipt["protected_keyboard_pam_wrong_password_held"]=True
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
    parser.add_argument("--optical-echo",type=Path)
    parser.add_argument("--protected-denial",action="store_true")
    parser.add_argument("command",nargs=argparse.REMAINDER)
    args=parser.parse_args()
    if len(args.command)<2 or args.command[0]!="--": parser.error("expected exact QEMU command")
    return run(args.serial,args.qmp,args.report,args.command[1:],args.optical_echo,args.protected_denial)


if __name__=="__main__":
    try: raise SystemExit(main())
    except (OSError,ValueError,subprocess.TimeoutExpired) as error:
        print(f"Installed private wire host proof failed: {error}",file=sys.stderr)
        raise SystemExit(78)
