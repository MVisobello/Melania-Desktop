"""The native input viewport must track only verified graphics modes."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
GBM=(ROOT/"melania-native/src/native_gbm_scanout.rs").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()


class NativeCandidateInputViewport(unittest.TestCase):
    def test_confirmed_layout_installed_before_wayland_advertisement_and_restored(self):
        candidate=BRIDGE.split("Ok(ModeTransitionNotice::Candidate",1)[1].split(
            "Ok(ModeTransitionNotice::ClientPresented",1)[0]
        self.assertIn("expected!=layout", candidate)
        self.assertLess(candidate.index("std::mem::replace(&mut state.direct_gpu_layout"),
                        candidate.index("state.output.change_current_state"))
        self.assertIn("layout:candidate_layout.clone()",GBM)
        self.assertIn("state.direct_gpu_layout!=expected",BRIDGE)
        self.assertIn("flip<input && input<pub",GUEST)
        self.assertIn("restore<reset && reset<ack",GUEST)

    def test_direct_relative_and_absolute_input_share_verified_viewport(self):
        self.assertIn("state.direct_gpu_layout.viewport().clamp_pointer(x,y)",BRIDGE)
        self.assertIn("event.position_transformed(viewport.size().into())",BRIDGE)
        self.assertIn("viewport.clamp_pointer(point.x,point.y)",BRIDGE)
