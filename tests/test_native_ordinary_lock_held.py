"""The ordinary lock fixture may publish only inside its retained-black lifetime."""
import importlib.util
import os
from pathlib import Path
import tempfile
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
SCRIPT=ROOT/"scripts/observe-qemu-native-lock-role-optics.py"
SPEC=importlib.util.spec_from_file_location("lock_hold_qmp",SCRIPT)
OBSERVER=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(OBSERVER)
P=OBSERVER.PREFIX
H="MELANIA_NATIVE_ORDINARY_LOCK_HELD_"
L="MELANIA_NATIVE_LOCK_WIRE_"
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()


class HeldLock(unittest.TestCase):
    def test_only_held_mode_can_publish_and_no_auth_or_restore_before_quit(self):
        held=BRIDGE.split("if !lock_wire_held {return Ok(());}",1)[1].split(
            "loop {std::thread::park();}",1)[0]
        self.assertEqual(BRIDGE.count("locker.lock()"),1)
        for before, after in (("verify()?;", "gate.confirm("),
                              ("gate.confirm(", "locker.lock()"),
                              ("locker.lock()", "MELANIA_NATIVE_ORDINARY_LOCK_HELD_PUBLISHED=true"),
                              ("gate.locker_died(", 'exchange(front,"dead"'),
                              ("INPUT_DROPPED", 'exchange(front,"input"')):
            self.assertLess(held.index(before),held.index(after))
        for marker in ("unlock_and_destroy(","request_unlock(","owner.release()","restore()"):
            self.assertNotIn(marker,held)

    def test_notes_restore_uses_owned_pixels_and_fresh_scanout_without_unlock(self):
        backend=(ROOT/"melania-native/src/native_gbm_scanout.rs").read_text()
        render=backend.split("fn qemu_gpu_frames_observed",1)[1].split(
            "let seat_restore=require_optical_seat",1)[0]
        self.assertIn("desktop_back.as_mut()",render)
        self.assertIn("upload_retained_shm_texture",render)
        self.assertIn("desktop_candidate.ok_or",render)
        self.assertLess(render.index("auth_staged.is_some_and"),render.index("upload_retained_shm_texture"))
        self.assertLess(render.index("wait_for_kms_page_flip_routed"),render.index("let result=observe("))
        self.assertNotIn("confirm_unlocked(",BRIDGE)
        self.assertNotIn("request_unlock(",BRIDGE)
        host=SCRIPT.read_text()
        self.assertIn("shot.read_bytes()!=(report/",host)
        self.assertIn("current[3] in {row[3] for row in proof}",host)

    def test_notes_input_gated_by_actual_optics_and_always_reclosed(self):
        scoped=BRIDGE.split("fn probe_qemu_ordinary_restored_notes_input(",1)[1].split(
            "fn probe_qemu_authenticated_wake_redraw",1)[0]
        self.assertIn("!state.lock_input.input_blocked()",scoped)
        self.assertIn("state.delivered_keys!=0 || state.delivered_buttons!=0",scoped)
        self.assertIn("NativeKeyboardTarget::Wayland(role.clone())",scoped)
        self.assertIn("state.ordinary_notes_input=None;",scoped)
        self.assertIn("revoke_wayland_input_for_lost_seat(state);",scoped)
        restored=BRIDGE.split("if front.restored_desktop {",1)[1].split("if !front.black",1)[0]
        self.assertLess(restored.index("staged.verify_fresh_front"),restored.index('exchange(front,"restored"'))
        self.assertLess(restored.index('exchange(front,"restored"'),restored.index("probe_qemu_ordinary_restored_notes_input("))
        client=(ROOT/"scripts/qemu-ordinary-lock-notes.c").read_text()
        self.assertIn("MELANIA_ORDINARY_NOTES_EXACT_FOCUS_CLICK_F9=1,2,2",client)
        self.assertIn("surface!=app->surface",client)
        self.assertIn("key!=67",client)
        host=SCRIPT.read_text()
        self.assertLess(host.index("move_notes(512)"),host.index("move_notes(16384)"))
        self.assertIn("out-of-window events reached the original Notes client",host)

    def test_offscreen_preparation_timing_does_not_replace_actual_request_bound(self):
        role=L+"CONFIGURED_BUFFER=true"
        prepared="MELANIA_NATIVE_ORDINARY_LOCK_GPU_PREPARED_INACTIVE_MS=7100"
        request=L+"REQUEST_PENDING=true"
        admitted="MELANIA_NATIVE_ORDINARY_LOCK_WIRE_AFTER_PREP_MS=100"
        left=P+"REMAINING_MS=7100 black=false"
        visible=P+"AWAITING phase=visible"
        rows=[prepared,request,role,admitted,left,visible]
        self.assertEqual(OBSERVER.prewarm_timing(rows,role,visible),(7100,100,7100))
        for wrong in ([request,prepared,role,admitted,left,visible],
                      [prepared,request,role,admitted,P+"REMAINING_MS=8100 black=false",visible]):
            with self.assertRaises(RuntimeError):
                OBSERVER.prewarm_timing(wrong,role,visible)

    def test_refusal_default_rejects_any_client_locked_marker(self):
        with tempfile.TemporaryDirectory() as work:
            serial=Path(work)/"serial"
            serial.write_text(L+"CLIENT_LOCKED_EXIT=true\n")
            with self.assertRaises(RuntimeError):
                OBSERVER.read_lines(serial)
            self.assertEqual(OBSERVER.read_lines(serial,held=True),[L+"CLIENT_LOCKED_EXIT=true"])

    def test_real_observer_never_echoes_a_premature_locked_or_changed_dead_fb(self):
        base=[L+"PEER_TRUSTED=true",L+"CONFIGURED_BUFFER=true"]
        def awaiting(phase,old,new,tag):
            return f"{P}AWAITING phase={phase} connector=36 crtc=35 old_fb={old} fb={new} nonce={tag*32}"
        visible=awaiting("visible",42,43,"a")
        black=awaiting("black",43,42,"b")
        dead=awaiting("dead",43,99,"c")
        before_black=base+[visible,P+"RECEIVED=visible",black]
        def marker(value,lines):
            return type("RegexMatch",(),{"groups":lambda _:tuple(value.split("=")[i].split()[0] for i in range(2,7)),
                                          "__getitem__":lambda _,i:value if i==0 else None})(),lines
        with tempfile.TemporaryDirectory() as work:
            root=Path(work)
            with patch.dict(os.environ,{"MELANIA_QEMU_NATIVE_VM":"YES_DISPOSABLE_QEMU",
                                        "MELANIA_LOCK_ROLE_VM_PLAN":"held"}):
                # If LOCKED appears after capture but before echo, only the visible
                # challenge may have crossed the guest channel.
                with patch.object(OBSERVER,"await_line",side_effect=[
                    marker(visible,base+[visible]),marker(black,before_black)]), \
                     patch.object(OBSERVER,"read_lines",side_effect=[
                    base+[visible],before_black+[H+"PUBLISHED=true"]]), \
                     patch.object(OBSERVER,"snap"),patch.object(OBSERVER.socket,"socket") as wire:
                    with self.assertRaisesRegex(RuntimeError,"before independent"):
                        OBSERVER.run(root/"qmp",root/"lock",root/"serial",root)
                    self.assertEqual(wire.return_value.__enter__.return_value.sendall.call_count,1)
                # The dead phase must still hold the very same black FB.
                with patch.object(OBSERVER,"await_line",side_effect=[
                    marker(visible,base+[visible]),marker(black,before_black),
                    marker(dead,before_black+[P+"RECEIVED=black",H+"PUBLISHED=true",
                                               H+"EXACT_DISCONNECT=true",dead])]), \
                     patch.object(OBSERVER,"read_lines",side_effect=[base+[visible],before_black]), \
                     patch.object(OBSERVER,"snap"),patch.object(OBSERVER.socket,"socket") as wire:
                    with self.assertRaisesRegex(RuntimeError,"FB changed"):
                        OBSERVER.run(root/"qmp",root/"lock",root/"serial",root)
                    self.assertEqual(wire.return_value.__enter__.return_value.sendall.call_count,2)
