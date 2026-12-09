"""Contracts for strictly scoped signed package provisioning in native GPU QEMU."""
import os
from pathlib import Path
import shlex
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[1]
RUNNER = ROOT / "scripts/run-qemu-direct-gpu-focused.sh"
APT = ROOT / "scripts/qemu-focused-signed-apt.sh"
CORE = ("seatd", "libseat1", "libinput10", "libudev1", "libdrm2", "libgbm1",
        "libegl1", "libgles2", "libxkbcommon0", "libwayland-client0",
        "libwayland-server0", "libdisplay-info1")
TARGETS = {"--direct-shm-alt-boot": (), "--native-xwayland-mixed": ("xwayland", "libgtk-4-1"),
           "--gtk-display-idle-only": ("libgtk-4-1", "xvfb", "xauth")}
FAKE_APT = r'''
import os
from pathlib import Path
import sys

pairs = {}
args = iter(sys.argv[1:])
for arg in args:
    if arg != "-o":
        break
    k, v = next(args).split("=", 1)
    pairs[k] = v
assert pairs["APT::Update::Error-Mode"] == "any"
for item in ("Acquire::AllowInsecureRepositories", "Acquire::AllowDowngradeToInsecureRepositories",
             "Acquire::AllowWeakRepositories", "APT::Get::AllowUnauthenticated"):
    assert pairs[item] == "false"
assert pairs["Acquire::Check-Date"] == pairs["Acquire::Check-Valid-Until"] == "true"
assert pairs["Dir::Cache::pkgcache"] == pairs["Dir::Cache::srcpkgcache"] == ""
lists = Path(pairs["Dir::State::lists"])
cache = Path(pairs["Dir::Cache::archives"])
attempt = int(lists.name.rsplit("-", 1)[-1])
assert cache.name == f"archives-{attempt}" and lists.parent == cache.parent
with Path(os.environ["FAKE_TRACE"]).open("a") as out:
    print(f"{attempt}:{arg}", file=out)
mode = os.environ["FAKE_MODE"]
if arg == "update":
    assert not any(lists.iterdir()) and not any(cache.iterdir())
    if mode == "deny-update" or (mode == "recover" and attempt == 1):
        (lists / "bad-partial-index").touch()
        sys.exit(100)
    (lists / "signed-index").touch()
else:
    assert list(args) == ["install", "-y", "seatd"]
    assert (lists / "signed-index").is_file()
    if arg == "--download-only":
        if mode == "deny-download" or (mode == "recover" and attempt == 2):
            (cache / "bad-partial-archive").touch()
            sys.exit(100)
        (cache / "signed-package").touch()
    else:
        assert arg == "--no-download" and (cache / "signed-package").is_file()
        if mode == "dpkg-fails":
            sys.exit(31)
'''


