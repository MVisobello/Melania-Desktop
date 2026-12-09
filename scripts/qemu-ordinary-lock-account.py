#!/usr/bin/env python3
"""Private guest-only ordinary PAM lock probe; never launch on the runner."""
import os
from pathlib import Path
import pwd
import re
import secrets
import signal
import stat
import subprocess as sp
import sys
import tempfile
import threading
import time

PAYLOAD=Path("/mnt/lock-proof")
RUNTIME=Path("/run/melania-native-qemu")
ACCOUNT="melania-lock-fixture"
SEAT=Path("/run/seatd.sock")
PORT=Path("/dev/virtio-ports/org.melania.qemu.ordinary-lock-proof")
OPT="YES_DISPOSABLE_QEMU"
HELPER=Path("/usr/libexec/melania/pam-verifier")
PROFILE=Path("/etc/pam.d/melania-native-lock")
DENIAL_HELPER=Path("/usr/libexec/melania/qemu-pam-rejection-witness")


def reflect(stream, path):
    with path.open("wb") as file:
        for line in stream:
            file.write(line)
            file.flush()
            sys.stdout.buffer.write(line)
            sys.stdout.buffer.flush()


def wait_for_socket(log):
    end=time.monotonic()+12
    while time.monotonic()<end:
        if log.exists():
            names=re.findall(r"^MELANIA_NATIVE_WAYLAND_SOCKET_READY=(melania-native-seat-[0-9]+)$",
                             log.read_text(errors="replace"),re.M)
            if len(names)==1 and (RUNTIME/names[0]).is_socket():
                return names[0]
        time.sleep(.025)
    raise RuntimeError("private Wayland socket did not start")


def verify_guest(card_name):
    if (os.getuid()!=0 or os.environ.get("MELANIA_QEMU_ORDINARY_LOCK_AUTH_GUEST")!=OPT
            or (PAYLOAD/"plan").read_text().strip() not in ("auth","restore","restore-input","dual-pam","dual-pam-replay","dual-pam-replay-input","dual-pam-replay-fault","dual-held-neutral-denial","dual-held-neutral-auth-restore-input")
            or Path("/sys/class/tty/tty0/active").read_text().strip()!="tty1"
            or not any(marker in (Path("/sys/class/dmi/id/sys_vendor").read_text()+
                                  Path("/sys/class/dmi/id/product_name").read_text())
                       for marker in ("QEMU","Bochs"))
            or not SEAT.is_socket() or not re.fullmatch(r"card[0-9]+",card_name)):
        raise RuntimeError("not a disposable ordinary-lock guest")
    card=Path("/dev/dri")/card_name
    syscard=Path("/sys/class/drm")/card_name/"device"
    driver=[syscard/"driver",*syscard.glob("virtio*/driver")]
    port=PORT.resolve(strict=True)
    if (not stat.S_ISCHR(card.lstat().st_mode) or not stat.S_ISCHR(port.lstat().st_mode)
            or not any(p.is_symlink() and p.resolve(strict=True).name=="virtio_gpu" for p in driver)):
        raise RuntimeError("fixture requires verified virtio devices")
    return card,port


