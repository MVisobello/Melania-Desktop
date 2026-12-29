"""The desktop reserves its grid cells without painting or targeting the gaps."""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
SURFACE = (ROOT / 'melania-desktop-surface/src/main.rs').read_text()
CSS = (ROOT / 'melania-desktop-surface/assets/desktop.css').read_text()


def block(selector):
    return dict(re.findall(r'([\w-]+):\s*([^;]+);',
                           re.search(re.escape(selector) + r'\s*\{([^}]+)\}', CSS)[1]))


def padding(rule):
    values = [int(x) for x in re.findall(r'(\d+)px', rule['padding'])]
    if len(values) == 1:
        return values * 4
    if len(values) == 2:
        return values * 2
    if len(values) == 3:
        return [values[0], values[1], values[2], values[1]]
    raise AssertionError(values)


def minimum_outer_size(rule):
    top, right, bottom, left = padding(rule)
    border = int(re.match(r'(\d+)px', rule['border'])[1])
    width = int(rule['min-width'].removesuffix('px'))
    height = int(rule['min-height'].removesuffix('px'))
    return width + left + right + 2 * border, height + top + bottom + 2 * border


class DesktopIconLayout(unittest.TestCase):
    def test_grid_size_and_image_offset_are_unchanged(self):
        slot = block('.melania-desktop-icon-slot')
        button = block('.melania-desktop-icon')
        # The previous button reserved 94×92 minimum, plus 8px padding and a
        # 1px border on every side. The same geometry is now on the slot.
        self.assertEqual(minimum_outer_size(slot), (112, 110))
        self.assertEqual(padding(slot)[0] + padding(button)[0] + 2, 9)
        self.assertEqual(SURFACE.count('icon.set_pixel_size(46);'), 2)
        for unchanged in ('grid.set_max_children_per_line(9);',
                          'grid.set_row_spacing(11);',
                          'grid.set_column_spacing(11);',
                          'layer.set_margin_start(18);',
                          'layer.set_margin_top(20);',
                          'grid.insert(&trash_row, 0);'):
            self.assertIn(unchanged, SURFACE)

    def test_selection_bounds_are_natural_and_focusable(self):
        button = block('.melania-desktop-icon')
        slot = block('.melania-desktop-icon-slot')
        self.assertEqual(button['min-width'], '0')
        self.assertEqual(button['min-height'], '0')
        self.assertEqual(padding(button), [3, 4, 3, 4])
        self.assertEqual(slot['background'], 'transparent')
        row = SURFACE.split('fn desktop_icon_row(', 1)[1].split('fn desktop_row_icon(', 1)[0]
        self.assertIn('button.set_halign(Align::Center);', row)
        self.assertIn('button.set_valign(Align::Start);', row)
        self.assertIn('button.set_focusable(true);', row)
        self.assertIn('slot.set_focusable(false);', row)
        self.assertIn('row.set_focusable(false);', row)
        self.assertNotIn('add_controller', row)
        for state in (':hover', ':focus-visible', '.melania-icon-selected', '.melania-folder-drop-ready'):
            self.assertIn('.melania-desktop-icon' + state, CSS)
        drop = block('.melania-desktop-icon.melania-folder-drop-ready')
        # A drop highlight cannot make the compact shell change dimensions.
        self.assertNotIn('border', drop)
        self.assertIn('border-color', drop)

    def test_long_names_remain_wrapped_and_discoverable(self):
        self.assertIn('text.set_max_width_chars(12);', SURFACE)
        self.assertIn('text.set_wrap(true);', SURFACE)
        self.assertIn('text.set_wrap_mode(gtk::pango::WrapMode::WordChar);', SURFACE)
        self.assertIn('text.set_lines(2);', SURFACE)
        self.assertIn('text.set_ellipsize(gtk::pango::EllipsizeMode::End);', SURFACE)
        self.assertIn('button.set_tooltip_text(Some(&path.display().to_string()));', SURFACE)

    def test_reload_sort_and_trash_shortcuts_keep_the_real_button(self):
        self.assertIn('grid.insert(&desktop_icon_row(&button), -1);', SURFACE)
        self.assertIn('sort_grid.insert(&desktop_icon_row(icon),-1)', SURFACE)
        self.assertIn('let trash_row=desktop_icon_row(&trash_button(&message));', SURFACE)
        clear = SURFACE.split('fn clear_file_icons(', 1)[1].split('fn reload_icons(', 1)[0]
        self.assertIn('desktop_row_icon(&row)', clear)
        self.assertIn('item.has_css_class("melania-desktop-trash")', clear)
        self.assertLess(clear.index('slot.remove(&icon);'), clear.index('grid.remove(&row);'))
        trash = SURFACE.split('fn trash_button(', 1)[1].split('fn clear_file_icons(', 1)[0]
        self.assertIn('if count == 2 { open(); }', trash)
        self.assertIn('gdk::Key::Return | gdk::Key::KP_Enter | gdk::Key::space', trash)
        self.assertIn('launch();', trash)


if __name__ == '__main__':
    unittest.main()
