#!/usr/bin/env python3
"""Independent two-CRTC capture before a one-shot ordinary lock nonce echo."""
import importlib.util
import os
from pathlib import Path
import re
import socket
import stat
import sys
import time

SPEC=importlib.util.spec_from_file_location("dual_lock_qmp",Path(__file__).with_name("wake-qemu-native-sleep.py"))
QMP=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(QMP)
D="MELANIA_NATIVE_ORDINARY_DUAL_"
W="MELANIA_NATIVE_LOCK_WIRE_"
SIZES=((1280,800),(1024,768))
COLORS=((51,166,59),(18,71,171))


def read(serial):
    with serial.open("rb") as f:
        b=f.read(4*1024*1024+1)
    if len(b)>4*1024*1024:
        raise RuntimeError("unbounded dual serial")
    lines=b[:b.rfind(b"\n")+1].decode("ascii","replace").splitlines()
    dual_pam=os.environ.get("MELANIA_LOCK_ROLE_VM_PLAN") in ("dual-pam","dual-pam-replay","dual-pam-replay-fault","dual-pam-replay-input")
    if any(x.startswith((D+"FAIL=","MELANIA_LOCK_ROLE_VM_FAIL=","MELANIA_NATIVE_ORDINARY_PAM_"))
           or (not dual_pam and x.startswith(D+"PAM_"))
           or "Kernel panic" in x for x in lines):
        raise RuntimeError("dual fixture failed or used a credential path")
    return lines


def marker(lines,*keys):
    if any(lines.count(k)!=1 for k in keys):
        raise RuntimeError("missing or duplicate dual evidence")
    at=[lines.index(k) for k in keys]
    if sorted(set(at))!=at:
        raise RuntimeError("unordered dual evidence")


def wait(serial,pattern,end):
    while time.monotonic()<end:
        lines=read(serial)
        hits=[m for x in lines if (m:=pattern.fullmatch(x))]
        if len(hits)>1:
            raise RuntimeError("repeated dual gate marker")
        if hits:
            return hits[0],lines
        time.sleep(.025)
    raise RuntimeError("dual lock timeout: "+pattern.pattern)


def exact_pair(lines,phase,challenge,previous=None):
    regex=re.compile(rf"{D}HEAD phase={phase} index=([01]) connector=([1-9]\d*) encoder=([1-9]\d*) "
                     r"crtc=([1-9]\d*) old_fb=([1-9]\d*) fb=([1-9]\d*) size=([1-9]\d*)x([1-9]\d*)")
    found=[m for line in lines if (m:=regex.fullmatch(line))]
    if len(found)!=2:
        raise RuntimeError("dual nonce lacks both heads")
    pair=[tuple(map(int,m.groups())) for m in found]
    if [h[0] for h in pair]!=[0,1] or any(len({h[i] for h in pair})!=2 for i in (1,2,3,4,5)):
        raise RuntimeError("duplicated or unordered dual route/ownership")
    for h,size in zip(pair,SIZES):
        if h[6:]!=size or h[4]==h[5]:
            raise RuntimeError("wrong dimensions or unchanged dual front")
    marker(lines,found[0][0],found[1][0],challenge)
    if previous is not None:
        if phase in ("black","restored"):
            if any(h[:4]!=old[:4] or h[4]!=old[5] or h[5] in {p[5] for p in previous}
                   for h,old in zip(pair,previous)):
                raise RuntimeError("paired cohort did not replace exact predecessor fronts")
        elif pair!=previous:
            raise RuntimeError("held dual cohort changed after LOCKED")
    return pair


