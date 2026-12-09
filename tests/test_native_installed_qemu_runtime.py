"""Host safety, payload and expected-receipt contracts; not a QEMU run."""
from pathlib import Path
import os
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
HOST = ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
GUEST = ROOT / "scripts/qemu-native-diagnostic-package-guest.sh"


APT = ROOT / "scripts/qemu-native-package-apt.sh"
FAKE_APT = r'''
import os
from pathlib import Path
import sys

options = {}
args = iter(sys.argv[1:])
for arg in args:
    if arg != "-o":
        break
    key, value = next(args).split("=", 1)
    options[key] = value
rest = [arg, *args]
assert options["APT::Update::Error-Mode"] == "any"
assert options["Acquire::Check-Date"] == options["Acquire::Check-Valid-Until"] == "true"
assert options["APT::Get::AllowUnauthenticated"] == "false"
assert options["Acquire::AllowInsecureRepositories"] == "false"
assert options["Acquire::AllowWeakRepositories"] == "false"
assert options["Acquire::AllowDowngradeToInsecureRepositories"] == "false"
assert options["Dir::Cache::pkgcache"] == options["Dir::Cache::srcpkgcache"] == ""
lists = Path(options["Dir::State::lists"])
archives = Path(options["Dir::Cache::archives"])
attempt = int(lists.name.rsplit("-", 1)[-1])
assert archives.name == f"archives-{attempt}" and archives.parent == lists.parent
log = Path(os.environ["FAKE_LOG"])
mode = os.environ["FAKE_MODE"]
with log.open("a") as stream:
    print(f"{attempt}:{arg}", file=stream)
if arg == "update":
    assert not any(lists.iterdir()) and not any(archives.iterdir())
    if mode == "update-fails" or (mode == "recover" and attempt == 1):
        (lists / "partial-bad-index").touch()
        sys.exit(100)
    (lists / "complete-signed-index").touch()
elif arg == "--download-only":
    assert rest[1:] == ["install", "-y", "fixture-package"]
    assert (lists / "complete-signed-index").is_file()
    if mode == "fetch-fails" or (mode == "recover" and attempt == 2):
        (archives / "partial-deb").touch()
        sys.exit(100)
    (archives / "verified-deb").touch()
else:
    assert rest == ["--no-download", "install", "-y", "fixture-package"]
    assert (lists / "complete-signed-index").is_file() and (archives / "verified-deb").is_file()
    if mode == "configure-fails":
        sys.exit(42)
'''


class DisposableFreshAptContract(unittest.TestCase):
    def stage(self, mode):
        with tempfile.TemporaryDirectory() as tmp:
            private = Path(tmp)
            fake = private / "apt-get"
            fake.write_text("#!" + sys.executable + "\n" + FAKE_APT)
            fake.chmod(0o755)
            log = private / "trace"
            result = subprocess.run(
                ["bash", "-c", 'sleep() { :; }; source "$1"; apt_install_from_fresh_lists -y fixture-package',
                 "apt-wrapper-test", APT],
                env={**os.environ, "PATH": f"{private}:/usr/bin:/bin", "FAKE_LOG": str(log), "FAKE_MODE": mode},
                text=True, capture_output=True, timeout=10,
            )
            return result.returncode, log.read_text().splitlines(), result.stderr

    def test_preparation_retries_with_new_empty_lists_and_cache_before_single_install(self):
        status, sequence, stderr = self.stage("recover")
        self.assertEqual(status, 0, stderr)
        self.assertEqual(sequence, ["1:update", "2:update", "2:--download-only",
                                    "3:update", "3:--download-only", "3:--no-download"])

    def test_repeated_update_failure_never_installs_or_downloads(self):
        status, sequence, _ = self.stage("update-fails")
        self.assertEqual(status, 100)
        self.assertEqual(sequence, ["1:update", "2:update", "3:update"])

    def test_repeated_download_failure_never_starts_install(self):
        status, sequence, _ = self.stage("fetch-fails")
        self.assertEqual(status, 100)
        self.assertEqual(sequence, [f"{i}:{stage}" for i in (1, 2, 3)
                                    for stage in ("update", "--download-only")])

    def test_failed_dpkg_install_is_not_retried(self):
        status, sequence, _ = self.stage("configure-fails")
        self.assertEqual(status, 42)
        self.assertEqual(sequence, ["1:update", "1:--download-only", "1:--no-download"])

    def test_verified_guest_only_payload_keeps_package_lists_and_archive_gate(self):
        host = HOST.read_text()
        guest = GUEST.read_text()
        self.assertNotIn("packages:\n", host)
        self.assertIn("package_update: false\npackage_upgrade: false", host)
        self.assertIn("files=(candidate.deb client guest.sh guest-apt.sh expected-commit expected-version)", host)
        self.assertLess(guest.index("qemu_dmi_required"), guest.index('source "$payload/guest-apt.sh"'))
        self.assertLess(guest.index("sha256sum -c --strict SHA256SUMS"),
                        guest.index('source "$payload/guest-apt.sh"'))
        self.assertIn("bootstrap=(seatd libwayland-client0 libegl-mesa0 libgl1-mesa-dri)", guest)
        self.assertIn("bootstrap+=(greetd labwc wayland-utils libpam-systemd)", guest)
        self.assertNotIn("apt-get install", guest)
        self.assertLess(guest.index('apt_install_from_fresh_lists -y "${bootstrap[@]}"'),
                        guest.index('snapshot > "$work/sessions.before"'))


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
        self.assertLess(guest.index('apt_install_from_fresh_lists -y --no-install-recommends "$archive"'), guest.index('ARCHIVE_VERIFIED'))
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
