"""Contracts for strictly scoped signed package provisioning in native GPU QEMU."""
import os
import re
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
XWAYLAND = {"--native-xwayland-clipboard-only", "--native-xwayland-multihead", "--native-xwayland-mixed"}
GDB = {"--direct-gpu-only", "--retained-gpu-only"}
LEGACY_PROVISION_CLASSES = {(900, 1200), (1400, 180), (1400, 240), (1400, 300), (1400, 420)}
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
    def accepted_modes(self):
        return sorted(set(re.findall(r"(?m)^\s*guest_arg=(--[a-z0-9-]+)$", RUNNER.read_text())))

    def render(self, mode):
        text = RUNNER.read_text()
        inventory = "bootstrap_packages=(" + text.split("bootstrap_packages=(", 1)[1].split("\nreport=", 1)[0]
        config = text.split('# Only package names from the original per-mode inventory are embedded.', 1)[1]
        config = config.split("\ncloud-localds seed.iso", 1)[0]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").symlink_to(ROOT / "scripts", target_is_directory=True)
            target = root / "target/debug"
            target.mkdir(parents=True)
            for name in ("melania-qemu-clipboard-gtk", "melania-gtk-display-fixture"):
                fake = target / name
                fake.touch(mode=0o755)
            env = {**os.environ, "root": str(root), "encoded": "FAKE_COMPOSITOR_GUEST",
                   "guest_arg": mode,
                   "phase_marker": "echo MELANIA_QEMU_FOCUSED_WORKLOAD_START=true > /dev/ttyS0; "}
            subprocess.run(["bash", "-eu", "-c", "payload=()\n" + inventory + "\n" + config],
                           cwd=tmp, env=env, check=True, text=True, capture_output=True)
            return (root / "user-data").read_text()

    def test_every_accepted_dispatch_preserves_original_repository_packages_and_gdb(self):
        modes = self.accepted_modes()
        self.assertGreaterEqual(len(modes), 30)
        for mode in modes:
            with self.subTest(mode=mode):
                result = self.render(mode)
                self.assertNotIn("\npackages:\n", result)
                self.assertIn("package_update: false\npackage_upgrade: false", result)
                launch = result.split("/usr/local/sbin/melania-qemu-focused-apt.sh " + mode + " ", 1)[1]
                packages = shlex.split(launch.split(" > /dev/ttyS0", 1)[0])
                extra = (("gdb",) if mode in GDB else
                         ("xwayland", "libgtk-4-1") if mode in XWAYLAND else
                         ("libgtk-4-1", "xvfb", "xauth") if mode.startswith("--gtk-display") else ())
                self.assertEqual(tuple(packages), CORE + extra)
                self.assertEqual("MELANIA_QEMU_DIRECT_GDB=YES_QEMU_VM" in launch, mode in GDB)
                self.assertLess(launch.index('poweroff -f; exit $code'), launch.index("FOCUSED_WORKLOAD_START"))
                self.assertLess(launch.index("FOCUSED_WORKLOAD_START"), launch.index("bash /usr/local/sbin/melania-qemu-native-guest.sh"))

    def test_phase_policy_matches_all_and_only_the_run_modes_and_preserves_outer_workload_ceilings(self):
        source = RUNNER.read_text()
        mode_cases = source.split('root="$(cd ', 1)[0]
        ceilings = {}
        for arm in mode_cases.split(";;"):
            old = re.search(r"(?m)^\s*vm_timeout=(\d+)$", arm)
            if old:
                for mode in re.findall(r"(?m)^\s*guest_arg=(--[a-z0-9-]+)$", arm):
                    ceilings[mode] = int(old[1])
        self.assertEqual(sorted(ceilings), self.accepted_modes())
        helper_modes = set(re.findall(r"--[a-z0-9-]+", APT.read_text().split("focused_qemu_phase_budget()")[1].split("focused_signed_apt_main")[0]))
        self.assertEqual(helper_modes, set(ceilings))
        groups = set()
        for mode, previous in ceilings.items():
            with self.subTest(mode=mode):
                result = subprocess.run(["bash", "-c", 'source "$1"; focused_qemu_phase_budget "$2"',
                                         "test", APT, mode], capture_output=True, text=True, check=True)
                boot, runtime = map(int, result.stdout.split())
                self.assertLessEqual(runtime, previous)
                self.assertLessEqual(boot + runtime, 2100)
                groups.add((boot, runtime))
        self.assertEqual(groups, LEGACY_PROVISION_CLASSES)
        self.assertIn("--boot \"$provision_seconds\" --workload \"$workload_seconds\"", source)
        self.assertNotIn('--timeout "$vm_timeout"', source)
        self.assertIn('kill -TERM "$drag_pid"', source)
        unknown = subprocess.run(["bash", "-c", 'source "$1"; focused_qemu_phase_budget "$2"',
                                  "test", APT, "--gtk-display-future-only"], capture_output=True, text=True)
        self.assertEqual(unknown.returncode, 78)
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