class FocusedSignedApt(unittest.TestCase):
    def render(self, mode, extra, strict, gdb=""):
        text = RUNNER.read_text()
        config = 'package_block="packages:' + text.split('package_block="packages:', 1)[1].split(
            "\ncloud-localds seed.iso", 1)[0]
        with tempfile.TemporaryDirectory() as tmp:
            env = {**os.environ, "root": str(ROOT), "encoded": "FAKE_COMPOSITOR_GUEST",
                   "strict_provision": "yes" if strict else "", "guest_arg": mode,
                   "extra_packages": "\n".join("  - " + x for x in extra), "gdb_package": gdb,
                   "phase_marker": "echo MELANIA_QEMU_FOCUSED_WORKLOAD_START=true > /dev/ttyS0; " if strict else "",
                   "gdb_gate": "MELANIA_QEMU_DIRECT_GDB=YES_QEMU_VM " if gdb else ""}
            subprocess.run(["bash", "-eu", "-c", config], cwd=tmp, env=env, check=True,
                           text=True, capture_output=True)
            return (Path(tmp) / "user-data").read_text()

    def test_seed_preserves_exact_package_inventory_and_phase_starts_after_bootstrap(self):
        for mode, extra in TARGETS.items():
            with self.subTest(mode=mode):
                result = self.render(mode, extra, True)
                self.assertNotIn("\npackages:\n", result)
                self.assertIn("package_update: false\npackage_upgrade: false", result)
                self.assertIn("/usr/local/sbin/melania-qemu-focused-apt.sh", result)
                launch = result.split("/usr/local/sbin/melania-qemu-focused-apt.sh " + mode + " ", 1)[1]
                packages = shlex.split(launch.split(" > /dev/ttyS0", 1)[0])
                self.assertEqual(tuple(packages), CORE + extra)
                self.assertLess(launch.index('poweroff -f; exit $code'), launch.index("FOCUSED_WORKLOAD_START"))
                self.assertLess(launch.index("FOCUSED_WORKLOAD_START"), launch.index("bash /usr/local/sbin/melania-qemu-native-guest.sh"))

    def test_inherited_modes_do_not_gain_strict_apt_or_lose_gdb_or_cloud_init_packages(self):
        result = self.render("--direct-gpu-only", (), False, "  - gdb")
        packages = result.split("packages:\n", 1)[1].split("\nwrite_files:", 1)[0]
        self.assertEqual(tuple(x[4:] for x in packages.splitlines() if x.startswith("  - ")), CORE + ("gdb",))
        self.assertNotIn("melania-qemu-focused-apt.sh", result)
        self.assertNotIn("FOCUSED_WORKLOAD_START", result)
        self.assertIn("MELANIA_QEMU_DIRECT_GDB=YES_QEMU_VM", result)

    def test_exact_modes_and_bounded_host_handoff(self):
        source = RUNNER.read_text()
        block = source[source.index("case \"$guest_arg\" in\n  --direct-shm-alt-boot|"):]
        allowed = block.splitlines()[1].strip().removesuffix(")").split("|")
        self.assertEqual(set(allowed), set(TARGETS))
        self.assertEqual(source.count("strict_provision=yes"), 1)
        self.assertIn("provision_seconds=1400", block)
        self.assertIn("workload_seconds=180", block)
        self.assertIn('if [[ "$guest_arg" == --gtk-display-idle-only ]]; then workload_seconds=240; fi', block)
        self.assertIn("--boot \"$provision_seconds\" --workload \"$workload_seconds\"", source)
        refused = subprocess.run(["bash", APT, "--native-xwayland-mixed", "seatd"],
                                 env={"PATH": "/usr/bin:/bin"}, text=True, capture_output=True)
        self.assertEqual(refused.returncode, 78)
        self.assertIn("Explicit focused disposable guest opt-in required", refused.stderr)

    def mock_stage(self, mode):
        with tempfile.TemporaryDirectory() as tmp:
            path = Path(tmp)
            apt = path / "apt-get"
            apt.write_text("#!" + sys.executable + "\n" + FAKE_APT)
            apt.chmod(0o755)
            trace = path / "trace"
            result = subprocess.run(["bash", "-c", 'sleep() { :; }; source "$1"; apt_install_from_fresh_lists -y seatd',
                                     "test", APT],
                                    env={**os.environ, "PATH": f"{path}:/usr/bin:/bin",
                                         "FAKE_TRACE": str(trace), "FAKE_MODE": mode},
                                    text=True, capture_output=True, timeout=10)
            return result.returncode, trace.read_text().splitlines(), result.stderr

    def test_partial_mirror_errors_use_new_empty_state_before_one_offline_install(self):
        code, stages, error = self.mock_stage("recover")
        self.assertEqual(code, 0, error)
        self.assertEqual(stages, ["1:update", "2:update", "2:--download-only",
                                  "3:update", "3:--download-only", "3:--no-download"])

    def test_update_or_fetch_failure_exhausts_bounded_retries_without_dpkg(self):
        for mode, attempted in [("deny-update", ["update"]), ("deny-download", ["update", "--download-only"])]:
            code, stages, _ = self.mock_stage(mode)
            self.assertEqual(code, 100)
            self.assertEqual(stages, [f"{n}:{step}" for n in (1, 2, 3) for step in attempted])

    def test_dpkg_failure_does_not_retry(self):
        code, stages, _ = self.mock_stage("dpkg-fails")
        self.assertEqual(code, 31)
        self.assertEqual(stages, ["1:update", "1:--download-only", "1:--no-download"])
