from pathlib import Path
import runpy
import subprocess
import tempfile
import unittest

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

    def test_new_launcher_requires_explicit_opt_in(self):
        result=subprocess.run(["bash",str(SRC/"run-qemu-noble-alt-renderer.sh")],env={},capture_output=True)
        self.assertEqual(result.returncode,78)

if __name__=="__main__":
    unittest.main()
