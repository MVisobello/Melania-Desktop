#!/usr/bin/env python3
"""Explicit root-admin opt-in for the future physical preview, no compositor start.

This creates only a boot-, UID-, seat-, session-, VT- and installed-commit-bound permit.
It does not register a session, touch DRM, change Labwc, or authenticate PAM.
"""
import argparse
import hashlib
import os
import pathlib
import re
import stat
import subprocess

PERMIT_DIR = pathlib.Path('/run/melania-native-physical-preview')
PACKAGE = pathlib.Path('/usr/lib/melania-native-diagnostic')
BOOT = pathlib.Path('/proc/sys/kernel/random/boot_id')
SEAT_RE = re.compile(r'seat[A-Za-z0-9_-]{1,28}\Z')
SESSION_RE = re.compile(r'[A-Za-z0-9][A-Za-z0-9_-]{0,63}\Z')
COMMIT_RE = re.compile(r'[0-9a-f]{40}\n\Z')
BOOT_RE = re.compile(r'[0-9a-f]{8}(?:-[0-9a-f]{4}){3}-[0-9a-f]{12}\n\Z')
PROPERTIES = ('Id', 'Type', 'User', 'Seat', 'Active', 'Remote', 'Class', 'VTNr', 'State')


def check_directory(fd):
    md = os.fstat(fd)
    if not stat.S_ISDIR(md.st_mode) or md.st_uid != 0 or md.st_mode & 0o022:
        raise ValueError('untrusted root-controlled directory')
    return md


def trust_file(md, mode):
    if (not stat.S_ISREG(md.st_mode) or md.st_uid != 0 or md.st_nlink != 1 or
            stat.S_IMODE(md.st_mode) != mode):
        raise ValueError('untrusted installed or permit file')


def open_directory(path):
    fd = os.open(path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW | os.O_CLOEXEC)
    try:
        check_directory(fd)
    except BaseException:
        os.close(fd)
        raise
    return fd


def open_regular(fd, name, mode):
    entry = os.open(name, os.O_RDONLY | os.O_NOFOLLOW | os.O_NONBLOCK | os.O_CLOEXEC, dir_fd=fd)
    try:
        trust_file(os.fstat(entry), mode)
    except BaseException:
        os.close(entry)
        raise
    return entry


def candidate_package_version(commit):
    if not COMMIT_RE.fullmatch(commit + '\n'):
        raise ValueError('invalid candidate package revision')
    names = ('melania-native-diagnostic', 'melania-native-lock-support',
             'melania-packaged-preview-fixture')
    versions = []
    for name in names:
        query = subprocess.run(
            ['/usr/bin/dpkg-query', '-W', '-f=${Status}\\t${Version}\\n', name],
            check=True, stdout=subprocess.PIPE, stderr=subprocess.DEVNULL,
            text=True, timeout=5, env={'PATH':'/usr/bin:/bin', 'LC_ALL':'C'})
        # The format above must contain actual field delimiters, and exactly
        # one installed amd64 package must match each explicit package name.
        status, sep, version = query.stdout.rstrip('\n').partition('\t')
        if not sep or status != 'install ok installed' or not re.fullmatch(
                r'0\.1~vm2\+g' + commit + r'\+physical[1-9][0-9]*', version):
            raise ValueError('physical candidate package set is absent, mixed or not fully installed')
        versions.append(version)
    if len(set(versions)) != 1:
        raise ValueError('physical candidate package versions differ')
    return versions[0]


