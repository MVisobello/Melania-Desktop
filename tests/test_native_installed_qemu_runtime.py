"""Host safety, payload and expected-receipt contracts; not a QEMU run."""
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
HOST = ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
GUEST = ROOT / "scripts/qemu-native-diagnostic-package-guest.sh"


class InstalledQemuRuntimeContract(unittest.TestCase):
    def test_shell_syntax_and_no_opt_in_deny_before_host_and_guest_mutation(self):
        for script, marker in ((HOST, "Disposable QEMU opt-in required"),
                               (GUEST, "disposable_guest_opt_in_required")):
            subprocess.run(["bash", "-n", script], check=True)
            result = subprocess.run(["bash", script], env={"PATH": "/usr/bin:/bin"},
                                    text=True, capture_output=True, check=False)
            self.assertNotEqual(result.returncode, 0)
            self.assertIn(marker, result.stderr)

    def test_host_payload_does_not_supply_loose_native_server(self):
        host = HOST.read_text()
        self.assertIn('cp "$deb" payload/candidate.deb', host)
        self.assertIn('install -m 0555 "$client" payload/client', host)
        self.assertNotIn("target/debug/melania-native", host)
        self.assertNotIn("apt-get", host)
        self.assertIn("mount -t iso9660 -o ro", host)
        self.assertIn("MELANIA_QEMU_INSTALLED_NATIVE_GUEST_EXIT=0", host)

    def test_installed_server_route_and_return_require_real_kernel_evidence(self):
        guest = GUEST.read_text()
        self.assertLess(guest.index('apt-get install'), guest.index('ARCHIVE_VERIFIED'))
        self.assertLess(guest.index('ARCHIVE_VERIFIED'), guest.index('NON_VT_REFUSED'))
        self.assertIn('"$launcher" --experimental-wayland-seat < /dev/tty1', guest)
        self.assertIn('readlink "/proc/${child_pids[0]}/exe")" == "$native"', guest)
        self.assertIn('MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i', guest)
        self.assertIn('MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$i generation=', guest)
        self.assertIn('MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$i', guest)
        self.assertIn('k && k<r && r<d', guest)
        self.assertLess(guest.rindex('apt-get remove'), guest.index('KMS_RETURNED=true'))
        self.assertGreaterEqual(guest.count('cmp "$work/sessions.before" "$work/sessions.after"'), 2)


    def test_guest_private_runtime_matches_real_client_shm_backing_path(self):
        guest = GUEST.read_text()
        client = (ROOT / "melania-native/src/bin/qemu-continuous-client.rs").read_text()
        runtime = "/run/melania-native-qemu"
        self.assertIn(f'{runtime}/continuous-client-', client)
        self.assertIn(f'fixture_runtime={runtime}', guest)
        refuse = '[[ ! -e "$fixture_runtime" && ! -L "$fixture_runtime" ]]'
        create = 'mkdir -m 0700 "$fixture_runtime"'
        export = 'export XDG_RUNTIME_DIR="$fixture_runtime"'
        self.assertLess(guest.index("qemu_dmi_required"), guest.index(refuse))
        self.assertLess(guest.index(refuse), guest.index(create))
        self.assertLess(guest.index(create), guest.index(export))
        self.assertLess(guest.index(export), guest.index('"$launcher" --experimental-wayland-seat < /dev/tty1'))
