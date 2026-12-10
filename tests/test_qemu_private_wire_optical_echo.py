"""No device/PAM: real UnixStream framing and host watcher behavior."""
from pathlib import Path
import socket
import sys
import tempfile
import time
import unittest
from unittest import mock

import test_qemu_installed_private_lock as base

sys.path.insert(0,str(Path(__file__).resolve().parents[1]/"scripts"))
import melania_private_wire_echo as echo

watch=base.watch
READY=base.READY
EVIDENCE=watch.exact_marker(READY)
ID=b"17 pid=123 reader=0000000000000001 cookie=0000000000000002 nonce="
NONCE=b"a"*64
CHALLENGE=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_CHALLENGE="+ID+NONCE+b"\n"
ACCEPTED=b"MELANIA_QEMU_DM_PRIVATE_WIRE_ROOT_OPTICAL_ECHO_ACCEPTED="+ID+NONCE+b"\n"
CONSUMED=ACCEPTED.replace(b"_ECHO_ACCEPTED=",b"_WORKER_CONSUMED=",1)


class OpticalEcho(unittest.TestCase):
    def test_exact_fresh_io_eof_and_live_guard(self):
        frame=echo.frame(NONCE)
        for data,guard,ok in [(frame,True,True),(frame[:-1],True,False),
                (frame+b"x",True,False),(frame*2,True,False),
                (echo.frame(b"b"*64),True,False),(frame,False,False)]:
            with self.subTest(data=data,guard=guard):
                # The actual selected descriptor below is connected to its live peer.
                a,b=socket.socketpair()
                with a,b:
                    a.setblocking(False)
                    b.sendall(data)
                    b.shutdown(socket.SHUT_WR)
                    if ok:
                        echo.receive_once(a.fileno(),NONCE,time.monotonic()+1,lambda: guard)
                    else:
                        with self.assertRaises(ValueError):
                            echo.receive_once(a.fileno(),NONCE,time.monotonic()+1,lambda: guard)
        for data,close in [(b"",True),(frame,False)]:
            a,b=socket.socketpair()
            with a,b:
                a.setblocking(False)
                b.sendall(data)
                if close: b.shutdown(socket.SHUT_WR)
                with self.assertRaises(ValueError):
                    echo.receive_once(a.fileno(),NONCE,time.monotonic()+.035,lambda:True)

    def test_scope_and_order_rejects_stale_and_duplicate_authority(self):
        self.assertEqual(watch.optical_phase(READY+CHALLENGE,EVIDENCE),(NONCE,False))
        self.assertEqual(watch.optical_phase(READY+CHALLENGE+ACCEPTED,EVIDENCE),(NONCE,True))
        self.assertEqual(watch.optical_phase(READY+CHALLENGE+ACCEPTED[:45],EVIDENCE),(NONCE,False))
        with self.assertRaises(ValueError):
            watch.optical_phase(CHALLENGE+READY,EVIDENCE)
        for bad in [ACCEPTED,CHALLENGE+CHALLENGE,CHALLENGE+ACCEPTED+ACCEPTED,
                CHALLENGE+ACCEPTED.replace(b"123",b"999"),
                CHALLENGE+ACCEPTED.replace(NONCE,b"b"*64),
                CHALLENGE.replace(NONCE,b"0"*64)]:
            with self.subTest(bad=bad), self.assertRaises(ValueError):
                watch.optical_phase(READY+bad,EVIDENCE)

    def test_root_witness_writes_once_and_never_uses_stale_start(self):
        from types import SimpleNamespace
        root=base.root
        pin=SimpleNamespace(session="17",uid=1001,pid=123,primary_node="/dev/dri/card0")
        with tempfile.TemporaryDirectory() as loc, mock.patch.object(root,"root_regular",return_value=True):
            loc=Path(loc)
            start=loc/root.TAGGED_START
            start.write_bytes(root.tagged_payload(pin,1,2))
            with self.assertRaises(ValueError):
                root.publish_optical_witness(loc,pin,1,2,NONCE.decode(),current_pin=lambda:None)
            with self.assertRaises(ValueError):
                root.publish_optical_witness(loc,pin,1,3,NONCE.decode(),current_pin=lambda:pin)
            dst=loc/root.OPTICAL_WITNESS
            self.assertFalse(dst.exists())
            root.publish_optical_witness(loc,pin,1,2,NONCE.decode(),current_pin=lambda:pin)
            exact=b"wire-optical-witness-v1 17 123 1001 card0 0000000000000001 0000000000000002 "+NONCE+b"\n"
            self.assertEqual(dst.read_bytes(),exact)
            self.assertEqual(dst.stat().st_mode&0o777,0o444)
            with self.assertRaises(FileExistsError):
                root.publish_optical_witness(loc,pin,1,2,"c"*64,current_pin=lambda:pin)
            self.assertEqual(dst.read_bytes(),exact)
            self.assertFalse((loc/(root.OPTICAL_WITNESS+".pending")).exists())
            self.assertFalse((loc/root.TAGGED_RETURN).exists())
            self.assertFalse((loc/root.TAGGED_RETIRE).exists())

    def test_worker_consumption_requires_same_root_order_and_tuple(self):
        self.assertFalse(watch.worker_consumed(READY+CHALLENGE+ACCEPTED,EVIDENCE,NONCE))
        self.assertTrue(watch.worker_consumed(READY+CHALLENGE+ACCEPTED+CONSUMED,EVIDENCE,NONCE))
        for bad in [CONSUMED+ACCEPTED,ACCEPTED+CONSUMED+CONSUMED,
                ACCEPTED+CONSUMED.replace(b"123",b"999")]:
            with self.assertRaises(ValueError):
                watch.worker_consumed(READY+CHALLENGE+bad,EVIDENCE,NONCE)

    def run_watcher(self, corrupt):
        with tempfile.TemporaryDirectory() as work:
            root=Path(work)
            serial=root/"serial"
            serial.write_bytes(READY+CHALLENGE)
            events=[]
            proc=mock.Mock()
            proc.poll.return_value=None
            proc.wait.return_value=0
            proc.pid=1234
            def command(name,args=None):
                if name=="screendump":
                    w,h=watch.DIMS[args["head"]]
                    path=Path(args["filename"])
                    events.append(path.name)
                    pixels=bytes(3*w*h)
                    if corrupt and len(events)==4: pixels=pixels[:-1]+b"\x01"
                    path.write_bytes(f"P6\n{w} {h}\n255\n".encode()+pixels)
                elif name=="quit":
                    events.append("quit")
                    proc.poll.return_value=0
            def send(path,nonce,deadline):
                self.assertEqual(path,root/"echo")
                self.assertEqual(nonce,NONCE)
                events.append("echo")
                serial.write_bytes(READY+CHALLENGE+ACCEPTED+CONSUMED)
            with mock.patch.object(watch.subprocess,"Popen",return_value=proc), \
                    mock.patch.object(watch.os,"killpg"), \
                    mock.patch.object(watch,"Qmp",return_value=mock.Mock(command=command)), \
                    mock.patch.object(echo,"send_once",side_effect=send):
                if corrupt:
                    with self.assertRaises(ValueError):
                        watch.run(serial,root/"qmp",root,["dummy"],root/"echo")
                    self.assertNotIn("echo",events)
                else:
                    self.assertEqual(watch.run(serial,root/"qmp",root,["dummy"],root/"echo"),0)
                    self.assertEqual(events,["private-wire-black-0-0.ppm","private-wire-black-0-1.ppm",
                        "private-wire-black-1-0.ppm","private-wire-black-1-1.ppm","echo",
                        "private-wire-black-accepted-0.ppm","private-wire-black-accepted-1.ppm","quit"])
                    self.assertIn(NONCE,(root/"private-wire-optical-receipt.json").read_bytes())

    def test_full_host_order_and_wrong_pixel_never_echoes(self):
        self.run_watcher(False)
        self.run_watcher(True)
