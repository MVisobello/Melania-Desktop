#!/usr/bin/env python3
"""Verify the bundled Files/Settings glyphs in a real nested labwc screenshot.

Font metrics (and Start's grid/list variants) move the icon centers. Search
the menu body, not the footer or taskbar, for opaque pixels matching the actual
bundled artwork at GTK icon sizes. Then independently verify Files in the bar.
"""
import ctypes as C
from pathlib import Path
import sys

from PIL import Image

START_SIZES = (42, 32, 27, 38, 44, 30, 34, 24)
BAR_SIZES = (38, 44, 32, 42, 34, 27, 48, 30)


def samples(icon, size):
    scaled = icon.resize((size, size), Image.Resampling.BILINEAR)
    pixels = scaled.load()
    # Ignore pixels composited over the theme. Sample the center and each
    # quadrant (border/background gradients alone cannot match the glyph).
    samples = []
    for y in range(2, size - 2, max(2, size // 8)):
        for x in range(2, size - 2, max(2, size // 8)):
            r, g, b, a = pixels[x, y]
            if a >= 245:
                samples.append((x, y, (r, g, b)))
    return samples


def find_icon(image, icon, area, sizes):
    frame = image.load()
    x0, y0, x1, y1 = area
    for size in sizes:
        points = samples(icon, size)
        if len(points) < 20:
            continue
        def saturation(point):
            color = point[2]
            return max(color) - min(color)
        # One colored and one bright anchor cheaply prune most backdrop
        # positions before the whole spatial/color match.
        anchor = max(points, key=saturation)
        highlight = max(points, key=lambda point: min(point[2]))
        test = [anchor, highlight] + points
        limit = len(test) // 5
        for y in range(y0, y1 - size + 1):
            for x in range(x0, x1 - size + 1):
                misses = 0
                for index, (dx, dy, expected) in enumerate(test):
                    pixel = frame[x + dx, y + dy]
                    if any(abs(a - b) > 39 for a, b in zip(pixel, expected)):
                        misses += 1
                        if index < 2 or misses > limit:
                            break
                else:
                    return (x, y, size)
    return None


def load_artwork(path):
    if path.suffix == ".png":
        with Image.open(path) as image:
            return image.convert("RGBA")
    # Use the same SVG loader used by GTK instead of assuming that the
    # product's Fluent SVG and the standalone preview PNG share their pixels.
    pixbuf = C.CDLL("libgdk_pixbuf-2.0.so.0")
    gobject = C.CDLL("libgobject-2.0.so.0")
    load = pixbuf.gdk_pixbuf_new_from_file_at_scale
    load.argtypes = [C.c_char_p, C.c_int, C.c_int, C.c_int, C.c_void_p]
    load.restype = C.c_void_p
    ptr = load(bytes(path), 96, 96, 1, None)
    if not ptr:
        raise ValueError(f"Unable to rasterize {path}")
    unref = gobject.g_object_unref
    unref.argtypes = [C.c_void_p]
    unref.restype = None

    def get(name, restype=C.c_int):
        fn = getattr(pixbuf, "gdk_pixbuf_get_" + name)
        fn.argtypes = [C.c_void_p]
        fn.restype = restype
        return fn(ptr)

    try:
        w, h, stride, channels = (get(k) for k in ("width", "height", "rowstride", "n_channels"))
        assert channels in (3, 4), channels
        data = C.string_at(get("pixels", C.c_void_p), stride * (h - 1) + w * channels)
        mode = "RGBA" if channels == 4 else "RGB"
        # The loader need not allocate padding after its last row.
        data += bytes(stride - w * channels)
        return Image.frombytes(mode, (w, h), data, "raw", mode, stride, 1).convert("RGBA")
    finally:
        unref(ptr)


def verify(image, assets, extension="png"):
    # This isolated Xvfb test still uses a 1280x800 capture. labwc's output
    # may be smaller (e.g. 1024x768); keep search away from its blank margins.
    assert image.width >= 1024 and image.height >= 720, image.size
    body = (12, 322, 515, 645)
    bar = (48, 702, 512, 800)
    images = {
        name: load_artwork(assets / f"org.melaniadesktop.{name}.{extension}")
        for name in ("Files", "Settings")
    }
    files = find_icon(image, images["Files"], body, START_SIZES)
    settings = find_icon(image, images["Settings"], body, START_SIZES)
    running = find_icon(image, images["Files"], bar, BAR_SIZES)
    assert files, "Melania Files artwork missing from Start content"
    assert settings, "Melania Settings artwork missing from Start content"
    assert running, "Melania Files artwork missing from the taskbar"
    # Separate matches prevent a single graphic counting for two entries.
    assert (
        files[0] + files[2] <= settings[0]
        or settings[0] + settings[2] <= files[0]
        or files[1] + files[2] <= settings[1]
        or settings[1] + settings[2] <= files[1]
    ), (files, settings)
    return files, settings, running


if __name__ == "__main__":
    with Image.open(sys.argv[1]) as screenshot:
        files, settings, running = verify(screenshot.convert("RGB"), Path(sys.argv[2]), sys.argv[3] if len(sys.argv) > 3 else "png")
    print(f"MELANIA_LABWC_START_FILES_ICON_MATCH={files}")
    print(f"MELANIA_LABWC_START_SETTINGS_ICON_MATCH={settings}")
    print(f"MELANIA_LABWC_RUNNING_FILES_ICON_MATCH={running}")
    print("MELANIA_LABWC_ICON_VISIBILITY_PASS=true")
