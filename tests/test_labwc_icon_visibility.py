"""Verify the screenshot matcher is layout tolerant and rejects missing art."""
from pathlib import Path
import sys
import unittest

from PIL import Image, ImageDraw

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "tools"))
from check_labwc_icon_visibility import verify

ASSETS = ROOT / "branding/Melania/64x64/apps"


def fixture(layout):
    frame = Image.new("RGB", (1280, 800), (42, 75, 110))
    draw = ImageDraw.Draw(frame)
    draw.rectangle((8, 290, 492, 700), fill=(52, 94, 130))
    draw.rectangle((0, 710, 1024, 769), fill=(38, 68, 109))
    positions = {
        "grid": {"Files": (79, 402, 42), "Settings": (241, 402, 42)},
        "list": {"Files": (200, 389, 32), "Settings": (201, 427, 32)},
    }[layout]
    for name, (x, y, size) in [*positions.items(), ("Files", (74, 718, 44))]:
        icon = Image.open(ASSETS / f"org.melaniadesktop.{name}.png").convert("RGBA")
        icon = icon.resize((size, size), Image.Resampling.BILINEAR)
        frame.paste(icon, (x, y), icon)
    return frame, positions


class LabwcIconVisibility(unittest.TestCase):
    def test_grid_list_and_taskbar_match_at_different_icon_sizes(self):
        for layout in ("grid", "list"):
            with self.subTest(layout=layout):
                frame, _ = fixture(layout)
                files, settings, running = verify(frame, ASSETS)
                self.assertEqual(files[2], 42 if layout == "grid" else 32)
                self.assertEqual(settings[2], files[2])
                self.assertEqual(running[2], 44)

    def test_bright_footer_copy_does_not_count_as_start_content(self):
        frame, positions = fixture("grid")
        x, y, size = positions["Settings"]
        ImageDraw.Draw(frame).rectangle((x, y, x + size, y + size), fill="white")
        footer = Image.open(ASSETS / "org.melaniadesktop.Settings.png").convert("RGBA")
        footer = footer.resize((32, 32), Image.Resampling.BILINEAR)
        frame.paste(footer, (135, 655), footer)
        with self.assertRaisesRegex(AssertionError, "Settings artwork missing from Start content"):
            verify(frame, ASSETS)
