#!/usr/bin/env python3
"""Exercise full bundle audit against tiny synthetic Debian archives only."""
import importlib.util
import pathlib
import struct
import subprocess
import tempfile
import unittest


def module(name, filename):
    spec = importlib.util.spec_from_file_location(name, pathlib.Path(__file__).with_name(filename))
    result = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(result)
    return result


audit = module('audit', 'verify-native-physical-bundle.py')
packager = module('packager', 'package-native-diagnostic-deb.py')
COMMIT = 'b'*40
VERSION = '0.1~vm2+g'+COMMIT+'+physical1'
PORTALS = ('[preferred]\ndefault=gtk\n'
           'org.freedesktop.impl.portal.Screenshot=none\n'
           'org.freedesktop.impl.portal.ScreenCast=none\n'
           'org.freedesktop.impl.portal.RemoteDesktop=none\n'
           'org.freedesktop.impl.portal.InputCapture=none\n')


def elf(extra=b''):
    hdr = bytearray(20)
    hdr[:6]=b'\x7fELF\x02\x01'
    struct.pack_into('<H', hdr, 18, 62)
    return bytes(hdr)+extra


def put(root, path, data, mode):
    target=root/path
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_bytes(data)
    target.chmod(mode)


class BundleAudit(unittest.TestCase):
    def setUp(self):
        self.temp=tempfile.TemporaryDirectory()
        self.root=pathlib.Path(self.temp.name)
        self.out=self.root/'out'
        self.out.mkdir()
        native=self.root/'native'
        native.write_bytes(elf(audit.MARKER+b'\x00--packaged-session-generic-display-xwayland-preview'))
        native.chmod(0o755)
        portal=self.root/'portals.conf'
        portal.write_text(PORTALS)
        packager.build(native, VERSION, COMMIT, self.out, portal, True, True, 'libc6 (>= 2.34)')

    def tearDown(self):
        self.temp.cleanup()

    def support(self, name, version=VERSION, add_path=None, inject_fixture=False):
        root=self.root/name
        root.mkdir()
        control=(f'Package: {name}\nVersion: {version}\nArchitecture: amd64\n'
                 'Maintainer: Test\nDepends: libc6\nDescription: Synthetic audit fixture\n').encode()
        put(root,'DEBIAN/control',control,0o644)
        if name == audit.LOCK:
            put(root,'DEBIAN/conffiles',b'/etc/pam.d/melania-native-lock\n',0o644)
        for path,mode in audit.ALLOWED[name].items():
            data = (COMMIT+'\n').encode() if path.endswith('/COMMIT') else b'synthetic'
            if mode == 0o755:
                data=elf(audit.PAM_FIXTURE if inject_fixture else b'')
            put(root,path,data,mode)
        if add_path:
            put(root,add_path,b'unexpected',0o644)
        subprocess.run(['dpkg-deb','--root-owner-group','--build',root,self.out/(name+'.deb')],check=True,
                       stdout=subprocess.DEVNULL)

    def test_exact_package_set(self):
        self.support(audit.SHELL)
        self.support(audit.LOCK)
        audit.verify(self.out, COMMIT, VERSION)

    def test_mixed_version_refused(self):
        self.support(audit.SHELL, VERSION.replace('physical1','physical2'))
        self.support(audit.LOCK)
        with self.assertRaises(ValueError):
            audit.verify(self.out, COMMIT, VERSION)

    def test_session_registration_refused(self):
        self.support(audit.SHELL, add_path='usr/share/wayland-sessions/unsafe.desktop')
        self.support(audit.LOCK)
        with self.assertRaises(ValueError):
            audit.verify(self.out, COMMIT, VERSION)

    def test_fixture_pam_refused(self):
        self.support(audit.SHELL)
        self.support(audit.LOCK, inject_fixture=True)
        with self.assertRaises(ValueError):
            audit.verify(self.out, COMMIT, VERSION)


if __name__ == '__main__':
    unittest.main()
