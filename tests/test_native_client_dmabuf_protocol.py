"""QEMU-only Linux-DMABUF protocol: actual EGL import, no fake KMS frame.

These source checks supplement Rust tests; they do not replace a separate
external-client Wayland protocol/GPU/KMS acceptance test or physical VT.
"""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
BRIDGE=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
IMPORTER=(ROOT/"melania-native/src/native_client_dmabuf.rs").read_text()
LIB=(ROOT/"melania-native/src/lib.rs").read_text()
MAIN=(ROOT/"melania-native/src/main.rs").read_text()


class QemuClientDmabufProtocol(unittest.TestCase):
    def test_smithay_global_requires_same_real_libseat_gpu_and_explicit_qemu_optin(self):
        for marker in (
            "pub mod native_client_dmabuf;",
            "delegate_dmabuf!(BridgeState);",
            "dmabuf:DmabufState,",
            "client_dmabuf_renderer:Option<GlesRenderer>",
            "client_dmabuf_imports:Vec<(wl_buffer::WlBuffer,GlesTexture)>",
            "impl DmabufHandler for BridgeState",
            "notifier.successful::<BridgeState>()",
            "notifier.failed();",
        ):
            self.assertIn(marker, LIB + BRIDGE)
        start=BRIDGE.index("let client_dmabuf_probe=")
        end=BRIDGE.index("let staged=stage_embedded_kms(owner,direct_gpu,&recovery,pending_vt_loss,false,mode_receipts,sleep_restore)?;", start)
        setup=BRIDGE[start:end]
        for marker in ('MELANIA_NATIVE_CLIENT_DMABUF', '"YES_QEMU_VM"', "!integrated_kms",
                       "owner,card_path,independent_importer,false",
                       "state.dmabuf.create_global::<BridgeState>(&handle,formats)",
                       "state.client_dmabuf_renderer=Some(renderer);"):
            self.assertIn(marker,setup)
        self.assertLess(setup.index("stage_wayland_dmabuf_importer"),
                        setup.index("state.dmabuf.create_global::<BridgeState>"))
        stage=BRIDGE.split("fn stage_wayland_dmabuf_importer(",1)[1].split("fn verify_live_presentation(",1)[0]
        for marker in ("let gpu_fd=owner.duplicate_live_fd()?", "GbmDevice::new(card)?",
                       "EGLDisplay::new(gbm)", "GlesRenderer::new(context)",
                       "native_client_dmabuf::client_import_formats(&renderer)", "if formats.is_empty()",
                       "verify_drm_master(owner.live_fd()?.as_fd())"):
            self.assertIn(marker,stage)
        self.assertNotIn("create_global",stage)
        self.assertIn("NATIVE_SESSION_READY=false", MAIN)
        self.assertNotIn("NATIVE_SESSION_READY=true", setup)

    def test_revocation_disables_the_advertisement_and_rejects_old_params(self):
        revoke=BRIDGE.split("fn revoke_client_dmabuf_gpu(",1)[1].split("impl BufferHandler",1)[0]
        self.assertLess(revoke.index("state.client_dmabuf_global.take()"),
                        revoke.index("state.dmabuf.disable_global::<BridgeState>"))
        self.assertLess(revoke.index("state.dmabuf.disable_global::<BridgeState>"),
                        revoke.index("state.client_dmabuf_renderer.take()"))
        self.assertNotIn("destroy_global",revoke)
        callback=BRIDGE.split("fn dmabuf_imported(",1)[1].split("impl DrmSyncobjHandler",1)[0]
        self.assertLess(callback.index("self.client_dmabuf_global.as_ref()!=Some(global)"),
                        callback.index("import_client_dmabuf(renderer,&dmabuf)"))

    def test_resource_epoch_survives_texture_retirement_but_not_lease_revocation(self):
        self.assertIn("client_dmabuf_epochs:melania_native::native_presentation_guard::DmabufEpochs<ObjectId>",BRIDGE)
        self.assertIn("client_dmabuf_epochs.remember(buffer.id(),epoch)",BRIDGE)
        self.assertIn("client_dmabuf_epochs.forget(&buffer.id())",BRIDGE)
        self.assertIn("client_dmabuf_epochs.revoke()",BRIDGE)
        self.assertIn("client_dmabuf_epochs.admits(&buffer.id(),Some(presentation_token))",BRIDGE)
        commit=BRIDGE.split("let dma_buffer=smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok();",1)[1]
        self.assertLess(commit.index("client_dmabuf_epochs.admits"),commit.index("import_client_dmabuf"))
        self.assertLess(commit.index("client_dmabuf_epochs.admits"),commit.index("self.explicit_release=Some"))

    def test_gpu_import_is_real_untrusted_fd_with_bounded_memory(self):
        for marker in (
            "MAX_CLIENT_BUFFER_BYTES:usize=16*1024*1024",
            "MAX_CLIENT_SURFACE_EDGE:usize=2048",
            "MAX_CLIENT_IMPORTS:usize=4",
            "buffer.num_planes()!=1",
            "buffer.strides().next()",
            "buffer.offsets().next()",
            "renderer.has_dmabuf_format(buffer.format())",
            "renderer.import_dmabuf(buffer,None)",
            "pub fn import_client_dmabuf(",
            "fourcc",
        ):
            # The module uses the actual Fourcc type, not a textual "fourcc".
            if marker!="fourcc":
                self.assertIn(marker,IMPORTER)
        self.assertIn("Fourcc::Xrgb8888",IMPORTER)
        self.assertIn("Fourcc::Argb8888",IMPORTER)
        self.assertIn("fn rejects_unhandled_multiplane_and_yuv_layouts()",IMPORTER)
        self.assertIn("fn rejects_bad_geometry_large_stride_and_backing_offsets()",IMPORTER)

    def test_dma_buf_fd_extent_and_residency_checked_before_active_egl_import(self):
        # Kernel SEEK_END bounds the whole FD allocation for every modifier.
        # The minimum visible extent is enforced only for LINEAR, because
        # compressed/tiled vendor layouts cannot use a LINEAR byte formula.
        # Real memfd Rust tests cover both modifier classes and size edges.
        markers=(
            "fn validate_client_plane_backing(buffer:&Dmabuf)",
            "buffer.handles().next()",
            "libc::lseek(fd.as_raw_fd(),0,libc::SEEK_END)",
            "let linear=buffer.format().modifier==Modifier::Linear;",
            "let required=if linear {",
            "Some(height.checked_sub(1)",
            "None",
            "if required.is_some_and(|extent| (actual as u64) < extent as u64)",
            "LINEAR DMA-BUF FD shorter than advertised plane extent",
            "DMA-BUF kernel backing size unavailable",
            "if (actual as u64) > MAX_CLIENT_BUFFER_BYTES as u64",
            "DMA-BUF FD exceeds 16 MiB allocation budget",
            "validate_client_plane_backing(buffer)?;",
            "fn linear_dma_buf_fd_must_back_the_actual_last_row()",
            "fn linear_dma_buf_unseekable_or_truncated_import_is_fail_closed()",
            "fn linear_fd_allocation_budget_cannot_hide_behind_tiny_visible_image()",
            "fn non_linear_modifier_still_has_real_kernel_allocation_budget()",
        )
        for marker in markers:
            self.assertIn(marker,IMPORTER)
        backing=IMPORTER[IMPORTER.index("fn validate_client_plane_backing("):
                         IMPORTER.index("pub fn import_client_dmabuf(")]
        self.assertLess(backing.index("if required.is_some_and(|extent| (actual as u64) < extent as u64)"),
                        backing.index("if (actual as u64) > MAX_CLIENT_BUFFER_BYTES as u64"))
        importer=IMPORTER[IMPORTER.index("pub fn import_client_dmabuf("):]
        self.assertLess(importer.index("validate_client_dmabuf(buffer)?;"),
                        importer.index("validate_client_plane_backing(buffer)?;"))
        self.assertLess(importer.index("validate_client_plane_backing(buffer)?;"),
                        importer.index("renderer.has_dmabuf_format(buffer.format())"))
        self.assertLess(importer.index("renderer.has_dmabuf_format(buffer.format())"),
                        importer.index("renderer.import_dmabuf(buffer,None)"))
        self.assertIn("MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true",BRIDGE)

    def test_no_fake_wayland_presentation_and_gpu_discard_on_each_loss_path(self):
        start=BRIDGE.index("impl DmabufHandler for BridgeState")
        end=BRIDGE.index("impl BridgeState {\n    fn retire_native_window(",start)
        importer=BRIDGE[start:end]
        self.assertIn("self.native_presentation_guard.ticket(self.lifecycle.seat_active())", importer)
        self.assertIn("self.lifecycle.seat_active()", importer)
        self.assertIn("self.client_dmabuf_imports.push((buffer,texture));",importer)
        for forbidden in (
            ".frame(", "frame_callback(", "publish_verified_crtc_receipt(",
            "self.presented(", "self.poll_continuous_kms(", "state.continuous_worker",
        ):
            self.assertNotIn(forbidden,importer)
        commit=BRIDGE[BRIDGE.index("if self.continuous_kms_mode {"):]
        self.assertIn("smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok()",commit)
        self.assertIn("MELANIA_NATIVE_CLIENT_DMABUF_NOT_PRESENTED=true",commit)
        self.assertIn("buffer.release();",commit)
        for marker in (
            "revoke_client_dmabuf_gpu(state);",
            "revoke_client_dmabuf_gpu(&mut state);",
            "state.client_dmabuf_imports.clear();",
            "state.client_dmabuf_renderer.take();",
        ):
            self.assertIn(marker,BRIDGE)
        self.assertIn("self.client_dmabuf_imports.retain(|(known,_)|known!=buffer)",BRIDGE)
        cleanup=BRIDGE[BRIDGE.index("if integrated_kms && run_result.is_err()"):]
        self.assertLess(cleanup.index("revoke_client_dmabuf_gpu(&mut state)"),
                        cleanup.index("owner.release()"))


if __name__=="__main__":
    unittest.main()
