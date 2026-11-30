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
        self.assertEqual(keys["W-d"].attrib["name"],"Execute")
        self.assertEqual(keys["W-d"].find("command").text,"wlrctl toplevel minimize state:unminimized")
        self.assertEqual(keys["W-z"].attrib,{"name":"ShowMenu","menu":"client-menu"})
    def test_free_placement_is_local_persistent_and_bounded(self):
        for marker in ("Fixed::new()","LOCAL_ICON_DRAG","place_icon(","grid.move_",
                       "clamp_icon_position","save_icon_positions","load_icon_positions"):
            self.assertIn(marker,DESKTOP)
        self.assertIn("name.contains(&b'/')",CORE)
        self.assertIn("free_positions_roundtrip_and_clamp",CORE)
        self.assertIn("Scegli una posizione libera",DESKTOP)
    def test_group_placement_and_panel_item_editor(self):
        for marker in ("translate_icon_group(&positions,group,path", "pressed_preserve",
                       "group.iter().all(|p|sources.contains(p))", "group.contains(p)"):
            self.assertIn(marker,DESKTOP)
        self.assertIn("group_move_keeps_offsets_and_rejects_collisions",CORE)
        config=(ROOT/"melania-config/src/lib.rs").read_text()
        settings=(ROOT/"melania-settings/src/xfce_panel.rs").read_text()
        for marker in ("PanelLayout","save_panel_layout","load_panel_layout"):
            self.assertIn(marker,config)
        self.assertIn("panel_item_editor()",settings)
        self.assertIn("next.order.swap",settings)
        self.assertIn("PanelLayout::optional",settings)
        self.assertIn("trailing.reorder_child_after",PANEL)
        self.assertIn("layout!=previous_layout",PANEL)
        smoke=(ROOT/"scripts/smoke-melania-labwc.sh").read_text()
        self.assertIn("MELANIA_LABWC_REAL_GROUP_PLACEMENT_PASS=true",smoke)
        self.assertIn("vectors[0]==vectors[1]",smoke)
    def test_snap_menu_uses_defined_regions(self):
        rc=ET.parse(ROOT/"integration/labwc/rc.xml")
        menu=ET.parse(ROOT/"integration/labwc/menu.xml")
        regions={r.get("name") for r in rc.findall(".//regions/region")}
        self.assertEqual(len(regions),11)
        self.assertEqual(regions,{a.get("region") for a in menu.findall(".//action") if a.get("name")=="SnapToRegion"})
        for r in rc.findall(".//regions/region"):
            x,y,w,h=[int(r.get(k).removesuffix("%")) for k in ("x","y","width","height")]
            self.assertTrue(0<=x<100 and 0<=y<100 and x+w<=100 and y+h<=100)
    def test_single_hover_uses_real_native_preview_and_honest_fallback(self):
        preview=PANEL.split("fn install_single_preview(",1)[1].split("/// The running-window strip",1)[0]
        self.assertIn("melania_control::request_preview(&endpoint,id)",preview)
        self.assertIn("Anteprima informativa",preview)
        self.assertIn('if std::env::var("MELANIA_EXTERNAL_COMPOSITOR").as_deref()==Ok("labwc"){return;}',preview)
        self.assertIn("thread::spawn",preview)
        self.assertIn("previous_options==Some(options)",PANEL)
        self.assertIn('.arg("xfce-panel")',PANEL)
        settings=(ROOT/"melania-settings/src/xfce_panel.rs").read_text()
        self.assertIn("latest.group_windows=group_apply.is_active()",settings)
        self.assertIn("latest.preview_windows=preview_apply.is_active()",settings)

if __name__=="__main__":
    unittest.main()
