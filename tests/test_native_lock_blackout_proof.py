"""Native GPU blackout is a real QEMU probe, not a production lock."""
import unittest
from pathlib import Path
ROOT=Path(__file__).resolve().parents[1]
GPU=(ROOT/"melania-native/src/native_gbm_scanout.rs").read_text()
MAIN=(ROOT/"melania-native/src/main.rs").read_text()
LOCK=(ROOT/"melania-native/src/session_lock.rs").read_text()
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
HOST=(ROOT/"scripts/run-qemu-melania-native.sh").read_text()
class BlackoutProof(unittest.TestCase):
    def test_isolated_native_probe_and_real_gpu_verification(self):
        for marker in ('qemu_gpu_frames(card_fd,4,true)','blackout_proof&&index>=2',
                       'frame.finish()?.wait()?','verify_blackout_pixels(&mut renderer',
                       'gl.ReadPixels(0,y,width,rows','chunks_exact(4)','p[3]==255',
                       'p[..3]==[0,0,0]','gl.PixelStorei(ffi::PACK_ROW_LENGTH,0)',
                       'gl.PixelStorei(ffi::PACK_ROW_LENGTH,row_length)'):
            self.assertIn(marker,GPU)
        self.assertIn('MELANIA_NATIVE_VM_GBM_LOCK_BLACKOUT',MAIN)
        self.assertIn('assert_dedicated_console();',MAIN)
        self.assertIn('assert_qemu_test_guest();',MAIN)
    def test_ack_after_kernel_scanout_verification_and_restore(self):
        probe=GPU.split('fn qemu_gpu_frames(',1)[1].split('/// Stage109',1)[0]
        self.assertLess(probe.index('verify_blackout_pixels(&mut renderer'),probe.index('card.page_flip('))
        self.assertLess(probe.index('flip_ledger.complete_vm_flip'),probe.index('ledger.confirm_verified(ticket)'))
        self.assertLess(probe.index('if !ack_owned'),probe.index('ledger.confirm_verified(ticket)'))
        self.assertLess(probe.index('let restore=rollback.restore();'),probe.index('MELANIA_NATIVE_LOCK_BLACKOUT_PROBE_PASS=true'))
        self.assertIn('coverage_requires_distinct_outputs_and_matching_fresh_receipts',LOCK)
    def test_guest_requires_both_buffers_and_host_requires_guest_pass(self):
        for marker in ('GPU_PIXELS=1 buffer=0 black=false','GPU_PIXELS=2 buffer=1 black=false',
                       'GPU_PIXELS=3 buffer=0 black=true','GPU_PIXELS=4 buffer=1 black=true',
                       'BLACK_SCANOUT_ACK=3 buffer=0','BLACK_SCANOUT_ACK=4 buffer=1'):
            self.assertIn(marker,GUEST)
        self.assertIn('MELANIA_QEMU_NATIVE_LOCK_BLACKOUT_PASS=true',HOST)
        self.assertIn('MELANIA_QEMU_NATIVE_LOCK_BLACKOUT_PASS=true',GUEST)
        self.assertIn('pub fn native_login_authorized(&self)->bool {false}',(ROOT/"melania-native/src/session_prerequisites.rs").read_text())
if __name__=="__main__":
    unittest.main()
