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
GTK_HTTPS = ("--gtk-display-half-turn-only", "--gtk-display-half-turn-expiry-only",
             "--gtk-display-half-turn-portrait-keep-only")
LEGACY_PROVISION_CLASSES = {(900, 1200), (1400, 180), (1400, 240), (1400, 300), (1400, 420)}
FAKE_APT = r'''
import hashlib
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
mode = os.environ["FAKE_MODE"]
first = "seatd_1_amd64.deb"
second = "libseat1_1_amd64.deb"
expected = {
    first: b"signed data" if mode != "changed-hash" or attempt == 1 else b"fresh!data!",
    second: b"another signed archive",
}
step = "plan" if arg == "-qq" else arg
with Path(os.environ["FAKE_TRACE"]).open("a") as out:
    print(f"{attempt}:{step}", file=out)
if arg == "update":
    assert not any(lists.iterdir()) and not any(cache.iterdir())
    if mode == "deny-update" or (mode == "recover" and attempt == 1):
        (lists / "bad-partial-index").touch()
        sys.exit(100)
    (lists / "signed-index").touch()
elif arg == "-qq":
    assert not any(cache.iterdir())
    assert pairs["Acquire::ForceHash"] == "SHA256"
    assert list(args) == ["--print-uris", "--download-only", "install", "-y", "seatd"]
    assert (lists / "signed-index").is_file()
    for name, data in expected.items():
        where, size, label = f"https://archive.ubuntu.com/ubuntu/pool/{name}", len(data), "SHA256"
        if mode == "weak-hash":
            label = "MD5Sum"
        elif mode == "untrusted-url":
            where = f"file:///repo/{name}"
        elif mode == "oversize":
            size = 512 * 1024 * 1024
        print(f"'{where}' {name} {size} {label}:{hashlib.sha256(data).hexdigest()}")
else:
    assert list(args) == ["install", "-y", "seatd"]
    assert (lists / "signed-index").is_file()
    if arg == "--download-only":
        assert "FAKE_OFFLINE" not in os.environ
        if mode == "corrupt-success":
            for name, data in expected.items():
                (cache / name).write_bytes(data)
            (cache / first).write_bytes(b"not matching")
            sys.exit(0)
        if mode == "deny-download" or (mode == "recover" and attempt == 2):
            (cache / "partial").mkdir()
            for name, data in expected.items():
                (cache / "partial" / name).write_bytes(data)
            sys.exit(100)
        if mode in ("carry", "changed-hash", "symlink") and attempt == 1:
            before = cache / first
            if mode == "symlink":
                outside = cache.parent / "untrusted"
                outside.write_bytes(expected[first])
                before.symlink_to(outside)
            else:
                before.write_bytes(expected[first])
            (cache / "partial").mkdir()
            (cache / "partial" / second).write_bytes(expected[second])
            sys.exit(100)
        assert (cache / first).exists() == (mode == "carry")
        assert not (cache / second).exists()
        if mode == "carry":
            assert (cache / first).read_bytes() == expected[first]
        for name, data in expected.items():
            (cache / name).write_bytes(data)
    else:
        assert arg == "--no-download" and os.environ["FAKE_OFFLINE"] == "1"
        assert all((cache / name).read_bytes() == data for name, data in expected.items())
        if mode == "dpkg-fails":
            sys.exit(31)
'''


