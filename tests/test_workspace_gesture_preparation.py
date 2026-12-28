"""Source-level boundaries; the dedicated CI asserts actual renderer pixels."""
from pathlib import Path
import tomllib
import unittest

ROOT=Path(__file__).resolve().parents[1]
class WorkspaceGesturePreparation(unittest.TestCase):
    def test_fixture_is_compile_time_opt_in(self):
        manifest=tomllib.loads((ROOT/"melania-compositor/Cargo.toml").read_text())
        self.assertIn("workspace-gesture-fixture",manifest["features"])
        self.assertNotIn("workspace-gesture-fixture",manifest["features"]["default"])
        source=(ROOT/"melania-compositor/src/main.rs").read_text()
        self.assertIn('#[cfg(feature="workspace-gesture-fixture")]\nmod workspace_gesture_fixture;',source)
        self.assertIn('let gesture_preview:Option<melania_workspaces::gesture::Preview>=None;',source)
        fixture=(ROOT/"melania-compositor/src/workspace_gesture_fixture.rs").read_text()
        self.assertIn("YES_DISPOSABLE_XVFB",fixture)
        self.assertIn("fs::Permissions::from_mode(0o600)",fixture)
        self.assertIn("Duration::from_secs(8)",fixture)

    def test_preview_keeps_focus_and_workspace_mapping_until_release(self):
        source=(ROOT/"melania-compositor/src/main.rs").read_text()
        for token in ("fixture.preview(state.workspaces.current())",
                      "state.workspaces.workspace_of(window.id)==Some(preview.to)",
                      "gesture_source_end", "current","let _=state.switch_workspace(target);"):
            self.assertIn(token,source)
        self.assertIn("fs::Permissions::from_mode(0o600)",source)
        smoke=(ROOT/"scripts/smoke-workspace-gesture-preview.sh").read_text()
        for token in ("workspace 1","focused \"$aid\"","send CANCEL","send END",
                      "capture reduced-motion","capture half","capture quarter",
                      "MELANIA_WORKSPACE_SYNTHETIC_RENDERER_PIXELS=PASS"):
            self.assertIn(token,smoke)
        self.assertIn("red[2]-(a[2]-shift)",smoke)
        self.assertIn("blue[1]-(b[1]+1280-shift)",smoke)

if __name__=="__main__":unittest.main()
