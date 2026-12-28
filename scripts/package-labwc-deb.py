#!/usr/bin/env python3
"""Build a dpkg-owned, nested-only labwc development preview on Ubuntu 26.04."""
from __future__ import annotations

import argparse
import importlib.util
import os
from pathlib import Path
import re
import shutil
import subprocess
import tempfile

ROOT = Path(__file__).resolve().parents[1]
PREFIX = Path("/usr/lib/melania-desktop-preview")
PACKAGE = "melania-desktop-preview"
BINARIES = ("melania-panel", "melania-desktop-surface", "melania-files",
            "melania-settings", "melania-notifyd", "melania-notifyctl", "melania-sessionctl",
            "melania-autostart", "melania-inputctl", "melania-session-supervisor")
SCRIPTS = ("melania-labwc-session", "melania-labwc-control.py",
           "melania-labwc-hotkey", "melania-labwc-supervisor",
           "stage-melania-labwc-session.py")
ASSETS = ("integration/labwc", "branding",
          "melania-panel/assets", "melania-desktop-surface/assets")
OPTIONAL = ("dist/melania-icon-themes",)


def copy_file(source: Path, dest: Path, mode: int = 0o644) -> None:
    if source.is_symlink() or not source.is_file():
        raise ValueError(f"Missing or linked package input: {source}")
    dest.parent.mkdir(parents=True, exist_ok=True)
    shutil.copyfile(source, dest)
    dest.chmod(mode)


def copy_tree(source: Path, dest: Path) -> None:
    if source.is_symlink() or not source.is_dir():
        raise ValueError(f"Invalid asset directory: {source}")
    for path in sorted(source.rglob("*")):
        if path.is_symlink():
            raise ValueError(f"Linked package asset: {path}")
        target = dest / path.relative_to(source)
        if path.is_dir():
            target.mkdir(parents=True, exist_ok=True)
        else:
            copy_file(path, target)


def dependencies(binaries: Path, work: Path, private_lib: Path | None = None) -> str:
    # Let Debian's symbols/shlibs machinery derive actual versioned ELF
    # dependencies against the build distribution, instead of guessing ABI.
    debian = work / "debian"
    debian.mkdir()
    (debian / "control").write_text(
        "Source: melania-desktop-preview\nSection: x11\nPriority: optional\n"
        "Maintainer: Melania Desktop contributors <maintainers@example.invalid>\n\n"
        "Package: melania-desktop-preview\nArchitecture: amd64\n"
        "Description: Melania desktop nested preview\n")
    flags = []
    inputs = [binaries / n for n in BINARIES]
    if private_lib is not None:
        # A local shlibs mapping identifies the bundled SONAME as our own
        # package, excluded from Depends; inspect the library itself as well.
        (debian / "shlibs.local").write_text("libgtk4-layer-shell 0 melania-desktop-preview\n")
        flags = ["-l" + str(private_lib.parent), "-x" + PACKAGE]
        inputs.append(private_lib)
    output = subprocess.check_output(
        ["dpkg-shlibdeps", "-O", *flags, *["-e" + str(p) for p in inputs]],
        cwd=work, text=True, timeout=120)
    line = next((x for x in output.splitlines() if x.startswith("shlibs:Depends=")), "")
    if not line:
        raise ValueError("dpkg-shlibdeps did not produce runtime dependencies")
    result = line.split("=", 1)[1]
    if private_lib is not None and ("libgtk4-layer-shell0" in result or PACKAGE in result):
        raise ValueError("Private library leaked into external package dependencies")
    return result + ", labwc, wlrctl, xwayland, python3, dbus, dbus-x11"


def preview_version(commit: str, mint: bool) -> str:
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("Exact source commit is required")
    timestamp = subprocess.check_output(
        ["git", "-C", str(ROOT), "show", "-s", "--format=%ct", commit],
        text=True, timeout=10).strip()
    if not re.fullmatch(r"[0-9]{1,12}", timestamp):
        raise ValueError("Invalid source commit timestamp")
    return "1.0~alpha0+rev" + timestamp.zfill(12) + ".git" + commit[:12] + ("~mint22" if mint else "")


