import importlib.util
import json
from pathlib import Path
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
SPEC = importlib.util.spec_from_file_location("idle", ROOT / "scripts/compare-installed-qemu-idle.py")
IDLE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(IDLE)


class CompareInstalledIdle(unittest.TestCase):
    def setUp(self):
        work = tempfile.TemporaryDirectory()
        self.addCleanup(work.cleanup)
        self.root = Path(work.name)
        (self.root / "order.txt").write_text("ready poll\n")
        for arm, cpu in (("ready", 1.25), ("poll", 7.0)):
            path = self.root / arm
            path.mkdir()
            (path / "cloud-image.sha256").write_text("a"*64 + "\n")
            (path / "payload.sha256").write_text("b"*64 + "  candidate.deb\n" + "c"*64 + "  client\n")
            sample = {"pid": 42, "workload": "idle", "seconds": 12,
                      "window_monotonic_ns": {"start": 10, "end": 12_000_000_010,
                                              "domain": {"pid": 42, "boot": arm, "start_ticks": 1}},
                      "cpu_pct_of_one_core": cpu, "drm_engine_deltas": None,
                      "memory_window": {"requested_interval_seconds": 3, "missed_interior_samples": 0,
                                        "summary": {"pss_kib": {"median": 159000, "observed": 5}}}}
            rows = [
                f"MELANIA_QEMU_DM_IDLE_ARM={arm}",
                "MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true",
                "MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true",
                "MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true",
                "MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0",
                "MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE=" + json.dumps(sample),
                *(f"MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK={i}" for i in range(1, 50)),
                *(f"MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED={i}" for i in range(1, 49)),
            ]
            if arm == "ready":
                rows.append("MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_SAMPLE idle_waits=100 "
                            "listener=1 client=101 client_wakes_while_idle=12")
            (path / "serial.log").write_bytes(("\r\n".join(rows) + "\r\n").encode())

    def alter(self, arm, old, new):
        path = self.root / arm / "serial.log"
        data = path.read_bytes()
        self.assertIn(old, data)
        path.write_bytes(data.replace(old, new))

    def test_exact_paired_receipts_compare_even_with_ready_first(self):
        report = IDLE.compare(self.root)
        self.assertEqual(report["order"], ["ready", "poll"])
        self.assertEqual(report["cpu_percentage_point_delta"], -5.75)
        self.assertFalse(report["ready"]["gpu_accounting_available"])

    def test_missing_clearing_frame_cannot_count_as_an_idle_comparison(self):
        self.alter("poll", b"MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=49\r\n", b"")
        with self.assertRaisesRegex(ValueError, "incomplete presentation"):
            IDLE.compare(self.root)

    def test_ready_arm_requires_an_edge_wake_while_idle(self):
        self.alter("ready", b"client_wakes_while_idle=12", b"client_wakes_while_idle=0")
        with self.assertRaisesRegex(ValueError, "wrong idle behavior"):
            IDLE.compare(self.root)

    def test_fresh_guest_and_identical_binary_are_both_required(self):
        archive = self.root / "ready" / "payload.sha256"
        old = archive.read_text()
        archive.write_text(old.replace("b"*64, "d"*64))
        with self.assertRaisesRegex(ValueError, "binary or cloud image differs"):
            IDLE.compare(self.root)
        archive.write_text(old)
        self.alter("ready", b'"boot": "ready"', b'"boot": "poll"')
        with self.assertRaisesRegex(ValueError, "both arms reused a guest"):
            IDLE.compare(self.root)
