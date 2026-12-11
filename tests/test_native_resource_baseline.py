import importlib.util
from pathlib import Path
import unittest
from unittest.mock import patch

SPEC = importlib.util.spec_from_file_location(
    "native_resources", Path(__file__).resolve().parents[1] / "scripts/measure-native-resources.py")
M = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(M)


class NativeResourceBaseline(unittest.TestCase):
    def test_scheduled_start_stays_on_absolute_grid_and_rejects_late_wake(self):
        ticks=iter([10_000_000_000,10_100_000_000,11_000_000_000])
        delays=[]
        M.wait_scheduled_start(11_000_000_000,clock=lambda:next(ticks),sleep=delays.append)
        self.assertEqual(delays,[0.9])
        ticks=iter([10_000_000_000,11_100_000_001])
        with self.assertRaisesRegex(ValueError,"missed"):
            M.wait_scheduled_start(11_000_000_000,clock=lambda:next(ticks),sleep=delays.append)
        for target in (9_000_000_000,31_000_000_001):
            with self.assertRaisesRegex(ValueError,"within the next 20"):
                M.wait_scheduled_start(target,clock=lambda:10_000_000_000,sleep=delays.append)

    def test_comm_boundary(self):
        fields = ["S"] + ["0"] * 19
        fields[11], fields[12], fields[19] = "19", "4", "120"
        self.assertEqual(M.process_ticks("123 (name with ) parens) " + " ".join(fields)), (120, 23))

    def test_gpu_fds_deduplicate_and_ignore_capacity_metadata(self):
        prefix = "drm-pdev: 0000:01:00.0\ndrm-client-id: 7\n"
        self.assertEqual(M.engines([prefix + "drm-engine-render: 16 ns",
                                    prefix + "drm-engine-render: 19 ns\ndrm-engine-capacity-render: 2",
                                    "pos: 0\nflags: 02"]),
                         {("0000:01:00.0", "7", "render"): 19})

    def test_gpu_snapshot_does_not_report_partial_totals(self):
        valid = "drm-pdev: 0000:01:00.0\ndrm-client-id: 7\ndrm-engine-render: 19 ns"
        for bad in ("drm-engine-render: 900 ns",
                    "drm-pdev: 0000:01:00.0\ndrm-client-id: 8\ndrm-engine-render: 29"):
            self.assertEqual(M.engines([valid, bad]), {})
        for failure in (FileNotFoundError, PermissionError):
            with patch.object(Path, "iterdir", return_value=iter((Path("3"), Path("4")))), \
                    patch.object(Path, "read_text", side_effect=[valid, failure]):
                self.assertEqual(M.gpu_snapshot(Path("/fixture/proc")), {})

    def test_unknown_gpu_is_not_zero_and_cross_pid_is_rejected(self):
        baseline = (12, 100, {}, {("device", "1", "render"): 16})
        self.assertIsNone(M.result(baseline, (12, 150, {}, {}), 2, 100)["drm_engine_deltas"])
        self.assertEqual(M.result(baseline, baseline, 2, 100)["drm_engine_deltas"][0]["busy_ns"], 0)
        self.assertEqual(M.result(baseline, (12, 150, {}, {}), 2, 100)["cpu_pct_of_one_core"], 25)
        with self.assertRaises(ValueError):
            M.result(baseline, (13, 150, {}, {}), 2, 100)


    def test_interior_samples_use_an_absolute_schedule_and_no_extra_endpoint(self):
        second = M.NANOSECONDS
        now = 15 * second
        reads = []

        def clock():
            return now

        def sleep(seconds):
            nonlocal now
            now += round(seconds * second)

        def sample():
            reads.append(now)
            return {"rss_kib": 100 + len(reads), "pss_kib": 80}

        samples, missed = M.collect_memory(now, 6 * second, 2 * second, sample, clock=clock, sleep=sleep)
        self.assertEqual(reads, [17 * second, 19 * second])
        self.assertEqual([offset for offset, _ in samples], [2 * second, 4 * second])
        self.assertEqual((missed, now), (0, 21 * second))

    def test_overruns_skip_missed_ticks_without_burst_reads(self):
        second = M.NANOSECONDS
        now = 0
        reads = []

        def clock():
            return now

        def sleep(seconds):
            nonlocal now
            now += round(seconds * second)

        def sample():
            nonlocal now
            reads.append(now)
            now += 3 * second
            return {"rss_kib": 64, "pss_kib": 32}

        samples, missed = M.collect_memory(0, 7 * second, second, sample, clock=clock, sleep=sleep)
        self.assertEqual(reads, [second, 5 * second])
        self.assertEqual([offset for offset, _ in samples], reads)
        self.assertEqual(missed, 4)

    def test_lost_process_never_contributes_to_memory_observations(self):
        proc = Path("/nonexistent/proc")
        with patch.object(M, "verify_identity", side_effect=[None, ValueError("PID reused")]), \
                patch.object(M, "memory_snapshot", return_value={"rss_kib": 90, "pss_kib": 60}):
            with self.assertRaisesRegex(ValueError, "PID reused"):
                M.verified_memory(proc, 12)

    def test_unavailable_memory_is_not_zero_and_sampled_peak_is_not_endpoint(self):
        offsets = [(0, {"rss_kib": 36, "pss_kib": None}),
                   (2 * M.NANOSECONDS, {"rss_kib": 90, "pss_kib": None}),
                   (4 * M.NANOSECONDS, {"rss_kib": 42, "pss_kib": None})]
        report = M.memory_report(2, offsets, 0)
        self.assertEqual(report["summary"]["rss_kib"],
                         {"observed": 3, "min": 36, "median": 42, "max_sampled": 90})
        self.assertIsNone(report["summary"]["pss_kib"])
        self.assertEqual(report["samples"][1]["elapsed_ms"], 2000)
