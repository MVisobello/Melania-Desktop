"""Private temporary directory only, no real PAM installation or invocation."""
import os
from pathlib import Path
import tempfile
import unittest

from test_qemu_native_terminal_root_witness import script

preinstall=script("qemu-native-protected-pam-preinstall")
ELF=b"\x7fELF\x02\x01\x01"+bytes(11)+b"\x3e\x00"+bytes(44)


class PrivatePAMInstall(unittest.TestCase):
    def setUp(self):
        loc=tempfile.TemporaryDirectory()
        self.addCleanup(loc.cleanup)
        root=Path(loc.name)
        self.helper=root/"helper"
        self.policy=root/"policy"
        for directory in (self.helper,self.policy):
            directory.mkdir()
        self.h=preinstall.rooted_dir(self.helper,uid=os.getuid())
        self.p=preinstall.rooted_dir(self.policy,uid=os.getuid())
        self.addCleanup(os.close,self.h)
        self.addCleanup(os.close,self.p)

    def test_exact_bytes_and_no_setuid_or_distro_service_changes(self):
        preinstall.install_pair(self.h,self.p,ELF)
        helper=self.helper/"pam-verifier"
        policy=self.policy/"melania-native-lock"
        self.assertEqual(helper.read_bytes(),ELF)
        self.assertEqual(helper.stat().st_mode&0o7777,0o755)
        self.assertEqual(policy.read_bytes(),b"auth requisite pam_unix.so\naccount requisite pam_unix.so\n")
        self.assertEqual(policy.stat().st_mode&0o7777,0o644)
        with self.assertRaises(FileExistsError):
            preinstall.install_pair(self.h,self.p,ELF)
        self.assertEqual(list(self.policy.iterdir()),[policy])

    def test_symlink_or_existing_policy_stays_untouched(self):
        old=self.policy/"melania-native-lock"
        old.symlink_to("missing")
        with self.assertRaises(FileExistsError):
            preinstall.install_pair(self.h,self.p,ELF)
        self.assertTrue(old.is_symlink())
        self.assertEqual(list(self.helper.iterdir()),[])

    def test_wrong_abi_never_writes(self):
        with self.assertRaises(ValueError):
            preinstall.install_pair(self.h,self.p,ELF[:18]+b"\x03\x00"+ELF[20:])
        self.assertEqual(list(self.helper.iterdir()),[])
        self.assertEqual(list(self.policy.iterdir()),[])
