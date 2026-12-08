"""Contract checks for the non-installing AMD64 hardware preflight kit."""
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / ".github/workflows/native-physical-preflight-kit.yml").read_text()


class NativePhysicalKit(unittest.TestCase):
    def test_artifact_has_an_exact_source_and_runtime_validation(self):
        for required in ("container: debian:bookworm", "runs-on: ubuntu-24.04",
                         'git -c safe.directory="$GITHUB_WORKSPACE"', "rev-parse HEAD > kit/COMMIT",
                         'test "$(cat kit/COMMIT)" = "$GITHUB_SHA"', "sha256sum -c SHA256SUMS",
                         'test "$(cat COMMIT)" = "$GITHUB_SHA"',
                         "NATIVE_SESSION_READY=false", "PHYSICAL_PREFLIGHT_KIT_RUNTIME_ONLY_PASS"):
            self.assertIn(required, WORKFLOW)

    def test_no_session_launch_and_no_report_in_ci(self):
        for forbidden in ("--experimental-wayland-seat", "--experimental-gbm-kms-scanout",
                          "chvt ", "wayland-sessions/", "systemctl suspend", "git config --global"):
            self.assertNotIn(forbidden, WORKFLOW)
        self.assertIn("scripts/melania-native-physical-preflight.sh </dev/null", WORKFLOW)
        self.assertIn('test "$code" -eq 78', WORKFLOW)
        self.assertIn('test ! -e "$RUNNER_TEMP/should-not-exist"', WORKFLOW)
        for block in WORKFLOW.split("        run: |\n")[1:]:
            run = "\n".join(line[10:] for line in block.split("\n      - ", 1)[0].splitlines())
            result = subprocess.run(["bash", "-n"], input=run, text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