def installed_commit():
    fd = open_directory(PACKAGE)
    try:
        # Hash the actual pinned installed native executable once per check,
        # not a caller-supplied path or a replaceable filename.
        with os.fdopen(open_regular(fd, 'melania-native', 0o755), 'rb') as binary:
            before_binary = os.fstat(binary.fileno())
            if not 1 <= before_binary.st_size <= 512 * 1024 * 1024:
                raise ValueError('unbounded installed candidate executable')
            h = hashlib.sha256()
            count = 0
            while chunk := binary.read(1024 * 1024):
                count += len(chunk)
                if count > before_binary.st_size:
                    raise ValueError('candidate executable grew during verification')
                h.update(chunk)
            after_binary = os.fstat(binary.fileno())
        if (count != before_binary.st_size or before_binary.st_size != after_binary.st_size
                or before_binary.st_mtime_ns != after_binary.st_mtime_ns
                or before_binary.st_ctime_ns != after_binary.st_ctime_ns):
            raise ValueError('candidate executable changed while hashing')
        entry = open_regular(fd, 'COMMIT', 0o644)
        with os.fdopen(entry, 'rb') as source:
            before = os.fstat(source.fileno())
            data = source.read(42)
            after = os.fstat(source.fileno())
        if (before.st_size != 41 or before.st_size != after.st_size or
                before.st_mtime_ns != after.st_mtime_ns or before.st_ctime_ns != after.st_ctime_ns):
            raise ValueError('installed revision changed while reading')
        commit = data.decode('ascii')
        if not COMMIT_RE.fullmatch(commit):
            raise ValueError('installed package commit is invalid')
        commit = commit[:-1]
        with os.fdopen(open_regular(fd, 'PHYSICAL-CANDIDATE', 0o644), 'rb') as manifest:
            expected = ('commit=' + commit + '\nsha256=' + h.hexdigest() + '\n').encode('ascii')
            if manifest.read(len(expected) + 1) != expected:
                raise ValueError('candidate binary does not match package manifest')
        candidate_package_version(commit)
        current_binary = os.stat('melania-native', dir_fd=fd, follow_symlinks=False)
        trust_file(current_binary, 0o755)
        if (current_binary.st_dev, current_binary.st_ino, current_binary.st_ctime_ns) != (
                before_binary.st_dev, before_binary.st_ino, before_binary.st_ctime_ns):
            raise ValueError('candidate executable replaced during verification')
        return commit
    finally:
        os.close(fd)

def parse_local_session(text):
    fields = {}
    for line in text.splitlines():
        key, sep, value = line.partition('=')
        if not sep or key not in PROPERTIES or key in fields:
            raise ValueError('unexpected logind properties')
        fields[key] = value
    if set(fields) != set(PROPERTIES) or fields['Active'] != 'yes' or fields['Remote'] != 'no' or fields['Class'] != 'user' or fields['State'] != 'active' or fields['Type'] != 'wayland':
        raise ValueError('an active local user login is required')
    if not re.fullmatch(r'[1-9][0-9]*', fields['User']) or not re.fullmatch(r'[1-9][0-9]*', fields['VTNr']):
        raise ValueError('expected non-root UID and local VT')
    uid, vt = int(fields['User']), int(fields['VTNr'])
    if uid >= 2**32-1 or not 1 <= vt <= 63 or not SEAT_RE.fullmatch(fields['Seat']):
        raise ValueError('invalid UID, seat or VT')
    if not SESSION_RE.fullmatch(fields['Id']):
        raise ValueError('invalid active local session ID')
    return uid, fields['Seat'], vt, fields['Id']


def local_session(session):
    if not SESSION_RE.fullmatch(session):
        raise ValueError('invalid explicit logind session id')
    args = ['/usr/bin/loginctl', 'show-session', session, '--no-pager']
    args.extend('--property=' + field for field in PROPERTIES)
    observed = subprocess.run(args, check=True, stdout=subprocess.PIPE,
                              stderr=subprocess.DEVNULL, text=True, timeout=5,
                              env={'PATH':'/usr/bin:/bin', 'LC_ALL':'C'})
    identity = parse_local_session(observed.stdout)
    if identity[3] != session:
        raise ValueError('logind returned a different session ID')
    return identity


def make_permit(identity, boot_text, commit):
    if len(identity) != 4:
        raise ValueError('permit must include the exact authenticated session ID')
    uid, seat, vt, session = identity
    if not isinstance(uid, int) or not 1 <= uid < 2**32-1 or not SEAT_RE.fullmatch(seat):
        raise ValueError('invalid permit identity')
    if not 1 <= vt <= 63 or not SESSION_RE.fullmatch(session) or not BOOT_RE.fullmatch(boot_text) or not COMMIT_RE.fullmatch(commit + '\n'):
        raise ValueError('invalid permit boot or commit')
    return ('melania-native-physical-preview-v2\n'
            f'uid={uid}\nseat={seat}\nsession={session}\nvt={vt}\nboot_id={boot_text[:-1]}\ncommit={commit}\n').encode('ascii')


