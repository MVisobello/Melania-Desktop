"""Stage125: real USB Escape -> Smithay XDG popup_done -> kernel CRTC clearance.

Mock only QMP command transport in the unit test. The actual frame2/frame3
kernel/CRTC evidence remains mandatory in the full QEMU workflow.
"""
import json
import runpy
import unittest
from pathlib import Path
from types import SimpleNamespace
from unittest.mock import Mock, patch

ROOT=Path(__file__).resolve().parents[1]
POLICY=(ROOT/"melania-native/src/native_popup_layout.rs").read_text()
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
CLIENT=(ROOT/"melania-native/src/bin/qemu-xdg-popup-client.rs").read_text()
QMP=(ROOT/"scripts/capture-qemu-real-xdg-popup.py").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
HOST=(ROOT/"scripts/run-qemu-melania-native.sh").read_text()

class _FakeIo:
    def __init__(self):
        self.sent=[]
        self.answers=iter([b'{"QMP":{"version":{}}}\n',
                           b'{"return":{}}\n',b'{"return":{}}\n'])
    def readline(self):
        return next(self.answers)
    def write(self,blob):
        self.sent.append(json.loads(blob))
class _FakeSocket:
    def __init__(self):
        self.io=_FakeIo()
    def __enter__(self):
        return self
    def __exit__(self,*_):
        pass
    def settimeout(self,_):
        pass
    def connect(self,_):
        pass
    def makefile(self,*_,**__):
        return self.io

