#!/usr/bin/env python3
"""Stage a reversible Melania labwc session entry; NEVER install it.

Login managers inspect /usr/share/wayland-sessions. This tool intentionally
writes only into the repo's ignored target/ staging directory. Installing
the desktop entry is a separate, explicit administrator action.
"""
from __future__ import annotations
import argparse
import hashlib
import json
import os
import stat
import subprocess
import sys
import tempfile
from pathlib import Path
import re

ROOT = Path(__file__).resolve().parents[1]
STAGE = ROOT / "target/melania-labwc-session"
SAFE_EXEC = re.compile(r"^/[A-Za-z0-9_./+\-]+$")
FLUENT_THEMES = ("Melania-Fluent-Light", "Melania-Fluent-Dark",
                 "Melania-Fluent-Light-on-Dark-Panel")
ICON_GENERATOR = "tools/build_melania_fluent_themes.py"
ICON_SOURCES = (ICON_GENERATOR, "tools/melania_fluent_artwork.py",
                "tools/melania_fluent_settings_icons.py",
                "tools/melania_shell_symbolic_icons.py", "tools/melania_office_artwork.py",
                "branding/coverage/reference-dark-paths.txt",
                "branding/coverage/reference-light-paths.txt",
                "branding/icons/melania-symbol.svg", "branding/icons/approved/melania-start.svg",
                "branding/icons/approved/folder-desktop.svg", "branding/icons/approved/folder-archive.svg")

def checked(path: Path) -> str:
    value = str(path.resolve())
    if not SAFE_EXEC.fullmatch(value):
        raise ValueError("Percorso non compatibile con Desktop Entry Exec: " + value)
    return value

def entries(bin_dir: Path) -> dict[Path, str]:
    launcher = checked(ROOT / "scripts/melania-labwc-session")
    exe = {n: checked(bin_dir / n) for n in ("melania-files","melania-settings")}
    result = {
        STAGE / "wayland-sessions/org.melaniadesktop.Labwc.desktop":
            ("[Desktop Entry]\nType=Application\nVersion=1.0\n"
             "Name=Melania Desktop (Labwc)\n"
             "Comment=Independent Wayland session with Melania shell and labwc backend\n"
             f"Exec={launcher} --run\nTryExec=/usr/bin/labwc\n"
             "DesktopNames=Melania\nX-Melania-Backend=labwc\n"
             "X-Melania-RustCompositorReady=false\n"),
        STAGE / "share/applications/org.melaniadesktop.Files.desktop":
            ("[Desktop Entry]\nType=Application\n"
             "Name=Melania Files\nGenericName=File Manager\n"
             f"Exec={exe['melania-files']}\nTryExec={exe['melania-files']}\n"
             "Icon=system-file-manager\nCategories=System;FileManager;\n"
             "StartupNotify=true\n"),
        STAGE / "share/applications/org.melaniadesktop.Settings.desktop":
            ("[Desktop Entry]\nType=Application\n"
             "Name=Impostazioni Melania\nGenericName=Desktop Settings\n"
             f"Exec={exe['melania-settings']}\nTryExec={exe['melania-settings']}\n"
             "Icon=preferences-system\nCategories=Settings;\nStartupNotify=true\n"),
        STAGE / "share/xdg-desktop-portal/melania-portals.conf":
            ("[preferred]\n"
             "default=gtk\n"
             "org.freedesktop.impl.portal.Screenshot=wlr\n"
             "org.freedesktop.impl.portal.ScreenCast=wlr\n"),
    }
    return result

def check_destination(path: Path) -> None:
    """Preflight ordinary checkout paths before any generated writes."""
    for parent in path.parents:
        if parent == ROOT:
            break
        if parent.is_symlink() or (parent.exists() and not parent.is_dir()):
            raise ValueError("Directory non sicura nello staging: " + str(parent))
    if path.is_symlink():
        raise ValueError("Collegamento non sicuro nello staging: " + str(path))
    if path.exists() and not stat.S_ISREG(path.lstat().st_mode):
        raise ValueError("File non regolare nello staging: " + str(path))


def atomic_write(path: Path, content: bytes, mode: int) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, temporary = tempfile.mkstemp(prefix=".melania-stage-", dir=path.parent)
    try:
        with os.fdopen(fd, "wb") as stream:
            stream.write(content)
            os.fchmod(stream.fileno(), mode)
        # Replacing a directory entry, rather than truncating an existing
        # inode, also prevents modification of unrelated hardlinked files.
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)


def icon_source_digest() -> str:
    """Key the generated cache to the artwork and all generator inputs."""
    digest = hashlib.sha256()
    for relative in ICON_SOURCES:
        digest.update(relative.encode("utf-8") + b"\0")
        digest.update(hashlib.sha256((ROOT / relative).read_bytes()).digest())
    return digest.hexdigest()


