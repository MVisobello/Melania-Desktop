"""Supplied synthetic maps only. This never reads actual /proc or accesses devices."""
from dataclasses import replace
import importlib.util
import pathlib
import stat
import sys
import unittest

ROOT=pathlib.Path(__file__).resolve().parents[1]
def script(name):
    spec=importlib.util.spec_from_file_location(name,ROOT/"scripts"/(name+".py"))
    mod=importlib.util.module_from_spec(spec)
    sys.modules[spec.name]=mod
    spec.loader.exec_module(mod)
    return mod

w=script("qemu-native-terminal-root-witness")
a=script("qemu-native-greetd-admission")
UID, PID, SESSION=1001, 8473, "s13"
NS="net:[403000692]"
OBJECT="/org/freedesktop/login1/session/s13"
HEADER=b"Num       RefCount Protocol Flags    Type St Inode Path\n"


def line(inode, *, flags=0, kind=1, state=3, name=""):
    return f"0000000000000000: 00000003 00000000 {flags:08x} {kind:04x} {state:02x} {inode} {name}\n".encode()


def sample():
    return w.KernelSample(PID, (UID,)*4, w.NATIVE, (f"0::/user.slice/user-{UID}.slice/session-{SESSION}.scope",),
        "tty1", True, NS, NS,
        ((5,"/dev/dri/card0",stat.S_IFCHR,stat.S_IFCHR,57856,57856),),
        ((6,41),(7,42),(8,73)), frozenset({73}), w.native_paths(UID),(), HEADER+line(41)+line(42))


def existing_admission(p,u,s):
    def query(command):
        if "GetSessionByPID" in command or "GetSession" in command:
            return f'o "{OBJECT}"'
        if "GetSeat" in command:
            return 'o "/org/freedesktop/login1/seat/seat0"'
        if "ActiveSession" in command:
            return f'(so) "{SESSION}" "{OBJECT}"'
        return "\n".join(("Service=greetd",f"User={UID}","Type=wayland","Remote=no","Seat=seat0",
            "Active=yes","VTNr=1",f"Scope=session-{SESSION}.scope","LockedHint=no"))
    return a.verify_authoritative_session(query,p,u,s)


def observe(candidates, *, live=lambda:True, now=lambda:0, authoritative=existing_admission):
    snapshots=iter(candidates)
    return w.observe_startup(pid=PID,uid=UID,session=SESSION,namespace=NS,deadline=12,now=now,
        live_pidfd=live,read_sample=lambda:next(snapshots),verify_authoritative_session=authoritative)


class TerminalWitness(unittest.TestCase):
    def test_nomination_only_pid_not_ready_or_retirement_marker(self):
        info=dict(owner=UID,mode=stat.S_IFREG|0o600,expected_uid=UID)
        self.assertEqual(w.nomination(b"8473\n", **info), PID)
        for data in [b"08473\n",b"1\n",b"8473 melania-native-seat-1\n",
                     b"8473 RETIRED\n",b"8473\n\n",b"2147483648\n"]:
            with self.assertRaises(ValueError):
                w.nomination(data, **info)
        with self.assertRaises(ValueError):
            w.nomination(b"8473\n", **(info|{"mode":stat.S_IFLNK|0o600}))

    def test_existing_greetd_proof_twice_with_connected_private_socketpair(self):
        good=sample()
        calls=[]
        result=observe([good,good],authoritative=lambda p,u,s:(calls.append((p,u,s)) or existing_admission(p,u,s)))
        self.assertEqual(calls,[(PID,UID,SESSION)]*2)
        self.assertEqual(result,w.StartupNoListenerObservation(PID,UID,SESSION,OBJECT,"/dev/dri/card0",NS))
        self.assertFalse(hasattr(result,"ready"))
        self.assertFalse(hasattr(result,"retired"))
        self.assertFalse(hasattr(result,"fresh_login_authorized"))

    def test_owned_stale_or_abstract_listener_and_unowned_old_native_path(self):
        good=sample()
        for name in ("","@terminal-control","/some/other/path"):
            with self.subTest(name=name), self.assertRaisesRegex(ValueError,"owns a UNIX listener"):
                observe([replace(good,unix_table=HEADER+line(41,flags=0x10000,state=1,name=name)+line(42))])
        foreign=replace(good,unix_table=good.unix_table+line(97,flags=0x10000,state=1,
            name=f"/run/user/{UID}/melania-native-seat-1"))
        with self.assertRaisesRegex(ValueError,"pathname"):
            observe([foreign])
        with self.assertRaisesRegex(ValueError,"native path"):
            observe([replace(good,existing_native_paths=(f"/run/user/{UID}/melania-native-seat-2.lock",))])

    def test_namespace_device_scope_changed_and_incomplete_audits_refuse(self):
        good=sample()
        for changed in [
            replace(good,table_namespace="net:[403000691]"),
            replace(good,process_namespace="net:[403000691]"),
            replace(good,uid_quad=(UID,UID,UID,0)),
            replace(good,cgroups=("0::/user.slice",)),
            replace(good,active_vt="tty2"),
            replace(good,primary_fds=((5,"/dev/dri/card0",stat.S_IFREG,stat.S_IFCHR,57856,57856),)),
            replace(good,primary_fds=((9,"/dev/dri/card0",stat.S_IFCHR,stat.S_IFCHR,57856,57856),)),
            replace(good,checked_native_paths=frozenset()),
            replace(good,socket_fds=((6,41),(7,42),(8,99))),
            replace(good,unix_table=HEADER+line(41)+line(41)),
            replace(good,unix_table=HEADER+line(41)+b" "),
            replace(good,unix_table=b"x"*(w.MAX_UNIX_BYTES+1)),
        ]:
            with self.subTest(changed=changed.pid), self.assertRaises(ValueError):
                observe([good,changed])

    def test_dead_or_expired_pidfd_before_second_read_and_logind_change(self):
        good=sample()
        with self.assertRaisesRegex(ValueError,"lifetime"):
            observe([good],live=iter([True,True,False]).__next__)
        with self.assertRaisesRegex(ValueError,"lifetime"):
            observe([good],now=iter([0,5,12]).__next__)
        differing=iter([OBJECT,"/org/freedesktop/login1/session/other"])
        with self.assertRaisesRegex(ValueError,"snapshot changed"):
            observe([good,good],authoritative=lambda *_:next(differing))
