"""Stage111: persistent real GPU scene staging without per-frame Vec allocations."""
from pathlib import Path
import unittest

ROOT=Path(__file__).resolve().parents[1]
GPU=(ROOT/"melania-native/src/native_gbm_scanout.rs").read_text()
CLIENT=(ROOT/"melania-native/src/bin/qemu-continuous-client.rs").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()

class NativeReusedGpuStaging111(unittest.TestCase):
    def test_cpu_staging_is_allocated_once_and_skipped_for_direct_only(self):
        code=GPU[GPU.index("pub fn qemu_wayland_gpu_scene_stream("):]
        start=code.index("let mut prior_identity")
        loop=code.index("loop {",start)
        setup=code[start:loop]
        render=code[loop:code.index("let restored=rollback.restore();",loop)]
        self.assertIn("let cpu_frame_len=if direct_only {0} else {output_w*output_h*4};",setup)
        self.assertIn("let mut pixels=vec![0u8;cpu_frame_len];",setup)
        self.assertIn("let mut prior_pixels=vec![0u8;cpu_frame_len];",setup)
        self.assertIn("let mut have_prior_pixels=false;",setup)
        self.assertNotIn("vec![0u8;",render)
        self.assertIn("MELANIA_NATIVE_GPU_TRANSPORT_CPU_SCRATCH_BYTES=0",GUEST)
        self.assertNotIn("prior_pixels=Some(pixels)",render)
        self.assertRegex(render, r"read_finite_exact_guarded\(\s*&mut stream,&mut pixels,\s*"
                         r'finite_deadline\.ok_or\("finite GPU pixel deadline missing"\)\?,\s*&mut verify_read_drm,')
        self.assertIn("read.read_payload_guarded(&mut stream,&mut pixels,&mut verify_read_drm)?;",render)

    def test_retained_front_is_published_from_verified_flip_not_frame_parity(self):
        code=GPU[GPU.index("fn qemu_gpu_scene_stream("):].split("fn qemu_test_retained_mode_frame(",1)[0]
        self.assertIn("let mut confirmed_front=route.original_fb;",code)
        self.assertIn("candidate_back_slot(&handles,&expected_read_fb)",code)
        self.assertIn("let target=if buffer_index==0",code)
        self.assertIn("let mut framebuffer=handles[buffer_index];",code)
        self.assertNotIn("handles[index as usize%2]",code)
        readback=code.index("let ack_owned=")
        published=code.index("confirmed_front=framebuffer;")
        ack=code.index("stream.write_all(&ack)?;",published)
        self.assertLess(readback,published)
        self.assertLess(published,ack)

    def test_swap_only_after_verified_kernel_scanout_and_client_ack(self):
        code=GPU[GPU.index("pub fn qemu_wayland_gpu_scene_stream("):]
        point=code.index('println!("MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE={}"')
        ack=code.index("stream.write_all(&ack)?;",point)
        swap=code.index("std::mem::swap(&mut pixels,&mut prior_pixels);",ack)
        self.assertLess(code.index("wait_for_scanout(&card,crtc,connector,framebuffer)?;"),point)
        self.assertLess(ack,swap)
        self.assertLess(code.index("stream.flush()?;",ack),swap)
        self.assertIn("have_prior_pixels=true;",code[swap:swap+130])
        self.assertIn("if !direct_frame && have_prior_pixels && prior_pixels==pixels && !persistent",code)
        self.assertIn("if !direct_frame {\n                std::mem::swap(&mut pixels,&mut prior_pixels);",code)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_FLIP_LEDGER",code)

    def test_identical_client_commit_is_real_gpu_presented_not_fake_ack(self):
        body=GPU[GPU.index("fn qemu_gpu_scene_stream("):]
        self.assertIn("if !direct_frame && have_prior_pixels && prior_pixels==pixels && !persistent",body)
        self.assertLess(body.index("if !direct_frame && have_prior_pixels && prior_pixels==pixels && !persistent"),
                        body.index("frame.render_texture_from_to("))
        self.assertLess(body.index("wait_for_scanout(&card,crtc,connector,framebuffer)?;"),
                        body.index("stream.write_all(&ack)?;"))
        self.assertIn("MELANIA_QEMU_CONTINUOUS_CLIENT_IDENTICAL_AFTER",CLIENT)
        self.assertIn("Some(\"24\") if pause_for_gpu=>true",CLIENT)
        self.assertIn("let color_index=if replay_same && index==25 {24} else {index};",CLIENT)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_IDENTICAL_CLIENT_FRAME25_ACKED=true",CLIENT)
        stage=GUEST[GUEST.index("# Stage110: same REAL wl_shm"):GUEST.index("# Stage105:",GUEST.index("# Stage110: same REAL wl_shm"))]
        self.assertIn("MELANIA_QEMU_CONTINUOUS_CLIENT_IDENTICAL_AFTER=24",stage)
        self.assertIn("GPU_Wayland_same_frame_failed",stage)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_IDENTICAL_CLIENT_FRAME25_ACKED=true",stage)

if __name__=="__main__":
    unittest.main()