def require_notes_window(data,head):
    w,h=SIZES[head]
    header=f"P6\n{w} {h}\n255\n".encode()
    if not data.startswith(header) or len(data)!=len(header)+w*h*3:
        raise RuntimeError("wrong paired Notes dimensions")
    pixels=memoryview(data)[len(header):]
    x,y=(w-624)//2,(h-384)//2
    def pix(px,py):
        start=(py*w+px)*3
        return bytes(pixels[start:start+3])
    def near(actual,expected):
        return all(abs(a-b)<=2 for a,b in zip(actual,expected))
    top=((20,48,74),(74,30,56))[head]
    bg=pix(0,0)
    if not near(bg,(33,46,64)) or pix(w-1,h-1)!=bg or not near(pix(x+8,y+8),top) or        not near(pix(x+600,y+60),(245,245,232)):
        raise RuntimeError("missing or swapped dual Notes application")
    body=b"".join(pixels[(py*w+x)*3:(py*w+x+624)*3] for py in range(y,y+384))
    if len(set(zip(body[::3],body[1::3],body[2::3])))<100:
        raise RuntimeError("dual Notes framebuffer does not contain the original nonuniform application")


def capture(qmp,report,phase,pair,notes=False):
    for head,*_ in pair:
        dst=report/f"dual-{phase}-{head}.ppm"
        if dst.exists() or dst.is_symlink():
            raise RuntimeError("refusing stale dual PPM")
        started=time.monotonic()
        if phase=="visible" and notes:
            print(f"MELANIA_LOCK_ROLE_VM_HOST_DUAL_PRELOCK_QMP_START head={head}",flush=True)
        QMP.qmp(qmp,"screendump",{"filename":str(dst),"format":"ppm","device":"lockgpu","head":head})
        data=dst.read_bytes()
        if phase=="visible" and notes:
            elapsed_ms=int((time.monotonic()-started)*1000)
            print(f"MELANIA_LOCK_ROLE_VM_HOST_DUAL_PRELOCK_QMP_READ head={head} elapsed_ms={elapsed_ms} bytes={len(data)}",flush=True)
            require_notes_window(data,head)
        elif phase in ("restored","post-present-canary","scoped-input"):
            if data!=(report/f"dual-visible-{head}.ppm").read_bytes():
                raise RuntimeError(f"restored original Notes pixels differ on head {head}")
        elif phase=="visible":
            w,h=SIZES[head]
            if data!=f"P6\n{w} {h}\n255\n".encode()+bytes(COLORS[head])*(w*h):
                raise RuntimeError("dual visible predecessor mismatches mapped head")
        else:
            QMP.require_all_black_ppm(data,SIZES[head])


def canary_echo(expected,accepted_previous):
    if (len(expected)!=16 or not accepted_previous or len(accepted_previous)!=16 or
            expected==bytes(16) or accepted_previous==bytes(16) or accepted_previous==expected):
        raise RuntimeError("fault packet must be an older legitimate optical echo")
    return b"P"+accepted_previous


def inject_keys(qmp):
    inputs=[{"type":"btn","data":{"down":v,"button":"left"}} for v in (True,False)]
    inputs.extend({"type":"key","data":{"down":v,"key":{"type":"qcode","data":"f9"}}} for v in (True,False))
    for event in inputs:
        QMP.qmp(qmp,"input-send-event",{"events":[event]})


def preprompt_mode(plan, flag):
    if flag is None:
        return False
    if flag != "YES_DISPOSABLE_QEMU" or plan != "dual-held":
        raise RuntimeError("preprompt proof requires exclusive dual-held diagnostic")
    return True


