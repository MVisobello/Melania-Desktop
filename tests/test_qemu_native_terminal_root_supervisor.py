"""Exact stop writer, mock admissions and mirrored process files only."""
from pathlib import Path
import tempfile
import os
import unittest

from test_qemu_native_terminal_root_witness import PID, UID, SESSION, existing_admission, script, w
from test_qemu_native_terminal_root_collection import PIN, BASE, fake_proc, HEADER, line

adapter=script("qemu-native-terminal-root-supervisor")


class TerminalSupervisor(unittest.TestCase):
    def test_exact_record_exclusive_mode_and_never_replaces_stale_target(self):
        with tempfile.TemporaryDirectory() as loc:
            p=Path(loc)
            old=os.umask(0o077)
            try:
                adapter.publish_stop(p,SESSION,PID)
            finally:
                os.umask(old)
            f=p/"greetd-terminal-stop"
            self.assertEqual(f.stat().st_mode&0o777,0o444)
            self.assertEqual(f.read_bytes(),f"{SESSION} {PID}\n".encode())
            with self.assertRaises(FileExistsError):
                adapter.publish_stop(p,SESSION,PID+1)
            self.assertEqual(f.read_bytes(),f"{SESSION} {PID}\n".encode())
            self.assertFalse((p/"greetd-terminal-stop.pending").exists())
            f.unlink()
            f.symlink_to(p/"foreign-target")
            with self.assertRaises(FileExistsError):
                adapter.publish_stop(p,SESSION,PID)
            self.assertTrue(f.is_symlink())

    def test_no_stop_before_both_actual_helper_audits(self):
        with tempfile.TemporaryDirectory() as loc:
            events=[]
            def real_helper(root, alive=lambda:True, confirm=lambda:PIN, now=lambda:0):
                return adapter.verify_then_request_stop(helper=w,pin=PIN,read=root,
                    confirm_root=confirm,alive=alive,now=now,deadline=12,
                    verify_session=lambda p,u,s:(events.append(("audit",p)) or existing_admission(p,u,s)),
                    publish=lambda s,p:events.append(("stop",s,p)))
            good=fake_proc(loc)
            proof=real_helper(good)
            self.assertEqual(proof.pid,PID)
            self.assertEqual(events,[("audit",PID),("audit",PID),("stop",SESSION,PID)])
            events.clear()
            exposed=fake_proc(loc)
            exposed.put(f"{BASE}/net/unix",HEADER+line(41,flags=0x10000,state=1,name="@fake")+line(42))
            with self.assertRaisesRegex(ValueError,"listener"):
                real_helper(exposed)
            self.assertFalse(any(event[0]=="stop" for event in events))
            events.clear()
            # Allow the sample reads and the two logind checks, then expire
            # immediately before publication.
            at_publish=iter([0,12])
            def now():
                return next(at_publish) if len(events)==2 else 0
            with self.assertRaises(ValueError):
                real_helper(fake_proc(loc),now=now)
            self.assertEqual(events,[("audit",PID),("audit",PID)])

    def test_nomination_file_only_pid_and_not_ready_socket(self):
        with tempfile.TemporaryDirectory() as loc:
            p=Path(loc)/"terminal-ready"
            self.assertIsNone(adapter.read_nomination(p,os.geteuid(),w))
            p.symlink_to(Path(loc)/"untrusted")
            with self.assertRaises(OSError):
                adapter.read_nomination(p,UID,w)
            p.unlink()
            p.write_bytes(b"8473 melania-native-seat-1\n")
            p.chmod(0o600)
            with self.assertRaises(ValueError):
                adapter.read_nomination(p,UID,w)