def verify_icon_bundle(icons: Path) -> None:
    """Reject absent/partial themes rather than silently showing the fallback."""
    if icons.is_symlink() or not icons.is_dir():
        raise ValueError("Pacchetto icone Melania mancante: " + str(icons))
    report = icons / "BUILD-REPORT.json"
    try:
        metadata = json.loads(report.read_text(encoding="utf-8"))
    except (OSError, ValueError) as error:
        raise ValueError("Pacchetto icone Melania incompleto: " + str(icons)) from error
    if (not isinstance(metadata, dict) or metadata.get("verified") is not True
            or metadata.get("themes") != list(FLUENT_THEMES)):
        raise ValueError("Rapporto generazione icone Melania non valido")
    for theme in FLUENT_THEMES:
        directory = icons / theme
        if directory.is_symlink() or not directory.is_dir():
            raise ValueError("Tema Melania mancante: " + theme)
        for relative in ("index.theme", "places/scalable/folder.svg",
                         "places/scalable/folder-desktop.svg", "places/scalable/folder-archive.svg"):
            path = directory / relative
            if not path.is_file() or not path.resolve().is_relative_to(icons.resolve()):
                raise ValueError("Icona Melania mancante o non valida: " + str(path))


def icon_data_directory(*, prepare: bool = False) -> Path:
    """Return the exact data root used by GTK's Melania icon resolver.

    Source checkouts stage a full, versioned theme below target/ so that neither
    the host GTK preferences nor the user's installed themes are touched. The
    generated package already contains the same complete theme under dist/.
    """
    generator = ROOT / ICON_GENERATOR
    if not generator.is_file():
        verify_icon_bundle(ROOT / "dist/melania-fluent-icons")
        return ROOT
    key = icon_source_digest()
    data = STAGE / "icon-bundles" / key
    icons = data / "icons"
    # The cache path must stay under staging and must never follow symlinks.
    check_destination(icons / "BUILD-REPORT.json")
    if not data.exists() and prepare:
        data.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(prefix=".melania-icons-", dir=data.parent) as temp:
            prepared = Path(temp) / "bundle"
            prepared.mkdir()
            subprocess.run([sys.executable, str(generator), "--output", str(prepared / "icons")],
                           check=True, stdout=subprocess.DEVNULL)
            verify_icon_bundle(prepared / "icons")
            # Two concurrent staging processes may both generate; publish only
            # a complete directory without replacing another successful bundle.
            try:
                prepared.rename(data)
            except OSError:
                if not data.is_dir():
                    raise
    verify_icon_bundle(icons)
    return data


def stage(bin_dir: Path) -> list[Path]:
    if not bin_dir.is_absolute():
        raise ValueError("--bin deve essere un percorso assoluto")
    result = entries(bin_dir)
    # Validate all destinations before writing even the first generated file.
    for path in result:
        check_destination(path)
    private = os.environ.get("MELANIA_LAYER_LIB_DIR")
    library = None
    if private:
        origin = Path(private) / "libgtk4-layer-shell.so.0"
        if not origin.is_file():
            raise ValueError("Libreria GTK4 layer-shell privata mancante")
        destination = STAGE / "lib/libgtk4-layer-shell.so.0"
        check_destination(destination)
        if origin.resolve() != destination.resolve():
            library = (destination, origin.read_bytes())
        else:
            # Do not chmod a pre-existing inode which might have hardlinks.
            library = (destination, destination.read_bytes())
    for path, content in result.items():
        atomic_write(path, content.encode("utf-8"), 0o644)
    if library is not None:
        atomic_write(library[0], library[1], 0o600)
    return list(result)

def verify_stage(bin_dir: Path) -> list[Path]:
    """Read-only check: generated launchers must reference the selected build."""
    if not bin_dir.is_absolute():
        raise ValueError("--bin deve essere un percorso assoluto")
    expected = entries(bin_dir)
    for path, content in expected.items():
        # Use the same path checks as the writer, including target/ itself.
        check_destination(path)
        if not path.is_file() or path.read_bytes() != content.encode("utf-8"):
            raise ValueError("Staging mancante o non aggiornato: " + str(path))
    return list(expected)


def main() -> int:
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("--bin", required=True, type=Path)
    p.add_argument("--verify", action="store_true",
                   help="controlla lo staging senza modificarlo")
    p.add_argument("--icon-data-dir", action="store_true",
                   help="restituisce solo il percorso delle icone verificate")
    args = p.parse_args()
    try:
        if args.verify or args.icon_data_dir:
            verify_stage(args.bin)
            data = icon_data_directory()
            if args.icon_data_dir:
                print(data)
            else:
                print("MELANIA_LABWC_STAGING_VERIFIED=true")
            return 0
        files = stage(args.bin)
        data = icon_data_directory(prepare=True)
    except (ValueError, OSError, subprocess.CalledProcessError) as error:
        print("MELANIA_LABWC_STAGING_BLOCKED=" + str(error))
        return 78
    for item in files:
        print("MELANIA_LABWC_STAGED=" + str(item))
    print("MELANIA_LABWC_ICON_DATA=" + str(data))
    print("MELANIA_LABWC_HOST_CHANGED=false")
    print("Per il login, dopo --nested-test e --check-login:")
    print("python3 scripts/manage-melania-labwc-login.py --register-user")
    print("sudo python3 scripts/manage-melania-labwc-login.py --install-system")
    return 0

if __name__ == "__main__":
    raise SystemExit(main())
