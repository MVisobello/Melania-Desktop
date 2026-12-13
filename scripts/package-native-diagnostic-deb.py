#!/usr/bin/env python3
"""Build a sideload-only Melania native diagnostic package, never a login session."""
import argparse
import os
from pathlib import Path
import re
import shutil
import stat
import struct
import subprocess
import tempfile

PACKAGE = "melania-native-diagnostic"
NATIVE_PATH = "/usr/lib/melania-native-diagnostic/melania-native"
LAUNCHER = """#!/bin/sh
# Preserve the Rust binary's own QEMU, console and explicit opt-in gates.
case "$#:$*" in
  1:--capabilities|1:--inspect-native-login|1:--inspect-native-shell-bus|1:--experimental-installed-seat|1:--experimental-wayland-seat)
    exec /usr/lib/melania-native-diagnostic/melania-native "$1"
    ;;
  *)
    printf '%s\\n' 'Usage: melania-native-diagnostic --capabilities | --inspect-native-login | --inspect-native-shell-bus | --experimental-wayland-seat' >&2
    exit 64
    ;;
esac
"""
DEPENDENCIES = ("libc6", "libgcc-s1", "libudev1", "libseat1", "libdrm2", "libgbm1",
                "libinput10", "libegl1", "libgles2", "libwayland-server0",
                "libxkbcommon0")


def write_file(root: Path, relative: str, data: str, mode: int = 0o644) -> None:
    target = root / relative.removeprefix("/")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(data, encoding="utf-8")
    target.chmod(mode)


def build(binary: Path, version: str, commit: str, output: Path) -> Path:
    if re.fullmatch(r"[0-9][a-zA-Z0-9.+~:-]*", version) is None:
        raise ValueError("Invalid Debian version")
    subprocess.run(["dpkg", "--validate-version", version], check=True)
    if re.fullmatch(r"[a-f0-9]{40}", commit) is None:
        raise ValueError("Expected the full lowercase Git commit")
    if not binary.is_file() or not (binary.stat().st_mode & stat.S_IXUSR):
        raise ValueError("Expected an executable x86-64 Linux ELF")
    with binary.open("rb") as stream:
        elf = stream.read(20)
    if (len(elf) != 20 or elf[:6] != b"\x7fELF\x02\x01" or
            struct.unpack_from("<H", elf, 18)[0] != 62):
        raise ValueError("Expected an executable x86-64 Linux ELF")

    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"{PACKAGE}_{version.replace(':', '%3a')}_amd64.deb"
    with tempfile.TemporaryDirectory(prefix=f".{PACKAGE}-", dir=output) as temp:
        temp_root = Path(temp)
        tree = temp_root / "root"
        write_file(tree, "DEBIAN/control",
                   f"Package: {PACKAGE}\nVersion: {version}\nArchitecture: amd64\n"
                   f"Maintainer: Melania Desktop\nSection: utils\nPriority: optional\n"
                   f"Depends: {', '.join(DEPENDENCIES)}\n"
                   "Description: Opt-in Melania native compositor diagnostics\n"
                   " No display-manager registration or native login support.\n")
        write_file(tree, "usr/bin/melania-native-diagnostic", LAUNCHER, 0o755)
        write_file(tree, "usr/lib/melania-native-diagnostic/COMMIT", commit + "\n")
        installed_binary = tree / NATIVE_PATH.removeprefix("/")
        shutil.copyfile(binary, installed_binary)
        installed_binary.chmod(0o755)
        pending = temp_root / "package.deb"
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", tree, pending],
                       check=True)
        os.replace(pending, archive)
    return archive


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--binary", required=True, type=Path)
    parser.add_argument("--version", required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--output", required=True, type=Path)
    args = parser.parse_args()
    try:
        print(build(args.binary, args.version, args.commit, args.output))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