class RealUsbPopupEscapeStage125(unittest.TestCase):
    def test_input_scope_and_real_wayland_protocol_are_required(self):
        for token in ("escape_popup_target(","visited.contains(child)",
                      "hidden_or_unacknowledged_roles_never_intercept_escape"):
            self.assertIn(token,POLICY)
        for token in ("checked_sub(8)==Some(1)",
                      "event.state()==KeyState::Released",
                      "state.popup_escape_held=true",
                      "self.lifecycle.seat_active()",
                      "popup.send_popup_done()",
                      "self.evict_native_popup(popup.wl_surface())",
                      "MELANIA_NATIVE_XDG_POPUP_ESCAPE_DISMISSED="):
            self.assertIn(token,BRIDGE)
        for token in ("xdg_popup::Event::PopupDone",
                      "MELANIA_NATIVE_REAL_POPUP_CLIENT_POPUP_DONE_AFTER_ESCAPE=true",
                      "while !state.popup_done_after_frame2",
                      "popup.destroy()"):
            self.assertIn(token,CLIENT)

    def test_actual_crtc_pixels_must_precede_usb_escape_and_cleanup(self):
        shown=QMP.index("capture_until(args.qmp,args.popup,True")
        pressed=QMP.index('qmp_key(args.qmp,"esc",True)')
        dismissed=QMP.index("MELANIA_NATIVE_REAL_POPUP_CLIENT_POPUP_DONE_AFTER_ESCAPE=true")
        cleared=QMP.index("capture_until(args.qmp,args.cleared,False")
        self.assertLess(shown,pressed)
        self.assertLess(pressed,dismissed)
        self.assertLess(dismissed,cleared)
        for token in ("MELANIA_NATIVE_REAL_POPUP_CLIENT_POPUP_DONE_AFTER_ESCAPE=true",
                      "MELANIA_NATIVE_XDG_POPUP_ESCAPE_DISMISSED=2",
                      "MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true",
                      "MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true"):
            self.assertIn(token,GUEST)
        self.assertIn("MELANIA_QEMU_XDG_POPUP_USB_ESC_POPUP_DONE=true",HOST)
        self.assertIn("MELANIA_QEMU_XDG_POPUP_DESTROY_CRTC_CLEARED=true",HOST)

    def test_minimize_and_parent_close_evict_nested_popups_atomically(self):
        # The real bridge must hide the toplevel *before* repairing focus,
        # remove all child roles, then submit a single KMS scene update.
        self.assertIn("pub fn popup_descendant_teardown_order",POLICY)
        self.assertIn("parent_minimize_clears_all_nested_menus",POLICY)
        lifecycle=BRIDGE[BRIDGE.index("fn minimize_request(&mut self"): ]
        minimize=lifecycle[:lifecycle.index("fn toplevel_destroyed(")]
        close=BRIDGE[BRIDGE.index("fn retire_native_window("):
                     BRIDGE.index("impl CompositorHandler for BridgeState")]
        self.assertIn("self.retire_native_window(top.wl_surface().clone());",BRIDGE)
        self.assertIn("self.retire_native_window(surface);",BRIDGE)
        self.assertLess(minimize.index("self.dynamic_scene.set_visible(key,false)"),
                        minimize.index("self.evict_native_popup_tree(&surface,true,true)"))
        self.assertLess(minimize.index("self.evict_native_popup_tree(&surface,true,true)"),
                        minimize.index("self.submit_continuous_frame()"))
        self.assertIn("scene_changed|=self.evict_native_popup_tree(&surface,true,true)",minimize)
        self.assertIn("if removed || popup_damage || gpu_removed {",close)
        self.assertIn("self.note_scene_change();",close)
        self.assertIn("let popup_damage=self.evict_native_popup_tree(&surface,true,true)",close)
        self.assertIn("if self.continuous_kms_mode &&",close)
        self.assertLess(close.index("let popup_damage=self.evict_native_popup_tree("),
                        close.index("self.note_scene_change();"))
        self.assertNotIn("for popup in descendants",close)
        cleanup=BRIDGE[BRIDGE.index("fn evict_native_popup_tree("):
                       BRIDGE.index("/// Esc from the real active libinput seat")]
        self.assertIn("popup_descendant_teardown_order(",cleanup)
        self.assertIn("if scene_changed && !defer_redraw",cleanup)
        self.assertLess(cleanup.index("self.native_popup_roles.retain("),
                        cleanup.index("keyboard.set_focus(self,replacement.clone()"))

    def test_minimize_revokes_only_own_input_and_old_press_serial(self):
        lifecycle=BRIDGE[BRIDGE.index("fn minimize_request(&mut self"): ]
        minimize=lifecycle[:lifecycle.index("fn toplevel_destroyed(")]
        self.assertIn("self.cancel_surface_grab(&surface);",minimize)
        self.assertNotIn("self.window_interaction.cancel();",minimize)
        self.assertIn("self.last_xdg_press=None;",minimize)
        self.assertLess(minimize.index("if !model.minimize(){return;}"),
                        minimize.index("self.cancel_surface_grab(&surface);"))
        self.assertLess(minimize.index("self.last_xdg_press=None;"),
                        minimize.index("self.evict_native_popup_tree(&surface,true,true)"))
        # Rust's actual pointer-grab policy must retain a foreign active grab.
        interaction=(ROOT/"melania-native/src/window_interaction.rs").read_text()
        self.assertIn("fn role_transition_cancels_only_matching_grab()",interaction)
        self.assertIn("self.window_interaction.cancel_for_key(key)",BRIDGE)

    def test_close_redraws_orphan_popup_even_without_parent_scene_slot(self):
        close=BRIDGE[BRIDGE.index("fn retire_native_window("):
                     BRIDGE.index("impl CompositorHandler for BridgeState")]
        self.assertIn("self.retire_native_window(top.wl_surface().clone());",BRIDGE)
        self.assertIn("self.retire_native_window(surface);",BRIDGE)
        self.assertIn("let parent_key=if reserve_gpu_slot {",close)
        self.assertIn("self.known_window_surfaces.begin_retirement(&surface)",close)
        self.assertIn("self.known_window_surfaces.remove(&surface)",close)
        self.assertIn("} else {false};",close)
        self.assertIn("if removed || popup_damage || gpu_removed {",close)
        self.assertLess(close.index("let popup_damage=self.evict_native_popup_tree("),
                        close.index("let parent_key=if reserve_gpu_slot {"))
        self.assertLess(close.index("let parent_key=if reserve_gpu_slot {"),
                        close.index("self.known_window_surfaces.remove(&surface)"))
        self.assertLess(close.index("if removed || popup_damage || gpu_removed {"),
                        close.index("if let Some(key)=parent_key {",close.index("if removed || popup_damage || gpu_removed {")))
        self.assertLess(close.index("self.note_scene_change();"),
                        close.index("self.submit_continuous_frame()"))
        self.assertEqual(close.count("self.submit_continuous_frame()"),1)

    def test_minimized_buffer_commit_remains_hidden_and_cannot_gain_focus(self):
        commit=BRIDGE[BRIDGE.index("// A valid buffer committed AFTER minimize"):]
        commit=commit[:commit.index("// Retain at most one not-yet-submitted")]
        self.assertIn("window.state()==WindowDisplayState::Minimized",commit)
        self.assertIn("self.dynamic_scene.set_visible(key,false)",commit)
        self.assertLess(BRIDGE.index("self.dynamic_scene.upsert(key,x,y,pixels)"),
                        BRIDGE.index("self.dynamic_scene.set_visible(key,false)",
                                     BRIDGE.index("// A valid buffer committed AFTER minimize")))
        focus=BRIDGE[BRIDGE.index("// Never grant first keyboard focus to a minimized role"):]
        focus=focus[:focus.index("self.note_scene_change();")]
        self.assertIn("self.dynamic_scene.is_visible(key)==Some(true)",focus)
        model=(ROOT/"melania-native/src/dynamic_window_scene.rs").read_text()
        self.assertIn("fn minimized_layered_window_retains_pixels_but_never_captures_pointer()",model)
        self.assertIn("if self.is_visible(key)==Some(true)",model)

    def test_real_xdg_popup_grab_checks_seat_press_serial_and_nested_stack(self):
        self.assertIn("pub fn popup_click_dismissals",POLICY)
        self.assertIn("grabbed_popup_click_preserves_only_matching_ancestor_chain",POLICY)
        self.assertIn("malformed_popup_grab_cycles_cannot_hijack_other_client",POLICY)
        grab=BRIDGE[BRIDGE.index("fn grab(&mut self,popup:PopupSurface"):
                    BRIDGE.index("fn reposition_request(",BRIDGE.index("fn grab(&mut self,popup:PopupSurface"))]
        for required in ("self.seat.owns(&seat)","self.lifecycle.seat_active()",
                         "pressed==&parent && *issued==serial",
                         "self.grabbed_popup_roles.last().is_none_or(",
                         "self.grabbed_popup_roles.len()>=8",
                         "self.grabbed_popup_roles.push(popup.wl_surface().clone())",
                         "MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true"):
            self.assertIn(required,grab)
        self.assertLess(grab.index("if !serial_matches || !nested_ok"),
                        grab.index("self.grabbed_popup_roles.push("))
        self.assertIn("if popup_pressed_removed {self.last_popup_press=None;}",BRIDGE)
        self.assertIn("self.grabbed_popup_roles.retain(|role|!removal.contains(role))",BRIDGE)

    def test_real_outside_press_closes_once_without_click_through(self):
        handler=BRIDGE[BRIDGE.index("InputEvent::PointerButton {event} =>"): ]
        # PointerButton is the last input arm; bound its block at the real
        # emitted button frame, not at a nonexistent later InputEvent arm.
        end=handler.index("pointer.frame(state);",
                          handler.index("let button_serial=SERIAL_COUNTER.next_serial();"))
        handler=handler[:end+len("pointer.frame(state);")]
        self.assertIn("state.dismiss_grabbed_popups_on_press(point)",handler)
        self.assertIn("state.suppressed_popup_button=Some(event.button_code());",handler)
        self.assertIn("if state.suppressed_popup_button==Some(event.button_code())",handler)
        self.assertLess(handler.index("state.dismiss_grabbed_popups_on_press(point)"),
                        handler.index("pointer.button(state,&ButtonEvent{"))
        self.assertIn("state.last_popup_press=state.pointer_target(point)",handler)
        dismissal=BRIDGE[BRIDGE.index("fn dismiss_grabbed_popups_on_press("):
                         BRIDGE.index("/// Esc from the real active libinput seat")]
        self.assertIn("popup_click_dismissals(",dismissal)
        self.assertIn("let outermost=removals.last()",dismissal)
        self.assertEqual(dismissal.count("self.evict_native_popup(&outermost)"),1)
        self.assertIn("self.grabbed_popup_roles.is_empty()",dismissal)
        # VT pause now calls the shared *real Rust* seat revoker, while a
        # single physical input-device removal retains its direct reset.
        # Follow the callsite and check the complete helper implementation,
        # rather than relying on duplicated inline revocation code.
        revoker=BRIDGE[BRIDGE.index("fn revoke_wayland_input_for_lost_seat("):
                       BRIDGE.index("/// Revalidate the live lease after calloop dispatch")]
        for lifecycle in ("InputEvent::DeviceRemoved", "SessionEvent::PauseSession"):
            begin=BRIDGE.index(lifecycle)
            if lifecycle=="InputEvent::DeviceRemoved":
                final=BRIDGE.index("state.grabbed_popup_roles.clear();",begin)
                block=BRIDGE[begin:final]
            else:
                callback=BRIDGE[begin:BRIDGE.index("SessionEvent::ActivateSession=>",begin)]
                self.assertIn("revoke_wayland_input_for_lost_seat(state);",callback)
                self.assertLess(callback.index("state.native_presentation_guard.revoke();"),
                                callback.index("revoke_wayland_input_for_lost_seat(state);"))
                block=revoker
                self.assertIn("state.grabbed_popup_roles.clear();",block)
            self.assertIn("state.last_popup_press=None;",block)
            self.assertIn("state.suppressed_popup_button=None;",block)
            self.assertLess(block.index("state.last_popup_press=None;"),
                            block.index("state.suppressed_popup_button=None;"))

    def test_real_qemu_usb_click_issues_wl_pointer_grab_before_popup_map(self):
        for token in ("wl_pointer::Event::Button","wl_seat::WlSeat",
                      "MELANIA_NATIVE_REAL_POPUP_GRAB_PARENT_READY=true",
                      "MELANIA_NATIVE_REAL_POPUP_USB_BUTTON_SERIAL_RECEIVED=true",
                      "popup.grab(&seat,serial)",
                      "MELANIA_NATIVE_REAL_POPUP_GRAB_REQUEST_FROM_USB_SERIAL=true"):
            self.assertIn(token,CLIENT)
        self.assertLess(CLIENT.index("popup.grab(&seat,serial)"),
                        CLIENT.index("popup_surface.commit();"))
        self.assertIn("MELANIA_QEMU_XDG_POPUP_GRAB=YES_QEMU_VM",GUEST)
        for token in ('qmp_mouse(args.qmp,"press")',
                      'MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true',
                      'qmp_mouse(args.qmp,"release")',
                      "MELANIA_QEMU_XDG_POPUP_REAL_USB_GRAB=true"):
            self.assertIn(token,QMP)
        self.assertLess(QMP.index('qmp_mouse(args.qmp,"press")'),
                        QMP.index("MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true"))
        self.assertLess(QMP.index("MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true"),
                        QMP.index('qmp_mouse(args.qmp,"release")'))
        self.assertIn("MELANIA_QEMU_XDG_POPUP_REAL_USB_GRAB=true",HOST)
        fn=runpy.run_path(str(ROOT/"scripts/capture-qemu-real-xdg-popup.py"))["qmp_mouse"]
        for action in ("move","press","release"):
            sockets=[]
            def make_socket(*_):
                sock=_FakeSocket()
                sockets.append(sock)
                return sock
            fake=SimpleNamespace(AF_UNIX=1,SOCK_STREAM=1,socket=make_socket)
            with patch.dict(fn.__globals__,{"socket":fake}):
                fn(Path("/unused-QMP"),action)
            payload=sockets[0].io.sent[1]["arguments"]["events"]
            self.assertEqual(sockets[0].io.sent[1]["execute"],"input-send-event")
            if action=="move":
                self.assertEqual([e["type"] for e in payload],["abs","abs"])
            else:
                self.assertEqual(payload[0]["data"]["button"],"left")
                self.assertEqual(payload[0]["data"]["down"],action=="press")

    def test_udev_gpu_loss_revokes_popup_input_grabs_without_seat_callback(self):
        # The udev callback directly changes NativeLifecycle; there is no
        # subsequent SessionEvent::PauseSession that would do this cleanup.
        callback=BRIDGE[BRIDGE.index("let reason=state.gpu_watch.observe(&change);"):]
        callback=callback[:callback.index("let live_stream=std::env::var(")]
        self.assertIn("state.lifecycle.on_session(SessionEvent::PauseSession);",callback)
        self.assertIn("revoke_wayland_input_for_lost_seat(state);",callback)
        # Kernel udev revoke must suspend the real shared libinput context,
        # not only skip dispatching events after the GPU is gone.
        self.assertIn("udev_input_context.suspend();",callback)
        self.assertLess(callback.index("state.native_presentation_guard.revoke();"),
                        callback.index("revoke_wayland_input_for_lost_seat(state);"))
        self.assertLess(callback.index("revoke_wayland_input_for_lost_seat(state);"),
                        callback.index("udev_input_context.suspend();"))
        self.assertLess(callback.index("udev_input_context.suspend();"),
                        callback.index('MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED='))
        revoker=BRIDGE[BRIDGE.index("fn revoke_wayland_input_for_lost_seat("):
                       BRIDGE.index("/// Revalidate the live lease after calloop dispatch")]
        for token in ("revoke_wayland_focus_for_lost_seat(state);",
                      "set_data_device_focus(&state.display_handle,&state.seat,None);",
                      "set_primary_focus(&state.display_handle,&state.seat,None);",
                      "clear_primary_selection(&state.display_handle,&state.seat);",
                      "state.last_xdg_press=None;",
                      "state.last_popup_press=None;",
                      "state.suppressed_popup_button=None;",
                      "state.grabbed_popup_roles.clear();",
                      "state.popup_escape_held=false;",
                      "state.snap_keys.reset();",
                      "state.keyboard_window_cycle.reset();",
                      "state.tab_keys.reset();"):
            self.assertIn(token,revoker)

    def test_late_parent_ready_leaves_a_separate_bounded_proof_window(self):
        fn=runpy.run_path(str(ROOT/"scripts/capture-qemu-real-xdg-popup.py"))["main"]
        args=SimpleNamespace(serial=Path("/serial"),qmp=Path("/qmp"),
                             popup=Path("/popup"),cleared=Path("/cleared"),timeout=2050)
        markers, captures=Mock(),Mock()
        fake_time=SimpleNamespace(monotonic=Mock(side_effect=[0,2049,2050,2052]))
        with patch.dict(fn.__globals__,{
            "time":fake_time,"wait_marker":markers,"qmp_mouse":Mock(),
            "qmp_key":Mock(),"capture_until":captures,
        }), patch("argparse.ArgumentParser.parse_args",return_value=args):
            self.assertEqual(fn(),0)
        self.assertEqual(markers.call_args_list[0].args[2],2050)
        proof=markers.call_args_list[1:]
        self.assertTrue(all(call.args[2]==2094 for call in proof))
        self.assertTrue(any("POPUP_DONE" in call.args[1] for call in proof))
        self.assertEqual([call.args[2] for call in captures.call_args_list],[True,False])
        self.assertEqual([call.args[3] for call in captures.call_args_list],[2055,2057])
        self.assertIn('--timeout 2050 > "$report/qmp-real-xdg-popup.log"',HOST)

    def test_failed_popup_input_proof_releases_held_devices(self):
        fn=runpy.run_path(str(ROOT/"scripts/capture-qemu-real-xdg-popup.py"))["main"]
        args=SimpleNamespace(serial=Path("/serial"),qmp=Path("/qmp"),
                             popup=Path("/popup"),cleared=Path("/cleared"),timeout=10)
        for failure, expected_mouse, expected_key in (
            ("MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true",
             ["move","press","release"],[]),
            ("MELANIA_NATIVE_XDG_POPUP_ESCAPE_DISMISSED=2",
             ["move","press","release"],[True,False]),
        ):
            def wait(_serial,marker,_deadline):
                if marker==failure:
                    raise TimeoutError("missing real acknowledgement")
            mouse,key=Mock(),Mock()
            with patch.dict(fn.__globals__,{
                "wait_marker":wait,"qmp_mouse":mouse,"qmp_key":key,
                "capture_until":Mock(),
            }), patch("argparse.ArgumentParser.parse_args",return_value=args):
                with self.assertRaisesRegex(TimeoutError,"missing real acknowledgement"):
                    fn()
            self.assertEqual([c.args[1] for c in mouse.call_args_list],expected_mouse)
            self.assertEqual([c.args[2] for c in key.call_args_list],expected_key)

    def test_qmp_emits_actual_usb_key_press_and_release(self):
        fn=runpy.run_path(str(ROOT/"scripts/capture-qemu-real-xdg-popup.py"))["qmp_key"]
        sockets=[]
        def make_socket(*_):
            sock=_FakeSocket()
            sockets.append(sock)
            return sock
        fake=SimpleNamespace(AF_UNIX=1,SOCK_STREAM=1,socket=make_socket)
        with patch.dict(fn.__globals__,{"socket":fake}):
            fn(Path("/no-actual-QMP"),"esc",True)
            fn(Path("/no-actual-QMP"),"esc",False)
        self.assertEqual(len(sockets),2)
        for down,sock in zip((True,False),sockets):
            self.assertEqual(sock.io.sent[0]["execute"],"qmp_capabilities")
            event=sock.io.sent[1]
            self.assertEqual(event["execute"],"input-send-event")
            payload=event["arguments"]["events"][0]["data"]
            self.assertEqual(payload["key"],{"type":"qcode","data":"esc"})
            self.assertEqual(payload["down"],down)

if __name__=="__main__":
    unittest.main()
