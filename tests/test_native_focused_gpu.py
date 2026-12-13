"""Focused VM uses the same full-suite direct GPU validation, not fake receipts."""
from pathlib import Path
from runpy import run_path
import subprocess
import unittest

ROOT=Path(__file__).resolve().parents[1]
GUEST=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
HOST=(ROOT/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
CI=(ROOT/".github/workflows/qemu-direct-gpu-focused.yml").read_text()

class NativeFocusedGpu(unittest.TestCase):
    def test_exact_translated_integration_ref_uses_the_real_revert_probe(self):
        picker=ROOT/"scripts/select-native-qemu-probe.sh"
        command=["bash",str(picker),"probe/native/translated-preview-main/1604"]
        selected=subprocess.run(command,capture_output=True,text=True,check=True)
        self.assertEqual(selected.stdout,"translated-preview-revert\n")
        for unwitnessed in ("probe/native/translated-preview-main/1605",
                              "probe/native/translated-preview-main/123abcd"):
            command[-1]=unwitnessed
            refused=subprocess.run(command,capture_output=True)
            self.assertEqual(refused.returncode,78)
            self.assertEqual(refused.stdout,b"")

    def test_translated_revert_has_separate_entrypoint_and_no_disconnect(self):
        fixture=GUEST.split("run_translated_preview_revert_probe() (",1)[1].split("\n)",1)[0]
        self.assertIn("run_native_xdg_multihead_shm_probe 0 1 ipc primary no no no no no no no YES_DISPOSABLE_QEMU",fixture)
        self.assertIn('on > "$second/status"',fixture)
        self.assertNotIn('off > "$second/status"',fixture)
        self.assertNotIn('detect > "$second/status"',fixture)
        self.assertIn('connected && "$(cat "$second/enabled")" == disabled',fixture)
        self.assertIn("MELANIA_QEMU_TRANSLATED_PREVIEW_REVERT_PASS=true",fixture)
        self.assertIn("translated-preview-revert)",HOST)
        self.assertIn("guest_arg=--translated-preview-revert-only",HOST)
        self.assertNotIn("translated-preview-revert",CI)
        private_launch=GUEST.split("server_environment+=(MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH=",1)[1].split(")",1)[0]
        label="MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC=translated-preview-revert"
        self.assertIn(label,private_launch)
        self.assertEqual(GUEST.count(label),1)

    def test_translated_revert_uses_observed_pair_and_exact_active_revision(self):
        controller=GUEST.split("<<'PY_DUAL_PREVIEW'\n",1)[1].split("\nPY_DUAL_PREVIEW",1)[0]
        compile(controller,"private translated display operator","exec")
        translated=controller.split("if translated_revert:",1)[1].split('if kind == "live-revert":',1)[0]
        ordered=["0 <= a9 < fresh < b10", 'MODE KEEP {generation}', 'MODE REVERT {generation+1}',
                 "active_generation != generation", 'MODE REVERT {generation}',
                 "SAME_PROXIES=0 before_frame=11", "ACKED=12 window=B", "original != final"]
        offsets=[translated.index(marker) for marker in ordered]
        self.assertEqual(offsets,sorted(offsets))
        self.assertIn("generation != revision",translated)
        self.assertIn("len(candidate_rows) != 12",translated)
        self.assertNotIn("write_text",translated)
        self.assertIn("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true",GUEST)

    def test_rotated_withdrawal_operator_checks_ordered_right_scanout_before_unplug(self):
        guest=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
        probe=guest.split("<<'PY_DUAL_PREVIEW'\n",1)[1].split("\nPY_DUAL_PREVIEW",1)[0]
        compile(probe, "sealed display operator", "exec")
        self.assertIn("secondary[1]} 0",probe)
        self.assertLess(probe.index("no rotated B10 paint"),probe.index('write_text("off'))
        self.assertLess(probe.index("lacked its corresponding ordered right-head flip"),
                        probe.index('write_text("off'))
        self.assertIn("plane=Normal",probe)
        self.assertIn("MELANIA_QEMU_XDG_LIVE_HALF_TURN_SAME_PROXIES=180 before_frame=5",probe)


    def test_shared_real_acceptance_case(self):
        case=GUEST.split("run_direct_gpu_probe() {",1)[1].split("\n}",1)[0]
        self.assertIn("MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM",case)
        self.assertIn('for index in $(seq 1 12)',case)
        self.assertIn("direct_gpu_client_used_forbidden_cpu_staging",case)
        self.assertIn("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true",case)
        self.assertIn("MELANIA_QEMU_DIRECT_CLIENT_GPU_TO_GBM_KMS_12_FRAMES_PASS=true",case)
        self.assertEqual(GUEST.count("\n    run_direct_gpu_probe\n")+GUEST.count("\nrun_direct_gpu_probe\n"),2)

    def test_focused_vm_keeps_real_device_guards(self):
        self.assertIn("MELANIA_QEMU_NATIVE_VM:-",HOST)
        self.assertIn("q35,accel=tcg",HOST)
        self.assertIn("-vga virtio",HOST)
        self.assertIn("sha256sum -c verify.sha256",HOST)
        self.assertIn("--direct-gpu-only",HOST)
        self.assertIn("MELANIA_QEMU_NATIVE_GUEST_EXIT=0",HOST)
        self.assertIn("MELANIA_QEMU_FOCUSED_DIRECT_GPU_PASS=true",HOST)
        self.assertIn("cargo build -p melania-native --bin melania-native --bin qemu-continuous-client",CI)

    def test_retained_scene_runs_independently_of_direct_case(self):
        case=GUEST.split("run_retained_gpu_probe() {",1)[1].split("\n}",1)[0]
        self.assertIn("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM",case)
        self.assertIn("MELANIA_QEMU_RETAINED_GPU_FOUR_WINDOW_CLIENT_12_ACKS=true",case)
        self.assertIn("MELANIA_NATIVE_RETAINED_GPU_RESIZE_VERIFIED=$index",case)
        self.assertIn("MELANIA_NATIVE_RETAINED_GPU_SHRINK_CLEARED=$index",case)
        self.assertIn("--retained-gpu-only",HOST)
        matrix=next(line for line in CI.splitlines() if line.strip().startswith("mode: ["))
        lanes=matrix.split("[",1)[1].split("]",1)[0].split(", ")
        self.assertCountEqual(lanes, [
            'direct', 'retained', 'persistent-shm-resize', 'persistent-dma-resize',
            'native-xwayland-clipboard', 'native-xwayland-multihead', 'native-xwayland-mixed', 'prepared-vt',
            'idle-vt', 'pending-vt', 'dual-idle-vt', 'gbm-shm-idle-vt',
            'direct-shm-only', 'direct-shm-idle-vt', 'direct-shm-alt-boot', 'direct-shm-fractional',
            'preview-hot-unplug', 'preview-survivor', 'preview-survivor-mixed', 'live-lock-hold', 'live-lock-auth', 'live-lock-graphical', 'live-lock-graphical-auth',
        ])
        self.assertIn("fail-fast: false",CI)

    def test_live_lock_requires_its_own_host_and_guest_evidence(self):
        fixture=GUEST.split("run_live_lock_hold_probe() (",1)[1].split("\n)",1)[0]
        self.assertIn("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=12",fixture)
        self.assertIn("MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_ISOLATED=true",fixture)
        self.assertIn("MELANIA_QEMU_LIVE_LOCK_CLIENT_SERVER_CLOSED=true",fixture)
        self.assertIn('verify_persistent_exit_order "$dir/server.log"',fixture)
        self.assertIn("qemu-live-lock-hold-host.py",HOST)
        self.assertIn("MELANIA_QEMU_FOCUSED_LIVE_LOCK_HOLD_PASS=true",HOST)

    def test_live_lock_auth_requires_rejection_and_independent_desktop_capture(self):
        fixture=GUEST.split("run_live_lock_hold_probe() (",1)[1].split("\n)",1)[0]
        events=["MELANIA_NATIVE_QEMU_LIVE_LOCK_PAM_DENIED=true",
                "MELANIA_QEMU_LIVE_LOCK_DENIED_READY=true",
                "MELANIA_NATIVE_QEMU_LIVE_LOCK_DESKTOP_RESTORED=true",
                "MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_RESTORED=true",
                "MELANIA_QEMU_LIVE_LOCK_RESTORED_READY=true"]
        self.assertEqual([fixture.index(x) for x in events],sorted(fixture.index(x) for x in events))
        self.assertIn("MELANIA_QEMU_LIVE_LOCK_ACCOUNT_RETIRED=true",fixture)
        self.assertIn("MELANIA_QEMU_LIVE_LOCK_HOST_AUTH_CAPTURES_PASS=true",HOST)
        observer=(ROOT/"scripts/qemu-live-lock-hold-host.py").read_text()
        self.assertIn("elif any(pixels):",observer)
        self.assertIn("restored != before[head]",observer)

    def test_graphical_pam_uses_keys_only_and_keeps_rejection_protected(self):
        fixture=GUEST.split("run_live_lock_hold_probe() (",1)[1].split("\n)",1)[0]
        self.assertIn('run_live_lock_hold_probe yes pam',GUEST)
        pam=fixture.split('This mode has no credential pipe and sends no PAM signals.',1)[1]
        branch=pam.split('    else',1)[0]
        self.assertIn('MELANIA_NATIVE_QEMU_LIVE_LOCK_PAM_DENIED=true',branch)
        self.assertNotIn('kill -USR2',branch)
        observer=(ROOT/"scripts/qemu-live-lock-hold-host.py").read_text()
        self.assertIn('type_credential(args.qmp, wrong_for(secret))',observer)
        self.assertIn('type_credential(args.qmp, secret)',observer)
        self.assertIn('MELANIA_QEMU_LIVE_LOCK_HOST_GRAPHICAL_PAM_CAPTURES_PASS=true',HOST)
        self.assertIn('guest-shadow-entry=$credential_dir/guest-shadow-entry',HOST)
        self.assertNotIn('host-only-credential=$credential_dir',HOST)

    def test_graphical_password_reports_are_paced_before_next_usb_edge(self):
        observer=run_path(str(ROOT/"scripts/qemu-live-lock-hold-host.py"))
        ingress=observer["type_credential"]
        seen=[]
        # Exercise only private host QMP transport; never a real credential.
        from unittest.mock import patch
        with patch.dict(ingress.__globals__, {
                "qmp_input": lambda _, event: seen.append(event["data"]["down"]),
                "time": type("Clock", (), {"sleep": staticmethod(seen.append)})}):
            ingress(None, b"aa")
        self.assertEqual(seen, [True, 0.040, False, 0.040] * 3)

    def test_graphical_hold_requires_independent_host_capture(self):
        fixture=GUEST.split("run_live_lock_hold_probe() (",1)[1].split("\n)",1)[0]
        self.assertIn("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_FRONTS=true",fixture)
        self.assertIn("graphical_hold_unexpectedly_authenticated",fixture)
        self.assertIn("MELANIA_QEMU_LIVE_LOCK_HOST_GRAPHICAL_CAPTURES_PASS=true",HOST)
        verify=run_path(str(ROOT/"scripts/qemu-live-lock-hold-host.py"))["verify_graphical_primary"]
        size=(1280,800)
        pixels=bytearray(size[0]*size[1]*3)

        def fill(x,y,w,h,rgb):
            for row in range(y,y+h):
                offset=(row*size[0]+x)*3
                pixels[offset:offset+w*3]=bytes(rgb)*w

        fill(494,338,292,124,(24,31,44))
        fill(518,386,244,36,(138,187,255))
        fill(520,388,240,32,(10,15,24))
        fill(518,358,10,5,(249,250,252))
        fill(530,398,10,5,(249,250,252))
        with self.assertRaisesRegex(RuntimeError,"title, field, or status missing"):
            verify(size,pixels)
        fill(518,434,10,5,(138,187,255))
        verify(size,pixels)
        pixels[0]=1
        with self.assertRaisesRegex(RuntimeError,"outside the card"):
            verify(size,pixels)
        pixels[0]=0
        fill(518,340,1,1,(255,0,0))
        with self.assertRaisesRegex(RuntimeError,"unexpected graphical pixel"):
            verify(size,pixels)

    def test_rejected_palette_is_required_on_primary_after_pam_denial(self):
        verify=run_path(str(ROOT/"scripts/qemu-live-lock-hold-host.py"))["verify_graphical_primary"]
        size=(1280,800)
        pixels=bytearray(size[0]*size[1]*3)
        def fill(x,y,w,h,rgb):
            for row in range(y,y+h):
                offset=(row*size[0]+x)*3
                pixels[offset:offset+w*3]=bytes(rgb)*w
        fill(494,338,292,124,(24,31,44))
        fill(518,386,244,36,(255,164,164))
        fill(520,388,240,32,(10,15,24))
        fill(518,358,10,5,(249,250,252))
        fill(530,398,10,5,(249,250,252))
        fill(518,434,10,5,(255,164,164))
        verify(size,pixels,rejected=True)
        with self.assertRaises(RuntimeError):
            verify(size,pixels)
        fill(518,434,10,5,(138,187,255))
        with self.assertRaises(RuntimeError):
            verify(size,pixels,rejected=True)

    def test_native_xwayland_multihead_remains_distinct_from_single_head_case(self):
        self.assertIn("run_native_xwayland_clipboard_probe 1", GUEST)
        self.assertIn("MELANIA_QEMU_FOCUSED_NATIVE_XWAYLAND_MULTIHEAD_PASS=true", HOST)
        self.assertIn("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_DISTINCT_CRTC_COLORS=true", HOST)
        self.assertIn("MELANIA_QEMU_NATIVE_XWAYLAND_MULTIHEAD_CLIPBOARD_BIDIRECTIONAL=true", HOST)
        self.assertIn("MELANIA_NATIVE_XWAYLAND_GPU_BUFFER_QUEUED=shm root=true", GUEST)

    def test_alternate_boot_retains_real_client_and_kernel_acceptance(self):
        self.assertIn("virtio-vga,xres=1024,yres=768",HOST)
        self.assertIn("MELANIA_QEMU_FOCUSED_DIRECT_SHM_ALT_BOOT_PASS=1024x768",HOST)
        self.assertIn("run_direct_shm_only_probe 1024x768",GUEST)
        self.assertIn("MELANIA_QEMU_DIRECT_SHM_ALT_CLIENT_SIZE=1024x768",GUEST)
        self.assertIn("direct_SHM_missing_kernel_receipt_",GUEST)
        self.assertIn("direct_SHM_missing_distinct_atomic_mode_test",GUEST)

    def test_fractional_shm_fixture_checks_real_protocol_and_per_role_flip(self):
        self.assertIn("run_direct_shm_only_probe 1280x800 1",GUEST)
        self.assertIn("MELANIA_NATIVE_DIRECT_SHM_FRACTIONAL_QEMU=YES_DISPOSABLE_QEMU",GUEST)
        self.assertIn("MELANIA_QEMU_FOCUSED_DIRECT_SHM_FRACTIONAL_PASS=true",HOST)
        self.assertIn("MELANIA_QEMU_FRACTIONAL_SHM_TWO_PREFERENCES=180,180",GUEST)
        self.assertIn("MELANIA_QEMU_FRACTIONAL_SHM_VIEWPORT_PRESENTED=240x149:360x224 callbacks=12",GUEST)
        self.assertIn("fractional_SHM_missing_unique_output_enter_",GUEST)
        self.assertIn("fractional_SHM_missing_real_pointer_local_coordinates",GUEST)
        self.assertIn("MELANIA_QEMU_FRACTIONAL_QMP_POINTER_NO_CLICK=true",HOST)
        self.assertIn("inject-qemu-fractional-pointer.py",HOST)
        self.assertIn("direct_SHM_missing_kernel_receipt_",GUEST)

    def test_persistent_resize_proves_guest_and_host_independently(self):
        case=GUEST.split("run_persistent_resize_probe() (",1)[1].split("\n)",1)[0]
        self.assertIn("MELANIA_NATIVE_PERSISTENT_GPU_RESIZE=YES_QEMU_VM",case)
        self.assertIn("MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM",case)
        self.assertIn("MELANIA_NATIVE_GPU_ROLLING_RETIRE=YES_QEMU_VM",case)
        self.assertIn("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_ROLLBACK_JOINED=true",case)
        self.assertNotIn("MELANIA_QEMU_CONTINUOUS_FRAMES=",case)
        self.assertNotIn("MELANIA_NATIVE_QEMU_FRAME_TARGET=",case)
        self.assertIn("MELANIA_NATIVE_PERSISTENT_XDG_RESIZE_PRESENTED=",case)
        self.assertIn("RESIZE_CLIENT_PASS=true",case)
        self.assertIn("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true",case)
        self.assertIn("MELANIA_QEMU_PERSISTENT_RESIZE_CRTC_PIXELS=true",HOST)
        self.assertIn('--persistent-transport "$transport"',HOST)
        self.assertIn("run_persistent_resize_probe shm",GUEST)
        self.assertIn("run_persistent_resize_probe dmabuf",GUEST)
        self.assertIn("resize-before.ppm",HOST)
