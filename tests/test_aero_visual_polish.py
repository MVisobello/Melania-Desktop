"""Refined glass must keep real alpha, legible foreground and stable Start."""
from pathlib import Path
import re
import unittest

ROOT=Path(__file__).resolve().parents[1]
CHROME=(ROOT/"branding/window-chrome-win7.css").read_text()
PANEL=(ROOT/"melania-panel/assets/panel.css").read_text()
FILES=(ROOT/"melania-files/src/main.rs").read_text()
SMOKE=(ROOT/"scripts/smoke-approved-icons-wayland.sh").read_text()
BANDS=("low","medium","high","max")

def luminance(rgb):
    vals=[c/255 for c in rgb]
    linear=[v/12.92 if v<=.04045 else ((v+.055)/1.055)**2.4 for v in vals]
    return sum(x*y for x,y in zip(linear,(.2126,.7152,.0722)))

def contrast(a,b):
    hi,lo=sorted([luminance(a),luminance(b)],reverse=True)
    return (hi+.05)/(lo+.05)

class AeroVisualPolish(unittest.TestCase):
    def test_titlebar_bands_are_smooth_monotonic_and_readable(self):
        prev=[1.0]*4
        for band in BANDS:
            pattern=rf"glass-{band}:not\(\.high-contrast\) \{{([^}}]+)\}}"
            body=re.search(pattern,CHROME).group(1)
            stops=re.findall(r"rgba\((\d+),(\d+),(\d+),([\d.]+)\) (\d+)%",body)
            self.assertEqual(len(stops),4)
            self.assertEqual([int(v[4]) for v in stops],[0,22,58,100])
            alpha=[float(v[3]) for v in stops]
            self.assertTrue(all(a<=b for a,b in zip(alpha,prev)))
            prev=alpha
            # Worst-case black backdrop. Stronger glass deliberately reveals
            # far more backdrop, so its title has an opaque local light plate.
            for r,g,b,a,_ in stops:
                composited=[float(a)*int(c) for c in (r,g,b)]
                if band in ("high","max"):
                    self.assertIn('background-color: rgba(235,247,255,.94)',CHROME)
                    composited=[.94*c+.06*bg for c,bg in zip((235,247,255),composited)]
                self.assertGreaterEqual(contrast(composited,(23,63,104)),4.5)
            if band=="max":
                self.assertLessEqual(min(alpha),.45)
                self.assertGreaterEqual(.96-min(alpha),.5)
    def test_start_stays_at_approved_glass_and_other_bands_exclude_it(self):
        self.assertIn('rgba(56,102,148,.94),rgba(17,44,74,.94)',PANEL)
        for band in BANDS:
            self.assertIn(f'glass-{band}:not(.melania-high-contrast) .melania-panel:not(.melania-start-panel)',PANEL)
    def test_live_files_uses_weak_window_and_opaque_accessibility(self):
        for needle in ('let weak_window=window.downgrade()', 'm.ino(),m.len(),m.mtime(),m.mtime_nsec()',
                       'live.blur_strength=prefs.blur_strength','live.high_contrast=prefs.high_contrast',
                       'let band=live.aero_glass_band()', 'window.add_css_class("high-contrast")'):
            self.assertIn(needle,FILES)
        for needle in ('MELANIA_FILES_GLASS_LIVE=glass-low','MELANIA_FILES_GLASS_LIVE=glass-max',
                        'MELANIA_FILES_GLASS_LIVE=none','MELANIA_AERO_GLASS_PIXELS=PASS',
                        'file-list content unexpectedly faded'):
            self.assertIn(needle,SMOKE)

if __name__=="__main__":
    unittest.main()
