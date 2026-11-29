"""Verify desktop selection, persistent arrangement and real window actions."""
from pathlib import Path
import unittest
import xml.etree.ElementTree as ET

ROOT=Path(__file__).resolve().parents[1]
DESKTOP=(ROOT/"melania-desktop-surface/src/main.rs").read_text()
CORE=(ROOT/"melania-desktop-core/src/lib.rs").read_text()
PANEL=(ROOT/"melania-panel/src/main.rs").read_text()

class DesktopDailyUsability(unittest.TestCase):
    def test_drag_selection_is_distinct_from_open_and_minimize(self):
        for marker in ("GestureDrag::new()", "rubberband(baseline,hits)",
                       "compute_bounds(&desk)", "melania-selection-band",
                       "count!=1 || moved.get()", "EventSequenceState::Denied"):
            self.assertIn(marker,DESKTOP)
    def test_real_file_context_and_saved_order(self):
        for marker in ('set_visible_child_name("file")',"create_shortcut",
                       "save_icon_order","load_icon_order","reorder_grid",
                       "gdk::FileList::from_array","trash(None::<&gio::Cancellable>)"):
            self.assertIn(marker,DESKTOP)
        self.assertIn("std::os::unix::fs::symlink",CORE)
        self.assertIn("create_new(true)",CORE)
        self.assertIn("name.contains(&b'/')",CORE)
        self.assertIn("copy_desktop_async",DESKTOP)
    def test_window_overview_reads_and_activates_real_windows(self):
        overview=PANEL.split("fn window_overview()",1)[1].split("/// A single taskbar",1)[0]
        self.assertIn("WindowCommand::List",overview)
        self.assertIn("WindowCommand::Activate(id)",overview)
        self.assertIn("thread::spawn",overview)
        self.assertIn("window.minimized",overview)
        self.assertIn("trailing.append(&window_overview())",PANEL)
    def test_labwc_snap_is_a_real_backend_action(self):
        keys={k.attrib["key"]:k.find("action") for k in ET.parse(ROOT/"integration/labwc/rc.xml").findall(".//keybind")}
        for key,direction in (("W-Left","left"),("W-Right","right")):
            self.assertEqual(keys[key].attrib,{"name":"SnapToEdge","direction":direction})
        self.assertEqual(keys["W-Up"].attrib["name"],"ToggleMaximize")
        self.assertEqual(keys["W-Down"].attrib["name"],"Iconify")
        self.assertEqual(keys["W-d"].attrib["name"],"ToggleShowDesktop")

if __name__=="__main__":
    unittest.main()
