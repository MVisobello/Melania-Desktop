from pathlib import Path
import subprocess
import unittest

ROOT = Path(__file__).resolve().parents[1]
PREFLIGHT = (ROOT / "melania-native/src/native_atomic_output_test.rs").read_text()
GBM = (ROOT / "melania-native/src/native_gbm_scanout.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()


class NativeAtomicOutputTest(unittest.TestCase):
    def test_one_test_only_for_complete_inventory_with_exact_existing_modes(self):
        plane = PREFLIGHT.split('fn primary_plane(', 1)[1].split('fn test_targets(', 1)[0]
        self.assertIn("PlaneType::Primary", plane)
        preflight = PREFLIGHT.split('fn test_targets(', 1)[1].split('pub(crate) struct LiveModeCohort', 1)[0]
        for marker in ("before.active.len()!=targets.len()", "target.route==*route", "trial_ids.insert",
                       "route.original_fb==target.owned_framebuffer", "primary_plane(card,route,&planes)?;",
                       'b"MODE_ID"', 'b"ACTIVE"', 'b"CRTC_ID"',
                       "AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET",
                       "verify_unchanged_scanout_epoch", "unchanged_since(&baseline)"):
            self.assertIn(marker, preflight)
        test = preflight.index("card.atomic_commit(AtomicCommitFlags::TEST_ONLY")
        apply = preflight.index("card.atomic_commit(flags,request)")
        self.assertIn("Commit::Present=>AtomicCommitFlags::PAGE_FLIP_EVENT|AtomicCommitFlags::ALLOW_MODESET", preflight)
        self.assertLess(apply, preflight.index("for &crtc in &crtcs {router.arm_flip(crtc)?;}"))
        self.assertLess(preflight.index("router.arm_flip(crtc)?"), preflight.index("wait_for_kms_page_flip_routed("))
        self.assertLess(test, preflight.index("verify_unchanged_scanout_epoch", test))
        self.assertLess(preflight.index("verify_unchanged_scanout_epoch", test), apply)
        self.assertEqual(preflight.count("card.atomic_commit("), 2)
        self.assertNotIn(".set_crtc(", preflight)
        multi = GBM.split("pub fn qemu_multi_output_gpu_frames(", 1)[1]
        self.assertLess(multi.index("test_active_targets"), multi.index("NativeMultiOutputFlips::capture"))
        self.assertIn("MELANIA_NATIVE_ATOMIC_TARGETS_TEST_ONLY_PASS outputs=1", GUEST)

    def test_two_output_timeout_requires_real_pairs_and_full_window(self):
        check_section = GUEST.split("MELANIA_NATIVE_VM_DUAL_MODE_TIMEOUT=YES_DISPOSABLE_QEMU", 1)[1]
        awk = check_section.split("  awk '", 1)[1].split("\n  '", 1)[0]
        events = [
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CANDIDATE connector=36 crtc=35 fb=54 width=1024 height=768 refresh_millihz=60004",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CANDIDATE connector=43 crtc=42 fb=55 width=1024 height=768 refresh_millihz=60004",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_VISIBLE outputs=2 timeout_seconds=50",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_NEXT_FLIP connector=36 crtc=35 fb=56",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_NEXT_FLIP connector=43 crtc=42 fb=57",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_LAYOUT=2048x768",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_ROLLBACK connector=36 crtc=35 fb=31 width=1280 height=800 refresh_millihz=74994",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_ROLLBACK connector=43 crtc=42 fb=53 width=1024 height=768 refresh_millihz=60004",
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_TIMEOUT_RESTORED outputs=2 elapsed_ms=50011",
            "MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true",
        ]

        def check(lines):
            return subprocess.run(["awk", awk], input="\n".join(lines)+"\n",
                                  text=True, capture_output=True, check=False).returncode

        self.assertEqual(check(events), 0)
        self.assertNotEqual(check(events[:1]+events[2:]), 0)
        self.assertNotEqual(check(events[:4]+[events[3]]+events[5:]), 0)
        self.assertNotEqual(check(events[:4]+events[5:]), 0)
        self.assertNotEqual(check(events[:4]+events[5:6]+events[4:5]+events[6:]), 0)
        for index, key, wrong in ((7, "crtc=42", "crtc=44"), (7, "fb=53", "fb=55"),
                                  (8, "50011", "49999"), (7, "width=1024", "width=1280"),
                                  (4, "fb=57", "fb=55"), (7, "fb=53", "fb=57"),
                                  (5, "2048x768", "2304x768")):
            broken = events.copy()
            broken[index] = broken[index].replace(key, wrong)
            self.assertNotEqual(check(broken), 0)

    def test_disposable_secondary_modesets_and_restores_only_the_owned_route(self):
        fixture = PREFLIGHT.split("pub fn with_qemu_secondary_output(", 1)[1]
        for marker in ("original.single_active()", "connector::Interface::Virtual",
                       "info.interface_id()!=2", "before.framebuffer().is_some()",
                       "state.possible_crtcs()", "verify_unchanged_scanout_epoch",
                       "conn.current_encoder()!=Some(*encoder)", "crtc.framebuffer()!=Some(fb)"):
            self.assertIn(marker, fixture)
        try_apply = fixture.index("AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,activate")
        apply = fixture.index("card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,activate)")
        work = fixture.index("run(guard)")
        try_restore = fixture.index("AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,detach")
        restore = fixture.index("card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,detach)")
        self.assertLess(try_apply, apply)
        self.assertLess(apply, work)
        self.assertLess(work, try_restore)
        self.assertLess(try_restore, restore)
        self.assertIn("verify_lower(false)?", fixture[restore:])
        self.assertIn("MELANIA_NATIVE_VM_BOOTSTRAP_SECONDARY=YES_DISPOSABLE_QEMU", GUEST)

    def test_active_disconnect_never_modesets_after_withdrawal(self):
        fixture = PREFLIGHT.split("pub fn with_qemu_secondary_output(", 1)[1]
        observer = fixture.split("if observe_active_disconnect {", 1)[1].split(
            "let work=(||", 1)[0]
        self.assertIn("verify_lower(true)?", observer)
        self.assertIn("verify_unchanged_scanout_epoch", observer)
        self.assertIn("if !owned && !detached", observer)
        self.assertNotIn(".atomic_commit(", observer)
        self.assertNotIn(".page_flip(", observer)
        active = GUEST.split('MELANIA_NATIVE_VM_REPLAY_ACTIVE_DISCONNECT_SCENE=YES_DISPOSABLE_QEMU', 1)[1]
        arm = active.index('ACTIVE_VIRTUAL_DISCONNECT_ARMED')
        held = active.index('HOTPLUG_SURVIVOR_LEASE_CLOSED', arm)
        ensure_disabled = active.index('== disabled ]] || exit 2', held)
        reconnect = active.index('on > "$second/status"', ensure_disabled)
        self.assertLess(held, reconnect)
        self.assertIn('$(cat "$second/enabled")" == enabled', active[:held])
        self.assertIn('closed<held&&held<scan&&scan<handoff&&handoff<withdraw&&withdraw<survivor&&survivor<reconnect&&reconnect<commit&&commit<redraw_ack&&redraw_ack<done&&done<span_commit&&span_commit<span_ack_first&&span_ack_first<span_ack_last&&span_ack_last<span_done&&span_done<after&&after<replay', active)

    def test_spanning_client_proof_requires_distinct_heads_before_same_surface_callback(self):
        active = GUEST.split('MELANIA_NATIVE_VM_REPLAY_ACTIVE_DISCONNECT_SCENE=YES_DISPOSABLE_QEMU', 1)[1]
        awk = active.split("  awk '", 1)[1].split("\n  '", 1)[0]
        events = [
            "MELANIA_NATIVE_HOTPLUG_WIRE_CLIENT_SHM width=320 height=200 surface=9",
            "MELANIA_NATIVE_MULTI_OUTPUT_GPU_PROOF_PASS outputs=2",
            "MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_ARMED connector=43",
            "MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_OBSERVED connector=43",
            "MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true",
            "MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_HELD roles=2 pid=55",
            "MELANIA_NATIVE_HOTPLUG_SURVIVOR_SCANOUT_ACK connector=36",
            "MELANIA_NATIVE_CONFIRMED_OUTPUT_SCENE generation=1 outputs=1 head=36 scale120=120",
            "MELANIA_NATIVE_HOTPLUG_WIRE_WITHDRAWN surface=9 scale120=120",
            "MELANIA_NATIVE_HOTPLUG_SURVIVOR_LEASE_CLOSED=true",
            "MELANIA_NATIVE_HOTPLUG_WIRE_RECONNECTED surface=9 scale120=180",
            "MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_COMMIT surface=9",
            "MELANIA_NATIVE_HOTPLUG_CLIENT_REDRAW_KMS_ACK connector=43 fb=framebuffer::Handle(54) generation=2",
            "MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_DONE surface=9 generation=2",
            "MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_COMMIT surface=9 generation=4",
            "MELANIA_NATIVE_HOTPLUG_CLIENT_SPAN_KMS_ACK connector=36 fb=framebuffer::Handle(51) generation=4",
            "MELANIA_NATIVE_HOTPLUG_CLIENT_SPAN_KMS_ACK connector=43 fb=framebuffer::Handle(53) generation=4",
            "MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_DONE surface=9 generation=4",
            "MELANIA_NATIVE_MULTI_OUTPUT_GPU_PROOF_PASS outputs=2",
            "MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_REPLAYED roles=2 pid=55",
        ]

        def check(lines):
            return subprocess.run(["awk", awk], input="\n".join(lines)+"\n",
                                  text=True, capture_output=True, check=False)

        self.assertEqual(check(events).returncode, 0)
        self.assertNotEqual(check(events[:16]+events[17:]).returncode, 0)
        self.assertNotEqual(check(events[:16]+[events[15]]+events[17:]).returncode, 0)
        self.assertNotEqual(check(events[:16]+[events[17], events[16]]+events[18:]).returncode, 0)
        changed = events.copy()
        changed[17] = changed[17].replace("surface=9", "surface=10")
        self.assertNotEqual(check(changed).returncode, 0)

    def test_hotplug_replay_restarts_seat_but_preserves_owned_scene(self):
        main = (ROOT / "melania-native/src/main.rs").read_text()
        wrapper = main.split("fn experimental_multi_output_gbm_kms_scanout(", 1)[1].split(
            "type QemuMultiOutputBaseline", 1
        )[0]
        self.assertEqual(wrapper.count("qemu_multi_output_lease_phase("), 3)
        self.assertNotIn("LibSeatSession::new", wrapper)
        held = wrapper.index("DISCONNECT_SCENE_HELD")
        survivor = wrapper.index("qemu_multi_output_lease_phase(", held)
        closed = wrapper.index("HOTPLUG_SURVIVOR_LEASE_CLOSED", survivor)
        fresh = wrapper.index("qemu_multi_output_lease_phase(", closed)
        self.assertLess(wrapper.index("let saved=retained_scene.clone()"), held)
        self.assertIn('status)?.trim()!="disconnected"', wrapper[survivor:closed])
        self.assertLess(fresh, wrapper.index("std::ptr::eq(before.pixels(),after.pixels())"))
        self.assertLess(fresh, wrapper.index("DISCONNECT_SCENE_REPLAYED"))

    def test_qemu_multi_output_keeps_one_drm_master_owner_and_real_readback(self):
        main = (ROOT / "melania-native/src/main.rs").read_text()
        probe = main.split("fn qemu_multi_output_lease_phase(", 1)[1].split(
            "\nfn ", 1
        )[0]
        self.assertEqual(probe.count("DrmDeviceFd::new("), 1)
        self.assertIn("card.clone(),retained_scene,guard", probe)
        self.assertIn("NativeMultiOutputFlips::capture_qemu", GBM)
        source = (ROOT / "melania-native/src/native_output_dispatch.rs").read_text()
        self.assertIn("qemu_counter:false,revoked:false", source)
        receive = source.split("fn receive_inner(", 1)[1].split("/// A scene receipt barrier", 1)[0]
        self.assertLess(receive.index("self.router.take(route.crtc)"),
                        receive.index("verify_original_encoder_frame_at_baseline"))
        self.assertLess(receive.index("verify_original_encoder_frame_at_baseline"),
                        receive.index("output.ledger.complete_vm_flip"))
        self.assertIn("output.ledger.complete_flip(vblank)", receive)

    def test_candidate_owns_blob_and_tests_distinct_resolution_without_modeset(self):
        for marker in ("info.modes().contains(mode)", "blobs.create(mode)?", "blobs.close()?",
                       "destroy_property_blob", 'b"SRC_W".as_slice(),u64::from(w)<<16',
                       'b"CRTC_W".as_slice(),u64::from(w)', 'find_property(card,plane,b"rotation")'):
            self.assertIn(marker, PREFLIGHT)
        self.assertIn("(key.width,key.height)!=(output_w as u16,output_h as u16)", GBM)
        self.assertIn("MELANIA_NATIVE_ATOMIC_CANDIDATE_TEST_ONLY_PASS", GUEST)

    def test_live_retained_frame_preflight_does_not_modeset(self):
        stage = GBM.split("fn qemu_test_retained_mode_frame(", 1)[1].split(
            "fn qemu_roundtrip_retained_mode_frame(", 1)[0]
        self.assertIn("route.original_fb!=front", stage)
        self.assertIn("lease.prepare_mode_scenes", stage)
        self.assertLess(stage.index("drop(lease)"), stage.index("renderer.bind"))
        self.assertLess(stage.index("frame.finish()?.wait()?"), stage.index("sample_direct_gpu_pixel"))
        self.assertLess(stage.index("sample_direct_gpu_pixel"), stage.index("atomic::test_proposed_modes"))
        for forbidden in ("atomic::apply_qemu_mode", ".page_flip(", ".set_crtc("):
            self.assertNotIn(forbidden, stage)
        self.assertIn("MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2", GUEST)

    def test_embedded_roundtrip_checks_both_real_receipts_before_wayland_ack(self):
        step = GBM.split("fn qemu_roundtrip_retained_mode_frame(", 1)[1].split(
            "/// Render retained, desktop-global logical textures", 1)[0]
        self.assertEqual(step.count("atomic::apply_qemu_mode("), 2)
        for marker in ("route.original_encoder!=before.original_encoder", "route.original_fb!=expected_fb",
                       "timings[0].mode!=expected_mode", "atomic::read_orientation(card,route)",
                       "return match cleanup"):
            self.assertIn(marker, step)
        apply = step.index("atomic::apply_qemu_mode(")
        restore = step.index("atomic::apply_qemu_mode(", apply + 1)
        self.assertLess(apply, step.index("let active=read_live(candidate,candidate_mode)?", apply))
        self.assertLess(restore, step.index("read_live(before.original_fb,before_mode)?", restore))
        flip = step.index("card.page_flip(active.crtc,next,PageFlipFlags::EVENT,None)?")
        self.assertLess(apply, flip)
        self.assertLess(flip, step.index("wait_for_kms_page_flip_routed", flip))
        self.assertLess(step.index("read_live(next,candidate_mode)?", flip), restore)
        self.assertIn("test<apply && apply<flip && flip<restore && restore<pass && pass<ack", GUEST)
        self.assertIn("MELANIA_NATIVE_VM_RETAINED_MODE_ROUNDTRIP=YES_DISPOSABLE_QEMU", GUEST)

    def test_candidate_second_slot_draw_occurs_during_new_scanout(self):
        step = GBM.split("fn qemu_roundtrip_retained_mode_frame(", 1)[1].split(
            "/// Render retained, desktop-global logical textures", 1)[0]
        apply = step.index("let active=read_live(candidate,candidate_mode)?")
        draw = step.index("render_non_front(Some(slot),None)?;")
        stable = step.index("read_live(candidate,candidate_mode)?", draw)
        flip = step.index("card.page_flip(active.crtc,next,PageFlipFlags::EVENT,None)?")
        self.assertLess(apply, draw)
        self.assertLess(draw, stable)
        self.assertLess(stable, flip)
        self.assertIn("Some(1)=>draw(next_bo,&layout,(w,h),fresh)", GBM)
        self.assertIn("apply<draw && draw<flip && drawn==flipped && front==applied", GUEST)

    def test_repeat_render_targets_previous_front_only_after_client_observation(self):
        step = GBM.split("fn qemu_roundtrip_retained_mode_frame(", 1)[1]
        seen = step.index("MELANIA_NATIVE_LIVE_MODE_CLIENT_OBSERVED")
        select = step.index("candidate_back_slot(&candidates,&live.original_fb)", seen)
        draw = step.index("render_non_front(Some(slot),Some(&fresh))?;", select)
        flip = step.index("card.page_flip(live.crtc,repaint", draw)
        wait = step.index("wait_for_kms_page_flip_routed", flip)
        verified = step.index("let repainted=read_live(repaint,candidate_mode)?", wait)
        restore = step.index("atomic::apply_qemu_mode", verified)
        self.assertLess(seen, select)
        self.assertLess(select, draw)
        self.assertLess(draw, flip)
        self.assertLess(flip, wait)
        self.assertLess(wait, verified)
        self.assertLess(verified, restore)
        self.assertIn("repeat==applied && repeatfront==flipped && presented==repeat", GUEST)

    def test_candidate_repaint_consumes_a_new_wayland_client_buffer_not_a_datagram(self):
        bridge = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
        client = (ROOT / "melania-native/src/bin/qemu-continuous-two-windows.rs").read_text()
        self.assertIn("try_send((token,source))", bridge)
        self.assertIn("client_epoch!=epoch", GBM)
        self.assertIn("surface.attach(Some(candidate_buffer),0,0)", client)
        self.assertNotIn("LIVE_MODE_OBSERVED_SOCKET", GBM+client+GUEST)
        self.assertIn("pub<copy && copy<seen", GUEST)
        self.assertIn("seen<pixels && pixels<redraw", GUEST)

    def test_candidate_callback_is_separate_and_requires_a_real_scanout_echo(self):
        bridge = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
        client = (ROOT / "melania-native/src/bin/qemu-continuous-two-windows.rs").read_text()
        self.assertIn("parked_callback=callbacks.pop()", bridge)
        self.assertIn("candidate_presented!=Some(receipt.repainted)", bridge)
        self.assertIn("surface.frame(&qh,LiveCandidateCallback)", client)
        self.assertIn("present<callback && callback<client && client<live && live<rb && rb<restore", GUEST)
        presented = GBM.index("let repainted=read_live(repaint,candidate_mode)?")
        notice = GBM.index("ModeTransitionNotice::ClientPresented", presented)
        confirmed = GBM.index("if acknowledged!=epoch", notice)
        restore = GBM.index("atomic::apply_qemu_mode", confirmed)
        self.assertLess(presented, notice)
        self.assertLess(notice, confirmed)
        self.assertLess(confirmed, restore)

    def test_isolated_preview_times_the_real_candidate_receipt_and_requires_real_rollback(self):
        preview = GBM.split("pub fn qemu_timed_mode_preview(", 1)[1].split("fn qemu_gpu_frames(", 1)[0]
        self.assertLess(preview.index("atomic::apply_qemu_mode"), preview.index("let shown_at="))
        self.assertLess(preview.index("preview.observe("), preview.index("preview.verify_scanout("))
        self.assertLess(preview.index("if !requested_revert && expired<deadline"), preview.index("preview.begin_restore("))
        self.assertEqual(preview.count("atomic::apply_qemu_mode"), 2)
        self.assertIn("Ok(PreviewState::Restored)", preview)
        self.assertIn("elapsed[2]>=50000", GUEST)
        self.assertIn("MELANIA_QEMU_FOCUSED_MODE_PREVIEW_PASS=true", GUEST)


    def test_verified_kernel_receipt_log_precedes_release_of_wayland_packet(self):
        packet = GBM.split('ack[..4].copy_from_slice(b"MLA1");', 1)[1]
        packet = packet.split('mixed_context_rebuilt_at.is_some_and', 1)[0]
        self.assertLess(packet.index('MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK'),
                        packet.index('stream.write_all(&ack)?'))
        self.assertLess(packet.index('stream.write_all(&ack)?'),
                        packet.index('stream.flush()?'))

    def test_mode_preview_outer_budget_keeps_all_guest_receipts(self):
        focused = (ROOT / "scripts/run-qemu-direct-gpu-focused.sh").read_text()
        standard = focused.split("  direct-shm-only)", 1)[1].split("  direct-shm-alt-boot)", 1)[0]
        self.assertIn("vm_timeout=1200", standard)
        self.assertIn("MELANIA_QEMU_FOCUSED_MODE_PREVIEW_PASS=true", standard)
        self.assertIn("MELANIA_QEMU_NATIVE_GUEST_EXIT=0", focused)

    def test_guest_choices_preserve_real_deadline_and_verify_rollback(self):
        preview = GBM.split("pub fn qemu_timed_mode_preview(", 1)[1].split("fn qemu_gpu_frames(", 1)[0]
        self.assertLess(preview.index("QemuPreviewControls::take"),
                        preview.index("if now<deadline && revert"))
        self.assertLess(preview.index("if now<deadline && revert"), preview.index("if now<deadline && keep"))
        self.assertIn("preview.confirm(1,epoch,now)", preview)
        self.assertIn("while Instant::now()<deadline", preview)
        self.assertIn("t[2]>=50000", GUEST)
        self.assertIn("t[2]<50000", GUEST)
        self.assertIn("run_direct_mode_preview_choice USR1", GUEST)
        self.assertIn("run_direct_mode_preview_choice USR2", GUEST)
