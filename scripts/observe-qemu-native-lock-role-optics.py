#!/usr/bin/env python3
"""Independent QMP observer for refusal or the separate held-black lane."""
import os
import re
import socket
import stat
import sys
import time
from pathlib import Path
import importlib.util

HERE = Path(__file__).parent
SPEC = importlib.util.spec_from_file_location("lock_qmp", HERE / "wake-qemu-native-sleep.py")
QMP = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(QMP)
PREFIX = "MELANIA_NATIVE_ORDINARY_LOCK_OPTICS_"


def read_lines(serial, held=False):
    with serial.open("rb") as stream:
        raw = stream.read(4 * 1024 * 1024 + 1)
    if len(raw) > 4 * 1024 * 1024:
        raise RuntimeError("unbounded serial")
    lines = raw[:raw.rfind(b"\n")+1].decode("ascii", "replace").splitlines()
    if any("Kernel panic" in line or line.startswith("MELANIA_LOCK_ROLE_VM_FAIL=")
           or line.startswith("MELANIA_NATIVE_ORDINARY_LOCK_HELD_FAIL=")
           or (not held and line.startswith("MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT"))
           for line in lines):
        raise RuntimeError("guest failed or granted LOCKED in refusal-only optics")
    return lines


def await_line(serial, pattern, deadline, held=False):
    while time.monotonic() < deadline:
        lines = read_lines(serial, held)
        matches = [m for line in lines if (m := pattern.fullmatch(line))]
        if len(matches) > 1:
            raise RuntimeError("duplicate guest proof marker")
        if matches:
            return matches[0], lines
        if "MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0" in lines:
            raise RuntimeError("guest exited before the expected evidence")
        time.sleep(0.025)
    raise RuntimeError("guest marker timeout: " + pattern.pattern)


def snap(qmp, path, black, notes=False):
    # The guest is synchronously holding its verified actual KMS FB.
    if path.exists() or path.is_symlink():
        raise RuntimeError("refusing stale optical artifact")
    QMP.qmp(qmp, "screendump", {"filename": str(path), "format": "ppm",
                                "device": "lockgpu", "head": 0})
    data = path.read_bytes()
    h, pix = b"P6\n1280 800\n255\n", 1280 * 800 * 3
    if len(data) != len(h) + pix or not data.startswith(h):
        raise RuntimeError("wrong host optical capture dimensions")
    pixels = memoryview(data)[len(h):]
    if black:
        QMP.require_all_black_ppm(data, (1280,800))
    elif notes:
        # Validate a substantial, nonuniform real displayed application
        # window against its separate background. This does not substitute
        # for the exact before/after PPM equality enforced by the caller.
        body=b"".join(pixels[(y*1280+328)*3:(y*1280+952)*3] for y in range(208,592))
        colors=set(zip(body[::3],body[1::3],body[2::3]))
        if len(colors)<100 or len(body)!=624*384*3:
            raise RuntimeError("standalone Notes document is not visible on the actual head")
        background=bytes(pixels[:3])
        if background==b"\0\0\0" or bytes(pixels[-3:])!=background:
            raise RuntimeError("unexpected ordinary Notes desktop background")
    elif not all(48 <= r <= 54 and 162 <= g <= 170 and 55 <= b <= 63
                   for r,g,b in zip(pixels[::3],pixels[1::3],pixels[2::3])):
        raise RuntimeError("visible optical predecessor is not the expected solid scene")