def run(card_name):
    card,port=verify_guest(card_name)
    plan=(PAYLOAD/"plan").read_text().strip()
    combined=plan=="dual-held-neutral-auth-restore-input"
    if combined:
        plan="dual-pam-replay-input"
    restore=plan in ("restore","restore-input")
    scoped=plan=="restore-input"
    dual=plan in ("dual-pam","dual-pam-replay","dual-pam-replay-input","dual-pam-replay-fault")
    replay=plan in ("dual-pam-replay","dual-pam-replay-input","dual-pam-replay-fault")
    dual_scoped=plan=="dual-pam-replay-input"
    fault=plan=="dual-pam-replay-fault"
    denial=plan=="dual-held-neutral-denial"
    install_helper=DENIAL_HELPER if denial else HELPER

    if os.path.lexists(install_helper) or os.path.lexists(PROFILE):
        raise RuntimeError("not overwriting an existing PAM configuration")
    sp.run(["/usr/sbin/useradd","--no-create-home","--shell","/usr/sbin/nologin",ACCOUNT],
           check=True,timeout=10)
    account=pwd.getpwnam(ACCOUNT)
    acl={}
    created=[]
    children=[]
    receipt_dir=None
    try:
        # Leave ACLs on the targeted guest resources only; never chmod a card
        # or add the account to a privileged group. Preserve preexisting ACLs.
        for path in (card,port,SEAT):
            acl[path]=sp.check_output(["/usr/bin/getfacl","-p","--",str(path)],timeout=5)
            sp.run(["/usr/bin/setfacl","-m",f"u:{account.pw_uid}:rw","--",str(path)],
                   check=True,timeout=5)
        os.chown(RUNTIME,account.pw_uid,account.pw_gid)
        secret=secrets.token_hex(32).encode("ascii")
        sp.run(["/usr/sbin/chpasswd"],input=ACCOUNT.encode()+b":"+secret+b"\n",
               check=True,timeout=10,stdout=sp.DEVNULL,stderr=sp.DEVNULL)
        with tempfile.TemporaryDirectory(prefix="melania-ordinary-pam-") as build:
            helper=Path(build)/"pam-verifier"
            compile_args=["/usr/bin/cc","-std=c17","-Wall","-Wextra","-Werror"]
            if denial:
                compile_args+=["-I",str(PAYLOAD),str(PAYLOAD/"qemu-ordinary-lock-pam-rejection.c"),
                               "-Wl,--wrap=pam_authenticate,--wrap=pam_end"]
            else:
                compile_args+=[str(PAYLOAD/"pam-verifier.c")]
            sp.run([*compile_args,"-lpam","-o",str(helper)],check=True,timeout=25)
            sp.run(["/usr/bin/install","-D","-m","0755",str(helper),str(install_helper)],check=True,timeout=10)
            created.append(install_helper)
        fd=os.open(PROFILE,os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o644)
        created.append(PROFILE)
        with os.fdopen(fd,"wb") as file:
            file.write(b"auth required pam_unix.so\naccount required pam_unix.so\n")
        launch=["/usr/bin/setpriv",f"--reuid={account.pw_uid}",f"--regid={account.pw_gid}","--clear-groups"]
        base={"PATH":"/usr/bin:/bin","XDG_RUNTIME_DIR":str(RUNTIME),"HOME":"/",
              "MELANIA_QEMU_LOCK_WIRE":"YES_QEMU_VM","MELANIA_QEMU_LOCK_WIRE_KMS":"YES_QEMU_VM"}
        target=RUNTIME/"socket-name"
        notes_target=RUNTIME/"notes-socket-name"
        notes=None
        dual_notes=[]
        if dual:
            # Receipt storage stays root-owned and inaccessible to clients.
            # The two original children only inherit their own append ends.
            receipt_dir=Path(tempfile.mkdtemp(prefix="melania-dual-pam-receipts-",dir="/run"))
            for i in (0,1):
                cache=RUNTIME/f"dual-notes-cache-{i}"
                cache.mkdir(mode=0o700)
                os.chown(cache,account.pw_uid,account.pw_gid)
                stdout,stderr=(receipt_dir/f"dual-notes-{i}.stdout",receipt_dir/f"dual-notes-{i}.stderr")
                app_env=dict(base,XDG_CACHE_HOME=str(cache),MELANIA_QEMU_ORDINARY_NOTES_APP=OPT)
                if replay and not fault:app_env["MELANIA_QEMU_ORDINARY_NOTES_APP_REPLAY"]=OPT
                if dual_scoped:
                    app_env["MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT"]=OPT
                    if i==1:app_env["MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT_OBSERVER"]=OPT
                with stdout.open("xb") as out, stderr.open("xb") as err:
                    app=sp.Popen([*launch,str(PAYLOAD/"notes"),str(notes_target),
                                  *(["secondary-qemu-optics"] if i==1 else [])],
                                 stdin=sp.DEVNULL,stdout=out,stderr=err,
                                 env=app_env)
                dual_notes.append((app,stdout,stderr))
                children.append(app)
        if restore:
            notes_env=dict(base,MELANIA_QEMU_ORDINARY_NOTES_APP=OPT)
            if scoped:
                notes_env["MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT"]=OPT
            notes=sp.Popen([*launch,str(PAYLOAD/"notes"),str(notes_target)],
                           stdin=sp.DEVNULL,stdout=sp.PIPE,stderr=sp.STDOUT,bufsize=0,
                           env=notes_env)
            children.append(notes)
        client=sp.Popen([*launch,str(PAYLOAD/"lock-wire-client"),"kms-locker-exit",str(target)],
                        stdin=sp.DEVNULL,stdout=sp.PIPE,stderr=sp.STDOUT,env=base)
        children.append(client)
        fd,write=os.pipe()
        try:
            try:
                if not denial and os.write(write,secret*2)!=128:
                    raise RuntimeError("short credential frame")
            finally:
                os.close(write)
                del secret
            server_env=dict(base,MELANIA_EXPERIMENTAL_SEAT="1",MELANIA_KMS_TEST_ONLY="YES_QEMU_VM",
                            MELANIA_NATIVE_QEMU_ORDINARY_LOCK=OPT,MELANIA_NATIVE_QEMU_ORDINARY_LOCK_OPTICS=OPT,
                            MELANIA_NATIVE_QEMU_ORDINARY_LOCK_HELD=OPT,MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PAM=OPT,
                            MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPARE=OPT,
                            MELANIA_NATIVE_QEMU_ORDINARY_PAM_FD=str(fd),
                            MELANIA_NATIVE_LOCK_WIRE_PROBE="YES_QEMU_VM",MELANIA_NATIVE_WAYLAND_EXPERIMENT="YES_QEMU_VM",
                            MELANIA_NATIVE_TRUSTED_LOCK_PID=str(client.pid))
            if denial:
                for key in ("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PAM","MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPARE",
                            "MELANIA_NATIVE_QEMU_ORDINARY_PAM_FD"):
                    server_env.pop(key)
                for key in ("LOCK_DUAL","LOCK_PREPROMPT_PROOF","PROMPT_PREPARE","BLACK_ROUNDTRIP",
                            "NEUTRAL_PROMPT_OPTICS","NEUTRAL_DENIAL"):
                    server_env["MELANIA_NATIVE_QEMU_ORDINARY_"+key]=OPT
            if dual:
                server_env.pop("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPARE")
                server_env.update(MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL=OPT,
                                  MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_PAM=OPT,
                                  MELANIA_NATIVE_QEMU_ORDINARY_DUAL_NOTES_PIDS=",".join(str(app.pid) for app,_,_ in dual_notes))
                if replay:server_env["MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_REPLAY"]=OPT
                if fault:server_env["MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_REPLAY_FAULT"]=OPT
                if dual_scoped:server_env["MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_SCOPED_INPUT"]=OPT
            if combined:
                for key in ("LOCK_PREPROMPT_PROOF","PROMPT_PREPARE","BLACK_ROUNDTRIP",
                            "NEUTRAL_PROMPT_OPTICS","NEUTRAL_POSITIVE"):
                    server_env["MELANIA_NATIVE_QEMU_ORDINARY_"+key]=OPT
            if notes is not None:
                server_env["MELANIA_NATIVE_QEMU_ORDINARY_NOTES_PID"]=str(notes.pid)
            if scoped:
                server_env["MELANIA_NATIVE_QEMU_ORDINARY_NOTES_INPUT"]=OPT
            with open("/dev/tty1","rb",buffering=0) as tty:
                server=sp.Popen([*launch,str(PAYLOAD/"melania-native"),"--experimental-wayland-seat"],
                                stdin=tty,stdout=sp.PIPE,stderr=sp.STDOUT,env=server_env,pass_fds=() if denial else (fd,))
                children.append(server)
        finally:
            os.close(fd)
        log=RUNTIME/"server.log"
        relay=threading.Thread(target=reflect,args=(server.stdout,log),daemon=True)
        relay.start()
        display=wait_for_socket(log)
        sp.run([*launch,str(PAYLOAD/"lock-wire-client"),"intruder"],
               stdin=sp.DEVNULL,env=dict(base,WAYLAND_DISPLAY=display),check=True,timeout=5)
        def deliver_name(destination):
            temp=RUNTIME/(destination.name+".tmp")
            temp.write_text(display+"\n")
            os.chmod(temp,0o400)
            os.chown(temp,account.pw_uid,account.pw_gid)
            temp.rename(destination)

        if notes is not None:
            deliver_name(notes_target)
            by=time.monotonic()+5
            while "MELANIA_NATIVE_ORDINARY_NOTES_OWNED_SHM_READY=true" not in log.read_text():
                if notes.poll() is not None or time.monotonic()>=by:
                    raise RuntimeError("standalone Notes window did not submit owned SHM")
                time.sleep(.025)
        if not denial:
            if dual:
                deliver_name(notes_target)
                ready=re.compile(r"^MELANIA_NATIVE_ORDINARY_DUAL_NOTES_READY_FOR_LOCK_MS=\d+$",re.M)
            else:
                # Both fixture varieties admit the locker only after their
                # original independent desktop preparation/validation.
                fd=os.open(RUNTIME/"prewarm-request",os.O_CREAT|os.O_EXCL|os.O_WRONLY,0o444)
                os.close(fd)
                ready=re.compile(r"^MELANIA_NATIVE_ORDINARY_LOCK_GPU_PREPARED_INACTIVE_MS=\d+$",re.M)
            until=time.monotonic()+12
            while not ready.search(log.read_text()):
                if server.poll() is not None or time.monotonic()>=until:
                    raise RuntimeError("ordinary GPU prewarm did not become ready")
                time.sleep(.025)
        deliver_name(target)
        data=client.communicate(timeout=14)[0]
        for marker in (b"MELANIA_NATIVE_LOCK_WIRE_CLIENT_ACK=true",b"MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true"):
            if client.returncode!=0 or data.splitlines().count(marker)!=1:
                raise RuntimeError("ordinary PAM locker did not exit after LOCKED")
            print(marker.decode("ascii"),flush=True)
        def wait_notes(ready,seconds):
            import select
            failures=(b"MELANIA_ORDINARY_NOTES_DISPATCH_ERROR=true",b"MELANIA_ORDINARY_NOTES_INPUT_FAULT=true")
            seen=b""
            end=time.monotonic()+seconds
            while time.monotonic()<end and len(seen)<4096:
                if not select.select([notes.stdout],[],[],max(0,end-time.monotonic()))[0]:
                    break
                chunk=os.read(notes.stdout.fileno(),min(4096-len(seen),512))
                if not chunk:
                    break
                seen+=chunk
                lines=seen.splitlines()
                if ready in lines or any(k in lines for k in failures):
                    break
            lines=seen.splitlines()
            failed=any(k in lines for k in failures)
            if lines.count(ready)!=1 or notes.poll() is not None or failed:
                # Log only fixed status tokens, never arbitrary client stdout.
                print(f"MELANIA_ORDINARY_NOTES_CLIENT_CALLBACK_FAIL=alive:{notes.poll() is None}"
                      f",dispatch:{failed},bytes:{len(seen)}",flush=True)
                raise RuntimeError("separate Notes client did not produce exactly one expected receipt")
            print(ready.decode("ascii"),flush=True)

        if notes is not None:
            wait_notes(b"MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true",3)
        print("MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true",flush=True)
        if dual:
            end=time.monotonic()+1.2
            exact=b"MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true\n"
            while time.monotonic()<end:
                states=[]
                for app,stdout,stderr in dual_notes:
                    with stdout.open("rb") as out,stderr.open("rb") as err:
                        got=out.read(len(exact)+1)
                        if app.poll() is not None or err.read(1) or got not in (b"",exact):
                            raise RuntimeError("dual PAM requires each exact original Notes client callback")
                    states.append(got==exact)
                if all(states):
                    print("MELANIA_LOCK_ROLE_VM_DUAL_NOTES_LIVE_EXACT_CALLBACKS=2",flush=True)
                    break
                time.sleep(.025)
            else:
                raise RuntimeError("dual PAM Notes callback deadline elapsed")
        if dual_scoped:
            revoked="MELANIA_NATIVE_ORDINARY_DUAL_SCOPED_TARGET_FOCUS_REVOKED=true"
            end=time.monotonic()+32
            while revoked not in log.read_text().splitlines():
                if server.poll() is not None or time.monotonic()>=end:
                    raise RuntimeError("dual scoped primary input did not reclose")
                time.sleep(.025)
            intended=exact+b"MELANIA_ORDINARY_NOTES_EXACT_FOCUS_CLICK_F9=1,2,2\n"
            first,second=dual_notes
            end=time.monotonic()+2
            def read_exact(path,limit):
                with path.open("rb") as file:
                    return file.read(limit+1)
            while time.monotonic()<end:
                outcome=read_exact(first[1],len(intended))
                if (first[0].poll() is not None or second[0].poll() is not None or
                    read_exact(first[2],0) or read_exact(second[2],0) or
                    read_exact(second[1],len(exact))!=exact or not intended.startswith(outcome)):
                    raise RuntimeError("dual scoped input reached an unexpected original client")
                if outcome==intended:
                    print("MELANIA_LOCK_ROLE_VM_DUAL_SCOPED_ORIGINAL_HEAD0_ONLY=1,2,2",flush=True)
                    break
                time.sleep(.025)
            else:
                raise RuntimeError("missing exact original head zero USB receipt")
        if replay and not fault:
            allow="MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_ALLOW_EXACT_UNMAP=true"
            t=time.monotonic()+28
            while allow not in log.read_text().splitlines():
                if server.poll() is not None or time.monotonic()>=t:
                    raise RuntimeError("never saw exact replay optical witness")
                time.sleep(.025)
            app,stdout,stderr=dual_notes[1]
            if app.poll() is not None or dual_notes[0][0].poll() is not None:
                raise RuntimeError("original dual replay client exited before unmap canary")
            app.send_signal(signal.SIGUSR1)
            t=time.monotonic()+2
            wanted=exact+b"MELANIA_ORDINARY_NOTES_EXACT_UNMAP_ROUNDTRIP=true\n"
            while time.monotonic()<t:
                with stdout.open("rb") as out,stderr.open("rb") as err:
                    got=out.read(len(wanted)+1)
                    if err.read(1) or app.poll() is not None or not wanted.startswith(got):
                        raise RuntimeError("second original Notes exact unmap failed")
                if got==wanted:
                    print("MELANIA_LOCK_ROLE_VM_DUAL_REPLAY_EXACT_APP_UNMAP=true",flush=True)
                    break
                time.sleep(.025)
            else:
                raise RuntimeError("second original Notes missed its unmap roundtrip")
        if scoped:
            wait_notes(b"MELANIA_ORDINARY_NOTES_EXACT_FOCUS_CLICK_F9=1,2,2",35)
        # The host QMP watchdog quits the disposable VM while black is
        # still held. Returning here is failure; never expose the console.
        server.wait(timeout=55)
        raise RuntimeError("PAM fixture compositor exited before host QMP cutoff")
    finally:
        for child in children:
            if child.poll() is None:
                child.kill()
                child.wait(timeout=5)
        if receipt_dir is not None:
            for result in receipt_dir.iterdir():
                result.unlink()
            receipt_dir.rmdir()
        for saved in acl.values():
            sp.run(["/usr/bin/setfacl","--restore=-"],input=saved,check=True,timeout=5)
        for path in reversed(created):
            path.unlink()
        sp.run(["/usr/sbin/userdel",ACCOUNT],check=True,timeout=10)


if __name__=="__main__":
    try:
        if len(sys.argv)!=2:
            raise RuntimeError("missing exact virtio card")
        run(sys.argv[1])
    except (OSError,ValueError,RuntimeError,sp.SubprocessError) as error:
        # Never log exception values: subprocess errors can carry argv.
        print(f"MELANIA_LOCK_ROLE_VM_FAIL=ordinary_pam_{type(error).__name__}",flush=True)
        raise SystemExit(1)
