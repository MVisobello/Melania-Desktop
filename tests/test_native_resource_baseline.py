import importlib.util
from pathlib import Path
import unittest

SPEC = importlib.util.spec_from_file_location(
    "native_resources", Path(__file__).resolve().parents[1] / "scripts/measure-native-resources.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


class NativeResourceBaseline(unittest.TestCase):
    def test_comm_boundary(self):
        fields = ["S"] + ["0"] * 19
        fields[11], fields[12], fields[19] = "19", "4", "120"
        self.assertEqual(M.process_ticks("123 (name with ) parens) " + " ".join(fields)), (120, 23))

    def test_gpu_fds_deduplicate_and_ignore_unattributable(self):
        prefix = "drm-pdev: 0000:01:00.0\ndrm-client-id: 7\n"
        self.assertEqual(M.engines([prefix + "drm-engine-render: 16 ns",
                                    prefix + "drm-engine-render: 19 ns",
                                    "drm-engine-render: 900 ns"]),
                         {("0000:01:00.0", "7", "render"): 19})

    def test_unknown_gpu_is_not_zero_and_cross_pid_is_rejected(self):
        baseline = (12, 100, {}, {("device", "1", "render"): 16})
        self.assertIsNone(M.result(baseline, (12, 150, {}, {}), 2, 100)["drm_engine_deltas"])
        self.assertEqual(M.result(baseline, baseline, 2, 100)["drm_engine_deltas"][0]["busy_ns"], 0)
        self.assertEqual(M.result(baseline, (12, 150, {}, {}), 2, 100)["cpu_pct_of_one_core"], 25)
        with self.assertRaises(ValueError):
            M.result(baseline, (13, 150, {}, {}), 2, 100)