def observe_preprompt(qmp,barrier,serial,report,ready,lines,black,nonce_set):
    # This host budget begins on first sight of the challenge. The guest has
    # its own more authoritative three-second absolute deadline.
    end=time.monotonic()+2
    if black is None:
        raise RuntimeError("preprompt has no known original held black pair")
    nonce=bytes.fromhex(ready[1])
    if nonce==bytes(16) or nonce in nonce_set:
        raise RuntimeError("preprompt nonce is zero or replayed")
    pair=exact_pair(lines,"preprompt",ready[0],black)
    def verify_order(current):
        challenges=[line for line in current if line.startswith(D+"AWAITING phase=preprompt ")]
        if challenges!=[ready[0]]:
            raise RuntimeError("preprompt challenge changed or repeated")
        marker(current,D+"RECEIVED=black",D+"PUBLISHED=true",D+"EXACT_DISCONNECT=true",
               D+"RECEIVED=dead",D+"INPUT_DROPPED=2,2 forwarded=0,0",D+"RECEIVED=input",ready[0])
        marker(current,D+"PUBLISHED=true",W+"CLIENT_LOCKED_EXIT=true",
               "MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true",D+"RECEIVED=input",ready[0])
        if D+"RECEIVED=preprompt" in current or D+"PREPROMPT_HELD_BLACK_PREPARE_ONLY=true" in current:
            raise RuntimeError("preprompt reported completion before independent capture")
    verify_order(lines)
    nonce_set.add(nonce) # Never retry this nonce after a failed or ignored capture.
    capture(qmp,report,"preprompt",pair)
    latest=read(serial)
    verify_order(latest)
    if exact_pair(latest,"preprompt",ready[0],black)!=pair:
        raise RuntimeError("preprompt held black changed during capture")
    remaining=end-time.monotonic()
    if remaining<=0:
        raise RuntimeError("preprompt independent capture deadline expired")
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as connection:
        connection.settimeout(remaining)
        connection.connect(str(barrier))
        remaining=end-time.monotonic()
        if remaining<=0:
            raise RuntimeError("preprompt independent echo deadline expired")
        connection.settimeout(remaining)
        connection.sendall(b"P"+nonce)
    print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_CAPTURED=preprompt count=2",flush=True)