def prewarm_timing(lines, role_marker, visible_marker):
    marks=[]
    for pattern in (
        r"MELANIA_NATIVE_ORDINARY_LOCK_GPU_PREPARED_INACTIVE_MS=(\d+)",
        r"MELANIA_NATIVE_ORDINARY_LOCK_WIRE_AFTER_PREP_MS=(\d+)",
        PREFIX+r"REMAINING_MS=(\d+) black=false",
    ):
        found=[m for line in lines if (m:=re.fullmatch(pattern,line))]
        if len(found)!=1:
            raise RuntimeError("missing or duplicated prewarm/request timing")
        marks.append(found[0])
    i=[lines.index(line) for line in (marks[0][0],"MELANIA_NATIVE_LOCK_WIRE_REQUEST_PENDING=true",
                                     role_marker,marks[1][0],marks[2][0],visible_marker)]
    if i!=sorted(set(i)):
        raise RuntimeError("ordinary locker was admitted before same-lease offscreen preparation")
    elapsed,admit,remaining=(int(m[1]) for m in marks)
    if not (0<=admit<5000 and 0<remaining<=8000):
        raise RuntimeError("ordinary timings disagree with the unchanged request/protection bounds")
    return elapsed,admit,remaining


def run(qmp, barrier, serial, report):
    if os.environ.get("MELANIA_QEMU_NATIVE_VM") != "YES_DISPOSABLE_QEMU":
        raise RuntimeError("fixture requires disposable QEMU")
    info = qmp.parent.stat()
    if qmp.parent != barrier.parent or qmp == barrier or info.st_uid != os.getuid() or stat.S_IMODE(info.st_mode) != 0o700:
        raise RuntimeError("expected private isolated QMP and virtio channels")
    deadline = time.monotonic()+800
    role_marker = "MELANIA_NATIVE_LOCK_WIRE_CONFIGURED_BUFFER=true"
    same_peer = "MELANIA_NATIVE_LOCK_WIRE_PEER_TRUSTED=true"
    plan = os.environ.get("MELANIA_LOCK_ROLE_VM_PLAN", "refusal")
    if plan not in ("refusal", "held", "auth", "restore", "restore-input"):
        raise RuntimeError("unknown lock fixture plan")
    held = plan in ("held", "auth", "restore", "restore-input")
    auth = plan in ("auth","restore","restore-input")
    restore = plan in ("restore","restore-input")
    scoped = plan == "restore-input"
    lock_published = "MELANIA_NATIVE_ORDINARY_LOCK_HELD_PUBLISHED=true"
    locker_disconnected = "MELANIA_NATIVE_ORDINARY_LOCK_HELD_EXACT_DISCONNECT=true"
    client_locked = "MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true"
    client_reaped = "MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true"
    input_armed = "MELANIA_NATIVE_ORDINARY_LOCK_HELD_INPUT_ARMED=true"
    input_blocked = "MELANIA_NATIVE_ORDINARY_LOCK_HELD_INPUT_DROPPED=2,2 forwarded=0,0"
    passed = "MELANIA_NATIVE_ORDINARY_LOCK_HELD_PASS=true"

    def ordered(lines, *keys):
        if any(lines.count(k) != 1 for k in keys):
            raise RuntimeError("missing or duplicate held-lock evidence: " + repr(keys))
        positions = [lines.index(k) for k in keys]
        if positions != sorted(set(positions)):
            raise RuntimeError("unordered held-lock evidence: " + repr(keys))

    proof = []
    phases=("visible","black","dead","input") if held else ("visible","black")
    auth_markers={"pam-denied":"MELANIA_NATIVE_ORDINARY_PAM_DENIED_WITH_BLACK=true",
                  "pam-poison":"MELANIA_NATIVE_ORDINARY_PAM_REVOKED_RECEIPT_REJECTED=true",
                  "pam-staged":"MELANIA_NATIVE_ORDINARY_PAM_STAGED_NO_RELEASE=true"}
    if auth:
        phases+=tuple(auth_markers)
    if restore:
        phases+=("restored",)
    if scoped:
        phases+=("notes-input",)
    notes_input_ready="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_INPUT_READY=true"
    notes_input_outside="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_DROPPED=2,2"
    outside_click="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_CLICK_DROPPED=2"
    inside_click="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_CLICK_DELIVERED=2"
    notes_input_delivered="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_KMS_INPUT=2,2 original=true"
    notes_input_revoked="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_INPUT_REVOKED=true"
    notes_input_ack="MELANIA_ORDINARY_NOTES_EXACT_FOCUS_CLICK_F9=1,2,2"

    def move_notes(fixed):
        QMP.qmp(qmp,"input-send-event",{"events":[
            {"type":"abs","data":{"axis":"x","value":fixed}},
            {"type":"abs","data":{"axis":"y","value":fixed}},
        ]})

    def inject_notes_click():
        for d in (True,False):
            QMP.qmp(qmp,"input-send-event",{"events":[{"type":"btn","data":{"down":d,"button":"left"}}]})

    def inject_notes_key():
        for d in (True,False):
            QMP.qmp(qmp,"input-send-event",{"events":[{"type":"key","data":{"down":d,"key":{"type":"qcode","data":"f9"}}}]})

    for phase in phases:
        gate = re.compile(rf"{PREFIX}AWAITING phase={phase} connector=([1-9][0-9]*) "
                          r"crtc=([1-9][0-9]*) old_fb=([1-9][0-9]*) fb=([1-9][0-9]*) nonce=([0-9a-f]{32})")
        ready, lines = await_line(serial, gate, deadline, held)
        ordered(lines, same_peer, role_marker, ready[0])
        if auth and phase=="visible":
            cold,admit,remaining=prewarm_timing(lines,role_marker,ready[0])
            print(f"MELANIA_LOCK_ROLE_VM_HOST_PREWARM_TIMING=prewarm:{cold}ms admit:{admit}ms request_remaining_at_visible:{remaining}ms",
                  flush=True)
        current = ready.groups()
        if phase == "black":
            if current[:2]!=proof[0][:2] or current[2]!=proof[0][3] or current[3]==current[2]:
                raise RuntimeError("black KMS front does not replace the exact visible predecessor")
            ordered(lines, PREFIX+"RECEIVED=visible", ready[0])
        elif phase == "restored":
            if current[:2]!=proof[1][:2] or current[2]!=proof[1][3] or current[3] in {row[3] for row in proof}:
                raise RuntimeError("restore front is not distinct from any earlier visible or black FB")
            observed=[line for line in lines if re.fullmatch(
                rf"MELANIA_NATIVE_ORDINARY_NOTES_KMS_FRONT_VERIFIED flip=[1-9][0-9]* fb={current[3]}",line)]
            if len(observed)!=1:
                raise RuntimeError("restored Notes front lacks real KMS routed flip")
            ordered(lines, PREFIX+"RECEIVED=pam-staged",observed[0],ready[0])
        elif phase == "notes-input":
            if current[:4]!=proof[-1][:4]:
                raise RuntimeError("Notes scoped recipient lost its exact restored KMS front")
            ordered(lines,PREFIX+"RECEIVED=restored",notes_input_ready,outside_click,notes_input_outside,
                    inside_click,notes_input_delivered,notes_input_revoked,ready[0])
            _, lines=await_line(serial,re.compile(re.escape(notes_input_ack)),deadline,held)
            ordered(lines,notes_input_ready,notes_input_outside,notes_input_ack)
        elif phase in ("dead", "input", *auth_markers):
            if current[:4]!=proof[1][:4]:
                raise RuntimeError("held black FB changed after LOCKED")
            ordered(lines, PREFIX+"RECEIVED=black", lock_published, locker_disconnected, ready[0])
            if phase == "input":
                ordered(lines, PREFIX+"RECEIVED=dead", input_armed, input_blocked, ready[0])
            if phase in auth_markers:
                previous={"pam-denied":"input","pam-poison":"pam-denied","pam-staged":"pam-poison"}[phase]
                ordered(lines, PREFIX+"RECEIVED="+previous, auth_markers[phase], ready[0])
        nonce = bytes.fromhex(current[4])
        if nonce == bytes(16) or any(row[4]==current[4] for row in proof):
            raise RuntimeError("zero or repeated optical challenge")
        is_notes=restore and phase in ("visible","restored","notes-input")
        shot=report/f"role-optics-{phase}.ppm"
        snap(qmp,shot,phase not in ("visible","restored","notes-input"),notes=is_notes)
        if phase in ("restored","notes-input") and shot.read_bytes()!=(report/"role-optics-visible.ppm").read_bytes():
            raise RuntimeError("restored KMS front does not contain the identical real Notes desktop")
        lines=read_lines(serial, held)
        if lines.count(ready[0])!=1 or PREFIX+f"RECEIVED={phase}" in lines or \
                PREFIX+"REFUSES_LOCKED=true" in lines:
            raise RuntimeError("optical watcher did not hold the current verified front")
        if phase in ("visible", "black") and any(k in lines for k in (lock_published, client_locked)):
            raise RuntimeError("LOCKED reported before independent black capture and echo")
        if scoped and phase!="notes-input" and any(k in lines for k in
                (notes_input_ready,notes_input_outside,notes_input_delivered,notes_input_ack)):
            raise RuntimeError("Notes received ordinary input before independently verified restore")
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
            conn.settimeout(2)
            conn.connect(str(barrier))
            conn.sendall(b"P"+nonce)
        proof.append(current)
        deadline=time.monotonic()+12
        print(f"MELANIA_LOCK_ROLE_VM_HOST_CAPTURED={phase}",flush=True)
        if phase=="restored" and scoped:
            _, lines=await_line(serial,re.compile(re.escape(notes_input_ready)),deadline,held)
            ordered(lines,PREFIX+"RECEIVED=restored",notes_input_ready)
            if any(k in lines for k in (notes_input_outside,notes_input_delivered,notes_input_ack)):
                raise RuntimeError("premature scoped Notes receipt before host negative input")
            move_notes(512)
            outside,_=await_line(serial,re.compile(r"MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_POINT=x:(\d+(?:\.\d+)?) y:(\d+(?:\.\d+)?)"),deadline,held)
            if not all(0<=float(n)<128 for n in outside.groups()):
                raise RuntimeError("guest tablet did not confirm a point outside Notes")
            inject_notes_click()
            _, lines=await_line(serial,re.compile(re.escape(outside_click)),deadline,held)
            ordered(lines,notes_input_ready,outside[0],outside_click)
            if any(k in lines for k in (notes_input_outside,notes_input_delivered,notes_input_ack)):
                raise RuntimeError("premature scoped receipt before outside F9 injection")
            inject_notes_key()
            _, lines=await_line(serial,re.compile(re.escape(notes_input_outside)),deadline,held)
            ordered(lines,outside_click,notes_input_outside)
            if any(k in lines for k in (notes_input_delivered,notes_input_ack)):
                raise RuntimeError("out-of-window events reached the original Notes client")
            move_notes(16384)
            center,lines=await_line(serial,re.compile(r"MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_CENTER_POINT=x:(\d+(?:\.\d+)?) y:(\d+(?:\.\d+)?)"),deadline,held)
            x,y=map(float,center.groups())
            if not (624<=x<657 and 384<=y<417):
                raise RuntimeError("guest tablet did not confirm the original Notes center")
            ordered(lines,notes_input_outside,center[0])
            if any(k in lines for k in (notes_input_delivered,notes_input_ack)):
                raise RuntimeError("Notes reported click/key receipt before entering the test commands")
            inject_notes_click()
            _, lines=await_line(serial,re.compile(re.escape(inside_click)),deadline,held)
            ordered(lines,center[0],inside_click)
            if any(k in lines for k in (notes_input_delivered,notes_input_ack)):
                raise RuntimeError("Notes reported full click/key before the positive F9 injection")
            inject_notes_key()
        if phase == "dead":
            await_line(serial, re.compile(re.escape(client_reaped)), deadline, held)
            _, lines=await_line(serial, re.compile(re.escape(input_armed)), deadline, held)
            ordered(lines, lock_published, client_locked, client_reaped)
            if restore:
                ordered(lines,"MELANIA_NATIVE_ORDINARY_NOTES_KERNEL_PEER_BOUND=true",
                        "MELANIA_NATIVE_ORDINARY_NOTES_OWNED_SHM_READY=true",
                        "MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true",client_reaped)
            inputs = [{"type":"btn","data":{"down":d,"button":"left"}} for d in (True,False)]
            inputs += [{"type":"key","data":{"down":d,"key":{"type":"qcode","data":"f9"}}} for d in (True,False)]
            for event in inputs:
                QMP.qmp(qmp, "input-send-event", {"events":[event]})
    if held:
        _, lines=await_line(serial,re.compile(re.escape(passed)),deadline,held)
        ordered(lines, PREFIX+"RECEIVED=black", lock_published, locker_disconnected,
                PREFIX+"RECEIVED=dead",input_armed,input_blocked,PREFIX+"RECEIVED=input",passed)
        ordered(lines, lock_published, client_locked, client_reaped)
        if auth:
            ordered(lines, PREFIX+"RECEIVED=input", *[marker for phase in auth_markers
                for marker in (auth_markers[phase], PREFIX+"RECEIVED="+phase)], passed)
            if any("ORDINARY_PAM_RELEASED" in line for line in lines):
                raise RuntimeError("PAM staging must not release input")
        if any(k in lines for k in (PREFIX+"REFUSES_LOCKED=true","MELANIA_NATIVE_SESSION_READY=true",
                                    "MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true")):
            raise RuntimeError("unexpected readiness or refusal after held-lock publication")
        final=report/"role-optics-final.ppm"
        if restore:
            if scoped:
                ordered(lines,PREFIX+"RECEIVED=restored",notes_input_ready,notes_input_outside,
                        notes_input_delivered,notes_input_revoked,PREFIX+"RECEIVED=notes-input",
                        "MELANIA_NATIVE_ORDINARY_NOTES_RESTORED_INPUT_CLOSED=true",passed)
                ordered(lines,notes_input_ready,notes_input_ack,PREFIX+"RECEIVED=notes-input")
            ordered(lines,PREFIX+"RECEIVED=restored",
                    "MELANIA_NATIVE_ORDINARY_NOTES_RESTORED_INPUT_CLOSED=true",passed)
            snap(qmp,final,False,notes=True)
            if final.read_bytes()!=(report/"role-optics-visible.ppm").read_bytes():
                raise RuntimeError("real restored desktop was not held to the VM poweroff")
        else:
            snap(qmp,final,True)
        QMP.qmp(qmp, "quit")
        print("MELANIA_LOCK_ROLE_VM_HOST_NOTES_INPUT_PASS=true" if scoped else
              "MELANIA_LOCK_ROLE_VM_HOST_NOTES_RESTORE_PASS=true" if restore else
              "MELANIA_LOCK_ROLE_VM_HOST_AUTH_STAGED_PASS=true" if auth else
              "MELANIA_LOCK_ROLE_VM_HOST_HELD_PASS=true",flush=True)
        return
    _, lines=await_line(serial,re.compile("MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0"),deadline)
    keys=[PREFIX+"RECEIVED=black",PREFIX+"REFUSES_LOCKED=true",
          "MELANIA_NATIVE_LOCK_WIRE_CLIENT_REFUSED=true","MELANIA_LOCK_ROLE_VM_GUEST_EXIT=0"]
    if any(lines.count(k)!=1 for k in keys) or [lines.index(k) for k in keys]!=sorted(lines.index(k) for k in keys):
        raise RuntimeError("guest failed ordered black receipt and refusal-only wire proof")
    print("MELANIA_LOCK_ROLE_VM_HOST_PASS=true",flush=True)


if __name__=="__main__":
    if len(sys.argv)!=5:
        raise SystemExit(78)
    try:
        run(*(Path(x).resolve() for x in sys.argv[1:]))
    except (OSError,ValueError,RuntimeError) as error:
        print(f"MELANIA_LOCK_ROLE_VM_HOST_FAIL={error}",file=sys.stderr,flush=True)
        raise SystemExit(1)
