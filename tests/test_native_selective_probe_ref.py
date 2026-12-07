"""A manual probe ref selects exactly one allowlisted disposable QEMU scenario."""
import subprocess
from pathlib import Path
import unittest

SCRIPT = Path(__file__).resolve().parents[1] / "scripts/select-native-qemu-probe.sh"


def run(*ref):
    return subprocess.run(["bash", str(SCRIPT), *ref], text=True, capture_output=True, check=False)


class NativeSelectiveProbeRef(unittest.TestCase):
    def test_selects_an_exact_focused_lane(self):
        for lane in ("shm-source-transform","dual-output","gtk-display-portrait-expiry","resource-windows","native-xwayland-mixed"):
            with self.subTest(lane=lane):
                r=run(f"probe/native/{lane}/a1b2c3d")
                self.assertEqual((r.returncode,r.stdout),(0,lane+"\n"))

    def test_does_not_dispatch_other_code_or_unverified_refs(self):
        for flag in ("main","probe/native/physical/aaaaaaa","probe/native/dual-output/123",
                     "probe/native/dual-output/1234567;pwd","probe/native/dual-output/1234567/extra"):
            with self.subTest(flag=flag):
                r=run(flag)
                self.assertEqual((r.returncode,r.stdout),(78,""))
        self.assertEqual(run().returncode,78)
        self.assertEqual(run("probe/native/dual-output/1234567","extra").returncode,78)


if __name__ == "__main__":
    unittest.main()
