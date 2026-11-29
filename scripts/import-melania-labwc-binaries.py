#!/usr/bin/env python3
"""Import a verified CI labwc binary artifact into a fresh matching checkout.

No sudo, no system installation and no replacement of existing build files.
The caller must separately stage and test the session before registration.
"""
from __future__ import annotations

import argparse
import hashlib
from pathlib import Path
import re
import shutil
import stat
import subprocess
import sys

ROOT = Path(__file__).resolve().parents[1]
BINARIES = (
    "melania-panel", "melania-desktop-surface", "melania-files",
    "melania-settings", "melania-notifyd", "melania-sessionctl",
    "melania-autostart", "melania-inputctl", "melania-session-supervisor",
)
EXPECTED = set(BINARIES) | {"COMMIT"}


def regular(path: Path) -> Path:
    if path.is_symlink() or not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError(f"Not a regular artifact file: {path.name}")
    return path


def digest(path: Path) -> str:
    with regular(path).open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def manifest(source: Path) -> dict[str, str]:
    if source.is_symlink() or not source.is_dir():
        raise ValueError("Artifact must be an ordinary extracted directory")
    checksum = regular(source / "SHA256SUMS")
    if checksum.stat().st_size > 8192:
        raise ValueError("Checksum manifest too large")
    result: dict[str, str] = {}
    for line in checksum.read_text(encoding="ascii").splitlines():
        match = re.fullmatch(r"([0-9a-f]{64}) [ *]([A-Za-z0-9_-]+)", line)
        if not match:
            raise ValueError("Malformed checksum line")
        sha, name = match.groups()
        if name not in EXPECTED or name in result:
            raise ValueError("Unexpected or duplicate artifact member")
        result[name] = sha
    if set(result) != EXPECTED:
        raise ValueError("Missing artifact members")
    return result


def import_binaries(source: Path, checkout: Path, expected_commit: str) -> Path:
    if not re.fullmatch(r"[0-9a-f]{40}", expected_commit):
        raise ValueError("Invalid checkout commit")
    checks = manifest(source)
    for name, sha in checks.items():
        if digest(source / name) != sha:
            raise ValueError(f"Checksum mismatch: {name}")
    receipt = regular(source / "COMMIT")
    if receipt.stat().st_size > 41 or receipt.read_text(encoding="ascii").strip() != expected_commit:
        raise ValueError("Artifact commit does not match the checkout")
    for name in BINARIES:
        if regular(source / name).stat().st_size == 0:
            raise ValueError(f"Empty executable: {name}")
        with (source / name).open("rb") as stream:
            if stream.read(4) != b"\x7fELF":
                raise ValueError(f"Not an ELF executable: {name}")
    target = checkout / "target"
    if target.is_symlink():
        raise ValueError("Refusing symlinked target directory")
    target.mkdir(exist_ok=True)
    # The launcher prefers release over debug: do not silently select
    # a different pre-existing build.
    release = target / "release"
    if release.exists() or release.is_symlink():
        raise ValueError("Use a fresh checkout without a release build")
    destination = target / "debug"
    destination.mkdir(mode=0o700, exist_ok=False)
    created = []
    try:
        for name in BINARIES:
            path = destination / name
            with regular(source / name).open("rb") as input_stream, path.open("xb") as output_stream:
                created.append(path)
                shutil.copyfileobj(input_stream, output_stream)
            if digest(path) != checks[name]:
                raise ValueError(f"Copied artifact failed checksum: {name}")
            path.chmod(0o755)
    except BaseException:
        for path in created:
            path.unlink(missing_ok=True)
        destination.rmdir()
        raise
    return destination


def main() -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("artifact", type=Path)
    args = parser.parse_args()
    try:
        import os
        if os.geteuid() == 0:
            raise ValueError("Import as the regular desktop user, not root")
        commit = subprocess.check_output(
            ["git", "-C", str(ROOT), "rev-parse", "HEAD"], text=True, timeout=10).strip()
        dirty = subprocess.check_output(
            ["git", "-C", str(ROOT), "status", "--porcelain", "--untracked-files=no"],
            text=True, timeout=10).strip()
        if dirty:
            raise ValueError("Checkout has tracked modifications; use a clean matching checkout")
        destination = import_binaries(args.artifact.absolute(), ROOT, commit)
        print(f"MELANIA_LABWC_BINARIES_IMPORTED={destination}")
        print("Next: bash scripts/melania-labwc-session --check")
        print("Then: --stage, --nested-test and --check-login before registration")
        print("MELANIA_LABWC_LOGIN_TESTED=false")
        return 0
    except (ValueError, OSError, subprocess.SubprocessError) as error:
        print(f"MELANIA_LABWC_IMPORT_BLOCKED={error}", file=sys.stderr)
        return 78


if __name__ == "__main__":
    raise SystemExit(main())
