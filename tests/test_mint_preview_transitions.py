"""Contract checks for the disposable Mint-targeted Labwc package workflow."""
from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / ".github/workflows/mint22-labwc-deb.yml").read_text()


def shell_step(name):
    step = WORKFLOW.split(f"      - name: {name}\n", 1)[1]
    return "\n".join(
        line[10:] for line in step.split("        run: |\n", 1)[1].split("\n      - ", 1)[0].splitlines()
    )


class MintPreviewTransitions(unittest.TestCase):
    def test_build_uses_exact_first_parent_and_keeps_old_package_out_of_release(self):
        step = shell_step("Build the exact previous package for upgrade and rollback")
        self.assertIn("fetch-depth: 2", WORKFLOW)
        self.assertIn("git rev-parse HEAD^1", step)
        self.assertIn('git worktree add --detach "$baseline" "$previous"', step)
        self.assertIn('--commit "$previous"', step)
        self.assertIn('--output "$RUNNER_TEMP/melania-mint-previous-deb"', step)
        self.assertNotIn("$RUNNER_TEMP/melania-mint-previous-deb", WORKFLOW.split("actions/upload-artifact", 1)[1])

    def test_install_checks_identity_in_both_directions_and_runs_rollback_smoke(self):
        step = shell_step("Test installed preview and verify package transitions")
        previous = step.index('sudo apt-get install -y "$previous_deb"')
        upgrade = step.index('sudo apt-get install -y "$deb"')
        verify_upgrade = step.index('verify_package "$deb" "$(git rev-parse HEAD)"')
        rollback = step.index('sudo apt-get install -y --allow-downgrades "$previous_deb"')
        verify_rollback = step.index('verify_package "$previous_deb" "$previous"', rollback)
        rollback_smoke = step.index('bash "$baseline/scripts/smoke-melania-labwc.sh" --installed-preview', verify_rollback)
        self.assertEqual(
            [previous, upgrade, verify_upgrade, rollback, verify_rollback, rollback_smoke],
            sorted([previous, upgrade, verify_upgrade, rollback, verify_rollback, rollback_smoke]),
        )
        self.assertIn("dpkg --compare-versions", step)
        self.assertIn("/usr/lib/melania-desktop-preview/COMMIT", step)
        self.assertIn("cmp \"$before\" \"$after\"", step)
        for name in (
            "Build the exact previous package for upgrade and rollback",
            "Test installed preview and verify package transitions",
        ):
            result = subprocess.run(["bash", "-n"], input=shell_step(name), text=True, capture_output=True)
            self.assertEqual(result.returncode, 0, result.stderr)
