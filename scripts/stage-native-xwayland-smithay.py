#!/usr/bin/env python3
"""Stage the pinned, opt-in Smithay XWayland adapter in a new build directory."""

from __future__ import annotations

import argparse
import hashlib
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tarfile

SOURCE_ROOT = "smithay-0.7.0"
ARCHIVE_SHA256 = "740cea6927892bc182d5bf70c8f79806c8bc9f68f2fb96e55a30be171b63af98"
SOURCE_FILE = Path("src/xwayland/xserver.rs")
PATCH = Path(__file__).resolve().with_name("patches") / "smithay-0.7.0-local-auth.patch"


def stage(archive: Path, target: Path) -> None:
    if target.exists() or target.is_symlink() or not target.parent.is_dir():
        raise ValueError("adapter target must be new under an existing build directory")
    # Hash and extract the same open stream, not two path lookups.
    with archive.open("rb") as source:
        if hashlib.file_digest(source, "sha256").hexdigest() != ARCHIVE_SHA256:
            raise ValueError("unexpected upstream Smithay archive digest")
        source.seek(0)
        target.mkdir(mode=0o700)
        try:
            with tarfile.open(fileobj=source, mode="r:gz") as packed:
                seen: set[Path] = set()
                for member in packed:
                    parts = PurePosixPath(member.name).parts
                    if not parts or parts[0] != SOURCE_ROOT or ".." in parts:
                        raise ValueError("unexpected path in pinned Smithay archive")
                    destination = target.joinpath(*parts[1:])
                    if destination in seen or not (member.isfile() or member.isdir()):
                        raise ValueError("unsupported entry in pinned Smithay archive")
                    seen.add(destination)
                    if member.isdir():
                        destination.mkdir(parents=True, exist_ok=True)
                    else:
                        destination.parent.mkdir(parents=True, exist_ok=True)
                        content = packed.extractfile(member)
                        if content is None:
                            raise ValueError("missing Smithay archive entry")
                        with content, destination.open("xb") as output:
                            shutil.copyfileobj(content, output)
                        destination.chmod(0o644 | (0o111 if member.mode & 0o111 else 0))
            if not (target / "LICENSE.txt").is_file() or not (target / SOURCE_FILE).is_file():
                raise ValueError("pinned crate did not contain license and XWayland source")
            # Run outside the repository-bound diff machinery, with exactly
            # one accepted patch target and no global git config overrides.
            files = subprocess.run(
                ["git", "apply", "--no-index", "--numstat", str(PATCH)], cwd=target,
                text=True, capture_output=True, check=True,
            ).stdout.splitlines()
            if len(files) != 1 or files[0].split("\t")[-1] != SOURCE_FILE.as_posix():
                raise ValueError("Smithay adapter patch is not limited to XWayland source")
            subprocess.run(["git", "apply", "--no-index", "--check", str(PATCH)], cwd=target, check=True)
            subprocess.run(["git", "apply", "--no-index", str(PATCH)], cwd=target, check=True)
        except BaseException:
            shutil.rmtree(target)
            raise


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--archive", required=True, type=Path)
    parser.add_argument("--output", required=True, type=Path)
    arguments = parser.parse_args()
    try:
        # Keep a symlink at the final path visible to the refusal check.
        path = arguments.output.parent.resolve() / arguments.output.name
        stage(arguments.archive, path)
    except (OSError, ValueError, tarfile.TarError, subprocess.SubprocessError) as error:
        parser.exit(1, f"Smithay adapter not staged: {error}\n")


if __name__ == "__main__":
    main()
