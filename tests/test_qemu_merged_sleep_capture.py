"""Both protected sleep probes share the QMP watcher, never a capture scope."""
import importlib.util
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
spec = importlib.util.spec_from_file_location("wake_capture", ROOT / "scripts/wake-qemu-native-sleep.py")
wake = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(wake)


class MergedSleepCapture(unittest.TestCase):
    def test_pre_dma_refuses_x11_capture_modes_before_reading_any_guest_state(self):
        with tempfile.TemporaryDirectory() as work:
            root = Path(work)
            first, second = root / "left", root / "right"
            for other in (
                {"x11_presleep": True},
                {"x11_reference": (root / "prior-left", root / "prior-right")},
                {"unchanged_left": root / "prior-left", "x11_unchanged_right": root / "prior-right"},
            ):
                with self.subTest(other=other), self.assertRaisesRegex(ValueError, "independent two-head"):
                    wake.capture_protected_crtc(root / "qmp", root / "serial", root / "barrier", first,
                                               second=second, replay=True, pre_dma=True, **other)
            self.assertEqual(list(root.iterdir()), [])


if __name__ == "__main__":
    unittest.main()
