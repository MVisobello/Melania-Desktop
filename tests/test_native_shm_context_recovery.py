"""Regression guards for the opt-in live SHM EGL recreation path.

These are source audits, not evidence that a guest displayed a new frame.
The real guest must report REBUILT and a strictly later ACTIVE_FRAME.
"""
import pathlib
import unittest

ROOT=pathlib.Path(__file__).resolve().parents[1]
GPU=(ROOT/"melania-native/src/native_gbm_scanout.rs").read_text()
LAYOUT=(ROOT/"melania-native/src/retained_gpu_layout.rs").read_text()

class ShmContextRecovery(unittest.TestCase):
    def test_explicit_mixed_mode_only(self):
        start=GPU.index('let rebuild_shm_context=')
        end=GPU.index('if persistent &&',start)
        body=GPU[start:end]
        for marker in ('YES_DISPOSABLE_QEMU','!mixed_shm','!persistent_direct','MELANIA_QEMU_GPU_AERO_BLUR'):
            self.assertIn(marker,body)

    def test_rebuild_after_actual_scanout_and_before_transport_ack(self):
        start=GPU.index('let had_shm=client_shm.is_some();')
        rebuild=GPU.index('if rebuild_shm_context &&',start)
        end=GPU.index('stream.write_all(&ack)?;',rebuild)
        self.assertLess(GPU.rindex('if !ack_owned {',0,start),start)
        self.assertLess(start,rebuild)
        body=GPU[rebuild:end]
        for marker in ('rolling_imports.len()==0','rolling_deferred.is_none()',
                       'direct_import_lifetime.is_empty()','normalized_gpu_sources.is_empty()',
                       'cache.prepare_renderer_replay(&retained_layout)?',
                       'EGLContext::new(&display)?','rebuild_logical_scene_textures',
                       'retained.clear();','renderer=replacement;',
                       'damage.invalidate_all()','verify_original_encoder_frame_at_baseline'):
            self.assertIn(marker,body)
        self.assertLess(body.index('retained.clear();'),body.index('renderer=replacement;'))
        self.assertLess(body.index('guard_drm_route('),body.index('retained.clear();'))
        self.assertIn('rebuilt.keys().ne(retained.keys())',body)
        self.assertIn('retained_layout=replacement_layout;',body)

    def test_only_later_verified_frame_counts(self):
        start=GPU.index('shm_context_rebuilt_at=Some(index);')
        ack=GPU.index('stream.flush()?;',start)
        marker=GPU.index('MELANIA_NATIVE_SHM_EGL_CONTEXT_ACTIVE_FRAME=',ack)
        self.assertIn('index>rebuilt_at',GPU[ack:marker])

    def test_snapshot_rejects_unbacked_or_different_scene(self):
        start=LAYOUT.index('pub fn replay_snapshot(')
        end=LAYOUT.index('pub fn forget(',start)
        body=LAYOUT[start:end]
        for marker in ('!self.unbacked.is_empty()', 'live.next()!=Some((window.id,window.rect))',
                       'layout.is_visible(window.id)!=Some(window.visible)',
                       'live.next().is_some()', 'self.scene.clone()'):
            self.assertIn(marker,body)

if __name__=="__main__":
    unittest.main()
