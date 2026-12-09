#!/usr/bin/env python3
"""Stage17: real compiled Rust backend must run in isolated QEMU, never host."""
from pathlib import Path
import re
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
HOST = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
CI = (ROOT / ".github/workflows/qemu-melania-native.yml").read_text()
NATIVE = (ROOT / "melania-native/src/main.rs").read_text()
APT = (ROOT / "scripts/qemu-focused-signed-apt.sh").read_text()

class NativeGuestEndToEnd(unittest.TestCase):
    def test_host_refuses_without_explicit_vm_consent(self):
        cmd = subprocess.run(["bash", "scripts/run-qemu-melania-native.sh"],
                             cwd=ROOT, env={"PATH":"/usr/bin:/bin"},
                             capture_output=True, text=True, timeout=5)
        self.assertEqual(cmd.returncode, 78, cmd.stderr)
        self.assertIn("MELANIA_QEMU_NATIVE_HOST_BLOCKED", cmd.stderr)

    def test_binary_is_real_melania_native_built_by_cargo_and_isolated(self):
        self.assertIn("cargo build -p melania-native", CI)
        self.assertIn("cargo test -p melania-native --all-targets", CI)
        self.assertIn("target/debug/melania-native", CI)
        self.assertIn('target/debug/melania-native', HOST)
        self.assertIn("genisoimage -quiet -R -J -V MELANIA_BIN", HOST)
        self.assertIn("accel=tcg", HOST)
        self.assertIn("-vga virtio", HOST)
        self.assertIn("-display none", HOST)
        self.assertIn("sha256sum -c verify.sha256", HOST)
        self.assertIn("timeout --signal=TERM", HOST)
        self.assertNotIn("accel=kvm", HOST)
        self.assertNotIn("vfio", HOST)
        self.assertNotIn("/dev/dri/", HOST)

    def test_full_guest_has_storage_budget_without_modifying_checked_base(self):
        create = HOST.index("qemu-img create -q -f qcow2")
        resize = HOST.index("qemu-img resize -q overlay.qcow2 +4G")
        self.assertLess(HOST.index("sha256sum -c verify.sha256"), create)
        self.assertLess(create, resize)
        self.assertIn('growpart:\n  mode: auto\n  devices: ["/"]\nresize_rootfs: true', HOST)
        self.assertIn('df -Pk -- /var/tmp', GUEST)
        self.assertIn('root_free_kib >= 1048576', GUEST)
        self.assertIn('dpkg --audit', GUEST)
        self.assertIn('MELANIA_QEMU_FULL_GUEST_STORAGE_READY_KIB=', HOST)
        self.assertIn('MELANIA_QEMU_FULL_GUEST_STORAGE_READY_KIB=', GUEST)

    def test_guest_seed_uses_stock_apt_template_with_only_official_https_mirrors(self):
        seed = HOST.split("cat > user-data <<EOF\n", 1)[1].split("\nEOF", 1)[0]
        self.assertEqual(seed.split("\napt:\n", 1)[1].split("\npackage_update:", 1)[0], (
            "  preserve_sources_list: false\n"
            "  primary:\n"
            "    - arches: [amd64]\n"
            "      uri: https://archive.ubuntu.com/ubuntu/\n"
            "  security:\n"
            "    - arches: [amd64]\n"
            "      uri: https://security.ubuntu.com/ubuntu/"
        ))
        self.assertNotIn("sources_list:", seed.replace("preserve_sources_list:", ""))
        self.assertNotIn("Verify-Peer", seed)
        self.assertNotIn("Verify-Host", seed)

    def test_guest_seed_skips_only_optional_appstream_indexes_before_packages(self):
        seed = HOST.split("cat > user-data <<EOF\n", 1)[1].split("\nEOF", 1)[0]
        self.assertNotIn("\npackages:\n", seed)
        self.assertIn("package_update: false\npackage_upgrade: false", seed)
        extra = seed.split("write_files:\n", 1)[1].split(
            "  - path: /usr/local/sbin/melania-qemu-native-guest.sh", 1)[0]
        self.assertIn("  - path: /etc/apt/apt.conf.d/99-melania-qemu-no-dep11\n", extra)
        self.assertNotIn("defer:", extra)
        settings = extra.split("    content: |\n", 1)[1].splitlines()
        self.assertEqual(settings, [
            f'      Acquire::IndexTargets::deb::{target}::DefaultEnabled "false";'
            for target in ("DEP-11", "DEP-11-icons-small", "DEP-11-icons",
                           "DEP-11-icons-hidpi", "DEP-11-icons-large", "DEP-11-icons-large-hidpi")
        ])
        self.assertNotIn("No-Cache", seed)
        self.assertNotIn("apt.conf.d/99-melania-qemu-no-dep11", HOST.split("cat > user-data", 1)[0])
        self.assertIn("cloud-localds seed.iso user-data meta-data", HOST)

    def test_stock_seed_requires_bounded_signed_apt_before_starting_kms(self):
        seed = HOST.split("cat > user-data <<EOF\n", 1)[1].split("\nEOF", 1)[0]
        self.assertIn("  - path: /usr/local/sbin/melania-qemu-stock-signed-apt.sh\n", seed)
        cmd = seed.split("runcmd:\n", 1)[1]
        point = cmd.index("MELANIA_QEMU_STOCK_SIGNED_APT=YES_DISPOSABLE_QEMU bash")
        retire = cmd.index("poweroff -f; exit", point)
        launch = cmd.index("bash /usr/local/sbin/melania-qemu-native-guest.sh", retire)
        self.assertLess(point, retire)
        self.assertLess(retire, launch)
        stock = APT.split("focused_stock_kms_signed_apt_main() {", 1)[1].split("\n}", 1)[0]
        names = re.search(r"local -a packages=\(([^)]+)\)", stock)[1].split()
        self.assertEqual(names, ["seatd", "libseat1", "libinput10", "libudev1", "libdrm2", "libgbm1",
                                 "libegl1", "libgles2", "libxkbcommon0", "libwayland-client0",
                                 "libwayland-server0", "libdisplay-info1", "libgtk-4-1",
                                 "gsettings-desktop-schemas"])
        self.assertIn('[[ $# == 1 && "$1" == --stock-native-kms-test-only ]]', stock)
        self.assertIn('focused_signed_apt_require_guest "${MELANIA_QEMU_STOCK_SIGNED_APT:-}"', stock)
        self.assertIn("MELANIA_QEMU_FOCUSED_APT_HTTPS=YES_DISPOSABLE_QEMU apt_install_from_fresh_lists", stock)
        self.assertIn("timeout --signal=TERM --kill-after=10s 2350s", HOST)

    def test_guest_requires_dedicated_vm_tty_and_seatd(self):
        for needle in ("QEMU_DMI_required", "/dev/tty1", "/dev/dri/card0",
                       "LIBSEAT_BACKEND=seatd", "systemctl start seatd",
                       "MELANIA_EXPERIMENTAL_SEAT=1",
                       "MELANIA_KMS_TEST_ONLY=YES_QEMU_VM",
                       "unset DISPLAY WAYLAND_DISPLAY",
                       "--experimental-kms-test", "XDG_RUNTIME_DIR"):
            self.assertIn(needle, GUEST)
        self.assertIn('assert_dedicated_console();\n    assert_qemu_test_guest();', NATIVE)
        self.assertIn('NATIVE_SESSION_READY=false', NATIVE)

    def test_real_test_must_pass_and_never_claim_restore(self):
        for needle in ("Melania QEMU atomic TEST_ONLY passed:",
                       "baseline_unchanged=true", "resources_unchanged=true",
                       "restore_ready=false visible=false",
                       "MELANIA_QEMU_NATIVE_KMS_PASS=true",
                       "MELANIA_QEMU_NATIVE_GUEST_EXIT=0",
                       "MELANIA_QEMU_NATIVE_RESULT=FAIL",
                       "MELANIA_NATIVE_KMS_ROLLBACK_TESTED=false"):
            self.assertIn(needle, HOST)
        self.assertIn("MELANIA_NATIVE_VISIBLE_SCANOUT=false", GUEST)
        self.assertIn("MELANIA_NATIVE_SESSION_READY=false", GUEST)
        self.assertIn("qemu-real-melania-native-evidence", CI)

    def test_readonly_drm_ioctls_guarded_against_host_execution(self):
        for forbidden in ("DRM_IOCTL_MODE_ATOMIC", "drmModeSetCrtc", "queue_buffer(",
                          "page_flip(", "atomic_commit(", "chvt", "set_current_vt("):
            self.assertNotIn(forbidden, GUEST)

if __name__ == "__main__":
    unittest.main()
