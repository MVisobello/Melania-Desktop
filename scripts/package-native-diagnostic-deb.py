#!/usr/bin/env python3
"""Build a sideload-only Melania native diagnostic package, never a login session."""
import argparse
import hashlib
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
PHYSICAL_ENTRY = b"--packaged-session-physical-candidate"
PHYSICAL_LAUNCHER = LAUNCHER.replace(
    "1:--capabilities|",
    "1:--packaged-session-physical-candidate|1:--inspect-native-physical-admission|"
    "1:--inspect-native-physical-renderer|1:--capabilities|", 1
).replace(
    "Usage: melania-native-diagnostic --capabilities",
    "Usage: melania-native-diagnostic --packaged-session-physical-candidate (requires explicit physical permit) | --capabilities",
    1,
)
DEPENDENCIES = ("libc6", "libgcc-s1", "libudev1", "libseat1", "libdrm2", "libgbm1",
                "libinput10", "libegl1", "libgles2", "libwayland-server0",
                "libxkbcommon0")


def write_file(root: Path, relative: str, data: str, mode: int = 0o644) -> None:
    target = root / relative.removeprefix("/")
    target.parent.mkdir(parents=True, exist_ok=True)
    target.write_text(data, encoding="utf-8")
    target.chmod(mode)


def build(binary: Path, version: str, commit: str, output: Path,
          native_portals_config: Path | None = None,
          staged_xwayland_validation: bool = False,
          physical_candidate_validation: bool = False,
          physical_shlib_depends: str | None = None) -> Path:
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

    # A compiled physical entry must never silently become the ordinary
    # diagnostic package. Conversely a normal VM-only binary cannot be
    # relabelled as a hardware validation candidate.
    binary_bytes = binary.read_bytes()
    if (PHYSICAL_ENTRY in binary_bytes) != physical_candidate_validation:
        raise ValueError("Physical candidate binary requires explicit candidate package scope")
    if physical_candidate_validation and (
            not staged_xwayland_validation or native_portals_config is None
            or re.fullmatch(rf"0\.1~vm2\+g{commit}\+physical[1-9][0-9]*", version) is None):
        raise ValueError("Physical candidate requires staged XWayland, native portals and distinct physicalN version")
    if physical_shlib_depends is not None and (
            not physical_candidate_validation
            or not re.fullmatch(r"[a-z0-9][a-z0-9+.:~(), |<>=-]{0,8191}", physical_shlib_depends)):
        raise ValueError("Invalid candidate-only dynamic library dependencies")
    portal_config = None
    runtime_dependencies = DEPENDENCIES
    if native_portals_config is not None:
        portal_config = native_portals_config.read_text(encoding="utf-8")
        expected = ("[preferred]\ndefault=gtk\n"
                    "org.freedesktop.impl.portal.Screenshot=none\n"
                    "org.freedesktop.impl.portal.ScreenCast=none\n"
                    "org.freedesktop.impl.portal.RemoteDesktop=none\n"
                    "org.freedesktop.impl.portal.InputCapture=none\n")
        if portal_config != expected:
            raise ValueError("Unexpected native-only portal configuration")
        runtime_dependencies += ("xdg-desktop-portal", "xdg-desktop-portal-gtk")

    if staged_xwayland_validation:
        # Only the deliberately staged VM binary exposes this entry.
        # Ordinary diagnostic packages must not acquire X11 dependencies.
        if (portal_config is None or
                b"--packaged-session-generic-display-xwayland-preview" not in binary_bytes):
            raise ValueError("Expected the explicit staged XWayland display validation binary")
        runtime_dependencies += ("xwayland", "xterm", "x11-utils")
    if physical_candidate_validation:
        # Keep the existing private root-owned package paths. Require
        # actual installed PAM and managed shell support as dependencies.
        runtime_dependencies += (
            f"melania-native-lock-support (= {version})",
            f"melania-packaged-preview-fixture (= {version})",
            "python3",
        )
        if physical_shlib_depends:
            runtime_dependencies += (physical_shlib_depends,)

    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"{PACKAGE}_{version.replace(':', '%3a')}_amd64.deb"
    with tempfile.TemporaryDirectory(prefix=f".{PACKAGE}-", dir=output) as temp:
        temp_root = Path(temp)
        tree = temp_root / "root"
        write_file(tree, "DEBIAN/control",
                   f"Package: {PACKAGE}\nVersion: {version}\nArchitecture: amd64\n"
                   f"Maintainer: Melania Desktop\nSection: utils\nPriority: optional\n"
                   f"Depends: {', '.join(runtime_dependencies)}\n"
                   + ("Description: Explicitly permitted Melania physical validation candidate\n"
                    " No display-manager registration or default-session changes.\n"
                    if physical_candidate_validation else
                    "Description: Opt-in Melania native compositor diagnostics\n"
                    " No display-manager registration or native login support.\n"))
        if portal_config is not None:
            # Native desktop-specific config only; never modify the fallback,
            # global user environment, or vendor systemd service files.
            write_file(tree, "usr/share/xdg-desktop-portal/melania-native-portals.conf", portal_config)
        write_file(tree, "usr/bin/melania-native-diagnostic",
                   PHYSICAL_LAUNCHER if physical_candidate_validation else LAUNCHER, 0o755)
        write_file(tree, "usr/lib/melania-native-diagnostic/COMMIT", commit + "\n")
        if physical_candidate_validation:
            write_file(tree, "usr/lib/melania-native-diagnostic/PHYSICAL-CANDIDATE",
                       f"commit={commit}\nsha256={hashlib.sha256(binary_bytes).hexdigest()}\n")
            # Deliberately sideload-only. The wrapper waits for an explicit
            # active-session root permit, never grants it or registers a DM.
            sources = Path(__file__).resolve().parent
            write_file(tree, "usr/lib/melania-native-diagnostic/physical-test-session",
                       (sources / "native-physical-candidate-session.sh").read_text(encoding="utf-8"), 0o755)
            write_file(tree, "usr/lib/melania-native-diagnostic/native-physical-permit.py",
                       (sources / "native-physical-permit.py").read_text(encoding="utf-8"), 0o755)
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
    parser.add_argument("--native-portals-config", type=Path,
                        help="Include the native-only portal configuration in an opt-in validation package")
    parser.add_argument("--staged-xwayland-validation", action="store_true",
                        help="Include X11 dependencies only for the explicit staged VM validation package")
    parser.add_argument("--physical-candidate-validation", action="store_true",
                        help="Package a separately gated physical candidate without registering a login session")
    parser.add_argument("--physical-shlib-depends", help="Candidate-only dependencies resolved by dpkg-shlibdeps on the actual executable")
    args = parser.parse_args()
    try:
        print(build(args.binary, args.version, args.commit, args.output, args.native_portals_config,
                    args.staged_xwayland_validation, args.physical_candidate_validation, args.physical_shlib_depends))
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.exit(1, f"{error}\n")


if __name__ == "__main__":
    main()
