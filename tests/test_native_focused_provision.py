"""A disposable CI guest never starts the compositor after missing prerequisites."""
import os
from pathlib import Path
import subprocess
import tempfile
import unittest

ROOT=Path(__file__).resolve().parents[1]
SCRIPT=ROOT/"scripts/provision-qemu-focused-guest.sh"


class FocusedProvisionTest(unittest.TestCase):
    def run_provision(self, mode, *packages):
        with tempfile.TemporaryDirectory() as work:
            root=Path(work)
            programs={
                "apt-get": """#!/usr/bin/env bash
case " $* " in
    *" update "*)
        previous=$(cat "$COUNT" 2>/dev/null || echo 0)
        printf '%s' "$((previous+1))" > "$COUNT"
        ;;
    *" install "*)
        [[ "$MODE" != broken && ! ( "$MODE" == retry && "$(cat "$COUNT")" == 1 ) ]] &&
        [[ "$MODE" != repair || -f "$COUNT.repaired" ]]
        exit $?
        ;;
esac
""",
                "dpkg": """#!/usr/bin/env bash
if [[ "$MODE" == repair ]]; then
    case "$1" in
        --audit) [[ -f "$COUNT.repaired" ]] || echo "incomplete fixture" ;;
        --configure) touch "$COUNT.repaired" ;;
    esac
fi
""",
                "dpkg-query": """#!/usr/bin/env bash
if [[ "$MODE" == missing ]]; then printf '%s' unpacked; else printf '%s' installed; fi
""",
                "sleep": "#!/bin/sh\nexit 0\n",
            }
            for name, code in programs.items():
                target=root/name
                target.write_text(code)
                target.chmod(0o700)
            env=dict(os.environ,PATH=f"{root}:{os.environ['PATH']}",MODE=mode,COUNT=str(root/"count"))
            result=subprocess.run(["bash",str(SCRIPT),*packages],env=env,capture_output=True,text=True,timeout=10)
            count=(root/"count").read_text() if (root/"count").exists() else "0"
            return result,count

    def test_transient_package_failure_retries_before_ready(self):
        result,count=self.run_provision("retry","seatd","libegl1")
        self.assertEqual((result.returncode,count),(0,"2"))
        self.assertIn("PROVISION_REJECTED=1 phase=install",result.stderr)
        self.assertIn("PROVISION_READY=2",result.stdout)

    def test_incomplete_transaction_finishes_before_apt_retry(self):
        result,count=self.run_provision("repair","seatd")
        self.assertEqual((result.returncode,count),(0,"2"))
        self.assertIn("PROVISION_DPKG_RECOVERY=true",result.stdout)
        self.assertIn("PROVISION_READY=2",result.stdout)
        self.assertIn("incomplete fixture",result.stderr)

    def test_failed_or_unpacked_package_never_passes(self):
        for mode, phase in (("broken","install"),("missing","verify")):
            with self.subTest(mode=mode):
                result,count=self.run_provision(mode,"seatd")
                self.assertEqual((result.returncode,count),(1,"2"))
                self.assertIn(f"PROVISION_REJECTED=2 phase={phase}",result.stderr)
                self.assertIn("MELANIA_QEMU_NATIVE_FAIL=focused_guest_provisioning",result.stderr)
                self.assertNotIn("PROVISION_READY",result.stdout)

    def test_does_not_run_on_arguments_that_look_like_apt_options(self):
        result,count=self.run_provision("retry","-o")
        self.assertEqual((result.returncode,count),(64,"0"))

    def test_seed_reports_exit_and_never_uses_cloud_init_implicit_install(self):
        host=(ROOT/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        self.assertNotIn("\npackages:",host)
        self.assertIn("bash /usr/local/sbin/provision-qemu-focused-guest.sh seatd",host)
        self.assertIn('if [ "\\$code" -ne 0 ]; then echo "MELANIA_QEMU_NATIVE_GUEST_EXIT=\\$code"',host)