def require_offscreen_result(lines,offscreen):
    offscreen_result=re.compile(rf"{D}PREPROMPT_OFFSCREEN_READY_DISCARDED=2 elapsed_ms=(0|[1-9][0-9]{{0,3}})")
    offscreen_reports=[line for line in lines if line.startswith(D+"PREPROMPT_OFFSCREEN_READY_DISCARDED=")]
    if offscreen:
        match=offscreen_result.fullmatch(offscreen_reports[0]) if len(offscreen_reports)==1 else None
        if not match or int(match[1])>=2000:
            raise RuntimeError("offscreen proof lacks two checked and released slots in time")
        marker(lines,D+"PREPROMPT_HELD_BLACK_PREPARE_ONLY=true",match[0],
               "MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
    elif offscreen_reports:
        raise RuntimeError("unexpected offscreen allocation in existing plan")


def run(qmp,barrier,serial,report):
    plan=os.environ.get("MELANIA_LOCK_ROLE_VM_PLAN")
    preprompt=preprompt_mode(plan,os.environ.get("MELANIA_QEMU_NATIVE_PREPROMPT_PROOF"))
    offscreen=preprompt_mode(plan,os.environ.get("MELANIA_QEMU_NATIVE_PREPROMPT_EXPECT_OFFSCREEN"))
    if offscreen and not preprompt:
        raise RuntimeError("offscreen diagnostic requires the independent black nonce")
    scoped=plan=="dual-pam-replay-input"
    fault=plan=="dual-pam-replay-fault"
    replay=plan in ("dual-pam-replay","dual-pam-replay-fault","dual-pam-replay-input")
    auth=plan in ("dual-pam","dual-pam-replay","dual-pam-replay-fault","dual-pam-replay-input")
    notes=plan in ("dual-owned","dual-pam","dual-pam-replay","dual-pam-replay-fault","dual-pam-replay-input")
    if os.environ.get("MELANIA_QEMU_NATIVE_VM")!="YES_DISPOSABLE_QEMU" or \
       plan not in ("dual-held","dual-owned","dual-pam","dual-pam-replay","dual-pam-replay-fault","dual-pam-replay-input"):
        raise RuntimeError("dual fixture not selected")
    owner=qmp.parent.stat()
    if qmp.parent!=barrier.parent or qmp==barrier or owner.st_uid!=os.getuid() or stat.S_IMODE(owner.st_mode)!=0o700:
        raise RuntimeError("nonprivate dual test channels")
    nonce_set=set()
    visible=None
    black=None
    restored_pair=None
    restored_nonce=None
    end=time.monotonic()+800
    reaped="MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true"
    dropped=D+"INPUT_DROPPED=2,2 forwarded=0,0"
    published=D+"PUBLISHED=true"
    exited=W+"CLIENT_LOCKED_EXIT=true"
    phases=["visible","black","dead","input"]
    if preprompt:phases.append("preprompt")
    auth_stages={
        "pam-denied":"PAM_DENIED_WITH_BOTH_BLACK=true",
        "pam-poison":"PAM_FOREIGN_AND_REVOKED_REJECTED=true",
        "pam-staged":"PAM_ACCEPTED_NO_RELEASE=true",
    }
    if auth:phases.extend(auth_stages)
    if replay:phases.append("restored")
    if fault:phases.append("post-present-canary")
    if scoped:phases.append("scoped-input")
    if replay:phases.append("rollback")
    source_ack="MELANIA_LOCK_ROLE_VM_DUAL_SCOPED_ORIGINAL_HEAD0_ONLY=1,2,2"
    notes_input_ready="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_INPUT_READY=true"
    notes_outside_click="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_CLICK_DROPPED=2"
    notes_outside_done="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_DROPPED=2,2"
    notes_inside_click="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_CLICK_DELIVERED=2"
    notes_delivered="MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_KMS_INPUT=2,2 original=true"
    focus_revoked=D+"SCOPED_TARGET_FOCUS_REVOKED=true"
    scope_zero=D+"SCOPED_TARGET_HEAD=0"
    for phase in phases:
        gate=re.compile(rf"{D}AWAITING phase={phase} nonce=([0-9a-f]{{32}})")
        ready,lines=wait(serial,gate,end)
        if phase=="preprompt":
            observe_preprompt(qmp,barrier,serial,report,ready,lines,black,nonce_set)
            end=time.monotonic()+12
            continue

        previous=visible if phase=="black" else restored_pair if phase in ("post-present-canary","scoped-input") else black
        pair=exact_pair(lines,phase,ready[0],previous)
        if notes and phase=="visible":
            if any(x in lines for x in (W+"PEER_TRUSTED=true",W+"REQUEST_PENDING=true")):
                raise RuntimeError("locker admitted before both original Notes optics")
            for head in (0,1):
                marker(lines,D+f"NOTES_KERNEL_PEER_BOUND={head}",D+f"NOTES_OWNED_SHM_READY={head}",ready[0])
        else:
            marker(lines,W+"PEER_TRUSTED=true",W+"CONFIGURED_BUFFER=true",ready[0])
        if phase=="black":
            marker(lines,D+"RECEIVED=visible",ready[0])
            if notes:
                steps=[]
                for prefix in ("NOTES_READY_FOR_LOCK_MS","WIRE_AFTER_NOTES_MS","BLACK_REQUEST_REMAINING_MS"):
                    matches=[(x,int(x.rsplit("=",1)[1])) for x in lines
                             if re.fullmatch(D+prefix+r"=\d+",x)]
                    if len(matches)!=1:
                        raise RuntimeError("missing/restaged dual lobby timing")
                    steps.append(matches[0])
                prepared,admit,black_remaining=steps
                if not (0<=prepared[1]<8000 and 0<=admit[1]<5000 and 0<black_remaining[1]<=8000):
                    raise RuntimeError("invalid bounded dual lobby or lock request timing")
                marker(lines,D+"RECEIVED=visible",D+"NOTES_FRONT_PRESENTED=0",D+"NOTES_FRONT_PRESENTED=1",
                       prepared[0],W+"PEER_TRUSTED=true",W+"REQUEST_PENDING=true",W+"CONFIGURED_BUFFER=true",
                       admit[0],black_remaining[0],ready[0])
                print(f"MELANIA_LOCK_ROLE_VM_HOST_DUAL_TIMING=desktop:{prepared[1]}ms "
                      f"admit:{admit[1]}ms request_remaining_at_black:{black_remaining[1]}ms",flush=True)
        elif phase in ("dead","input"):
            marker(lines,D+"RECEIVED=black",published,D+"EXACT_DISCONNECT=true",ready[0])
        if phase=="input":
            marker(lines,D+"RECEIVED=dead",D+"INPUT_ARMED=true",dropped,ready[0])
        if phase in auth_stages:
            predecessor={"pam-denied":"input","pam-poison":"pam-denied","pam-staged":"pam-poison"}[phase]
            marker(lines, reaped, dropped, D+f"RECEIVED={predecessor}", D+auth_stages[phase], ready[0])
        if phase=="restored":
            events=[x for x in lines if re.fullmatch(D+r"RESTORE_ATOMIC_CRTC_EVENTS=\d+,\d+",x)]
            if len(events)!=1:raise RuntimeError("missing actual paired atomic DRM event receipt")
            marker(lines,D+"PAM_ACCEPTED_NO_RELEASE=true",D+"RECEIVED=pam-staged",events[0],ready[0])
        elif phase=="post-present-canary":
            marker(lines,D+"RECEIVED=restored",D+"FAULT_VISIBLE_INPUT_ARMED=true",
                   D+"FAULT_VISIBLE_INPUT_DROPPED=2,2 forwarded=0,0",ready[0])
        elif phase=="scoped-input":
            _,lines=wait(serial,re.compile(re.escape(source_ack)),end)
            marker(lines,D+"RECEIVED=restored",scope_zero,notes_input_ready,notes_outside_click,
                   notes_outside_done,notes_inside_click,notes_delivered,focus_revoked,ready[0])
            marker(lines,focus_revoked,source_ack)
        elif phase=="rollback":
            if fault:
                timing=[x for x in lines if re.fullmatch(D+r"FAULT_BLACK_ROLLBACK_MS=\d+",x)]
                if len(timing)!=1 or int(timing[0].split("=")[1])>=2000:
                    raise RuntimeError("missing bounded fault rollback")
                marker(lines,D+"RECEIVED=restored",D+"FAULT_STALE_ECHO_REJECTED=true",
                       D+"RESTORE_BLACK_ROLLBACK_EXACT=true",timing[0],ready[0])
            else:
                if scoped:marker(lines,D+"RECEIVED=scoped-input",D+"RESTORE_ALLOW_EXACT_UNMAP=true")
                marker(lines,D+"RECEIVED=restored",D+"RESTORE_ALLOW_EXACT_UNMAP=true",
                       D+"RESTORE_EXACT_UNMAP=true",D+"RESTORE_BLACK_ROLLBACK_EXACT=true",ready[0])
        nonce=bytes.fromhex(ready[1])
        if nonce==bytes(16) or nonce in nonce_set:
            raise RuntimeError("zero or repeated dual challenge")
        nonce_set.add(nonce)
        if scoped and phase not in ("scoped-input","rollback") and any(x in lines for x in
                    (scope_zero,notes_input_ready,source_ack,focus_revoked)):
            raise RuntimeError("scope opened before complete original dual restore and independent receipt")
        try:
            capture(qmp,report,phase,pair,notes=notes)
            lines=read(serial)
            if exact_pair(lines,phase,ready[0],previous)!=pair or D+f"RECEIVED={phase}" in lines:
                raise RuntimeError("dual capture changed before the independent pair echo")
        except (OSError,ValueError,RuntimeError):
            if phase=="restored":
                # Never echo mismatched pixels. Before terminating QEMU,
                # give the unchanged guest deadline a chance to expire and
                # observe its real atomic black rollback independently.
                fault_gate=re.compile(rf"{D}AWAITING phase=rollback nonce=([0-9a-f]{{32}})")
                fault,latest=wait(serial,fault_gate,time.monotonic()+5)
                fault_pair=exact_pair(latest,"rollback",fault[0],black)
                marker(latest,D+"RESTORE_BLACK_ROLLBACK_EXACT=true",fault[0])
                capture(qmp,report,"fault-rollback",fault_pair)
                print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_FAULT_BLACK_ROLLBACK=true",flush=True)
            raise
        if phase in ("visible","black") and any(k in lines for k in (published,exited)):
            raise RuntimeError("LOCKED reported before BOTH black captures")
        # Only this packet certifies both independent captures for this phase.
        with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as connection:
            connection.settimeout(2)
            connection.connect(str(barrier))
            if phase=="post-present-canary":
                connection.sendall(canary_echo(nonce,restored_nonce))
                print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_DELIVERED_STALE_RESTORE_ECHO=true",flush=True)
            else:
                connection.sendall(b"P"+nonce)
        print(f"MELANIA_LOCK_ROLE_VM_HOST_DUAL_CAPTURED={phase} count=2",flush=True)
        end=time.monotonic()+12
        if phase=="visible":
            visible=pair
        elif phase=="black":
            black=pair
        elif phase=="dead":
            wait(serial,re.compile(re.escape(reaped)),end)
            _,lines=wait(serial,re.compile(re.escape(D+"INPUT_ARMED=true")),end)
            marker(lines,published,exited,reaped)
            if notes:
                guest_notes=re.compile("MELANIA_LOCK_ROLE_VM_DUAL_NOTES_LIVE_EXACT_CALLBACKS=2")
                _,lines=wait(serial,guest_notes,end)
                marker(lines,reaped,guest_notes.pattern)
            inject_keys(qmp)
        elif phase=="restored" and fault:
            restored_pair,restored_nonce=pair,nonce
            _,lines=wait(serial,re.compile(re.escape(D+"FAULT_VISIBLE_INPUT_ARMED=true")),end)
            marker(lines,D+"RECEIVED=restored",D+"FAULT_VISIBLE_INPUT_ARMED=true")
            inject_keys(qmp)
        elif phase=="restored" and scoped:
            restored_pair=pair
            _,lines=wait(serial,re.compile(re.escape(notes_input_ready)),end)
            marker(lines,D+"RECEIVED=restored",scope_zero,notes_input_ready)
            if any(x in lines for x in (notes_outside_done,notes_delivered,source_ack)):
                raise RuntimeError("premature scoped dual input before host USB")
            def move(pos):
                QMP.qmp(qmp,"input-send-event",{"events":[{"type":"abs","data":{"axis":axis,"value":pos}} for axis in ("x","y")]})
            def button():
                for down in (True,False):
                    QMP.qmp(qmp,"input-send-event",{"events":[{"type":"btn","data":{"down":down,"button":"left"}}]})
            def key():
                for down in (True,False):
                    QMP.qmp(qmp,"input-send-event",{"events":[{"type":"key","data":{"down":down,"key":{"type":"qcode","data":"f9"}}}]})
            move(512)
            outside,_=wait(serial,re.compile(r"MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_OUTSIDE_POINT=x:(\d+(?:\.\d+)?) y:(\d+(?:\.\d+)?)"),end)
            if not all(0<=float(n)<128 for n in outside.groups()):
                raise RuntimeError("outside original Notes negative USB point did not arrive")
            button()
            _,lines=wait(serial,re.compile(re.escape(notes_outside_click)),end)
            marker(lines,notes_input_ready,outside[0],notes_outside_click)
            key()
            _,lines=wait(serial,re.compile(re.escape(notes_outside_done)),end)
            marker(lines,notes_outside_click,notes_outside_done)
            if any(x in lines for x in (notes_delivered,source_ack)):
                raise RuntimeError("out-of-window physical USB reached original Notes")
            move(16384)
            center,lines=wait(serial,re.compile(r"MELANIA_NATIVE_ORDINARY_NOTES_SCOPED_CENTER_POINT=x:(\d+(?:\.\d+)?) y:(\d+(?:\.\d+)?)"),end)
            x,y=map(float,center.groups())
            if not (624<=x<657 and 384<=y<417):
                raise RuntimeError("USB tablet did not confirm head zero Notes center")
            marker(lines,notes_outside_done,center[0])
            button()
            _,lines=wait(serial,re.compile(re.escape(notes_inside_click)),end)
            marker(lines,center[0],notes_inside_click)
            key()
    _,lines=wait(serial,re.compile(re.escape(D+"PASS=true")),end)
    marker(lines,D+"RECEIVED=black",published,D+"EXACT_DISCONNECT=true",D+"RECEIVED=dead",
           D+"INPUT_ARMED=true",dropped,D+"RECEIVED=input","MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
    marker(lines,published,exited,reaped)
    if preprompt:
        marker(lines,D+"RECEIVED=input",D+"RECEIVED=preprompt",
               D+"PREPROMPT_HELD_BLACK_PREPARE_ONLY=true","MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
    require_offscreen_result(lines,offscreen)
    if fault:
        marker(lines,D+"RECEIVED=restored",D+"FAULT_STALE_ECHO_REJECTED=true",
               D+"RECEIVED=rollback",D+"FAULT_REPLAY_ROLLBACK_PASS=true",
               "MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
        if any(x in lines for x in (D+"RECEIVED=post-present-canary",D+"RESTORE_ALLOW_EXACT_UNMAP=true",
                                    D+"REPLAY_PASS=true")):
            raise RuntimeError("fault fixture changed its original app or accepted stale optical evidence")
    elif replay:
        unmap=re.compile("MELANIA_LOCK_ROLE_VM_DUAL_REPLAY_EXACT_APP_UNMAP=true")
        _,lines=wait(serial,unmap,end)
        marker(lines,D+"RECEIVED=pam-staged",D+"RECEIVED=restored",D+"RESTORE_EXACT_UNMAP=true",
               D+"RECEIVED=rollback",D+"REPLAY_PASS=true","MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
        marker(lines,D+"RESTORE_ALLOW_EXACT_UNMAP=true",unmap.pattern)
    elif auth:
        marker(lines,D+"RECEIVED=pam-staged",D+"PAM_HELD_NO_RESTORE=true",
               "MELANIA_NATIVE_SESSION_READY=false",D+"PASS=true")
    if any(k in lines for k in ("MELANIA_NATIVE_SESSION_READY=true",W+"CLIENT_REFUSED=true")):
        raise RuntimeError("unexpected readiness or refusal in dual fixture")
    capture(qmp,report,"final",black)
    QMP.qmp(qmp,"quit")
    print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_PASS=true",flush=True)
    if offscreen:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_OFFSCREEN_STAYED_BLACK=true",flush=True)
    if notes:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_OWNED_PASS=true",flush=True)
    if fault:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_POST_PRESENT_FAULT_ROLLBACK_PASS=true",flush=True)
    elif replay:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_AUTH_REPLAY_UNMAP_ROLLBACK_PASS=true",flush=True)
    elif auth:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_PAM_HELD_PASS=true",flush=True)
    if scoped:print("MELANIA_LOCK_ROLE_VM_HOST_DUAL_SCOPED_ORIGINAL_USB_PASS=true",flush=True)


if __name__=="__main__":
    if len(sys.argv)!=5:
        raise SystemExit(78)
    try:
        run(*(Path(x).resolve() for x in sys.argv[1:]))
    except (OSError,ValueError,RuntimeError) as error:
        print(f"MELANIA_LOCK_ROLE_VM_HOST_DUAL_FAIL={error}",file=sys.stderr,flush=True)
        raise SystemExit(1)
