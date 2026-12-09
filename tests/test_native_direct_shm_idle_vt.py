from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
def read(path):
    return (ROOT/path).read_text()

class DirectRetainedShmIdleVt(unittest.TestCase):
    def test_idle_only_and_actual_live_slot_bindings(self):
        bridge=read("melania-native/src/wayland_bridge.rs")
        transition=bridge.split("PreparedVt::Armed if idle_vt_loss",1)[1].split("PreparedVt::IdleRevoked",1)[0]
        self.assertIn("state.direct_gpu_clients.is_idle()",transition)
        self.assertIn("state.direct_gpu_removal_queue.is_empty()",transition)
        ordinary, shared=bridge.split("fn vt_live_shm_roles(",1)[1].split(
            "fn retained_sleep_or_vt_roles(",1)
        # Ordinary VT reacquisition always uses native_gpu_root; the
        # exact X11 sleep fixture's role predicate grants identity only.
        self.assertIn("retained_sleep_or_vt_roles(state,count,direct,false)",ordinary)
        roles=shared.split("fn wait_for_qemu_sleep_capture(",1)[0]
        self.assertIn("state.known_window_surfaces.get(slot)",roles)
        self.assertIn("surface.is_alive() && state.direct_gpu_slots.contains(&slot)",roles)
        self.assertRegex(roles, r"if identity_only_x11 && slot==2\s*\{\s*"
                         r"qemu_x11_sleep_identity::mapped_role\(state,slot,surface\)\.is_some\(\)"
                         r"\s*\} else \{state\.native_gpu_root\(surface\)\}")
        self.assertIn("Ok((slot,surface.clone()))",roles)

    def test_replay_plan_only_after_worker_exit_and_release(self):
        bridge=read("melania-native/src/wayland_bridge.rs")
        revoke=bridge.split("if state.prepared_vt==PreparedVt::IdleRevoked",1)[1].split(
            "if state.prepared_vt==PreparedVt::Reacquire",1)[0]
        self.assertLess(revoke.index("join()"),revoke.index("owner.release()?"))
        self.assertLess(revoke.index("owner.release()?"),revoke.index("prepare_renderer_replay("))
        activate=bridge.split("if state.prepared_vt==PreparedVt::Reacquire",1)[1]
        self.assertLess(activate.index("arm_fresh_lease"),activate.index("ReplayConfirmedShm(replay)"))
        self.assertLess(activate.index("vt_live_shm_roles"),activate.index("stage_embedded_kms"))

    def test_fresh_worker_validates_backing_and_never_uses_client_import_path(self):
        gpu=read("melania-native/src/native_gbm_scanout.rs")
        start=gpu.split("match confirmed_shm.as_ref()",1)[1].split("// QEMU-only opt-in.",1)[0]
        self.assertIn("if expect_shm_replay",start)
        self.assertIn("count!=2 || !cache.unbacked().is_empty()",start)
        self.assertIn("else if count!=0 || !cache.unbacked().is_empty()",start)
        render=gpu.split("if let Some(plan)=shm_replay",1)[1]
        self.assertLess(render.index("validate_renderer_replay(&plan)"),render.index("rebuild_logical_scene_textures"))
        self.assertIn("multi_gpu && !replayed && removed_slot.is_none()",render)
        self.assertIn("direct_frame && !replayed && client_shm.is_none()",render)

    def test_local_import_only_after_fresh_scanout_and_before_input(self):
        bridge=read("melania-native/src/wayland_bridge.rs")
        fresh=bridge.split("if state.prepared_vt==PreparedVt::FirstScanout",1)[1]
        self.assertLess(fresh.index("state.poll_continuous_kms()?"),fresh.index("stage_wayland_dmabuf_importer"))
        self.assertLess(fresh.index("stage_wayland_dmabuf_importer"),fresh.index("resume_input_context.resume()"))
        self.assertIn("stage_wayland_dmabuf_importer(owner,path,true,true)",fresh)
        staged=bridge.split("fn stage_wayland_dmabuf_importer(",1)[1].split("fn verify_live_presentation(",1)[0]
        self.assertIn("allocator.create_buffer(64,64,Fourcc::Xrgb8888",staged)
        self.assertIn("import_client_dmabuf(&mut renderer,&fresh)",staged)
        self.assertNotIn("create_global",staged)
        fixture=read("scripts/melania-qemu-native-guest.sh")
        self.assertIn("c<fresh_import && fresh_import<v",fixture)

    def test_renderer_only_allows_the_replay_as_first_fresh_transaction(self):
        gpu=read("melania-native/src/native_gbm_scanout.rs")
        self.assertIn("is_replay!=(expect_shm_replay && index==0)",gpu)
        self.assertIn("slot!=0 || !retained.is_empty()",gpu)
        self.assertIn("let textures=rebuild_logical_scene_textures(&mut renderer,&snapshot)?;",gpu)
        fixture=read("scripts/melania-qemu-native-guest.sh")
        self.assertIn("l<gpu_ready && f<fresh_pair",fixture)
        self.assertIn("fresh_pair<gpu_new_ack && gpu_new_ack<c",fixture)
        self.assertIn("MELANIA_QEMU_FOCUSED_DIRECT_SHM_IDLE_VT_PASS=true",fixture)
