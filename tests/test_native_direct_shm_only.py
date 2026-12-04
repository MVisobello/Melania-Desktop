from pathlib import Path
import unittest

ROOT = Path(__file__).resolve().parents[1]
def read(path):
    return (ROOT / path).read_text()

class DirectRetainedShmOnly(unittest.TestCase):
    def test_isolated_mode_never_announces_client_dma(self):
        bridge = read("melania-native/src/wayland_bridge.rs")
        self.assertIn("direct_shm_only_qemu_mode()?", bridge)
        self.assertIn("if client_dmabuf_probe {", bridge)
        client = read("melania-native/src/bin/qemu-continuous-two-windows.rs")
        self.assertIn('"zwp_linux_dmabuf_v1"=>state.dmabuf_advertised=true', client)
        self.assertIn("SHM-only GPU session advertised DMA-BUF during presentation", client)

    def test_gbm_worker_accepts_only_shm_and_verifies_two_rendered_textures(self):
        gpu = read("melania-native/src/native_gbm_scanout.rs")
        self.assertIn("DirectGpuUpdate::Buffer(buffer) if !direct_shm_only", gpu)
        self.assertIn("DirectGpuUpdate::Resize{buffer,rect} if !direct_shm_only", gpu)
        rendering = gpu.split("if direct_shm_only && index==1 {", 1)[1]
        self.assertLess(rendering.index("sample_direct_gpu_pixel"), rendering.index("wait_for_scanout"))
        self.assertLess(rendering.index("wait_for_scanout"), rendering.index("MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE"))

    def test_guest_requires_callbacks_on_both_roles_and_two_real_retirements(self):
        guest = read("scripts/melania-qemu-native-guest.sh")
        fixture = guest.split("run_direct_shm_only_probe() (", 1)[1].split("run_shm_context_recovery_probe", 1)[0]
        self.assertIn("direct_SHM_missing_unique_callback", fixture)
        self.assertIn("MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=", fixture)
        self.assertIn("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK=", fixture)
        self.assertIn("verify_persistent_exit_order", fixture)
