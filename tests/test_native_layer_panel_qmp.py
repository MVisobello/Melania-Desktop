#!/usr/bin/env python3
"""Synthetic validator unit tests; not fabricated QEMU screenshot evidence."""
import importlib.util
import unittest
from pathlib import Path
p=Path(__file__).resolve().parents[1]/"scripts/capture-qemu-real-layer-panel.py"
spec=importlib.util.spec_from_file_location("layer_qmp",p)
assert spec and spec.loader
m=importlib.util.module_from_spec(spec);spec.loader.exec_module(m)
def picture():
    data=bytearray(m.W*m.H*3)
    for (x,y),rgb in [
        ((10,747),(27,33,58)),((10,748),m.color(12)),
        ((700,780),m.color(12)),((1279,799),m.color(12)),
        ((200,200),m.color(11)),((200,343),m.color(11)),
        ((200,344),(27,33,58)),((1000,700),(27,33,58))
    ]:
        offset=(y*m.W+x)*3
        data[offset:offset+3]=bytes(rgb)
    return b"P6\n1280 800\n255\n"+data
class TestPanelProof(unittest.TestCase):
    def test_frame12_serial_marker_is_live_from_actual_kms_presenter(self):
        guest=(Path(__file__).resolve().parents[1]/
               "scripts/melania-qemu-native-guest.sh").read_text()
        stage=guest[guest.index("# Stage82D: two genuine Wayland roles"):
                    guest.index("report 'MELANIA_QEMU_REAL_LAYER_SHELL_12_KMS_PASS=true'")]
        for required in (
            'mkfifo -m 600 "$layer_kms_fifo"',
            'tee "$layer_kms_log" < "$layer_kms_fifo" > /dev/ttyS0 &',
            '"$continuous_kms" < /dev/tty1 > "$layer_kms_fifo" 2>&1 &',
            'if ! wait "$layer_tail_pid"; then',
            'grep -q \'^MELANIA_RUST_CONTINUOUS_LAYER_FRAME_VISIBLE=12\' "$layer_kms_log"',
        ):
            self.assertIn(required,stage)
        self.assertNotIn('tail -n +1 -f -s 0.05 "$layer_kms_log"',stage)
        # The guest also prints diagnostic logs on earlier error branches.
        # Check the final post-forwarder output, not the first error handler.
        self.assertLess(stage.index('if ! wait "$layer_tail_pid"; then'),
                        stage.rindex('cat "$layer_client_log" "$layer_kms_log" "$layer_server_log"'))
        # The independently captured host screenshot remains mandatory.
        host=(Path(__file__).resolve().parents[1]/
              "scripts/run-qemu-melania-native.sh").read_text()
        self.assertIn("MELANIA_QEMU_REAL_LAYER_PANEL_PIXELS=true",host)
        self.assertIn("real-layer-panel-frame12.ppm",host)

    def test_late_real_layer_observer_does_not_expire_before_frame12(self):
        host=(Path(__file__).resolve().parents[1]/
              "scripts/run-qemu-melania-native.sh").read_text()
        layer_stage=host.split('python3 "$root/scripts/capture-qemu-real-layer-panel.py"',1)[1].split(
            'layer_capture_pid=$!',1)[0]
        managed_stage=host.split('python3 "$root/scripts/capture-qemu-managed-xdg-roles.py"',1)[1].split(
            'managed_role_capture_pid=$!',1)[0]
        layer_deadline=int(layer_stage.split('--timeout ',1)[1].split()[0])
        managed_deadline=int(managed_stage.split('--timeout ',1)[1].split()[0])
        vm_deadline=int(host.split(
            'timeout --signal=TERM --kill-after=10s ',1
        )[1].split('s',1)[0])
        # In real failed QEMU evidence the 1350s layer watcher exited
        # before the guest's ~1398s frame12 KMS marker. No canned frames:
        # the host must still see and verify its own QMP screendump.
        self.assertGreater(layer_deadline,1403)
        self.assertGreaterEqual(layer_deadline,managed_deadline)
        self.assertEqual(layer_deadline,vm_deadline)
        self.assertIn('MELANIA_QEMU_REAL_LAYER_PANEL_PIXELS=true',host)
        self.assertIn('test -s "$report/real-layer-panel-frame12.ppm"',host)
        self.assertIn('MELANIA_QEMU_REAL_LAYER_SHELL_12_KMS_PASS=true',host)

    def test_managed_xdg_qmp_observer_covers_late_tcg_stage_and_requires_real_pixels(self):
        host=(Path(__file__).resolve().parents[1]/
              "scripts/run-qemu-melania-native.sh").read_text()
        stage=host.rsplit('python3 "$root/scripts/capture-qemu-managed-xdg-roles.py"',1)[1].split(
            'managed_role_capture_pid=$!',1)[0]
        managed_deadline=int(stage.split('--timeout ',1)[1].split()[0])
        layer_stage=host.rsplit('python3 "$root/scripts/capture-qemu-real-layer-panel.py"',1)[1].split(
            'layer_capture_pid=$!',1)[0]
        layer_deadline=int(layer_stage.split('--timeout ',1)[1].split()[0])
        qemu_deadline=int(host.split(
            'timeout --signal=TERM --kill-after=10s ',1
        )[1].split('s',1)[0])
        # The 1350s observer expired before a real ~1403s QEMU guest had
        # finished. Never replace the missing screendumps with a serial-only
        # claim, and keep the observer bounded by the VM hard timeout.
        self.assertGreater(managed_deadline,1403)
        self.assertGreaterEqual(managed_deadline,layer_deadline)
        self.assertEqual(managed_deadline,qemu_deadline)
        for frame in (3,5,7,9,13,14):
            self.assertIn(f"MELANIA_QEMU_MANAGED_XDG_FRAME{frame}_PIXELS_VERIFIED=true",host)
            self.assertIn(f'test -s "$report/managed-role-frame{frame}.ppm"',host)
        self.assertIn("MELANIA_QEMU_MANAGED_XDG_SIX_FRAMES_VERIFIED=true",host)

    def test_correct_pixels(self):self.assertEqual(len(m.verify(picture())),8)
    def test_wrong_edge_fails(self):
        b=bytearray(picture());b[-3:]=b"\x00\x00\x00"
        with self.assertRaises(ValueError):m.verify(b)
    def test_panel_must_not_appear_above_52px_boundary(self):
        b=bytearray(picture());offset=len(b)-m.W*m.H*3+(747*m.W+10)*3
        b[offset:offset+3]=bytes(m.color(12))
        with self.assertRaises(ValueError):m.verify(b)
    def test_invalid_size_fails(self):
        with self.assertRaises(ValueError):m.verify(b"P6\n1 1\n255\n\x00\x00\x00")
if __name__=="__main__":unittest.main()
