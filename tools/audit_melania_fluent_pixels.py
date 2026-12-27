#!/usr/bin/env python3
"""Verify the whole shipped icon lookup, vector silhouettes and visible pixels."""
from __future__ import annotations

import argparse
from concurrent.futures import ProcessPoolExecutor
from io import BytesIO
import json
import os
from pathlib import Path
import xml.etree.ElementTree as ET

from PIL import Image
import cairosvg

THEMES = (
    "Melania-Fluent-Light",
    "Melania-Fluent-Dark",
    "Melania-Fluent-Light-on-Dark-Panel",
)
SIZES = (24, 96)


def audit_artwork(path: Path) -> tuple[str, int, int]:
    source = path.read_bytes()
    root = ET.fromstring(source)
    for node in root.iter():
        kind = node.tag.rsplit("}", 1)[-1]
        if kind in {"image", "script", "foreignObject"}:
            raise ValueError(f"{path}: non-vector/external artwork ({kind})")
        for attr, value in node.attrib.items():
            if attr.rsplit("}", 1)[-1] == "href" and not value.startswith("#"):
                raise ValueError(f"{path}: non-local SVG reference {value!r}")
        if kind != "rect" or node.get("fill", "none") in {"none", "transparent"}:
            continue
        try:
            x, y, w, h = (float(node.get(k, 0)) for k in ("x", "y", "width", "height"))
        except ValueError:
            continue
        # The artwork uses a 96-unit viewBox. A fill covering almost the
        # entire canvas in both directions is a backing tile, not a glyph.
        if x <= 16 and y <= 16 and 64 <= w <= 99 and 64 <= h <= 99:
            raise ValueError(f"{path}: broad rectangular fill behind the icon")
    counts = []
    for size in SIZES:
        png = cairosvg.svg2png(bytestring=source, output_width=size, output_height=size)
        with Image.open(BytesIO(png)) as image:
            alpha = image.convert("RGBA").getchannel("A")
            if any(alpha.getpixel(p) for p in ((0, 0), (0, size - 1), (size - 1, 0), (size - 1, size - 1))):
                raise ValueError(f"{path}: opaque corner when rendered at {size}px")
            visible = size * size - alpha.histogram()[0]
            if visible < 8:
                raise ValueError(f"{path}: invisible or nearly empty at {size}px")
            counts.append(visible)
    return path.name, *counts


def audit_pack(package: Path, jobs: int) -> dict:
    package = package.resolve()
    build = json.loads((package / "BUILD-REPORT.json").read_text())
    assert build["verified"], "generator did not verify lookup coverage"
    expected = build["paths_per_theme"]
    paths_by_theme = {}
    assets = set()
    for name in THEMES:
        folder = package / name
        assert (folder / "index.theme").is_file(), f"missing {name} index"
        lookups = set()
        for dirname, dirs, files in os.walk(folder, followlinks=True):
            dirs[:] = [d for d in dirs if not d.startswith("_")]
            for filename in files:
                if Path(filename).suffix.lower() != ".svg":
                    continue
                path = Path(dirname) / filename
                resolved = path.resolve(strict=True)
                if not resolved.is_relative_to(package) or not resolved.is_file():
                    raise ValueError(f"{path}: broken or external icon reference")
                lookups.add(path.relative_to(folder).as_posix())
                assets.add(resolved)
        assert len(lookups) == expected, (name, len(lookups), expected)
        if paths_by_theme:
            assert lookups == next(iter(paths_by_theme.values())), f"lookup manifest differs: {name}"
        paths_by_theme[name] = lookups
    assert len(assets) == build["asset_files"], (len(assets),build["asset_files"])
    with ProcessPoolExecutor(max_workers=jobs) as pool:
        renders = list(pool.map(audit_artwork, sorted(assets), chunksize=24))
    return {
        "verified": True,
        "distinct_svg_assets": len(renders),
        "checked_sizes_px": list(SIZES),
        "nonempty_pixel_minimum": {str(size): min(r[i + 1] for r in renders)
                                   for i, size in enumerate(SIZES)},
        "lookup_paths_per_theme": {t: len(p) for t, p in paths_by_theme.items()},
        "broad_solid_tiles": 0,
        "opaque_corner_failures": 0,
        "external_svg_references": 0,
    }


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("package", type=Path)
    parser.add_argument("--report", type=Path, required=True)
    parser.add_argument("--jobs", type=int, default=min(8, os.cpu_count() or 1))
    args = parser.parse_args()
    result = audit_pack(args.package, args.jobs)
    args.report.write_text(json.dumps(result, indent=2) + "\n")
    print(json.dumps(result, indent=2))


if __name__ == "__main__":
    main()
