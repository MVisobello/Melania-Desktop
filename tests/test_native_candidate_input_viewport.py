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
        self.assertIn("restore<reset && reset<bridge && ack<bridge",GUEST)
        self.assertIn("CONTINUOUS_KMS_ACK=2 generation=",GUEST)

    def test_viewport_gate_allows_worker_ack_either_side_of_bridge_restore(self):
        import subprocess
        body=GUEST.split("direct_SHM_missing_retained_mode_frame_test",1)[1].split(
            "awk '",1)[1].split("\n    '",1)[0]
        events = [
            "MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2",
            "MELANIA_NATIVE_RETAINED_MODE_APPLIED=1024x768 fb=40 vblank=0",
            "MELANIA_NATIVE_RETAINED_MODE_RENDERED_WHILE_ACTIVE fb=42 front=40",
            "MELANIA_NATIVE_RETAINED_MODE_CONTINUED=1024x768 fb=42 vblank=0",
            "MELANIA_NATIVE_CANDIDATE_INPUT_VIEWPORT=1024x768 windows=2",
            "MELANIA_NATIVE_WAYLAND_LIVE_MODE=1024x768 refresh_millihz=60004",
            "MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_COPIED=true",
            "MELANIA_NATIVE_LIVE_MODE_CLIENT_OBSERVED=1024x768 refresh_millihz=60004",
            "MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_PIXELS_MATCH=true",
            "MELANIA_NATIVE_RETAINED_MODE_REPEAT_RENDER fb=40 front=42",
            "MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb=40 vblank=0",
            "MELANIA_NATIVE_WAYLAND_CANDIDATE_FRAME_CALLBACK=true",
            "MELANIA_NATIVE_CANDIDATE_CALLBACK_CLIENT_CONFIRMED=true",
            "MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true",
            "MELANIA_NATIVE_ROLLBACK_SHM_PIXELS_MATCH fb=43 pinned=44",
            "MELANIA_NATIVE_RETAINED_MODE_RESTORED=1280x800 fb=43 vblank=0",
            "MELANIA_NATIVE_RETAINED_MODE_ROUNDTRIP_PASS=true",
            "MELANIA_NATIVE_RETAINED_MODE_SHM_BACKING_PUBLISHED=true",
        ]
        worker="MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=2"
        reset="MELANIA_NATIVE_RESTORED_INPUT_VIEWPORT=1280x800 windows=2"
        bridge="MELANIA_NATIVE_CONTINUOUS_KMS_ACK=2 generation=2"
        regular="MELANIA_NATIVE_NEXT_REGULAR_FRAME_RETAINED_PREVIEW_PIXELS=3 fb=44 front=43"
        ack3="MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=3"
        def run(order, followup=None):
            if followup is None:
                followup=[regular,ack3]
            return subprocess.run(["awk",body],input="\n".join(events+order+followup)+"\n",
                                  text=True,check=False).returncode
        self.assertEqual(run([worker,reset,bridge]),0)
        self.assertEqual(run([reset,worker,bridge]),0)
        self.assertNotEqual(run([worker,bridge,reset]),0)
        self.assertNotEqual(run([worker,bridge]),0)
        self.assertNotEqual(run([worker,reset,bridge],[ack3]),0)
        self.assertNotEqual(run([worker,reset,bridge],[regular.replace("front=43","front=42"),ack3]),0)

    def test_direct_relative_and_absolute_input_share_verified_viewport(self):
        self.assertIn("state.direct_gpu_layout.viewport().clamp_pointer(x,y)",BRIDGE)
        self.assertIn("event.position_transformed(viewport.size().into())",BRIDGE)
        self.assertIn("viewport.clamp_pointer(point.x,point.y)",BRIDGE)
