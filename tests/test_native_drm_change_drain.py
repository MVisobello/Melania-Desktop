"""Host/guest contracts for revocation while a real KMS receipt is held."""
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
HOST = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
KMS = (ROOT / "melania-native/src/bin/qemu-rust-kms-continuous.rs").read_text()
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
VALID = [
    "MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=1",
    "MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true",
    "MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=true",
    "MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED=Changed",
    "MELANIA_NATIVE_DRM_CHANGE_CANCELED_DRAIN=true",
    "MELANIA_RUST_KMS_REVOCATION_ACK_CANCELED=true",
    "MELANIA_RUST_KMS_RESTORE_VERIFIED=true",
    "MELANIA_NATIVE_IN_PROCESS_KMS_EARLY_STOP=true",
    "MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true",
]


class NativeDrmChangeDrain(unittest.TestCase):
    def assert_receipts(self, lines, want):
        function = re.search(
            r"(?ms)^verify_revoked_drain_order\(\) \{.*?^\}", GUEST
        ).group()
        with tempfile.TemporaryDirectory() as directory:
            log = Path(directory) / "server.log"
            log.write_text("\n".join(lines) + "\n")
            result = subprocess.run(
                ["bash", "-c", function + '\nverify_revoked_drain_order "$1"',
                 "permit", str(log)], check=False,
            )
        self.assertEqual(result.returncode == 0, want, lines)

    def test_receipt_requires_every_actual_event(self):
        self.assert_receipts(VALID, True)
        for index in range(len(VALID)):
            self.assert_receipts(VALID[:index] + VALID[index + 1:], False)

    def test_rejects_stale_ack_success_and_unordered_release(self):
        for forbidden in (
            "MELANIA_RUST_CONTINUOUS_FRAME_ACKED=1 generation=1",
            "MELANIA_NATIVE_CONTINUOUS_KMS_ACK=1 generation=1",
            "MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true",
            "MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true",
        ):
            self.assert_receipts(VALID + [forbidden], False)
        self.assert_receipts(VALID[:-2] + VALID[-2:][::-1], False)
        self.assert_receipts(VALID[:2] + [VALID[3], VALID[2]] + VALID[4:], False)

    def test_host_accepts_serial_crlf_but_not_a_similar_marker(self):
        marker = "MELANIA_QEMU_PERSISTENT_KMS_DRM_CHANGE_DRAIN_PASS"
        pattern = re.search(r"grep -Eq '(\^" + marker + r"[^']+)'", HOST).group(1)
        for suffix, code in ((b"true\r\n", 0), (b"true\n", 0),
                             (b"truex\r\n", 1), (b"false\r\n", 1)):
            check = subprocess.run(["grep", "-Eq", pattern],
                                   input=marker.encode() + b"=" + suffix, check=False)
            self.assertEqual(check.returncode, code)

    def test_holds_only_a_verified_frame_and_triggers_real_guest_udev(self):
        self.assertIn('if idle_persistent && persistent=>true', KMS)
        hold = KMS.index("if hold_for_drm_change")
        self.assertLess(KMS.index('MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED'), hold)
        self.assertLess(hold, KMS.index("stream.write_all(&ack)?", hold))
        scenario = GUEST.split("# Stage105b:", 1)[1].split("# Stage48:", 1)[0]
        self.assertLess(scenario.index('kill -TERM "$server_pid"'),
                        scenario.index("timeout 3s udevadm trigger"))
        self.assertIn('--subsystem-match=drm --sysname-match="$card"', scenario)
        self.assertIn("MELANIA_NATIVE_DRM_CHANGE_CANCELED_DRAIN", BRIDGE)
        self.assertIn("MELANIA_QEMU_PERSISTENT_KMS_DRM_CHANGE_DRAIN_PASS", HOST)
