"""Paired guest exercise: each artifact retains an exact report and a real-receipt shape."""
import base64
import json
from pathlib import Path
import runpy
import tempfile
import unittest

SCRIPTS = Path(__file__).resolve().parents[1] / "scripts"
ASSEMBLE = runpy.run_path(str(SCRIPTS / "extract-native-qemu-resource-pairs.py"))["assemble"]
COMPARISON = runpy.run_path(str(SCRIPTS / "compare-native-resources.py"))
AFTER, BEFORE = "c" * 40, "b" * 40


def guest_serial():
    lines = ["MELANIA_QEMU_RESOURCE_PAIRED_KERNEL=6.8.0-1000-generic"]
    launch = 0
    for workload, count in (("idle", 0), ("active", 24)):
        for trial in range(1, 5):
            arm_order = ("before", "after") if trial % 2 else ("after", "before")
            for arm in arm_order:
                launch += 1
                start = launch * 40_000_000_000
                end = start + 30_010_000_000
                domain = {"boot":"01234567-89ab-cdef-0123-456789abcdef", "pid":100+launch,
                          "start_ticks":7000+launch, "time_ns":8101}
                prefix = "MELANIA_NATIVE_QEMU_CLOCK_DOMAIN "
                trace = [prefix + " ".join(f"{key}={value}" for key,value in domain.items())]
                plan = [start-4_000_000_000, start-3_000_000_000, start-900_000_000,
                        *[start+250_000_000+i*1_250_000_000 for i in range(count)], end+240_000_000]
                for n, stamp in enumerate(plan, 1):
                    trace.extend([
                        f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={n} generation={n} connector=36 crtc=35 fb=50",
                        f"MELANIA_NATIVE_QEMU_SCENE_RECEIPT epoch=1 sequence={n} generation={n} monotonic_ns={stamp}",
                        f"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={n} generation={n}",
                    ])
                data = {"pid":domain["pid"],"workload":workload,"seconds":30.01,
                        "cpu_pct_of_one_core":10 if arm=="before" else 8,
                        "window_monotonic_ns":{"start":start,"end":end,"domain":domain}}
                tag = f"{workload}_{trial}_{arm}"
                report = base64.b64encode(json.dumps(data).encode()).decode()
                evidence = base64.b64encode(("\n".join(trace)+"\n").encode()).decode()
                lines.extend([f"MELANIA_QEMU_RESOURCE_REPORT_{tag}={report}",
                              f"MELANIA_QEMU_RESOURCE_TRACE_{tag}={evidence}",
                              f"MELANIA_QEMU_RESOURCE_PAIRED_WINDOW_VERIFIED capture={tag} scenes={count}"])
    return "\n".join(lines + ["MELANIA_QEMU_FOCUSED_RESOURCE_PAIRED_PASS=true"])+"\n"


class PairedGuestEvidence(unittest.TestCase):
    def test_guest_output_drives_a_strict_counterbalanced_manifest(self):
        plan, evidence = ASSEMBLE(guest_serial(), BEFORE, AFTER)
        self.assertEqual(len(evidence), 32)
        self.assertEqual((plan["seconds"],plan["receipt_contract"]),(30,"mixed-shm-30s-v2"))
        self.assertEqual([x["order"] for x in plan["pairs"]["active"]],
                         ["before-first", "after-first", "before-first", "after-first"])
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for name, blob in evidence.items():
                (directory / name).write_bytes(blob)
            strict = COMPARISON["verified_qemu_plan"](plan, directory)
            result = COMPARISON["compare"](strict)["workloads"]
        for workload in ("idle", "active"):
            self.assertEqual(result[workload]["pacing_failures"], [])
            self.assertEqual(result[workload]["cpu_pct_of_one_core"]["paired_delta_median"], -2)
            self.assertIsNone(result[workload]["gpu_engine_ns_per_second"])

    def test_paired_assembler_cannot_claim_old_or_unbracketed_measurement(self):
        plan, evidence = ASSEMBLE(guest_serial(), BEFORE, AFTER)
        with tempfile.TemporaryDirectory() as tmp:
            directory = Path(tmp)
            for name, blob in evidence.items():
                (directory / name).write_bytes(blob)
            with self.assertRaisesRegex(ValueError, "receipt contract"):
                COMPARISON["verified_qemu_plan"]({**plan,"seconds":12}, directory)
            trace = directory / "idle_1_before-receipts.log"
            log = trace.read_text().replace("monotonic_ns=39100000000","monotonic_ns=40000000001")
            self.assertNotEqual(log,trace.read_text())
            trace.write_text(log)
            with self.assertRaisesRegex(ValueError, "changing sentinel"):
                COMPARISON["verified_qemu_plan"](plan, directory)

    def test_benchmark_builds_two_binaries_without_sharing_the_final_target(self):
        root=Path(__file__).resolve().parents[1]
        workflow=(root/".github/workflows/qemu-native-resource-pairs.yml").read_text()
        host=(root/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        self.assertIn('test ! -e "$before_target"',workflow)
        self.assertIn('cd "$prior"; CARGO_TARGET_DIR="$before_target" cargo build',workflow)
        self.assertIn('install -m 0755 "$before_target/debug/melania-native"',workflow)
        self.assertIn('test "$candidate_hash" != "$baseline_hash"',workflow)
        self.assertIn('refused two byte-identical binaries',host)

    def test_incomplete_or_reused_guest_artifacts_are_rejected(self):
        serial = guest_serial()
        with self.assertRaisesRegex(ValueError, "rollback"):
            ASSEMBLE(serial.replace("PAIRED_PASS=true","PAIRED_PASS=false"),BEFORE,AFTER)
        with self.assertRaisesRegex(ValueError, "duplicate report"):
            ASSEMBLE(serial+next(line for line in serial.splitlines() if "_REPORT_" in line)+"\n",BEFORE,AFTER)
        with self.assertRaisesRegex(ValueError, "window marker"):
            ASSEMBLE(serial.replace("capture=active_2_after scenes=24","capture=active_2_after scenes=23"),
                     BEFORE,AFTER)


if __name__ == "__main__":
    unittest.main()
