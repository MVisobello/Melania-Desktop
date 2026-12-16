"""One-process integration: Wayland server and real DRM/KMS presenter share a PID.

These are source-level checks. Only the isolated QEMU guest may prove the
actual wl_shm -> KMS framebuffer -> kernel CRTC -> rollback sequence.
"""
from pathlib import Path
import re
import unittest

ROOT = Path(__file__).resolve().parents[1]
MAIN = (ROOT / "melania-native/src/main.rs").read_text()
BRIDGE = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
LEASE = (ROOT / "melania-native/src/seat_drm_lease.rs").read_text()
RECEIVER = (ROOT / "melania-native/src/bin/qemu-rust-kms-continuous.rs").read_text()
CLIENT = (ROOT / "melania-native/src/bin/qemu-continuous-client.rs").read_text()
TRANSPORT = (ROOT / "melania-native/src/continuous_kms_stream.rs").read_text()
GUEST = (ROOT / "scripts/melania-qemu-native-guest.sh").read_text()
HOST = (ROOT / "scripts/run-qemu-melania-native.sh").read_text()

class OneProcessWaylandKmsContract(unittest.TestCase):
    def test_same_native_executable_contains_wayland_and_kms(self):
        self.assertIn('mod qemu_continuous_receiver;', MAIN)
        self.assertIn('mod wayland_bridge;', MAIN)
        self.assertIn('pub(crate) fn run_embedded(stream:UnixStream,card:File)', RECEIVER)
        self.assertIn('run_stream(stream,card)', RECEIVER)
        self.assertIn('qemu_continuous_receiver::run_embedded(', BRIDGE)

    def test_no_external_kms_process_required_for_embedded_mode(self):
        self.assertIn('UnixStream::pair()?', BRIDGE)
        self.assertIn('ContinuousKmsWorker::spawn(sender)', BRIDGE)
        self.assertIn('if live_stream && !integrated_kms', BRIDGE)
        self.assertIn('MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true', BRIDGE)
        self.assertIn('MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS={}', BRIDGE)
        self.assertIn('OwnedSeatCard::acquire(&mut session,card_path,None)?', BRIDGE)
        self.assertIn('state.gpu_watch.single_primary_card()', BRIDGE)
        self.assertIn('MELANIA_NATIVE_SEAT_DRM_CARD={}', BRIDGE)
        self.assertNotIn('Path::new("/dev/dri/card0")', BRIDGE)
        self.assertIn('struct OwnedSeatCard', LEASE)
        self.assertIn('self.session.close(fd)', LEASE)
        self.assertIn('MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true', BRIDGE)
        self.assertIn('std::fs::File::from(presenter_fd)', BRIDGE)

    def test_embedded_renderer_is_installed_only_after_fallible_startup(self):
        startup=BRIDGE.split("fn stage_embedded_kms(", 1)[1].split(
            "pub fn run()", 1
        )[0]
        self.assertIn("owner.duplicate_live_fd()?",startup)
        self.assertIn('std::thread::Builder::new()',startup)
        self.assertNotIn('std::thread::spawn(',startup)
        for branch in startup.split("\n    } else {", 1):
            self.assertLess(branch.index("let worker=ContinuousKmsWorker::spawn"),
                            branch.index("let presenter=thread.spawn"))
        call=BRIDGE.index("stage_embedded_kms(owner,direct_gpu,&recovery,pending_vt_loss,false,mode_receipts,sleep_restore)?")
        self.assertLess(call,BRIDGE.index("state.continuous_worker=Some(staged.worker)",call))
        self.assertLess(call,BRIDGE.index("state.direct_gpu_sender=staged.gpu_sender",call))
        m=re.search(r"let \(staged,ready,modes\)=stage_embedded_multi_shm\("
                    r"owner,card_path,epoch,bound_absolute \|\| qemu_x11_sleep_redraw,retirement,\s*"
                    r"qemu_dual_retained_sleep\.then\(\|\|recovery\.clone\(\)\)\)\?;",
                    BRIDGE)
        self.assertIsNotNone(m, "multi-head startup must propagate staging errors")
        # The X11 startup allowance still requires the separate validated
        # fixture, and no budget overrides a failed or missing worker receipt.
        setup=BRIDGE.split("let qemu_x11_sleep_redraw=match",1)[1].split("let qemu_dual_input=",1)[0]
        self.assertRegex(setup, r'Ok\("YES_DISPOSABLE_QEMU"\) if qemu_dual_replay && qemu_x11_sleep_replay &&\s*qemu_x11_sleep_identity=>true')
        self.assertIn("=>return Err(",setup)
        multi_stage=BRIDGE.split("fn stage_embedded_multi_shm(",1)[1].split(
            "fn stage_installed_shm_backend",1)[0]
        budget=BRIDGE.split("fn qemu_startup_budget(",1)[1].split(
            "fn finish_failed_qemu_startup(",1)[0]
        self.assertRegex(budget, r"Duration::from_secs\(if fresh \{32\} else if extended \{16\} else \{8\}\)")
        schedule=re.search(
            r"let startup_budget=qemu_startup_budget\(\s*(.*?),\s*slower_qemu_fresh_import,\s*\);",
            multi_stage, re.S)
        self.assertIsNotNone(schedule, "normal 8s, scoped 16s, protected fresh-import 32s")
        self.assertEqual(set(map(str.strip,schedule.group(1).split("||"))), {
            "diagnostic","disposable_input_startup","rotated_withdrawal_startup",
            "gtk_keep_followup_startup","gtk_secondary_startup","mixed_survivor_startup",
        })
        diagnostic=BRIDGE.split("fn exact_qemu_startup_diagnostic(",1)[1].split("fn qemu_startup_budget(",1)[0]
        self.assertEqual(set(re.findall(r'Some\("([a-z-]+)"\)=>',diagnostic)), {
            "preview-hot-unplug","gtk-half-turn-mixed-keep","retained-dual-redraw","translated-preview-revert",
        })
        self.assertIn("_=>false",diagnostic)
        self.assertRegex(multi_stage, r'let diagnostic=exact_qemu_startup_diagnostic\(\s*std::env::var\("MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC"\)')
        selectors={
            "rotated_withdrawal_startup": {
                "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH",
                "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
                "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED",
                "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
                "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN",
            },
            "gtk_keep_followup_startup": {
                "MELANIA_NATIVE_QEMU_GTK_KEEP_FOLLOWUP_STARTUP",
                "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
                "MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP",
            },
            "gtk_secondary_startup": {
                "MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP",
                "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
                "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
            },
            "mixed_survivor_startup": {
                "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_MIXED_STARTUP",
                "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH",
                "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
                "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE",
                "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
            },
        }
        for lane,flags in selectors.items():
            with self.subTest(lane=lane):
                condition=multi_stage.split(f"let {lane}=",1)[1].split(";",1)[0]
                self.assertIn("retirement.is_none() && retained_sleep.is_none()",condition)
                required,check=condition.split("].into_iter()",1)
                self.assertEqual(set(re.findall(r'"(MELANIA_[A-Z0-9_]+)"',required)),flags)
                self.assertIn('.all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"))',check)
                if lane=="mixed_survivor_startup":
                    for excluded in ("ROTATE_REMOVED","LEFT_DENSE"):
                        self.assertIn(f'var_os("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_{excluded}").is_none()',check)
        self.assertIn("match ready_rx.recv_timeout(startup_budget)",multi_stage)
        self.assertIn("Err(error)=>",multi_stage)
        self.assertEqual(multi_stage.count("ready_rx.recv"),1)
        self.assertRegex(multi_stage, r"let cleanup=presenter.join\(\);\s*drop\(ready_rx\);\s*Err\(finish_failed_qemu_startup")
        multi_call=m.group(0)
        multi=BRIDGE.index(multi_call)
        for installation in ("state.continuous_worker=Some(staged.worker)",
                             "state.direct_gpu_sender=staged.gpu_sender",
                             "integrated_thread=Some(staged.presenter)"):
            self.assertLess(multi, BRIDGE.index(installation, multi))
        single=BRIDGE.index("if !multihead_shm && (prepared_vt_enabled || direct_shm_only)",
                            BRIDGE.index("let mut multi_head_ready=None;"))
        snapshot=BRIDGE.index("let route=read_vt_route(owner)?;",single)
        active=BRIDGE.index("let [head]=observed.as_slice() else {",snapshot)
        self.assertIn("observe_startup_outputs(",BRIDGE[snapshot:active])
        self.assertLess(active, multi)
        self.assertIn('return Err("single-output QEMU presenter requires one observed active output".into());',
                      BRIDGE[active:multi])
        self.assertIn("(key.width,key.height)!=boot_output_size || timing.position!=(0,0)",
                      BRIDGE[active:multi])
        self.assertLess(multi, call)
        ready=BRIDGE.index("if let Some(ready)=multi_head_ready",call)
        self.assertLess(ready,BRIDGE.index("output.create_global::<BridgeState>(&handle)",ready))
        self.assertLess(call,BRIDGE.index("integrated_thread=Some(staged.presenter)",call))

    def test_packaged_stage_requires_one_ready_receipt_and_live_login_twice(self):
        stage=BRIDGE.split("fn stage_installed_shm_backend",1)[1].split(
            "fn installed_kernel_suspend_count",1)[0]
        self.assertIn("run_verified_installed_shm_worker(",stage)
        self.assertNotIn("run_qemu_multi_shm_worker(",stage)
        self.assertEqual(stage.count("ready_rx.recv"),1)
        self.assertEqual(stage.count("package.check_renderer_seat(seat_name)?"),2)
        first=stage.index("package.check_renderer_seat(seat_name)?")
        spawn=stage.index(".spawn(move ||")
        wait=stage.index("ready_rx.recv_timeout(Duration::from_secs(8))?")
        second=stage.index("package.check_renderer_seat(seat_name)?",wait)
        admit=stage.index("ShellSource::VerifiedPackage(package)")
        self.assertLess(first,spawn)
        self.assertLess(spawn,wait)
        self.assertLess(wait,second)
        self.assertLess(second,admit)
        self.assertRegex(stage, r"Err\(error\)=>\{\s*drop\(gpu_tx\);\s*drop\(worker\);\s*let cleanup=presenter.join\(\);\s*drop\(ready_rx\);")

    def test_protected_wake_requires_its_own_matching_coverage(self):
        stage=BRIDGE.split("fn stage_installed_protected_wake",1)[1].split(
            "/// Monotonic preview",1)[0]
        self.assertEqual(stage.count("ready_rx.recv_timeout"),1)
        receipt=stage.index("ready_rx.recv_timeout")
        coverage=stage.index("coverage.matches(epoch,primary,outputs)",receipt)
        self.assertLess(coverage,stage.index("Ok((StagedEmbeddedKms",coverage))
        self.assertIn("installed wake readiness had no matching coverage",stage)
        self.assertIn("live_lock:None",stage)

    def test_worker_completion_is_awaited_and_failure_is_fatal(self):
        self.assertIn('let outcome=join.join()', BRIDGE)
        self.assertIn('outcome.map_err(|e|format!("in-process KMS presenter failed: {e}"))?', BRIDGE)
        self.assertLess(BRIDGE.index('let outcome=join.join()'),
                        BRIDGE.index('MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS={}'))

    def test_all_wayland_errors_unwind_kms_before_libseat_fd_close(self):
        self.assertIn('let run_result=(||->Result<(),Box<dyn Error>> {', BRIDGE)
        # Resource acquisition and all fallible Wayland startup must share
        # the cleanup boundary: a failed socket bind cannot leak the KMS
        # worker or release the libseat card while scanout is still active.
        boundary=BRIDGE.index('let run_result=(||->Result<(),Box<dyn Error>> {')
        self.assertLess(boundary,BRIDGE.index('OwnedSeatCard::acquire(&mut session,card_path,None)?',boundary))
        self.assertLess(boundary,BRIDGE.index('let listener=ListeningSocket::bind_auto(',boundary))
        self.assertLess(boundary,BRIDGE.index('std::io::stdout().flush()?',boundary))
        self.assertIn('if integrated_kms && run_result.is_err()', BRIDGE)
        cleanup=BRIDGE[BRIDGE.index('if integrated_kms && run_result.is_err()'):]
        self.assertLess(cleanup.index('state.continuous_worker.take()'),
                        cleanup.index('join.join()'))
        self.assertLess(cleanup.index('join.join()'),
                        cleanup.index('owner.release()'))
        self.assertIn('MELANIA_NATIVE_IN_PROCESS_KMS_ERROR_CLEANUP_ATTEMPTED=true', cleanup)
        self.assertTrue(cleanup.index('run_result') >= 0)

    def test_transport_stops_and_joins_before_releasing_drm(self):
        # A stranded transport thread must not keep a stale DRM frame
        # alive after the libseat owner has closed its device descriptor.
        self.assertIn('pub fn stop(&mut self)', TRANSPORT)
        self.assertIn('self.shutdown.shutdown(Shutdown::Both)', TRANSPORT)
        self.assertIn('worker.join()', TRANSPORT)
        self.assertIn('impl Drop for ContinuousKmsWorker', TRANSPORT)
        self.assertIn('ContinuousKmsWorker::spawn(sender)?', BRIDGE)
        self.assertIn('ContinuousKmsWorker::spawn(stream)?', BRIDGE)
        success=BRIDGE[BRIDGE.index('let outcome=join.join()'):]
        self.assertLess(success.index('state.continuous_worker.take()'),
                        success.index('owner.release()'))
        cleanup=BRIDGE[BRIDGE.index('if integrated_kms && run_result.is_err()'):]
        self.assertLess(cleanup.index('state.continuous_worker.take()'),
                        cleanup.index('join.join()'))
        self.assertLess(cleanup.index('join.join()'),
                        cleanup.index('owner.release()'))

    def test_qemu_only_optin_and_original_login_block_remain(self):
        for required in (
            'MELANIA_NATIVE_IN_PROCESS_KMS',
            'MELANIA_QEMU_CONTINUOUS_KMS',
            'YES_DISPOSABLE_QEMU',
            'MELANIA_QEMU_CONTINUOUS_FRAMES',
        ):
            self.assertIn(required, BRIDGE + RECEIVER)
        self.assertIn('guest_only()?;', RECEIVER)
        self.assertIn('NATIVE_SESSION_READY=false', BRIDGE)

    def test_multiple_qemu_clients_do_not_reuse_stale_wl_shm_paths(self):
        # The legacy scenario and the embedded one run the same client in
        # one guest. Fixed create_new() paths would fail on frame 1 of the
        # second run even if the first DRM session restored correctly.
        self.assertIn('std::process::id()', CLIENT)
        self.assertIn('.open(&path)?;', CLIENT)  # keep path for subsequent unlink
        self.assertIn('std::fs::remove_file(&path)?;', CLIENT)
        self.assertLess(CLIENT.index('let pool=shm.create_pool('),
                        CLIENT.index('std::fs::remove_file(&path)?;'))
        self.assertLess(CLIENT.index('std::fs::remove_file(&path)?;'),
                        CLIENT.index('let buffer=pool.create_buffer('))

    def test_longer_one_process_kms_presents_24_actual_frames(self):
        # The native receiver, Wayland server and client must agree on the
        # frame target, while the host must require the actual guest proof.
        start=GUEST.index('# Sustain 24 successive real Wayland/client buffer')
        end=GUEST.index("report 'MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_24_FRAMES_PASS=true'",start)
        scenario=GUEST[start:end]
        self.assertIn('MELANIA_NATIVE_QEMU_FRAME_TARGET=24',scenario)
        self.assertIn('MELANIA_QEMU_CONTINUOUS_FRAMES=24',scenario)
        self.assertIn('MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24',scenario)
        self.assertIn('MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM',scenario)
        self.assertIn('for index in $(seq 1 24); do',scenario)
        self.assertIn('MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=24',scenario)
        self.assertIn('MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true',scenario)
        self.assertIn('MELANIA_RUST_KMS_RESTORE_VERIFIED=true',scenario)
        self.assertIn('MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true',scenario)
        self.assertIn('MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=24',scenario)
        self.assertNotIn('"$continuous_kms"',scenario)
        self.assertIn('MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_24_FRAMES_PASS=true',HOST)
        self.assertIn('MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_12_FRAMES_PASS=true',HOST)
        self.assertEqual(GUEST.count('# Stage48:'),1)
        self.assertEqual(GUEST.count('# ONE-PROCESS native integration proof:'),1)
    def test_vm_runs_real_client_without_second_kms_binary(self):
        start=GUEST.index('# ONE-PROCESS native integration proof:')
        end=GUEST.index("report 'MELANIA_QEMU_IN_PROCESS_WAYLAND_KMS_12_FRAMES_PASS=true'",start)
        scenario=GUEST[start:end]
        self.assertIn('"$continuous_server" --experimental-wayland-seat', scenario)
        self.assertIn('"$continuous_client"', scenario)
        self.assertNotIn('"$continuous_kms"', scenario)
        # A JS replacement accidentally expanded "$'" and duplicated all
        # following QEMU scenarios once. Keep the guest script intact.
        self.assertEqual(GUEST.count("# Stage48:"), 1)
        self.assertEqual(GUEST.count("two_continuous_client=/mnt/melania-native/melania-two-continuous-client"), 1)
        self.assertIn(
            "grep -q '^MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12$' \"$integrated_server_log\" ||",
            scenario,
        )
        self.assertIn('MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM', scenario)
        for receipt in (
            'MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED=12',
            'MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED=true',
            'MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12',
        ):
            self.assertIn(receipt,scenario)

if __name__ == "__main__":
    unittest.main()
