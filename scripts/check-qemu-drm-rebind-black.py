"""Strict single-output QMP raster witness for the fresh rebind diagnostic."""
import re

HELD = re.compile(
    rb"MELANIA_FRESH_BLACK_HELD card=(card(?:0|[1-9][0-9]?)) "
    rb"node_inode=([1-9][0-9]*) connector=([1-9][0-9]*) crtc=([1-9][0-9]*) "
    rb"plane=([1-9][0-9]*) fb=([1-9][0-9]*) width=([1-9][0-9]*) height=([1-9][0-9]*)"
)
EARLY = b"MELANIA_FRESH_BLACK_TEST_ONLY_UNCHANGED=true"
CLOSED = b"MELANIA_FRESH_BLACK_LEASE_CLOSED=true"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def parse_held(line, new_card, char_node_inode):
    match = HELD.fullmatch(line)
    require(match is not None, "malformed held commit")
    card, *values = match.groups()
    inode, connector, crtc, plane, fb, width, height = map(int, values)
    require(card == new_card and inode == char_node_inode, "fresh primary lease identity mismatch")
    require(len({connector, crtc, plane, fb}) == 4 and 0 < width <= 1920 and 0 < height <= 1200,
            "ambiguous DRM objects or raster bounds")
    return width, height


def verify_ppm(data, width, height):
    # QEMU console screendump emits binary P6 with a fixed one-line dimensions
    # format; keep the exact checked file and don't accept P3, appended data,
    # whitespace ambiguities, screenshots from a different VGA/head or crops.
    header = f"P6\n{width} {height}\n255\n".encode()
    require(data.startswith(header) and len(data) == len(header) + 3 * width * height,
            "QMP screenshot dimensions, encoding, or length mismatch")
    require(not any(memoryview(data)[len(header):]), "QMP scanout contains nonblack pixels")


def held_receipt(raw, ends_closed):
    rows = []
    require(not raw.rsplit(b"\n", 1)[-1].startswith(b"MELANIA_FRESH_BLACK_"),
            "truncated fresh black marker")
    for line in raw.split(b"\n"):
        line = line.removesuffix(b"\r")
        if line.startswith(b"MELANIA_FRESH_BLACK_"):
            rows.append(line)
    expect = 3 if ends_closed else 2
    require(len(rows) == expect and rows[0] == EARLY and (not ends_closed or rows[2] == CLOSED),
            "missing, duplicate, malformed, or reordered fresh black markers")
    return rows[1]
