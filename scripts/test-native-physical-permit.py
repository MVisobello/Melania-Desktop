#!/usr/bin/env python3
"""Exercise the administrator protocol with synthetic local inputs only."""
import importlib.util
import pathlib
import tempfile
import unittest
from unittest.mock import patch

spec = importlib.util.spec_from_file_location('permit', pathlib.Path(__file__).with_name('native-physical-permit.py'))
p = importlib.util.module_from_spec(spec)
spec.loader.exec_module(p)
SESSION = 'Id=c1\nType=wayland\nUser=1000\nSeat=seat0\nActive=yes\nRemote=no\nClass=user\nVTNr=2\nState=active\n'
BOOT = '01234567-89ab-cdef-0123-456789abcdef\n'
COMMIT = '0123456789abcdef0123456789abcdef01234567'


class PermitTest(unittest.TestCase):
    def test_package_set_is_exact_revision(self):
        version = f'0.1~vm2+g{COMMIT}+physical1'
        def result(v, status='install ok installed'):
            class Observation:
                stdout = status + '\t' + v + '\n'
            return Observation()
        with patch.object(p.subprocess, 'run', side_effect=[result(version)]*3):
            self.assertEqual(p.candidate_package_version(COMMIT), version)
        for observations in (
                [result(version), result(version), result(version.replace('physical1','physical2'))],
                [result(version), result('0.1~vm2'), result(version)],
                [result(version), result(version,'install ok unpacked'), result(version)]):
            with patch.object(p.subprocess, 'run', side_effect=observations):
                with self.assertRaises(ValueError):
                    p.candidate_package_version(COMMIT)

    def test_exact_record(self):
        identity = p.parse_local_session(SESSION)
        self.assertEqual(identity, (1000, 'seat0', 2, 'c1'))
        self.assertEqual(p.make_permit(identity, BOOT, COMMIT),
                         b'melania-native-physical-preview-v2\nuid=1000\nseat=seat0\nsession=c1\nvt=2\nboot_id=01234567-89ab-cdef-0123-456789abcdef\ncommit=0123456789abcdef0123456789abcdef01234567\n')

    def test_wrong_session_rejected(self):
        for text in [SESSION.replace('Id=c1','Id=../c1'),SESSION.replace('Type=wayland','Type=x11'),
                     SESSION.replace('Active=yes','Active=no'),SESSION.replace('Remote=no','Remote=yes'),
                     SESSION.replace('User=1000','User=0'),SESSION.replace('Class=user','Class=greeter'),
                     SESSION.replace('State=active','State=closing'),SESSION.replace('Seat=seat0','Seat=../seat0'),
                     SESSION.replace('VTNr=2','VTNr=0'),SESSION+'Seat=seat1\n']:
            with self.assertRaises(ValueError):
                p.parse_local_session(text)

    def test_invalid_identity_boot_and_commit(self):
        for identity, boot, commit in [((0,'seat0',1,'c1'),BOOT,COMMIT),((1,'seat0',0,'c1'),BOOT,COMMIT),
                                      ((1,'seat0',1,'c1'),BOOT.upper(),COMMIT),
                                      ((1,'seat0',1,'c1'),BOOT,COMMIT.upper())]:
            with self.assertRaises(ValueError):
                p.make_permit(identity, boot, commit)

    def test_grant_refuses_misbound_logind_session(self):
        class Observation:
            stdout = SESSION.replace('Id=c1','Id=c2')
        with patch.object(p.subprocess,'run',return_value=Observation()):
            with self.assertRaises(ValueError):
                p.local_session('c1')

    def test_nonroot_cannot_grant_or_revoke(self):
        with patch.object(p.os,'getuid',return_value=1000),patch.object(p.os,'geteuid',return_value=1000):
            with self.assertRaises(ValueError):
                p.grant('c1')
            with self.assertRaises(ValueError):
                p.revoke()

    def test_atomic_grant_and_revoke_with_mocked_root(self):
        with tempfile.TemporaryDirectory() as td:
            root=pathlib.Path(td)
            permit_dir=root/'permitdir'
            boot=root/'bootid'
            boot.write_text(BOOT)
            # Only file ownership is mocked, all no-follow, exclusive creation,
            # exact record, mode, filesystem operations and refusal exercised
            # against the temporary directory, never /run or the real package.
            with patch.object(p,'PERMIT_DIR',permit_dir),patch.object(p,'BOOT',boot), \
                 patch.object(p,'require_admin'),patch.object(p,'local_session',return_value=(1000,'seat0',2,'c1')), \
                 patch.object(p,'check_live_vt'),patch.object(p,'installed_commit',return_value=COMMIT), \
                 patch.object(p,'check_directory'),patch.object(p,'trust_file'):
                p.grant('c1')
                actual=permit_dir/'permit'
                self.assertEqual(actual.read_bytes(),p.make_permit((1000,'seat0',2,'c1'),BOOT,COMMIT))
                self.assertEqual(actual.stat().st_mode & 0o777,0o444)
                with self.assertRaises(ValueError):
                    p.grant('c1')
                p.revoke()
                self.assertFalse(actual.exists())
                actual.symlink_to(boot)
                with self.assertRaises(OSError):
                    p.grant('c1')
                self.assertTrue(actual.is_symlink())
                self.assertEqual(boot.read_text(),BOOT)

    def test_live_session_changed_before_publication(self):
        with tempfile.TemporaryDirectory() as td:
            root=pathlib.Path(td)
            permit_dir=root/'permitdir'
            boot=root/'bootid'
            boot.write_text(BOOT)
            sequence=[(1000,'seat0',2,'c1'),(1000,'seat0',2,'c1'),(1000,'seat0',2,'c2')]
            with patch.object(p,'PERMIT_DIR',permit_dir),patch.object(p,'BOOT',boot), \
                 patch.object(p,'require_admin'),patch.object(p,'local_session',side_effect=sequence), \
                 patch.object(p,'check_live_vt'),patch.object(p,'installed_commit',return_value=COMMIT), \
                 patch.object(p,'check_directory'):
                with self.assertRaises(ValueError):
                    p.grant('c1')
                self.assertEqual(list(permit_dir.iterdir()),[])


if __name__ == '__main__':
    unittest.main()
