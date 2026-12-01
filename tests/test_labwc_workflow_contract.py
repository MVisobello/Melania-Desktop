"""Regression: the Labwc/XWayland workflow is executable and unambiguous."""
from pathlib import Path
import re
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
WORKFLOW = (ROOT / ".github/workflows/linux-verify.yml").read_text()


class LabwcWorkflowContract(unittest.TestCase):
    def test_artifacts_are_not_duplicated(self):
        for name in ("melania-labwc-session-evidence",
                     "melania-labwc-binaries-ubuntu26.04-x86_64",
                     "melania-linux-binaries", "compositor-build-log"):
            self.assertEqual(WORKFLOW.count("name: " + name + "\n"), 1, name)
        self.assertNotRegex(WORKFLOW, r"(?m)^ labwc-session-smoke\.log$")

    def test_smoke_script_syntax_and_exact_proofs(self):
        section = WORKFLOW.split(
            "      - name: Test actual Melania desktop on nested labwc (real Wayland)\n", 1
        )[1].split("      - uses:", 1)[0]
        self.assertTrue(section.startswith("        run: |\n"))
        lines = section.splitlines()[1:]
        self.assertTrue(all(line.startswith("          ") for line in lines))
        script = "\n".join(line[10:] for line in lines)
        result = subprocess.run(["bash", "-n"], input=script, text=True,
                                capture_output=True)
        self.assertEqual(result.returncode, 0, result.stderr)
        for marker in ("REAL_TASKBAR_CLOSE", "REAL_PRIVATE_DBUS",
                       "REAL_XWAYLAND_TOPLEVEL", "REAL_XWAYLAND_CLOSE"):
            self.assertIn("grep -q '^MELANIA_LABWC_" + marker +
                          "_PASS=true$' labwc-session-smoke.log", script)
        self.assertIn("xwayland xterm", WORKFLOW)


if __name__ == "__main__":
    unittest.main()
