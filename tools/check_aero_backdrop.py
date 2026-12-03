#!/usr/bin/env python3
"""Quantify paired real desktop captures; a GPU-pass log alone is not proof.

Capture the same static, finely striped wallpaper and shell scene with the
experimental flag off and on. Use disjoint, tightly cropped regions for bare
glass over the pattern, foreground text on flat glass, and untouched wallpaper.
Run once for each backend/configuration being evaluated; this does not prove
orientation, animation, GPU fallback, or performance.
"""

import argparse
import json

from PIL import Image, ImageChops, ImageDraw, ImageFilter, ImageStat


def rect(value):
    try:
        box = tuple(map(int, value.split(",")))
        if len(box) == 4 and box[2] - box[0] >= 16 and box[3] - box[1] >= 16:
            return box
    except ValueError:
        pass
    raise argparse.ArgumentTypeError("expected left,top,right,bottom, at least 16×16")


def contrast(image):
    gray = image.convert("L")
    w, h = gray.size
    horizontal = ImageChops.difference(gray.crop((0, 0, w - 1, h)), gray.crop((1, 0, w, h)))
    vertical = ImageChops.difference(gray.crop((0, 0, w, h - 1)), gray.crop((0, 1, w, h)))
    return max(ImageStat.Stat(horizontal).mean[0], ImageStat.Stat(vertical).mean[0])


def measure(before, after, glass, text, outside):
    if before.size != after.size:
        raise ValueError("capture dimensions differ")
    w, h = before.size
    boxes = (glass, text, outside)
    for i, (l, t, r, b) in enumerate(boxes):
        if not (0 <= l < r <= w and 0 <= t < b <= h and r - l >= 16 and b - t >= 16):
            raise ValueError("region outside capture or smaller than 16×16")
        if any(max(l, x) < min(r, u) and max(t, y) < min(b, v) for x, y, u, v in boxes[:i]):
            raise ValueError("regions must not overlap")
    glass_base, text_base = (contrast(before.crop(box)) for box in (glass, text))
    if glass_base < 8 or text_base < 5:
        raise ValueError("baseline lacks adequate pattern or foreground contrast")
    result = {
        "glass_edge_ratio": contrast(after.crop(glass)) / glass_base,
        "text_edge_ratio": contrast(after.crop(text)) / text_base,
        "outside_mean_rgb_delta": max(ImageStat.Stat(ImageChops.difference(
            before.crop(outside).convert("RGB"), after.crop(outside).convert("RGB")
        )).mean),
    }
    result["pass"] = (result["glass_edge_ratio"] <= 0.75
                      and 0.80 <= result["text_edge_ratio"] <= 1.20
                      and result["outside_mean_rgb_delta"] <= 2.0)
    return result


def self_test():
    glass, text, outside = (8, 8, 56, 56), (72, 8, 120, 56), (136, 8, 184, 56)
    before = Image.new("RGB", (192, 64), "#262636")
    draw = ImageDraw.Draw(before)
    for left, top, right, bottom in (glass, outside):
        for x in range(left, right, 4):
            draw.rectangle((x, top, x + 1, bottom - 1), fill="white")
    for y in range(12, 54, 7):
        draw.rectangle((78, y, 108, y + 1), fill="white")
    filtered = before.filter(ImageFilter.GaussianBlur(2))
    glass_only = before.copy()
    glass_only.paste(filtered.crop(glass), glass)
    assert measure(before, glass_only, glass, text, outside)["pass"]
    assert not measure(before, before, glass, text, outside)["pass"]
    assert not measure(before, filtered, glass, text, outside)["pass"]
    glass_only.paste(filtered.crop(outside), outside)
    assert not measure(before, glass_only, glass, text, outside)["pass"]
    print("Synthetic acceptance cases passed (not GPU evidence).")


def main():
    p = argparse.ArgumentParser(description=__doc__)
    p.add_argument("before", nargs="?", help="lossless capture, blur flag off")
    p.add_argument("after", nargs="?", help="same scene, blur flag on")
    for region in ("glass", "text", "outside"):
        p.add_argument("--" + region, type=rect, metavar="L,T,R,B")
    p.add_argument("--self-test", action="store_true")
    a = p.parse_args()
    if a.self_test:
        self_test()
        return 0
    if not all((a.before, a.after, a.glass, a.text, a.outside)):
        p.error("provide both captures and all three region coordinates")
    try:
        with Image.open(a.before) as before, Image.open(a.after) as after:
            result = measure(before, after, a.glass, a.text, a.outside)
    except (OSError, ValueError) as error:
        p.error(str(error))
    print(json.dumps(result, indent=2))
    return 0 if result["pass"] else 1


if __name__ == "__main__":
    raise SystemExit(main())
