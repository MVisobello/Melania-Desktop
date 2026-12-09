"""Contrast valid idle calibration pairs with replay, mismatch and bad receipts."""
import hashlib
import json
from pathlib import Path
import runpy
import tempfile
import unittest
from zipfile import ZipFile

AUDIT=runpy.run_path(str(Path(__file__).resolve().parents[1] / "scripts/verify-native-idle-calibration.py"))


class IdleAuditTests(unittest.TestCase):
    def make_archive(self, directory, label, arm, *, variant="4", broken=False):
        zpath = Path(directory) / (label + ".zip")
        lines = [
            f"MELANIA_QEMU_DM_IDLE_PROFILE={arm}",
            "MELANIA_QEMU_DM_IDLE_PRESENT_COUNT_UNCHANGED=49",
            "MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true",
            "MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true",
            "MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true",
            "MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true",
            "MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0",
            "MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE connector=1 size=1280x800 refresh_millihz=74994",
            f"MELANIA_QEMU_DM_IDLE_BINARY_SHA256={variant * 64}",
        ]
        lines.extend(f"MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK={i}" for i in range(1,49 if broken else 50))
        lines.extend(f"MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED={i}" for i in range(1,49))
        if arm == "ready":
            lines.append("MELANIA_NATIVE_READY_WAKE_SAMPLE idle_waits=3 listener=1 client=10")
        row={"workload":"idle","seconds":12.003,"cpu_pct_of_one_core":9 if arm=="poll" else 2,
             "memory_window":{"missed_interior_samples":0,"requested_interval_seconds":3,
                              "samples":[{"pss_kib":1000} for _ in range(5)],
                              "summary":{"pss_kib":{"median":1000}}},
             "drm_engine_deltas":None}
        lines.append("MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE="+json.dumps(row,separators=(",",":")))
        with ZipFile(zpath,"w") as archive:
            archive.writestr("checkout-sha.txt","1"*40)
            archive.writestr("cargo-lock.sha256","2"*64+" Cargo.lock")
            archive.writestr("cloud-image.sha256","3"*64)
            archive.writestr("serial.normalized.log","\n".join(lines)+f"\nfixture={label}\n")
        return str(zpath), hashlib.sha256(zpath.read_bytes()).hexdigest()

    def test_exact_paired_documents_and_unsupported_gpu(self):
        with tempfile.TemporaryDirectory() as d:
            pair=self.make_archive(d,"p","poll")+self.make_archive(d,"r","ready")
            result=AUDIT["audit_series"]([pair])
            self.assertEqual(result["cpu_summary"]["poll"]["cpu_pct_one_core_median"],9)
            self.assertEqual(result["cpu_summary"]["readiness"]["cpu_pct_one_core_median"],2)
            self.assertEqual(result["gpu_counters_available_per_pair"],[False])
            self.assertEqual(result["max_absolute_pss_difference_kib"],0)

    def test_rejects_bad_signature_replay_and_signed_frame_gap(self):
        with tempfile.TemporaryDirectory() as d:
            p=self.make_archive(d,"poll","poll")
            r=self.make_archive(d,"ready","ready")
            bad=self.make_archive(d,"fresh_broken","ready",broken=True)
            with self.assertRaisesRegex(ValueError,"used twice"):
                AUDIT["audit_series"]([p+r,p+r])
            with self.assertRaisesRegex(ValueError,"size or checksum"):
                AUDIT["audit_series"]([(p[0],"0"*64)+r])
            with self.assertRaisesRegex(ValueError,"frame sequence differs"):
                AUDIT["audit_series"]([p+bad])

    def test_rejects_different_binary_and_wrong_arm(self):
        with tempfile.TemporaryDirectory() as d:
            p=self.make_archive(d,"poll","poll")
            r=self.make_archive(d,"ready","ready",variant="5")
            with self.assertRaisesRegex(ValueError,"identity differs: binary"):
                AUDIT["audit_series"]([p+r])
            with self.assertRaisesRegex(ValueError,"arm swapped"):
                AUDIT["audit_series"]([r+p])
