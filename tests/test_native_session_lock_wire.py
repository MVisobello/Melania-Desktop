"""Verify wire probe scope and no premature native lock confirmation."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[1]
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
CLIENT=(ROOT/"melania-native/src/bin/qemu-lock-wire-client.rs").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
HOST=(ROOT/"scripts/run-qemu-melania-native.sh").read_text()

class LockWire(unittest.TestCase):
    def test_manager_is_opt_in_and_kernel_peer_gated(self):
        for marker in ('MELANIA_NATIVE_LOCK_WIRE_PROBE','MELANIA_NATIVE_TRUSTED_LOCK_PID',
                       'trusted_lock_pid.map(|pid|','SessionLockManagerState::new::<BridgeState,_>',
                       'data.kernel_peer_pid==Some(pid)','libc::SO_PEERCRED',
                       'lock wire probe requires isolated headless mode',
                       'delegate_session_lock!(BridgeState)'):
            self.assertIn(marker,BRIDGE)
        self.assertIn('s.manager.is_some()',CLIENT)
        self.assertIn('MELANIA_NATIVE_LOCK_WIRE_UNTRUSTED_HIDDEN=true',CLIENT)
    def test_pending_surface_configured_without_locked_event(self):
        handler=BRIDGE.split('impl SessionLockHandler for BridgeState',1)[1].split('delegate_session_lock!',1)[0]
        self.assertIn('self.lock_input.request_lock()',handler)
        self.assertIn('revoke_wayland_input_for_lost_seat(self)',handler)
        self.assertIn('owner.id()==client.id()',handler)
        self.assertIn('self.output.owns(&output)',handler)
        self.assertIn('surface.with_pending_state',handler)
        self.assertNotIn('confirmation.lock()',handler)
        self.assertNotIn('confirm_outputs_covered(',handler)
        headless=BRIDGE.split("if !lock_wire_held {return Ok(());}",1)[0]
        refusal=BRIDGE.split("owner.release()?;\n                result?;",1)[1].split(
            "if state.lock_wire_pending.is_some()&&",1)[0]
        self.assertNotIn('confirm_outputs_covered(',headless)
        self.assertNotIn('locker.lock()',refusal)
        self.assertIn('state.lock_wire_pending.take();',refusal)
        self.assertIn('self.lock_wire_pending.take()',BRIDGE)
        self.assertIn('metadata.width==1280&&metadata.height==800',BRIDGE)
        self.assertIn('r.ack_configure(serial)',CLIENT)
        self.assertIn('surface.attach(Some(&buffer)',CLIENT)
        self.assertIn('if s.locked{return Err',CLIENT)
        self.assertIn('!s.finished||!s.released',CLIENT)
    def test_kms_client_does_not_conflate_protocol_ack_with_scanout(self):
        self.assertIn('if kms_locker && std::env::var("MELANIA_QEMU_LOCK_WIRE_KMS")',CLIENT)
        self.assertLess(CLIENT.index('||s.locked||s.finished'),CLIENT.index('surface.commit()'))
        branch=CLIENT.split('if kms_locker {',1)[1].split('for _ in 0..4{',1)[0]
        self.assertLess(branch.index('if s.finished'),branch.index('if s.locked'))
        self.assertLess(branch.index('MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true'),
                        branch.index('std::process::exit(0)'))
        self.assertNotIn('.unlock_and_destroy(',branch)
    def test_guest_and_host_require_separate_wire_evidence(self):
        for marker in ('LOCK_WIRE_PEER_TRUSTED=false','LOCK_WIRE_PEER_TRUSTED=true',
                       'LOCK_WIRE_SURFACE_CONFIGURED=true','LOCK_WIRE_CONFIGURED_BUFFER=true',
                       'LOCK_WIRE_REFUSED_NO_SCANOUT=true','LOCK_WIRE_CLIENT_ACK=true',
                       'LOCK_WIRE_CLIENT_REFUSED=true','MELANIA_QEMU_NATIVE_LOCK_WIRE_PASS=true'):
            self.assertIn(marker,GUEST)
        self.assertIn('melania-lock-wire-client=$lock_wire_probe',HOST)
        self.assertIn('MELANIA_QEMU_NATIVE_LOCK_WIRE_PASS=true',HOST)
        self.assertIn('MELANIA_NATIVE_LOCK_WIRE_UNTRUSTED_HIDDEN=true',HOST)
        self.assertIn('pub fn native_login_authorized(&self)->bool {false}',(ROOT/"melania-native/src/session_prerequisites.rs").read_text())

if __name__=="__main__":
    unittest.main()
