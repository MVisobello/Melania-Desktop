"""Prepare-only installer contracts. No real device, file mount or VM."""
import importlib.util
import os
import pathlib
import re
import subprocess
import tempfile
import unittest
from unittest.mock import patch

ROOT=pathlib.Path(__file__).resolve().parents[1]
SCRIPT=ROOT/"scripts/run-qemu-native-diagnostic-package.sh"
spec=importlib.util.spec_from_file_location("retirement", ROOT/"scripts/qemu-native-runtime-retirement.py")
retirement=importlib.util.module_from_spec(spec)
spec.loader.exec_module(retirement)


class DualPrepare(unittest.TestCase):
    def test_explicit_prepare_only_needs_both_disposable_switches(self):
        for vm,login,wanted in [
            ("","YES_DISPOSABLE_QEMU","Disposable QEMU opt-in required"),
            ("YES_DISPOSABLE_QEMU","no","Nondefault login workload"),
            ("YES_DISPOSABLE_QEMU","YES_DISPOSABLE_QEMU","Usage:"),
        ]:
            env=dict(os.environ,MELANIA_QEMU_NATIVE_VM=vm,MELANIA_QEMU_INSTALLED_NATIVE_LOGIN=login,
                MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD="greetd-dual-prepare")
            for key in ("MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS","MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT"):
                env.pop(key,None)
            run=subprocess.run(["bash",str(SCRIPT)],env=env,capture_output=True,text=True,timeout=5)
            self.assertEqual(run.returncode,78)
            self.assertIn(wanted,run.stderr)

    def test_prepare_sidecar_refuses_forgery_without_altering_stock(self):
        with tempfile.TemporaryDirectory() as temp:
            path=pathlib.Path(temp)/"login-dual-prepare-profile"
            with patch.object(retirement,"PROFILE",path.with_name("login-workload")):
                self.assertIsNone(retirement.verify_prepare_profile(False))
                path.symlink_to(path.with_name("absent"))
                with self.assertRaises(ValueError):
                    retirement.verify_prepare_profile(True)
                path.unlink()
                path.write_bytes(b"greetd-dual-prepare\n")
                path.chmod(0o644)
                with self.assertRaises(ValueError):
                    retirement.verify_prepare_profile(True)
                path.chmod(0o444)
                with self.assertRaises(ValueError):
                    retirement.verify_prepare_profile(False)

    def test_exact_host_marker_order_cannot_claim_scanout(self):
        raw=SCRIPT.read_text()
        match=re.search(r'''if \[\[ "\$dual_prepare" == yes \]\]; then\s+awk '(.*?)' "\$normalized"''',raw,re.S)
        self.assertIsNotNone(match)
        gate=match.group(1)
        boot="MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2"
        paint="MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_SPARES_PREPARED_OFFSCREEN=2"
        idle="MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true"
        restore="MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_CONSUMED=true"
        release="MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_RELEASED=true"
        good=[boot,paint,idle,restore,release]
        for marker,wanted in [(good,0),([boot,idle,restore,release],1),
            ([paint,boot,idle,restore,release],1),([boot,paint,paint,idle,restore,release],1),
            (good+["MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_COMMIT=true"],1), (good[:-1],1)]:
            p=subprocess.run(["awk",gate],input="\n".join(marker)+"\n",text=True,
                capture_output=True,timeout=5)
            self.assertEqual(p.returncode,wanted,p.stderr)
