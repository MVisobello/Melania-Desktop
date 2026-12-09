"""Disposable dual Greetd contract only; no compositor or VM launched."""
import contextlib
import importlib.util
import io
import os
import pathlib
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT=pathlib.Path(__file__).resolve().parents[1]
SCRIPT=ROOT/"scripts/run-qemu-native-diagnostic-package.sh"
spec=importlib.util.spec_from_file_location("retirement",ROOT/"scripts/qemu-native-runtime-retirement.py")
retirement=importlib.util.module_from_spec(spec)
spec.loader.exec_module(retirement)


class DualProfile(unittest.TestCase):
    def test_explicit_dual_mode_requires_both_disposable_selectors(self):
        for opt,mode,expected in [("", "YES_DISPOSABLE_QEMU","Disposable QEMU opt-in required"),
                                 ("YES_DISPOSABLE_QEMU","no","Nondefault login workload"),
                                 ("YES_DISPOSABLE_QEMU","YES_DISPOSABLE_QEMU","Usage: ")]:
            env=dict(os.environ,MELANIA_QEMU_NATIVE_VM=opt,MELANIA_QEMU_INSTALLED_NATIVE_LOGIN=mode,
                     MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD="greetd-dual-admission")
            for key in ("MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS","MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT"):
                env.pop(key,None)
            run=subprocess.run(["bash",str(SCRIPT)],env=env,capture_output=True,text=True,timeout=5)
            self.assertEqual(run.returncode,78)
            self.assertIn(expected,run.stderr)

    def test_root_target_pairs_exact_pid_and_session_and_ignores_guest_umask(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(retirement,"BASE",pathlib.Path(tmp)):
            old=os.umask(0o077)
            try:
                with contextlib.redirect_stdout(io.StringIO()) as out:
                    retirement.publish_dual_shutdown("s42",8192)
            finally:
                os.umask(old)
            f=pathlib.Path(tmp)/"greetd-dual-shutdown"
            self.assertEqual(f.read_bytes(),b"s42 8192\n")
            self.assertEqual(f.stat().st_mode & 0o777, 0o444)
            self.assertIn("MELANIA_QEMU_DM_GREETD_DUAL_ROOT_SHUTDOWN=s42 pid=8192",out.getvalue())
            self.assertFalse((pathlib.Path(tmp)/"greetd-dual-shutdown.pending").exists())
            (pathlib.Path(tmp)/"greetd-dual-shutdown.pending").symlink_to(f)
            with self.assertRaises(FileExistsError):
                retirement.publish_dual_shutdown("foreign",5)
            self.assertEqual(f.read_bytes(),b"s42 8192\n")

    def test_absent_dual_profile_leaves_known_admission_unchanged(self):
        with tempfile.TemporaryDirectory() as tmp, patch.object(retirement,"PROFILE",pathlib.Path(tmp)/"login-workload"):
            self.assertFalse(retirement.dual_profile())
            (pathlib.Path(tmp)/"login-dual-profile").symlink_to(pathlib.Path(tmp)/"forged")
            with self.assertRaises(ValueError):
                retirement.dual_profile()


    def test_host_evidence_order_rejects_mixed_stale_or_missing_markers(self):
        script=SCRIPT.read_text()
        match=re.search(r"""awk -v dual="\$dual_admission" '(.*?)' "\$normalized" """.strip(),script,re.S)
        self.assertIsNotNone(match)
        exact=match.group(1)
        prefix="MELANIA_QEMU_DM_"
        start=["ROOT_RUNTIME_PINNED=x","ADMISSION_GET_SESSION_BY_PID=x","ADMISSION_ONLY_LOCK_NOT_STARTED=true"]
        tail=["ROOT_RUNTIME_RETIRED=x","ROOT_NATIVE_SESSION_GONE=x"]
        clean="GREETD_DUAL_ROOT_SHUTDOWN=x"
        dual="GREETD_DUAL_THEN_LABWC_PASS=true"
        stock="RUNTIME_INCOMPLETE_THEN_LABWC_PASS=true"
        for mode, markers, expected in [
            ("no",start+tail+[stock],0),("yes",start+[clean]+tail+[dual],0),
            ("yes",start+tail+[dual],1),("yes",start+[clean,clean]+tail+[dual],1),
            ("yes",start[:2]+[clean]+start[2:]+tail+[dual],1),
            ("yes",start+[clean]+tail+[stock],1),("no",start+[clean]+tail+[stock],1),
        ]:
            with self.subTest(mode=mode,markers=markers):
                proc=subprocess.run(["awk","-v",f"dual={mode}",exact],
                    input="".join(prefix+x+"\n" for x in markers),
                    capture_output=True,text=True,timeout=5)
                self.assertEqual(proc.returncode,expected,proc.stderr)