def build(bin_dir: Path, output: Path, commit: str, *, gtk_layer_shell_lib: Path | None = None, gtk_layer_shell_license: Path | None = None) -> Path:
    if not re.fullmatch(r"[a-f0-9]{40}", commit):
        raise ValueError("Exact source commit is required")
    if subprocess.check_output(["dpkg", "--print-architecture"], text=True).strip() != "amd64":
        raise ValueError("Only amd64 preview is supported")
    if (gtk_layer_shell_lib is None) != (gtk_layer_shell_license is None):
        raise ValueError("Private layer-shell requires its upstream license")
    # A hash is not an ordered Debian version. Use the UTC commit timestamp
    # before the hash, and a new revision prefix that sorts after legacy git.
    version = preview_version(commit, gtk_layer_shell_lib is not None)
    output = output.absolute()
    output.mkdir(parents=True, exist_ok=True)
    archive = output / f"{PACKAGE}_{version}_amd64.deb"
    if archive.exists() or archive.is_symlink():
        raise FileExistsError(archive)
    with tempfile.TemporaryDirectory(prefix="melania-deb-") as directory:
        work = Path(directory)
        pkg = work / "package"
        prefix = pkg / PREFIX.relative_to("/")
        target = prefix / "target/debug"
        for name in BINARIES:
            source = bin_dir / name
            if not os.access(source, os.X_OK):
                raise ValueError(f"Non-executable binary: {source}")
            with source.open("rb") as stream:
                if stream.read(4) != b"\x7fELF":
                    raise ValueError(f"Non-ELF binary: {source}")
            copy_file(source, target / name, 0o755)
        for name in SCRIPTS:
            copy_file(ROOT / "scripts" / name, prefix / "scripts" / name, 0o755)
        for relative in ASSETS:
            copy_tree(ROOT / relative, prefix / relative)
        for relative in OPTIONAL:
            if (ROOT / relative).exists():
                copy_tree(ROOT / relative, prefix / relative)
        # Generate original artwork directly inside the package, not from an
        # untrusted prebuilt tree. Only this generator emits relative aliases.
        subprocess.run(["python3", str(ROOT / "tools/build_melania_fluent_themes.py"),
                        "--output", str(prefix / "dist/melania-fluent-icons")], check=True)
        # Generate the same validated staging data, but with FINAL installed
        # absolute paths. The package owns the read-only staging files.
        spec = importlib.util.spec_from_file_location(
            "melania_stage", ROOT / "scripts/stage-melania-labwc-session.py")
        stage = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(stage)
        stage.ROOT = PREFIX
        stage.STAGE = PREFIX / "target/melania-labwc-session"
        for path, content in stage.entries(PREFIX / "target/debug").items():
            # Never package a display-manager entry in this nested preview.
            if path.parent.name == "wayland-sessions":
                continue
            destination = pkg / path.relative_to("/")
            destination.parent.mkdir(parents=True, exist_ok=True)
            destination.write_text(content, encoding="utf-8")
        # --nested-test currently verifies the private staged session entry,
        # too. Keep it private; do NOT install it under /usr/share.
        for path, content in stage.entries(PREFIX / "target/debug").items():
            if path.parent.name == "wayland-sessions":
                destination = pkg / path.relative_to("/")
                destination.parent.mkdir(parents=True, exist_ok=True)
                destination.write_text(content, encoding="utf-8")
        private_lib = None
        if gtk_layer_shell_lib is not None:
            with gtk_layer_shell_lib.open("rb") as stream:
                if stream.read(4) != b"\x7fELF":
                    raise ValueError("Private layer-shell must be ELF")
            private_lib = prefix / "target/melania-labwc-session/lib/libgtk4-layer-shell.so.0"
            copy_file(gtk_layer_shell_lib, private_lib)
            copy_file(gtk_layer_shell_license, pkg / "usr/share/doc/melania-desktop-preview/gtk4-layer-shell.LICENSE")
        launcher = pkg / "usr/bin/melania-desktop-preview"
        launcher.parent.mkdir(parents=True)
        launcher.write_text(
            "#!/bin/sh\n"
            "exec /usr/lib/melania-desktop-preview/scripts/melania-labwc-session --nested-test\n",
            encoding="utf-8")
        launcher.chmod(0o755)
        desktop = pkg / "usr/share/applications/org.melaniadesktop.LabwcPreview.desktop"
        desktop.parent.mkdir(parents=True)
        desktop.write_text(
            "[Desktop Entry]\nType=Application\nName=Melania Desktop (Preview)\n"
            "Comment=Nested Wayland development preview\n"
            "Exec=/usr/bin/melania-desktop-preview\n"
            "Icon=org.melaniadesktop.LabwcPreview\nCategories=System;\nTerminal=false\n")
        copy_file(ROOT / "branding/Melania/scalable/apps/melania.svg",
                  pkg / "usr/share/icons/hicolor/scalable/apps/org.melaniadesktop.LabwcPreview.svg")
        (prefix / "COMMIT").write_text(commit + "\n")
        control = pkg / "DEBIAN/control"
        control.parent.mkdir()
        control.write_text(
            f"Package: {PACKAGE}\nVersion: {version}\nArchitecture: amd64\n"
            "Section: x11\nPriority: optional\n"
            "Maintainer: Melania Desktop contributors <maintainers@example.invalid>\n"
            f"Depends: {dependencies(target, work, private_lib)}\n"
            "Recommends: fonts-inter (>= 4.0), libgtk-4-media-gstreamer, gstreamer1.0-plugins-base, gstreamer1.0-plugins-good\n"
            "Description: Nested Melania desktop development preview\n"
            " Runs on an existing graphical session using labwc.\n"
            " Does not register a login session or replace an existing desktop.\n")
        temporary = work / archive.name
        subprocess.run(["dpkg-deb", "--root-owner-group", "--build", str(pkg), str(temporary)],
                       check=True, timeout=300)
        with archive.open("xb") as dest, temporary.open("rb") as source:
            shutil.copyfileobj(source, dest)
    print(f"MELANIA_DEB_PREVIEW={archive}")
    return archive


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=ROOT / "target/debug")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--commit", required=True)
    parser.add_argument("--gtk-layer-shell-lib", type=Path)
    parser.add_argument("--gtk-layer-shell-license", type=Path)
    args = parser.parse_args()
    build(args.bin_dir.resolve(), args.output, args.commit,
          gtk_layer_shell_lib=args.gtk_layer_shell_lib, gtk_layer_shell_license=args.gtk_layer_shell_license)
