from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
def read(path):
    return (ROOT / path).read_text()

class GbmShmIdleVt(unittest.TestCase):
    def test_isolated_variant_cannot_replay_client_dma_or_dynamic_layout(self):
        bridge = read("melania-native/src/wayland_bridge.rs")
        mode = bridge.split("let selected_backend=if gbm_shm_vt || direct_shm_vt", 1)[1]
        mode = mode.split("signal_hook::flag::register(SIGUSR1", 1)[0]
        self.assertIn("|| client_dmabuf_probe", mode)
        self.assertIn("explicit_sync_probe || state.dynamic_window_mode", mode)
        self.assertIn("persistent_gpu.as_deref()==Ok", mode)

    def test_vt_guest_requires_new_context_real_pixels_receipt_and_final_rollback(self):
        guest = read("scripts/melania-qemu-native-guest.sh")
        self.assertIn("r<s && s<gpu_lost && gpu_lost<l && l<f && l<gpu_ready", guest)
        self.assertIn("fresh_pair<gpu_new_ack && gpu_new_ack<c", guest)
        self.assertIn("post<gpu_restored && gpu_restored<gpu_clean", guest)
        gpu = read("melania-native/src/native_gbm_scanout.rs")
        loop = gpu.split("let mut retained_pair_visible=false;", 1)[1]
        self.assertLess(loop.index("sample_direct_gpu_pixel"), loop.index("wait_for_scanout"))
        self.assertLess(loop.index("wait_for_scanout"), loop.index("MELANIA_NATIVE_GBM_SHM_VT_PAIR="))
