"""Verify the headless lock-input probe wires real client/server evidence."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
CLIENT=(ROOT/"scripts/melania-qemu-wayland-client.c").read_text()
INJECT=(ROOT/"scripts/inject-qemu-native-input.py").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
HOST=(ROOT/"scripts/run-qemu-melania-native.sh").read_text()

class LockInputIsolation(unittest.TestCase):
    def test_gate_precedes_forwarding_and_rejects_new_surface_focus(self):
        input_code=BRIDGE.split("fn handle_input(",1)[1]
        self.assertLess(input_code.index("if state.lock_input.input_blocked()"),input_code.index("keyboard.input::<(),_>"))
        for marker in ("state.blocked_keys=state.blocked_keys.saturating_add(1)",
                       "state.blocked_buttons=state.blocked_buttons.saturating_add(1)",
                       "state.lifecycle.input_registry_mut().event"):
            self.assertIn(marker,input_code)
        commit=BRIDGE.split("fn commit(&mut self,surface:&WlSurface)",1)[1]
        self.assertLess(commit.index("self.lock_input.input_blocked()"),commit.index("if self.layer_pixels_mode"))
        self.assertIn('if self.lock_input.input_blocked(){return respond_error("Input isolation active");}',BRIDGE)
        self.assertIn("!self.lock_input.input_blocked()",BRIDGE)
    def test_positive_baseline_then_real_focus_revocation(self):
        self.assertIn("state.delivered_keys>=2 && state.delivered_buttons>=2",BRIDGE)
        probe=BRIDGE.split("if state.lock_input_probe{\n            if !state.lock_input.input_blocked()",1)[1].split("\n        }",1)[0]
        self.assertLess(probe.index("state.delivered_keys>=2 && state.delivered_buttons>=2"),
                        probe.index("begin_lock_input_isolation(&mut state)"))
        handoff=BRIDGE.split("fn begin_lock_input_isolation(",1)[1].split("\n}",1)[0]
        self.assertLess(handoff.index("state.session_reauth.begin_lock(&mut state.lock_input)"),
                        handoff.index("revoke_wayland_client_input(state);"))
        self.assertNotIn("revoke_wayland_input_for_lost_seat",handoff)
        self.assertNotIn("invalidate_for_seat_loss",handoff)
        self.assertIn("s.focused_keyboard || s.focused_pointer || s.key_events!=2 || s.button_events!=2",CLIENT)
        self.assertIn("wl_surface_commit(attempt);wl_surface_commit(s.surface);",CLIENT)
        self.assertIn("CLOCK_MONOTONIC",CLIENT)
        self.assertIn("MELANIA_NATIVE_LOCK_INPUT_CLIENT_READY=true",CLIENT)
        self.assertIn("MELANIA_NATIVE_LOCK_INPUT_CLIENT_READY=true",INJECT)
        self.assertIn("MELANIA_QEMU_NATIVE_LOCK_INPUT_INJECTED=true",INJECT)
    def test_requires_independent_client_and_server_receipts(self):
        for marker in ("MELANIA_NATIVE_LOCK_INPUT_BLOCKED_KEYS=2",
                       "MELANIA_NATIVE_LOCK_INPUT_BLOCKED_BUTTONS=2",
                       "MELANIA_NATIVE_LOCK_INPUT_GATE_PASS=true"):
            self.assertIn(marker,GUEST)
        for marker in ("MELANIA_QEMU_NATIVE_LOCK_INPUT_INJECTED=true",
                       "MELANIA_QEMU_NATIVE_LOCK_INPUT_ISOLATION_PASS=true",
                       "MELANIA_NATIVE_LOCK_INPUT_CLIENT_PASS=true"):
            self.assertIn(marker,HOST)
        self.assertIn("lock input probe requires isolated headless seat mode",BRIDGE)
        self.assertIn("MELANIA_NATIVE_SESSION_READY=false",BRIDGE)
        self.assertNotIn("confirm_outputs_covered(",BRIDGE)
if __name__=="__main__":
    unittest.main()
