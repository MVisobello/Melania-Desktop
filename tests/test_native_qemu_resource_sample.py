"""The fixed guest workload must align real CRTC timestamps with process samples."""
import copy
import importlib.util
from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location(
    "qemu_resources", ROOT / "scripts/qemu-native-resource-sample.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


def state(workload, start):
    return {"pid": 7, "workload": workload, "clock": "CLOCK_MONOTONIC",
            "start_ns": start * M.NS, "end_ns": (start + 5) * M.NS,
            "drm_engine_deltas": None}


def make_trace(times):
    return "\n".join(
        [f"MELANIA_NATIVE_SCENE_PRESENTATION frame={i} monotonic_ns={t} "
         f"connector=36 crtc=35 fb={41+i%2} vblank=0"
         for i, t in enumerate(times, 2)] +
        ["MELANIA_NATIVE_SCENE_TIMELINE_CLOCK=CLOCK_MONOTONIC samples=15"])


class NativeQemuResourceSample(unittest.TestCase):
    def setUp(self):
        self.data = {"idle": state("idle", 10), "active": state("active", 15)}
        self.times = [9 * M.NS] + [15 * M.NS + 100_000_000 + i * 500_000_000 for i in range(14)]

    def test_pairs_same_guest_frames_and_keeps_unavailable_gpu_unknown(self):
        paired = M.pair(self.data, make_trace(self.times))["samples"]
        self.assertEqual(paired["idle"]["scene_presentations_ns"], {"36": []})
        self.assertEqual(len(paired["active"]["scene_presentations_ns"]["36"]), 10)
        self.assertIsNone(paired["active"]["resources"]["drm_engine_deltas"])

    def test_rejects_idle_scene_changes_and_gaps(self):
        moved = self.times.copy()
        moved[1] = 14 * M.NS
        with self.assertRaisesRegex(ValueError, "during idle"):
            M.pair(self.data, make_trace(moved))
        moved = self.times.copy()
        moved[5] += 300_000_000
        with self.assertRaisesRegex(ValueError, "too irregular"):
            M.pair(self.data, make_trace(moved))

    def test_rejects_stale_unmapped_breaks_and_other_process(self):
        moved = self.times.copy()
        moved[0] = 10 * M.NS + 1
        with self.assertRaisesRegex(ValueError, "already be on"):
            M.pair(self.data, make_trace(moved))
        other = copy.deepcopy(self.data)
        other["active"]["pid"] = 42
        with self.assertRaisesRegex(ValueError, "one live compositor"):
            M.pair(other, make_trace(self.times))
        with self.assertRaisesRegex(ValueError, "consistent real CRTC"):
            M.pair(self.data, make_trace(self.times).replace("crtc=35", "crtc=49", 1))

    def test_steady_sample_excludes_warmup_and_uses_twenty_seconds(self):
        data = {"idle": state("idle", 10), "active": state("active", 16)}
        data["active"]["end_ns"] = 36 * M.NS
        times = [9 * M.NS] + [15 * M.NS + 100_000_000 + i * 500_000_000 for i in range(48)]
        trace = make_trace(times).replace("samples=15", "samples=49")
        paired = M.pair(data, trace, steady=True)
        self.assertEqual(paired["seconds"], 20)
        self.assertEqual(paired["idle_seconds"], 5)
        self.assertEqual(len(paired["samples"]["active"]["scene_presentations_ns"]["36"]), 40)
        data["idle"]["end_ns"] = 16 * M.NS
        with self.assertRaisesRegex(ValueError, "during idle"):
            M.pair(data, trace, steady=True)

    def test_collector_returns_native_monotonic_ns_and_reads_own_proc(self):
        m = M.collector()
        import os
        start, first = m.snapshot(Path("/proc") / str(os.getpid()))
        end, last = m.snapshot(Path("/proc") / str(os.getpid()))
        self.assertGreater(end, start)
        self.assertGreater(start, M.NS)
        self.assertEqual(first[0], last[0])

    def test_workload_is_explicit_and_uses_same_stable_virtual_mode(self):
        host = (ROOT / "scripts/run-qemu-direct-gpu-focused.sh").read_text()
        guest = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
        self.assertIn('--direct-shm-readiness-ab ]]; then\n  display_device=(-vga none '
                      '-device virtio-vga,xres=1024,yres=768)', host)
        self.assertIn('run_direct_shm_only_probe 1024x768 1', guest)
        self.assertIn('run_direct_shm_only_probe 1024x768\n', guest)
        client = (ROOT / "melania-native/src/bin/qemu-continuous-two-windows.rs").read_text()
        self.assertIn('if steady_resource_sample {50} else if resource_gate.is_some() {16} else {12}', client)