class FocusedSignedApt(unittest.TestCase):
    def accepted_modes(self):
        return sorted(set(re.findall(r"(?m)^\s*guest_arg=(--[a-z0-9-]+)$", RUNNER.read_text())))

    def render(self, mode, canary=""):
        text = RUNNER.read_text()
        inventory = "bootstrap_packages=(" + text.split("bootstrap_packages=(", 1)[1].split("\nreport=", 1)[0]
        config = text.split('# Only package names from the original per-mode inventory are embedded.', 1)[1]
        config = config.split("\ncloud-localds seed.iso", 1)[0]
        with tempfile.TemporaryDirectory() as tmp:
            root = Path(tmp)
            (root / "scripts").symlink_to(ROOT / "scripts", target_is_directory=True)
            target = root / "target/debug"
            target.mkdir(parents=True)
            for name in ("melania-qemu-clipboard-gtk", "melania-gtk-display-fixture", "melania-panel"):
                fake = target / name
                fake.touch(mode=0o755)
            (target / "melania-gtk4-layer-shell.so.0").write_bytes(b"fixture")
            env = {**os.environ, "root": str(root), "encoded": "FAKE_COMPOSITOR_GUEST",
                   "guest_arg": mode, "MELANIA_QEMU_FOCUSED_APT_HTTPS": canary,
                   "phase_marker": "echo MELANIA_QEMU_FOCUSED_WORKLOAD_START=true > /dev/ttyS0; "}
            subprocess.run(["bash", "-eu", "-c", 'source "$1"\npayload=()\n' + inventory + "\n" + config,
                            "test", APT], cwd=tmp, env=env, check=True, text=True, capture_output=True)
            return (root / "user-data").read_text()

    def test_https_canary_accepts_only_the_three_explicit_gtk_half_turn_modes(self):
        opted_in = "YES_DISPOSABLE_QEMU"
        scoped = [(mode, opted_in, 0 if mode in GTK_HTTPS else 78) for mode in self.accepted_modes()]
        for mode, value, code in (*scoped,
                ("--gtk-display-half-turn-only", "yes", 78),
                ("--gtk-display-half-turn-only-extra", opted_in, 78),
                ("--direct-gpu-only", "", 0)):
            r = subprocess.run(["bash", "-c", 'source "$1"; focused_https_canary_valid "$2"',
                                "test", APT, mode], text=True, capture_output=True,
                               env={**os.environ, "MELANIA_QEMU_FOCUSED_APT_HTTPS": value})
            self.assertEqual(r.returncode, code, r.stderr)
        flag = "MELANIA_QEMU_FOCUSED_APT_HTTPS=YES_DISPOSABLE_QEMU"
        for mode in GTK_HTTPS:
            self.assertIn(flag + " MELANIA_QEMU_FOCUSED_SIGNED_APT", self.render(mode, opted_in))
            self.assertNotIn(flag, self.render(mode))
        with self.assertRaises(subprocess.CalledProcessError) as error:
            self.render("--translated-preview-revert-only", opted_in)
        self.assertEqual(error.exception.returncode, 78)

    def test_gtk_workflow_selects_exactly_the_three_existing_https_jobs(self):
        workflow = (ROOT / ".github/workflows/qemu-native-gtk-display.yml").read_text()
        settings = [line for line in workflow.splitlines() if "MELANIA_QEMU_FOCUSED_APT_HTTPS:" in line]
        self.assertEqual(len(settings), 1)
        selected = tuple(re.findall(r"matrix\.focus == '([^']+)'", settings[0]))
        self.assertEqual(selected, ("gtk-display-half-turn", "gtk-display-half-turn-expiry", "gtk-display-portrait-keep"))
        focus = re.search(r"(?m)^\s+focus: \[([^\]]+)\]$", workflow)
        self.assertIsNotNone(focus)
        self.assertTrue(set(selected) <= set(focus[1].split(", ")))
        self.assertIn('== gtk-display-portrait-keep ]]; then\n      guest_arg=--gtk-display-half-turn-portrait-keep-only',
                      RUNNER.read_text())
        self.assertIn("&& 'YES_DISPOSABLE_QEMU' || ''", settings[0])

    def test_https_canary_has_only_official_signed_pockets_and_optional_omissions(self):
        sources = subprocess.run(["bash", "-c", 'source "$1"; focused_https_canary_sources',
                                  "test", APT], text=True, capture_output=True, check=True).stdout
        self.assertEqual(sources.split("\n\n"), [
            "Types: deb\nURIs: https://archive.ubuntu.com/ubuntu/\nSuites: noble noble-updates noble-backports\n"
            "Components: main restricted universe multiverse\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg",
            "Types: deb\nURIs: https://security.ubuntu.com/ubuntu/\nSuites: noble-security\n"
            "Components: main restricted universe multiverse\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n",
        ])
        text = APT.read_text()
        self.assertIn('Dir::Etc::sourcelist=$scratch/ubuntu.sources', text)
        self.assertIn('Dir::Etc::sourceparts=$scratch/empty-sourceparts', text)
        self.assertIn("Acquire::https::Verify-Peer=true -o Acquire::https::Verify-Host=true", text)
        self.assertIn("Acquire::https::AllowRedirect=false", text)
        self.assertEqual(re.findall(r"Acquire::IndexTargets::deb::(\S+)::DefaultEnabled=false", text),
                         ["DEP-11", "DEP-11-icons-small", "DEP-11-icons", "DEP-11-icons-hidpi",
                          "DEP-11-icons-large", "DEP-11-icons-large-hidpi"])
        self.assertNotIn("Acquire::By-Hash=", text)

    def test_https_worker_trace_exports_counts_only(self):
        digest = "a" * 64
        base = "https://security.ubuntu.com/ubuntu/dists/noble-security/main/binary-amd64/"
        def debug(direction, status, url):
            return f" {direction} https:{status}%0aURI: {url}%0aPrivate-Token: DO_NOT_LOG%0a"
        trace = "\n".join((
            debug("->", "600 URI Acquire", base + "by-hash/SHA256/" + digest),
            debug("<-", "201 URI Done", base + "by-hash/SHA256/" + digest),
            debug("->", "600 URI Acquire", base + "Packages.xz"),
            debug("->", "600 URI Acquire", base + "Packages.xz?private=DO_NOT_LOG"),
            debug("->", "600 URI Acquire", base.replace("security.ubuntu.com", "else.invalid") + "Packages.xz"),
            debug("->", "600 URI Acquire", base.replace("noble-security", "noble-updates") + "Packages.xz"),
            debug("->", "601 Configuration", base + "Packages.xz"),
            " -> https:",
            "DO_NOT_LOG",
        ))
        r = subprocess.run(["bash", "-c", 'source "$1"; focused_https_canary_counts 2',
                            "test", APT], input=trace, text=True, capture_output=True, check=True)
        self.assertEqual(r.stdout.splitlines(), [
            "MELANIA_QEMU_APT_HTTPS_INDEX attempt=2 source=archive by_hash_requested=0 by_hash_method_done=0 "
            "named_requested=0 named_method_done=0",
            "MELANIA_QEMU_APT_HTTPS_INDEX attempt=2 source=security by_hash_requested=1 by_hash_method_done=1 "
            "named_requested=1 named_method_done=0",
        ])
        self.assertNotIn("DO_NOT_LOG", r.stdout + r.stderr)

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
                # Owned refresh launches the real GTK Settings widgets
                # inside its VM, just like the display-specific fixtures.
                gtk_settings = mode.startswith("--gtk-display") or mode == "--owned-refresh-only"
                extra = (("gdb",) if mode in GDB else
                         ("xwayland", "libgtk-4-1") if mode in XWAYLAND else
                         ("libgtk-4-1", "xvfb", "xauth") if gtk_settings else
                         ("libgtk-4-1", "dbus-daemon", "procps") if mode == "--retained-panel-only" else
                         ("gcc", "libc6-dev", "libpam0g-dev", "acl")
                         if mode in {"--live-lock-auth-only", "--live-lock-graphical-auth-only"} else ())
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
                if mode == "--translated-preview-revert-only":
                    self.assertEqual((boot, runtime, previous), (960, 240, 1200))
                else:
                    groups.add((boot, runtime))
        self.assertIn("--translated-preview-revert-only", ceilings)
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
            unshare = path / "unshare"
            unshare.write_text('#!/bin/bash\nset -eu\n[[ "$1 $2" == "--net --" ]]; shift 2\nexport FAKE_OFFLINE=1\nexec "$@"\n')
            unshare.chmod(0o755)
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
        self.assertEqual(stages, ["1:update", "2:update", "2:plan", "2:--download-only",
                                  "3:update", "3:plan", "3:--download-only", "3:--no-download"])

    def test_update_or_fetch_failure_exhausts_bounded_retries_without_dpkg(self):
        for mode, attempted in [("deny-update", ["update"]), ("deny-download", ["update", "plan", "--download-only"])]:
            code, stages, _ = self.mock_stage(mode)
            self.assertEqual(code, 100)
            self.assertEqual(stages, [f"{n}:{step}" for n in (1, 2, 3) for step in attempted])

    def test_dpkg_failure_does_not_retry(self):
        code, stages, _ = self.mock_stage("dpkg-fails")
        self.assertEqual(code, 31)
        self.assertEqual(stages, ["1:update", "1:plan", "1:--download-only", "1:--no-download"])

    def test_retry_only_restores_complete_archives_matching_new_signed_plan(self):
        for mode in ("carry", "changed-hash", "symlink"):
            with self.subTest(mode=mode):
                code, stages, error = self.mock_stage(mode)
                self.assertEqual(code, 0, error)
                self.assertEqual(stages, ["1:update", "1:plan", "1:--download-only",
                                          "2:update", "2:plan", "2:--download-only", "2:--no-download"])
                self.assertIn("MELANIA_QEMU_APT_PREPARE_RETRY=1/3", error)

    def test_weak_oversized_or_non_repository_plan_never_fetches_or_installs(self):
        for mode in ("weak-hash", "untrusted-url", "oversize"):
            with self.subTest(mode=mode):
                code, stages, error = self.mock_stage(mode)
                self.assertEqual(code, 100, error)
                self.assertIn("Focused APT archive check failed", error)
                self.assertEqual(stages, [f"{n}:{step}" for n in (1, 2, 3) for step in ("update", "plan")])

    def test_transfer_success_cannot_install_unverified_bytes(self):
        code, stages, error = self.mock_stage("corrupt-success")
        self.assertEqual(code, 100, error)
        self.assertIn("complete verified archive set not available", error)
        self.assertNotIn("--no-download", " ".join(stages))
