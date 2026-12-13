#!/usr/bin/env python3
"""Credential material for the disposable graphical PAM proof.

The host-only file remains outside every VM disk and report. The guest
provisioner receives only the bounded SHA-512 crypt entry, not that file.
Neither command output, exceptions nor QMP transcripts may contain secrets.
"""
import argparse
import os
from pathlib import Path
import re
import secrets
import stat
import subprocess
import sys


PASSWORD = re.compile(rb"[0-9a-f]{24}")
SHADOW_ENTRY = re.compile(rb"\$6\$[./0-9A-Za-z]{8,16}\$[./0-9A-Za-z]{86}\n")


def validate_shadow_entry(value):
    if not SHADOW_ENTRY.fullmatch(value):
        raise ValueError("invalid disposable shadow entry")
    return value


def private_parent(directory):
    attrs = directory.lstat()
    if (not stat.S_ISDIR(attrs.st_mode) or attrs.st_uid != os.getuid()
            or stat.S_IMODE(attrs.st_mode) != 0o700):
        raise ValueError("disposable credential directory must be private")


def write_private(path, value):
    fd = os.open(path, os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW | os.O_WRONLY, 0o600)
    with os.fdopen(fd, "wb") as stream:
        stream.write(value)


def prepare(directory):
    private_parent(directory)
    secret = secrets.token_hex(12).encode("ascii")
    result = subprocess.run(
        ["/usr/bin/openssl", "passwd", "-6", "-stdin"],
        input=secret + b"\n", stdout=subprocess.PIPE,
        stderr=subprocess.DEVNULL, check=True, timeout=5,
    )
    shadow_entry = validate_shadow_entry(result.stdout)
    host = directory / "host-only-credential"
    shadow = directory / "guest-shadow-entry"
    # O_EXCL means even a prior fixture or substituted path is never reused.
    write_private(host, secret)
    try:
        write_private(shadow, shadow_entry)
    except OSError:
        host.unlink()
        raise


def take_host_credential(directory):
    """Consume only from the host observer after QMP is ready to type."""
    private_parent(directory)
    host = directory / "host-only-credential"
    fd = os.open(host, os.O_NOFOLLOW | os.O_NONBLOCK | os.O_RDONLY)
    with os.fdopen(fd, "rb") as stream:
        attrs = os.fstat(stream.fileno())
        if (not stat.S_ISREG(attrs.st_mode) or attrs.st_uid != os.getuid()
                or attrs.st_nlink != 1 or stat.S_IMODE(attrs.st_mode) != 0o600):
            raise ValueError("not a private disposable credential file")
        host.unlink()
        secret = stream.read(25)
    if not PASSWORD.fullmatch(secret):
        raise ValueError("invalid disposable credential")
    return secret


def read_installed_guest_credential(phase):
    """Read one bounded record from the private installed-VM phase socket.

    The guest's disposable login is also used for the keyboard-based lock
    test. Never place the record in the ISO, artifacts, output or errors.
    """
    import time
    frame = bytearray(25)
    end = time.monotonic() + 8
    original_timeout = phase.gettimeout()
    try:
        offset = 0
        while offset < len(frame):
            remaining = end - time.monotonic()
            if remaining <= 0:
                raise TimeoutError
            phase.settimeout(remaining)
            count = phase.recv_into(memoryview(frame)[offset:], len(frame) - offset)
            if not count:
                raise ValueError
            offset += count
        if frame[-1] != 10 or not PASSWORD.fullmatch(memoryview(frame)[:-1]):
            raise ValueError
        return bytes(memoryview(frame)[:-1])
    except (OSError, ValueError):
        raise RuntimeError("invalid private installed-VM credential record") from None
    finally:
        frame[:] = bytes(len(frame))
        phase.settimeout(original_timeout)


def wrong_for(secret):
    if not PASSWORD.fullmatch(secret):
        raise ValueError("invalid disposable credential")
    return (b"1" if secret[:1] == b"0" else b"0") + secret[1:]


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--prepare", type=Path, required=True)
    parsed = parser.parse_args()
    try:
        prepare(parsed.prepare)
    except (OSError, ValueError, subprocess.SubprocessError):
        print("Could not prepare private graphical QEMU credential", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
