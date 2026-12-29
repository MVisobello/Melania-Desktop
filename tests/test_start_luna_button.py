"""Luna's approved artwork supplies the only circular boundary.
These tests complement real GTK captures in the nested session."""
import re
import unittest
from pathlib import Path
import xml.etree.ElementTree as ET

ROOT=Path(__file__).resolve().parents[1]
CSS=(ROOT/"melania-panel/assets/panel.css").read_text()
PANEL=(ROOT/"melania-panel/src/main.rs").read_text()
LIVE=(ROOT/"melania-panel/src/panel_preferences.rs").read_text()
LAYOUT=(ROOT/"melania-panel/src/start_layout.rs").read_text()


class StartLunaButton(unittest.TestCase):
    def test_only_approved_vector_circle_can_be_drawn(self):
        svg=ET.parse(ROOT/"branding/icons/approved/melania-start.svg").getroot()
        ns="{http://www.w3.org/2000/svg}"
        outer=[circle for circle in svg.findall(ns+"circle") if circle.get("stroke")]
        self.assertEqual(len(outer),1)
        self.assertEqual(outer[0].get("r"),"44")
        taskbar=PANEL.split("fn taskbar(",1)[1]
        self.assertIn('include_bytes!("../../branding/icons/approved/melania-start.svg")',taskbar)
        self.assertIn("bytes.as_slice()==approved.as_slice()",taskbar)
        self.assertIn("Image::from_gicon(&gio::FileIcon::new(&file))",taskbar)
        self.assertIn('include_bytes!("../assets/start-luna-a.png")',taskbar)
        self.assertIn("Image::from_gicon(&gio::BytesIcon::new(&bytes))",taskbar)
        self.assertNotIn('PathBuf::from(ICON)',taskbar)

    def test_no_css_rule_draws_an_extra_circle_in_any_button_state(self):
        # Exclude every longer Start class (panel, profile, etc.).
        start_rules=[]
        source=re.sub(r"/\*.*?\*/","",CSS,flags=re.S)
        for selector,body in re.findall(r"([^{}]+)\{([^{}]*)\}",source):
            if re.search(r"\.melania-start(?![-\w])",selector):
                start_rules.append((selector,body))
                props={name.strip():value.strip() for name,value in
                       (item.split(":",1) for item in body.split(";") if ":" in item)}
                for prop,value in (("background","transparent"),("background-image","none"),
                                   ("border-radius","0"),("border","0"),("outline-width","0")):
                    if prop in props:
                        self.assertEqual(props[prop],value,(selector,prop))
                self.assertNotIn("border-color",props)
                self.assertNotIn("border-width",props)
                if "box-shadow:" in body:
                    self.assertRegex(body,r"box-shadow:\s*(none|inset 0 -2px #[0-9a-f]+);")
        self.assertGreaterEqual(len(start_rules),6)
        primary=start_rules[0][1]
        for prop in ("background: transparent;","background-image: none;","border: 0;",
                     "border-radius: 0;","padding: 0;","outline-width: 0;"):
            self.assertIn(prop,primary)
        for _,state in (("hover",".88"),("active",".74")):
            self.assertIn("opacity: "+state,CSS)
        self.assertIn("button.melania-start:focus-visible",CSS)
        self.assertIn("button.melania-start.melania-start-open",CSS)

    def test_logo_scales_with_panel_configuration_on_both_edges(self):
        self.assertIn('let size=start_layout::logo_size(prefs.panel_height,prefs.panel_position=="top");',PANEL)
        self.assertIn("logo.set_pixel_size(size);",PANEL)
        self.assertIn("button.set_size_request(size,size);",PANEL)
        self.assertIn("crate::resize_start_button(bar,prefs);",LIVE)
        self.assertIn("assert_eq!(logo_size(52,false),44);",LAYOUT)
        self.assertIn("assert_eq!(logo_size(52,true),46);",LAYOUT)
        self.assertIn("assert_eq!(logo_size(96,false),72);",LAYOUT)


if __name__=="__main__":
    unittest.main()