def check_live_vt(vt):
    if pathlib.Path('/sys/class/tty/tty0/active').read_text() != f'tty{vt}\n':
        raise ValueError('active console changed')


def require_admin():
    if os.getuid() != 0 or os.geteuid() != 0:
        raise ValueError('explicit root administrator action required')


def grant(session):
    require_admin()
    identity = local_session(session)
    check_live_vt(identity[2])
    boot_text = BOOT.read_text()
    commit = installed_commit()
    contents = make_permit(identity, boot_text, commit)
    # This separate admin tool must not be used by a login script.
    created = False
    try:
        PERMIT_DIR.mkdir(mode=0o755)
        created = True
    except FileExistsError:
        pass
    fd = open_directory(PERMIT_DIR)
    temp_name = None
    try:
        if created:
            os.fchmod(fd, 0o755)
        # Verify again before publication. No circular use of a caller env
        # or any existing permit as the basis for admission.
        if local_session(session) != identity or installed_commit() != commit or BOOT.read_text() != boot_text:
            raise ValueError('login, boot or installed revision changed')
        check_live_vt(identity[2])
        # Do not silently replace another administrator's permit.
        try:
            old = open_regular(fd, 'permit', 0o444)
        except FileNotFoundError:
            pass
        else:
            os.close(old)
            raise ValueError('a permit exists; explicitly revoke it before granting another')
        temp_name = '.new-' + os.urandom(16).hex()
        out = os.open(temp_name, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_CLOEXEC, 0o600, dir_fd=fd)
        with os.fdopen(out, 'wb') as stream:
            stream.write(contents)
            stream.flush()
            os.fchmod(stream.fileno(), 0o444)
            os.fsync(stream.fileno())
        if local_session(session) != identity or installed_commit() != commit or BOOT.read_text() != boot_text:
            raise ValueError('login, boot or installed revision changed before publication')
        check_live_vt(identity[2])
        live = os.stat(PERMIT_DIR, follow_symlinks=False)
        pinned = os.fstat(fd)
        if (live.st_dev, live.st_ino) != (pinned.st_dev, pinned.st_ino):
            raise ValueError('permit directory changed before publication')
        # Publish no-overwrite, using only the pinned root directory.
        os.link(temp_name, 'permit', src_dir_fd=fd, dst_dir_fd=fd, follow_symlinks=False)
        os.unlink(temp_name, dir_fd=fd)
        temp_name = None
        os.fsync(fd)
        live = os.stat(PERMIT_DIR, follow_symlinks=False)
        pinned = os.fstat(fd)
        if (live.st_dev, live.st_ino) != (pinned.st_dev, pinned.st_ino):
            raise ValueError('permit directory changed; do not launch')
    finally:
        if temp_name is not None:
            try:
                os.unlink(temp_name, dir_fd=fd)
            except FileNotFoundError:
                pass
        os.close(fd)
    print('Physical preview permit written for this exact active login, VT, boot and installed package. No session started.')


def revoke():
    require_admin()
    try:
        fd = open_directory(PERMIT_DIR)
    except FileNotFoundError:
        print('No permit present.')
        return
    try:
        try:
            entry = open_regular(fd, 'permit', 0o444)
        except FileNotFoundError:
            print('No permit present.')
            return
        os.close(entry)
        os.unlink('permit', dir_fd=fd)
        os.fsync(fd)
    finally:
        os.close(fd)
    print('Physical preview permit removed. No running process was stopped.')


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    command = parser.add_subparsers(dest='operation', required=True)
    grant_parser = command.add_parser('grant')
    grant_parser.add_argument('--session', required=True, help='explicit current local logind session ID')
    command.add_parser('revoke')
    command.add_parser('verify-package', help='read-only verify exact candidate packages; no permit granted')
    args = parser.parse_args()
    try:
        if args.operation == 'grant':
            grant(args.session)
        elif args.operation == 'revoke':
            revoke()
        else:
            print('MELANIA_PHYSICAL_CANDIDATE_PACKAGE_VERIFIED=' + installed_commit())
    except (OSError, ValueError, UnicodeError, subprocess.SubprocessError) as error:
        parser.exit(1, f'permit operation refused: {error}\n')


if __name__ == '__main__':
    main()
