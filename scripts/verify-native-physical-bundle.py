#!/usr/bin/env python3
"""Verify a freshly built bundle without installing or running package payloads."""
import argparse
import hashlib
import pathlib
import re
import subprocess
import tarfile

NATIVE = 'melania-native-diagnostic'
SHELL = 'melania-packaged-preview-fixture'
LOCK = 'melania-native-lock-support'
NP = 'usr/lib/melania-native-diagnostic/'
SP = 'usr/lib/melania-desktop-preview/'
ALLOWED = {
    NATIVE: {NP+'melania-native': 0o755, NP+'COMMIT': 0o644,
             NP+'PHYSICAL-CANDIDATE':0o644, NP+'physical-test-session':0o755,
             NP+'native-physical-permit.py':0o755, 'usr/bin/melania-native-diagnostic':0o755,
             'usr/share/xdg-desktop-portal/melania-native-portals.conf':0o644},
    SHELL: {SP+'COMMIT':0o644, SP+'target/debug/melania-panel':0o755,
            SP+'target/debug/melania-desktop-surface':0o755,
            SP+'target/debug/melania-settings':0o755,
            SP+'target/melania-labwc-session/lib/libgtk4-layer-shell.so.0':0o644,
            'usr/share/doc/'+SHELL+'/gtk4-layer-shell.LICENSE':0o644,
            'usr/share/doc/'+SHELL+'/stage-native-gtk-layer-shell.py':0o644,
            'usr/share/doc/'+SHELL+'/gtk4-layer-shell-local-change.txt':0o644},
    LOCK: {'usr/libexec/melania/pam-verifier':0o755, 'etc/pam.d/melania-native-lock':0o644},
}
MARKER = b'--packaged-session-physical-candidate'
PAM_FIXTURE = b'MELANIA_PAM_FIXTURE_STAGE='


def field(path, key):
    return subprocess.check_output(['dpkg-deb', '-f', path, key], text=True).strip()


def tar_members(path, control, expected):
    option = '--ctrl-tarfile' if control else '--fsys-tarfile'
    seen = {}
    process = subprocess.Popen(['dpkg-deb', option, path], stdout=subprocess.PIPE)
    try:
        with tarfile.open(fileobj=process.stdout, mode='r|*') as tar:
            for info in tar:
                name = info.name.removeprefix('./').rstrip('/')
                if name in ('', '.'):
                    continue
                if name.startswith('/') or '..' in pathlib.PurePosixPath(name).parts:
                    raise ValueError(f'unsafe package path {name}')
                if info.uid != 0 or info.gid != 0 or info.mode & 0o7022:
                    raise ValueError(f'unsafe package owner/mode {name}')
                if info.isdir():
                    if not any(n.startswith(name + '/') for n in expected):
                        raise ValueError(f'unexpected package directory {name}')
                    continue
                if not info.isfile() or name not in expected or name in seen:
                    raise ValueError(f'unexpected package entry {name}')
                if info.mode != expected[name] or info.size > 512*1024*1024:
                    raise ValueError(f'unexpected package entry mode/size {name}')
                source = tar.extractfile(info)
                if source is None:
                    raise ValueError('missing package payload')
                sha = hashlib.sha256()
                count = 0
                first = b''
                small = bytearray() if info.size <= 1024*1024 else None
                tail = b''
                found_candidate = False
                found_fixture = False
                while chunk := source.read(1024*1024):
                    if count == 0:
                        first = chunk[:20]
                    count += len(chunk)
                    sha.update(chunk)
                    data = tail + chunk
                    found_candidate |= MARKER in data
                    found_fixture |= PAM_FIXTURE in data
                    tail = data[-max(len(MARKER),len(PAM_FIXTURE)):]
                    if small is not None:
                        small.extend(chunk)
                if count != info.size:
                    raise ValueError('truncated package payload')
                seen[name] = (sha.hexdigest(), first, bytes(small) if small is not None else None,
                              found_candidate, found_fixture)
        if process.wait(timeout=10) != 0:
            raise ValueError('package data could not be decoded')
    finally:
        if process.poll() is None:
            process.kill()
            process.wait()
        process.stdout.close()
    if seen.keys() != expected.keys():
        raise ValueError(f'package misses {sorted(expected.keys() - seen.keys())}')
    return seen


def verify(directory, commit, version):
    if not re.fullmatch(r'[0-9a-f]{40}', commit) or not re.fullmatch(
            r'0\.1~vm2\+g' + commit + r'\+physical[1-9][0-9]*', version):
        raise ValueError('candidate revision/version is not exact')
    files = sorted(directory.glob('*.deb'))
    if len(files) != 3:
        raise ValueError('exactly three candidate packages are required')
    packages = {}
    for package in files:
        name = field(package, 'Package')
        if name not in ALLOWED or name in packages or field(package,'Version') != version or field(package,'Architecture') != 'amd64':
            raise ValueError('mixed candidate package set')
        expected_ctrl = {'control':0o644}
        if name == LOCK:
            expected_ctrl['conffiles'] = 0o644
        ctrl = tar_members(package, True, expected_ctrl)
        if name == LOCK and ctrl['conffiles'][2] != b'/etc/pam.d/melania-native-lock\n':
            raise ValueError('unexpected PAM package conffile')
        payload = tar_members(package, False, ALLOWED[name])
        packages[name] = payload
        if not field(package, 'Depends'):
            raise ValueError('candidate lacks dynamic runtime dependencies')
        if name == NATIVE:
            deps = field(package, 'Depends')
            if f'{LOCK} (= {version})' not in deps or f'{SHELL} (= {version})' not in deps:
                raise ValueError('native candidate is not pinned to exact support versions')
    native = packages[NATIVE]
    shell = packages[SHELL]
    lock = packages[LOCK]
    if native[NP+'COMMIT'][2] != (commit+'\n').encode() or shell[SP+'COMMIT'][2] != (commit+'\n').encode():
        raise ValueError('native and shell revision mismatch')
    real = native[NP+'melania-native']
    if real[1][:6] != b'\x7fELF\x02\x01' or real[1][18:20] != b'\x3e\x00' or not real[3]:
        raise ValueError('candidate native executable is not the expected x86-64 ELF entry')
    wanted = ('commit='+commit+'\nsha256='+real[0]+'\n').encode()
    if native[NP+'PHYSICAL-CANDIDATE'][2] != wanted:
        raise ValueError('candidate binary/manifest mismatch')
    helper = lock['usr/libexec/melania/pam-verifier']
    if helper[1][:6] != b'\x7fELF\x02\x01' or helper[1][18:20] != b'\x3e\x00' or helper[4]:
        raise ValueError('candidate lock helper includes disposable-QEMU diagnostics or is not x86-64 ELF')
    for name in ('melania-panel','melania-desktop-surface','melania-settings'):
        if shell[SP+'target/debug/'+name][1][:6] != b'\x7fELF\x02\x01':
            raise ValueError('shell payload is not a real ELF')
    print('MELANIA_PHYSICAL_CANDIDATE_BUNDLE_AUDIT_PASS=true')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('--directory', required=True, type=pathlib.Path)
    parser.add_argument('--commit', required=True)
    parser.add_argument('--version', required=True)
    args = parser.parse_args()
    try:
        verify(args.directory, args.commit, args.version)
    except (OSError, ValueError, tarfile.TarError, subprocess.SubprocessError) as error:
        parser.exit(1, f'candidate bundle audit refused: {error}\n')


if __name__ == '__main__':
    main()
