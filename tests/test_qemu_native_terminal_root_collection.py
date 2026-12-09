"""A mirrored synthetic directory, never the active system's /proc or /dev."""
from dataclasses import replace
from pathlib import Path
import tempfile
import stat
from types import SimpleNamespace
import unittest

from test_qemu_native_terminal_root_witness import PID, UID, SESSION, NS, HEADER, w, line, observe

BASE=f"/proc/{PID}"
NETLINK=b"sk               Eth Pid Groups Rmem Wmem Dump Locks Drops Inode\n"


class RootMirror(w.BoundedInspectionReads):
    def __init__(self, path):
        self.base=Path(path).resolve()
        self.access=[]
        self.metadata_access=[]
        self.namespace_second=None
        self.namespaces=0

    def mirror(self, path):
        self.access.append(path)
        # Fixture never follows absolute paths for input files.
        assert path.startswith("/") and ".." not in path.split("/")
        return self.base/path[1:]

    def put(self, path, content=None, link=None):
        target=self.base/path[1:]
        target.parent.mkdir(parents=True,exist_ok=True)
        if target.is_symlink() or target.exists():
            target.unlink()
        if link is not None:
            target.symlink_to(link)
        else:
            target.write_bytes(content)

    def read(self, path, bound):
        return super().read(self.mirror(path),bound)

    def entries(self, path, bound):
        return super().entries(self.mirror(path),bound)

    def link(self, path):
        if path==f"{BASE}/ns/net":
            self.namespaces+=1
            if self.namespace_second and self.namespaces==2:
                return self.namespace_second
        return super().link(self.mirror(path))

    def stat(self, path):
        self.mirror(path)
        self.metadata_access.append(path)
        if path not in (f"{BASE}/fd/5","/dev/dri/card0"):
            raise AssertionError("stat reached outside selected DRM metadata")
        # No character device in fixture or in read-only collector tests.
        return SimpleNamespace(st_mode=stat.S_IFCHR,st_rdev=57856)

    def exists(self, path):
        return super().exists(self.mirror(path))


def fake_proc(path):
    r=RootMirror(path)
    r.put(f"{BASE}/ns/net",link=NS)
    r.put(f"{BASE}/exe",link=w.NATIVE)
    r.put(f"{BASE}/status",f"Uid:\t{UID}\t{UID}\t{UID}\t{UID}\n".encode())
    r.put(f"{BASE}/cgroup",f"0::/user.slice/user-{UID}.slice/session-{SESSION}.scope\n".encode())
    r.put(f"{BASE}/environ",b"LIBSEAT_BACKEND=logind\x00")
    r.put(f"{BASE}/fd/5",link="/dev/dri/card0")
    r.put(f"{BASE}/fd/6",link="socket:[41]")
    r.put(f"{BASE}/fd/7",link="socket:[42]")
    r.put(f"{BASE}/fd/8",link="socket:[73]")
    r.put(f"{BASE}/fd/9",link="anon_inode:[eventpoll]")
    r.put(f"{BASE}/net/unix",HEADER+line(41)+line(42))
    r.put(f"{BASE}/net/netlink",NETLINK+b"0000000000000000 0 0 00000000 0 0 0 2 0 0\n"+
          b"0000000000000000 15 0 00000000 0 0 0 2 0 73\n")
    r.put("/sys/class/tty/tty0/active",b"tty1\n")
    return r


PIN=w.VerifiedDisposablePin(PID,UID,SESSION,NS,"/dev/dri/card0")


def collect(r, *, check=lambda:PIN, alive=lambda:True, clock=lambda:0):
    return w.collect_kernel_sample(pin=PIN,verify_root_disposable_pin=check,current_pidfd=alive,
        deadline=12,now=clock,reads=r)


class TerminalRootCollection(unittest.TestCase):
    def test_exact_pinned_process_two_mirror_reads_no_other_process_or_device_open(self):
        with tempfile.TemporaryDirectory() as loc:
            r=fake_proc(loc)
            first,second=collect(r),collect(r)
            self.assertEqual(first,second)
            self.assertEqual(first.non_unix_inodes,frozenset({73}))
            self.assertEqual(observe([first,second]).pid,PID)
            self.assertFalse(any(name.startswith("/proc/") and not name.startswith(BASE+"/")
                for name in r.access))
            self.assertEqual(r.metadata_access,[f"{BASE}/fd/5","/dev/dri/card0"]*2)

    def test_wrong_root_pin_or_expired_lifetime_never_inspects_any_file(self):
        with tempfile.TemporaryDirectory() as loc:
            for check,alive,clock in [(lambda:None,lambda:True,lambda:0),
                (lambda:replace(PIN,session="s14"),lambda:True,lambda:0),
                (lambda:PIN,lambda:False,lambda:0),
                (lambda:PIN,lambda:True,lambda:12)]:
                r=fake_proc(loc)
                with self.assertRaises(ValueError):
                    collect(r,check=check,alive=alive,clock=clock)
                self.assertEqual(r.access,[])

    def test_netlink_is_exact_namespace_classified_or_refused(self):
        with tempfile.TemporaryDirectory() as loc:
            for tail in [
                b"0000000000000000 23 0 00000000 0 0 0 2 0 73\n",
                b"0000000000000000 15 0 00000000 0 0 0 2 0 999\n",
                b"0000000000000000 15 0 00000000 0 0 0 2 0 73\n"*2,
            ]:
                r=fake_proc(loc)
                r.put(f"{BASE}/net/netlink",NETLINK+tail)
                with self.assertRaises(ValueError):
                    collect(r)
            r=fake_proc(loc)
            r.namespace_second="net:[403000693]"
            with self.assertRaisesRegex(ValueError,"namespace changed"):
                collect(r)

    def test_real_mirror_reader_does_not_follow_control_or_accept_oversize(self):
        with tempfile.TemporaryDirectory() as loc:
            r=fake_proc(loc)
            r.put(f"{BASE}/status",link="/untrusted-outside-mirror")
            with self.assertRaises(OSError):
                collect(r)
            r=fake_proc(loc)
            r.put(f"{BASE}/environ",b"x"*16385)
            with self.assertRaisesRegex(ValueError,"exceeds bound"):
                collect(r)
            r=fake_proc(loc)
            r.put(f"/run/user/{UID}/melania-native-seat-2.lock",link="/missing-stale-target")
            a=collect(r)
            with self.assertRaisesRegex(ValueError,"native path"):
                observe([a,a])
