from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest
from unittest.mock import patch

SRC=Path(__file__).parent
H=runpy.run_path(str(SRC/"run-qemu-drm-fresh-black-host.py"))
A=H["ALT"]


class AltRendererContracts(unittest.TestCase):
    def test_refuses_missing_actual_prerequisite_even_with_legacy_files(self):
        with tempfile.TemporaryDirectory() as work:
            r=Path(work)
            (r/"renderer-profile.txt").write_bytes(A["REPORT"])
            (r/"direct-boot.sha256").write_text("fixture")
            (r/"mesa-host-preflight.txt").write_text("Validation mode: static + signed base ABI loader paths\n")
            with self.assertRaises((ValueError,FileNotFoundError)):
                H["renderer_enabled"](r)
            (r/"noble-alt-loader-prerequisite.txt").write_bytes(A["ADMITTED"])
            self.assertTrue(H["renderer_enabled"](r))
        with self.assertRaisesRegex(ValueError,"actual loader archive"):
            A["approve"](b"not an authentic ZIP",b"policy")

    def test_independent_console_uses_exact_original_restored_after_lease(self):
        p="MELANIA_NOBLE_ALT_RENDERER_OUTER_CONSOLE"
        good=[f"{p} phase=before vt=1",H["CUSTODY"]["ARM"],H["YS"],
              f"{p} phase=after vt=1 primary_owners=0 seat_socket=absent",
              "MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0"]
        H["verify_alt_console"](good)
        for bad in (good[:3]+[good[3].replace("vt=1","vt=2")]+good[4:],
                    good[:2]+[good[3],good[2],good[4]],good+good[3:4],
                    [r.replace("vt=1","vt=8") for r in good]):
            with self.assertRaises(ValueError):
                H["verify_alt_console"](bad)

    def test_actual_guest_loader_must_precede_payload_and_rebind(self):
        armed=H["CUSTODY"]["ARM"]
        loader=A["GUEST_MARKER"]
        bundle="MELANIA_QEMU_DRM_REBIND_MESA_PAYLOAD_SHA256="+A["BUNDLE"]
        prior="MELANIA_QEMU_DRM_REBIND_PARENT phase=before dev=1 inode=2"
        rows=[armed,loader,bundle,prior]
        with tempfile.TemporaryDirectory() as work:
            r=Path(work)
            (r/"renderer-profile.txt").write_bytes(A["REPORT"])
            H["verify_renderer_payload_guest"](rows,r)
            for bad in ([armed,bundle,loader,prior],[armed,bundle,prior],rows+[loader]):
                with self.assertRaises(ValueError):
                    H["verify_renderer_payload_guest"](bad,r)

    def test_private_rg_socket_stays_open_until_full_post_g_close_receipt(self):
        live=H["live"]
        held="MELANIA_FRESH_BLACK_HELD fixture"
        render="MELANIA_FRESH_RENDERER_HELD fixture"
        closed=H["BLACK"]["CLOSED"].decode()
        arm=H["CUSTODY"]["ARM"]
        class Socket:
            open=False
            sent=[]
            def __enter__(self):
                self.open=True
                return self
            def __exit__(self,*_):
                self.open=False
            def connect(self,_path):
                pass
            def sendall(self,b):
                self.assert_open()
                self.sent.append(b)
            def assert_open(self):
                assert self.open
        sock=Socket()
        def screen(_qmp,path):
            path.write_bytes(b"fixture")
        def release(_report,rows,end=False):
            sock.assert_open()
            if end:
                self.assertEqual(sock.sent,[b"R",b"B",b"G"])
                self.assertIn(closed,rows)
            return (1,1)
        seq=iter(([arm,held],[arm,held,render],[arm,held,render],[arm,held,render,closed]))
        def lines(*args,**kwargs):
            sock.assert_open()
            return next(seq)
        with tempfile.TemporaryDirectory() as work:
            r=Path(work)
            (r/"renderer-profile.txt").write_bytes(A["REPORT"])
            with patch.dict(live.__globals__,renderer_enabled=lambda _:True,
                            raster_receipt=lambda *args:(1,1),renderer_receipt=release,
                            verify_renderer_payload_guest=lambda *args:None,screendump=screen), \
                    patch.dict(H["CUSTODY"],qmp_inventory=lambda _:None,require_pci=lambda _:None,lines=lines), \
                    patch.dict(H["BLACK"],verify_ppm=lambda *_:None), \
                    patch.object(live.__globals__["socket"],"socket",lambda *_:sock):
                live(r,r/"qmp",r/"barrier",2)
        self.assertFalse(sock.open)
        self.assertEqual(sock.sent,[b"R",b"B",b"G"])

    def test_wait_does_not_accept_guest_exit_without_release(self):
        wait=H["await_alt_renderer_release"]
        from time import monotonic
        with patch.dict(H["CUSTODY"],lines=lambda *a,**k:["MELANIA_QEMU_DRM_REBIND_GUEST_EXIT=0"]):
            with self.assertRaisesRegex(ValueError,"before confirmed G consumption"):
                wait(None,None,monotonic()+1)

    def test_new_launcher_requires_explicit_opt_in(self):
        result=subprocess.run(["bash",str(SRC/"run-qemu-noble-alt-renderer.sh")],env={},capture_output=True)
        self.assertEqual(result.returncode,78)

if __name__=="__main__":
    unittest.main()
