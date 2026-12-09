"""Negative receipt checks for the disposable refresh expiry lane."""
import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("refresh_check", ROOT / "scripts/qemu-native-refresh-expiry-check.py")
oracle = importlib.util.module_from_spec(spec)
spec.loader.exec_module(oracle)
PREFIX = "MELANIA_QEMU_NATIVE_REFRESH_CRTC="
RENDER = """MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2
MELANIA_NATIVE_REFRESH_WINDOW_STARTED connector=36 crtc=35 encoder=37 fb=42 candidate_millihz=60004 timeout_ms=50000
MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb=42 vblank=0
MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true
MELANIA_NATIVE_REFRESH_TYPED_EXPIRY_MS=50000
MELANIA_NATIVE_REFRESH_RESTORED connector=36 crtc=35 encoder=37 fb=43 refresh_millihz=74993 vblank=0 elapsed_ms=50030
MELANIA_NATIVE_WAYLAND_LIVE_MODE_RESTORED=1024x768 refresh_millihz=74993
MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=3
"""
CLIENT = """MELANIA_QEMU_WL_OUTPUT_REFRESH_BASELINE=74993 proxy=7
MELANIA_QEMU_WL_OUTPUT_REFRESH_CANDIDATE=60004 proxy=7
MELANIA_QEMU_WL_OUTPUT_CANDIDATE_CLIENT_COMMIT=true
MELANIA_QEMU_WL_OUTPUT_REFRESH_RESTORED=74993 proxy=7
MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 window=A
"""


class RefreshExpiryOracle(unittest.TestCase):
    def evidence(self, directory):
        root = Path(directory)
        (root / "server.log").write_text(RENDER)
        (root / "client.log").write_text(CLIENT)
        for phase, rate, fb in (("baseline", 74993, 39), ("candidate", 60004, 42), ("restored", 74993, 45)):
            timings = {key: dict(zip(("clock", "htotal", "vtotal", "hdisplay", "vdisplay"), row))
                       for key, row in {"74993": (82290,1382,794,1024,768),
                                        "60004": (65000,1344,806,1024,768)}.items()}
            data = dict(phase=phase, device=57856, connector=36, encoder=37, crtc=35,
                        framebuffer=fb, refresh_millihz=rate, rows=timings)
            (root / f"refresh-{phase}.log").write_text(PREFIX + json.dumps(data) + "\n")
        return root

    def test_exact_oracle_requires_independent_same_route_and_frame(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.evidence(tmp)
            oracle.verify(root)
            path = root / "refresh-candidate.log"
            data = path.read_text()
            path.write_text(data.replace('"crtc": 35', '"crtc": 47'))
            with self.assertRaisesRegex(ValueError, "route"):
                oracle.verify(root)
            path.write_text(data.replace('"framebuffer": 42', '"framebuffer": 41'))
            with self.assertRaisesRegex(ValueError, "candidate client frame"):
                oracle.verify(root)

    def test_early_revert_or_new_wayland_proxy_not_accepted(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.evidence(tmp)
            server = root / "server.log"
            server.write_text(RENDER.replace("EXPIRY_MS=50000", "EXPIRY_MS=49999"))
            with self.assertRaisesRegex(ValueError, "actual expiry"):
                oracle.verify(root)
            server.write_text(RENDER)
            (root / "client.log").write_text(CLIENT.replace("RESTORED=74993 proxy=7", "RESTORED=74993 proxy=9"))
            with self.assertRaisesRegex(ValueError, "original output proxy"):
                oracle.verify(root)

    def test_no_candidate_or_no_fresh_post_restore_callback_fails(self):
        with tempfile.TemporaryDirectory() as tmp:
            root = self.evidence(tmp)
            (root / "client.log").write_text(CLIENT.rsplit("\n", 2)[0] + "\n")
            with self.assertRaisesRegex(ValueError, "expected unique receipt"):
                oracle.verify(root)


if __name__ == "__main__":
    unittest.main()
