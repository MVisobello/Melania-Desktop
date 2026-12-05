"""Boundary checks for the native XWayland asynchronous first attachment."""
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()


class NativeXWayland(unittest.TestCase):
    def test_only_shell_roots_can_wait_and_never_frame_done_during_wait(self):
        hold, replay = BRIDGE.split("fn hold_native_x11_initial_buffer(", 1)[1].split(
            "fn replay_native_x11_initial_buffers(", 1
        )
        self.assertIn("get_role(surface)==Some(XWAYLAND_SHELL_ROLE)", hold)
        self.assertIn("native_x11_initial_buffers.len()>=16", hold)
        self.assertIn("self.client_dmabuf_epochs.admits(&buffer.id(),Some(epoch))", hold)
        self.assertNotIn("submit_continuous_frame", hold)
        self.assertNotIn(".done(", hold)
        replay = replay.split("fn queue_native_x11_direct_buffer", 1)[0]
        self.assertIn("self.native_clipboard_epoch()==Some(*epoch)", replay)
        self.assertIn("received.elapsed()<Duration::from_secs(3)", replay)
        self.assertLess(replay.index("fresh && self.native_x11_admitted(role)"),
                        replay.index("self.queue_native_x11_direct_buffer"))

    def test_native_seat_uses_one_real_keyboard_target_for_x11(self):
        target, seat = BRIDGE.split("enum NativeKeyboardTarget", 1)[1].split(
            "impl SeatHandler for BridgeState", 1
        )
        self.assertIn("Self::X11{window,..}=>KeyboardTarget::enter(window", target)
        self.assertIn("Some(Cow::Borrowed(self.surface()))", target)
        self.assertIn("self.native_clipboard_epoch().is_none()", target)
        self.assertIn("!self.native_x11_admitted(&role)", target)
        self.assertIn("window.wl_surface().as_ref()!=Some(&role)", target)
        self.assertIn("type KeyboardFocus=NativeKeyboardTarget", seat)
        dispatch = seat.split("fn cursor_image(", 1)[0]
        self.assertNotIn("KeyboardTarget::enter", dispatch)
        self.assertIn("focused.map(NativeKeyboardTarget::surface)", dispatch)

    def test_refocus_after_teardown_preserves_the_distinct_pointer_target(self):
        needle = "let target=self.pointer_target(self.pointer_position);"
        paths = [body for body in BRIDGE.split(needle)[1:]
                 if "let keyboard_target=" in body[:250]]
        self.assertEqual(len(paths), 3)
        for body in paths:
            first = body.split("pointer.frame(self);", 1)[0]
            self.assertIn("keyboard.set_focus(self,keyboard_target,", first)
            self.assertIn("pointer.motion(self,target,", first)
            self.assertNotIn("let target=self.native_keyboard_target", first)

    def test_cleanup_and_real_presentation_paths(self):
        root = BRIDGE.split("fn queue_native_x11_direct_buffer(", 1)[1].split(
            "fn native_x11_admitted", 1
        )[0]
        self.assertIn("self.direct_gpu_clients.stage(surface.clone(),buffer.clone())", root)
        self.assertIn("self.submit_continuous_frame()", root)
        self.assertNotIn(".done(", root)
        self.assertIn("self.native_x11_initial_buffers.retain(|(_,held,_,_)|held!=buffer)", BRIDGE)
        self.assertIn("state.drain_native_x11_initial_buffers();", BRIDGE)
        self.assertIn("self.drain_native_x11_initial_buffers();", BRIDGE)
