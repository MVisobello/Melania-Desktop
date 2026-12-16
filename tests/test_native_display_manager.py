"""Contract tests for the disposable authenticated login fixture, not runtime proof."""
import importlib.util
import json
import os
from pathlib import Path
import socket
import struct
import sys
import subprocess
import threading
import tempfile
import textwrap
import unittest
from unittest.mock import patch

ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts/qemu-native-session-greeter.py"
spec = importlib.util.spec_from_file_location("qemu_native_session_greeter", SCRIPT)
greeter = importlib.util.module_from_spec(spec)
assert spec.loader is not None
spec.loader.exec_module(greeter)

WATCHDOG = ROOT / "scripts/watch-qemu-package-refusal.py"
watchdog_spec = importlib.util.spec_from_file_location("refusal_vm_watchdog", WATCHDOG)
watchdog = importlib.util.module_from_spec(watchdog_spec)
assert watchdog_spec.loader is not None
watchdog_spec.loader.exec_module(watchdog)
ARCHIVE_RECEIPT = "MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=" + "a" * 40 + " 0.1~vm2"


class StartupRefusalVmWatchdog(unittest.TestCase):
    def test_only_exact_complete_archive_identity_switches_stage(self):
        with tempfile.TemporaryDirectory() as temp:
            serial = Path(temp) / "serial.log"
            reader = watchdog.ReceiptReader(serial, ARCHIVE_RECEIPT)
            self.assertFalse(reader.seen())
            serial.write_bytes(b"prefix " + ARCHIVE_RECEIPT.encode() + b"\r\n")
            self.assertFalse(reader.seen())
            with serial.open("ab") as stream:
                stream.write(ARCHIVE_RECEIPT[:-4].encode())
                self.assertFalse(reader.seen())
                stream.write(ARCHIVE_RECEIPT[-4:].encode() + b"\r\n")
            self.assertTrue(reader.seen())
            self.assertFalse(reader.seen())

    def test_host_watchdog_entrypoint_fails_if_guest_exits_without_receipt(self):
        with tempfile.TemporaryDirectory() as temp:
            serial = Path(temp) / "serial.log"
            checked = subprocess.run([sys.executable, WATCHDOG, "--serial", serial,
                                      "--receipt", ARCHIVE_RECEIPT, "--", sys.executable, "-c", "pass"],
                                     capture_output=True, text=True, timeout=5)
            self.assertEqual(checked.returncode, 78)
            self.assertIn("exited without exact archive receipt", checked.stderr)

    def test_host_watchdog_times_out_and_terminates_a_stalled_provisioner(self):
        with tempfile.TemporaryDirectory() as temp:
            serial = Path(temp) / "serial.log"
            checked = watchdog.run(serial, ARCHIVE_RECEIPT,
                                   [sys.executable, "-c", "import time; time.sleep(10)"],
                                   legacy=.1, provisioning=.3, completion=.15, interval=.01)
            self.assertEqual(checked, 124)

    def test_late_receipt_never_rearms_and_early_receipt_keeps_legacy_bound(self):
        for times, receipt_sequence, expected_checks in [
            ([0, 1, 1210, 1509, 1510], [False, True], 2),
            ([0, 10, 1199, 1200], [True], 1),
        ]:
            with self.subTest(times=times), \
                 patch.object(watchdog.time, "monotonic", side_effect=times), \
                 patch.object(watchdog.time, "sleep"), \
                 patch.object(watchdog.ReceiptReader, "seen", side_effect=receipt_sequence) as receipts, \
                 patch.object(watchdog.subprocess, "Popen") as vm, \
                 patch.object(watchdog, "terminate"):
                vm.return_value.poll.return_value = None
                self.assertEqual(watchdog.run(Path("serial.log"), ARCHIVE_RECEIPT, ["vm"]), 124)
                self.assertEqual(receipts.call_count, expected_checks)

    def test_runner_keeps_default_one_phase_and_lookup_is_scoped(self):
        source = (ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        self.assertIn('watchdog=(timeout --signal=TERM --kill-after=10s 1200s)', source)
        self.assertIn('( "$login_load" == startup-refusal || "$login_load" == runtime-incomplete ) ]]; then\n  watchdog=(python3', source)
        self.assertIn('MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=$source_sha $deb_version', source)
        self.assertEqual((watchdog.LEGACY_SECONDS, watchdog.PROVISION_SECONDS,
                          watchdog.MIN_COMPLETION_SECONDS), (1200, 1500, 300))


WITNESS = ROOT / "scripts/qemu-native-runtime-retirement.py"
witness_spec = importlib.util.spec_from_file_location("runtime_retirement", WITNESS)
witness = importlib.util.module_from_spec(witness_spec)
assert witness_spec.loader is not None
witness_spec.loader.exec_module(witness)


class InstalledRuntimeRetirementContract(unittest.TestCase):
    def test_nomination_disallows_link_bad_ownership_and_arbitrary_path(self):
        with tempfile.TemporaryDirectory() as temp:
            path = Path(temp) / "nomination"
            self.assertIsNone(witness.read_candidate(path, os.getuid()))
            path.write_bytes(b"42 melania-native-seat-1\n")
            path.chmod(0o600)
            self.assertEqual(witness.read_candidate(path, os.getuid()), (42, "melania-native-seat-1"))
            with self.assertRaisesRegex(ValueError, "unsafe"):
                witness.read_candidate(path, os.getuid() + 1)
            link = path.with_name("link")
            link.symlink_to(path)
            with self.assertRaises(OSError):
                witness.read_candidate(link, os.getuid())
            path.write_bytes(b"42 ../../foreign\n")
            with self.assertRaisesRegex(ValueError, "invalid"):
                witness.read_candidate(path, os.getuid())

    def test_unix_listener_and_stale_socket_or_lock_both_block_handoff(self):
        # socketpair is allowed inside the test sandbox; binding a new
        # AF_UNIX listener is reserved for the disposable QEMU guest.
        peer, mate = socket.socketpair()
        with tempfile.TemporaryDirectory() as temp, peer, mate:
            path = Path(temp) / "native"
            inode = os.readlink(f"/proc/self/fd/{peer.fileno()}").split("[")[1].rstrip("]")
            lines = [f"0000: 0002 00000000 00010000 0001 01 {inode} {path}"]
            self.assertEqual(witness.unix_listener(lines, path), inode)
            with self.assertRaisesRegex(ValueError, "exactly one"):
                witness.unix_listener([lines[0].replace("00010000", "00000000")], path)
            with self.assertRaisesRegex(ValueError, "listener still exists"):
                witness.require_socket_retired(path, lines, inode)
            path.touch()
            with self.assertRaisesRegex(ValueError, "socket or lock"):
                witness.require_socket_retired(path, [], inode)
            path.unlink()
            lock = path.with_suffix(".lock")
            lock.symlink_to(Path(temp) / "unavailable")
            with self.assertRaisesRegex(ValueError, "socket or lock"):
                witness.require_socket_retired(path, [], inode)
            lock.unlink()
            witness.require_socket_retired(path, [], inode)

    def test_terminal_evidence_rejects_unordered_cleanup_and_success_target(self):
        source = (ROOT / "scripts/qemu-native-login-session.sh").read_text()
        rule = source.split("[[ $code == 1 ]] && awk '", 1)[1].split("' \"$work/render.log\"", 1)[0]
        transcript = [
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=12",
            "MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true",
            "MELANIA_NATIVE_IN_PROCESS_KMS_ERROR=finite KMS frame exceeded its original absolute deadline",
            "MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true",
            "MELANIA_NATIVE_IN_PROCESS_KMS_ERROR_CLEANUP_ATTEMPTED=true",
            "Melania QEMU Wayland input bridge: QEMU Wayland input bridge incomplete: focused=false keys=0 buttons=0",
        ]
        def valid(lines):
            return subprocess.run(["awk", rule], input="\n".join(lines) + "\n", text=True,
                                  capture_output=True).returncode == 0
        self.assertTrue(valid(transcript))
        self.assertFalse(valid(transcript[:2] + transcript[3:]))
        self.assertFalse(valid(transcript[:2] + [transcript[3], transcript[2]] + transcript[4:]))
        self.assertFalse(valid(transcript + ["MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=24"]))

    def test_stock_presenter_error_cleanup_and_exact_workflow_gate(self):
        root = (ROOT / "melania-native/src/wayland_bridge.rs").read_text()
        renderer = (ROOT / "melania-native/src/native_gbm_scanout.rs").read_text()
        receiver = (ROOT / "melania-native/src/native_persistent_frame_receive.rs").read_text()
        main = (ROOT / "melania-native/src/main.rs").read_text()
        worker = renderer[renderer.index("// The finite transport uses the same absolute budget"):]
        self.assertIn("Duration::from_secs(12)", worker)
        self.assertLess(worker.index("let restored=rollback.restore();"), worker.index("attempt?;"))
        self.assertIn("finite KMS frame exceeded its original absolute deadline", receiver)
        self.assertIn("saturating_mul(3).clamp(70,240)", root)
        errored = root[root.index("if integrated_kms && run_result.is_err()"):]
        self.assertLess(errored.index("join.join()"), errored.index("owner.release()"))
        self.assertLess(errored.index("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR="),
                        errored.index("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true"))
        entry = main[main.index("if let Err(error)=wayland_bridge::run()"):]
        self.assertLess(entry.index("Melania QEMU Wayland input bridge: {error}"),
                        entry.index("std::process::exit(1);"))
        workflow = (ROOT / ".github/workflows/qemu-native-installed-package.yml").read_text()
        self.assertIn("'probe/packaging/native-greetd-runtime/**'", workflow)
        self.assertIn("greetd-runtime) login=YES_DISPOSABLE_QEMU; workload=runtime-incomplete", workflow)

    def test_actual_witness_and_scope_retirement_precede_pam_handoff(self):
        host = (ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        root = (ROOT / "scripts/qemu-native-login-guest.sh").read_text()
        session = (ROOT / "scripts/qemu-native-login-session.sh").read_text()
        self.assertIn('YES_DISPOSABLE_QEMU:runtime-incomplete', host)
        self.assertLess(root.index('die native_runtime_not_independently_retired'),
                        root.index('die missing_expected_runtime_failure'))
        self.assertLess(root.index('die missing_expected_runtime_failure'),
                        root.index('publish_root_observation "$old_id" fresh-login-authorized'))
        self.assertLess(session.index('unverified_runtime_Wayland_KMS_frame_'),
                        session.index('> "$work/runtime-ready.pending"'))
        self.assertIn('MELANIA_NATIVE_QEMU_FRAME_TARGET=24', session)
        self.assertIn('runtime_incomplete=yes', session)
        self.assertIn('require_socket_retired(path', WITNESS.read_text())
        self.assertNotIn('.unlink(', WITNESS.read_text())


class PackagedFailureSourceScope(unittest.TestCase):
    def test_no_workload_can_bypass_vm_login_or_join_an_upgrade(self):
        script = ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
        for workload in ("startup-refusal", "runtime-incomplete"):
            with self.subTest(workload=workload):
                profile = {"PATH": "/usr/bin:/bin", "MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD": workload}
                def denied(expected_message, **additional):
                    result = subprocess.run(["bash", script], env={**profile, **additional},
                                            text=True, capture_output=True)
                    self.assertEqual(result.returncode, 78)
                    self.assertIn(expected_message, result.stderr)
                denied("Disposable QEMU opt-in required",
                       MELANIA_QEMU_INSTALLED_NATIVE_LOGIN="YES_DISPOSABLE_QEMU")
                denied("requires the disposable display-manager probe",
                       MELANIA_QEMU_NATIVE_VM="YES_DISPOSABLE_QEMU")
                denied("transition requires the persistent",
                       MELANIA_QEMU_NATIVE_VM="YES_DISPOSABLE_QEMU",
                       MELANIA_QEMU_INSTALLED_NATIVE_LOGIN="YES_DISPOSABLE_QEMU",
                       MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS="previous.deb",
                       MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT="a" * 40)

    def test_failure_profiles_are_disposable_payloads_not_packaged_login_entries(self):
        host = (ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        workflow = (ROOT / ".github/workflows/qemu-native-installed-package.yml").read_text()
        builder = (ROOT / "scripts/package-native-diagnostic-deb.py").read_text()
        guest = (ROOT / "scripts/qemu-native-login-guest.sh").read_text()
        self.assertIn('login_mode="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN:-no}"', host)
        self.assertIn('login_load="${MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD:-finite}"', host)
        self.assertIn("login=no\n          workload=finite", workflow)
        self.assertIn('install -m 0444 "$root/scripts/qemu-native-runtime-retirement.py" payload/login-runtime-witness.py', host)
        self.assertIn("systemctl, mask, --runtime, greetd.service", host)
        self.assertNotIn("[initial_session]", guest)
        for diagnostic in ("login-runtime-witness.py", "login-greeter.py", "watch-qemu-package-refusal.py",
                           "wayland-sessions", "default_session", "DEBIAN/postinst"):
            self.assertNotIn(diagnostic, builder)


class GreetdHandshake(unittest.TestCase):
    def exchange(self, messages, check):
        first, peer = socket.socketpair()
        first.settimeout(2)
        peer.settimeout(2)
        seen = []
        probe_errors = []
        def server():
            try:
                for reply in messages:
                    (size,) = struct.unpack("=I", greeter.read_exact(peer, 4))
                    seen.append(json.loads(greeter.read_exact(peer, size)))
                    data = json.dumps(reply).encode()
                    # Preserve the exact framing even when the daemon's writes split.
                    for part in (struct.pack("=I", len(data))[:2], struct.pack("=I", len(data))[2:], data):
                        peer.sendall(part)
            except Exception as error:
                probe_errors.append(error)
            finally:
                peer.close()
        worker = threading.Thread(target=server)
        worker.start()
        try:
            with first:
                check(first)
        finally:
            worker.join(3)
        self.assertFalse(worker.is_alive())
        self.assertEqual(probe_errors, [])
        return seen

    def test_password_roundtrip_requires_real_secret_challenge_then_the_expected_reply(self):
        challenge = {"type": "auth_message", "auth_message_type": "secret", "auth_message": "Password:"}
        wrong = self.exchange([challenge, {"type": "error", "error_type": "auth_error"}],
                              lambda s: greeter.authenticate(s, "wrong", False))
        self.assertEqual(wrong[0], {"type": "create_session", "username": "melania-vm-user"})
        self.assertEqual(wrong[1], {"type": "post_auth_message_response", "response": "wrong"})
        correct = self.exchange([challenge, {"type": "success"}],
                                lambda s: greeter.authenticate(s, "correct", True))
        self.assertEqual(correct[1]["response"], "correct")

    def test_unprompted_or_wrong_password_success_cannot_launch(self):
        def unprompted(connection):
            with self.assertRaises(RuntimeError):
                greeter.authenticate(connection, "correct", True)
        self.exchange([{"type": "success"}], unprompted)
        def wrong(connection):
            with self.assertRaises(RuntimeError):
                greeter.authenticate(connection, "wrong", False)
        self.exchange([{"type": "auth_message", "auth_message_type": "secret"}, {"type": "success"}], wrong)

    def test_stage_persists_atomically_with_private_mode_between_greeter_invocations(self):
        with tempfile.TemporaryDirectory() as tmp:
            stage = Path(tmp) / "stage"
            stage.write_text("native\n")
            stage.chmod(0o600)
            greeter.advance(stage, "native")
            self.assertEqual(greeter.private_fixture_file(stage), "labwc")
            self.assertEqual(stage.stat().st_mode & 0o777, 0o600)
            self.assertFalse(stage.with_name("next").exists())
            with self.assertRaises(RuntimeError):
                greeter.advance(stage, "native")
            greeter.advance(stage, "labwc")
            self.assertEqual(greeter.private_fixture_file(stage), "done")

    def test_refusal_requires_a_root_read_only_teardown_receipt(self):
        with tempfile.TemporaryDirectory() as tmp:
            receipt = Path(tmp) / "receipt"
            with self.assertRaisesRegex(RuntimeError, "not witnessed"):
                greeter.require_retired_native(receipt, timeout=0)
            receipt.write_text("c123\n")
            receipt.chmod(0o666)
            with self.assertRaisesRegex(RuntimeError, "untrusted"):
                greeter.require_retired_native(receipt)
            receipt.chmod(0o444)
            actual = receipt.stat()
            with patch.object(greeter.os, "fstat", return_value=type(
                "RootMetadata", (), {"st_uid": 0, "st_mode": actual.st_mode})()):
                self.assertEqual(greeter.require_retired_native(receipt), "c123")
                receipt.chmod(0o600)
                receipt.write_text("not/a/session\n")
                with self.assertRaisesRegex(RuntimeError, "invalid retired"):
                    greeter.require_retired_native(receipt)
            link = receipt.with_name("link")
            link.symlink_to(receipt)
            with self.assertRaises(OSError):
                greeter.require_retired_native(link)

    def test_declared_frame_length_is_bounded_before_requester_reads_body(self):
        client, peer = socket.socketpair()
        with client, peer:
            peer.sendall(struct.pack("=I", greeter.MAX_MESSAGE + 1))
            with self.assertRaisesRegex(RuntimeError, "response size"):
                greeter.roundtrip(client, {"type": "cancel_session"})


class AuthenticatedGuestContract(unittest.TestCase):
    def test_refusal_cannot_reuse_the_clean_native_success_or_authenticate_early(self):
        session = (ROOT / "scripts/qemu-native-login-session.sh").read_text()
        root = (ROOT / "scripts/qemu-native-login-guest.sh").read_text()
        source = SCRIPT.read_text()
        runner = (ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        self.assertLess(root.index('loginctl list-sessions'),
                        root.index('publish_root_observation "$old_id" native-observed'))
        self.assertLess(root.index('$1==unit && $3!="inactive"'),
                        root.index('publish_root_observation "$old_id" fresh-login-authorized'))
        self.assertLess(source.index('retired = require_retired_native'),
                        source.index('authenticate(connection, secret, should_pass=True)'))
        self.assertIn('l<gone && gone<second', root)
        refusal = session[session.index('if [[ "$mode:$refusal" == native:yes ]]'):
                          session.index('elif [[ "$mode" == native ]]')]
        self.assertIn('env -u MELANIA_NATIVE_WAYLAND_EXPERIMENT', refusal)
        self.assertIn('MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM', refusal)
        self.assertIn('wrong_installed_startup_failure', refusal)
        # Reach the intended installed binary's gate, not an earlier refusal.
        main = (ROOT / "melania-native/src/main.rs").read_text()
        wayland = main[main.index('if flag=="--experimental-wayland-seat"'):
                       main.index('if flag=="--experimental-kms-test"')]
        self.assertLess(wayland.index('assert_dedicated_console();'),
                        wayland.index('assert_qemu_test_guest();'))
        self.assertLess(wayland.index('assert_qemu_test_guest();'),
                        wayland.index('MELANIA_NATIVE_WAYLAND_EXPERIMENT'))
        self.assertLess(wayland.index('MELANIA_NATIVE_WAYLAND_EXPERIMENT'),
                        wayland.index('wayland_bridge::run()'))
        self.assertIn('MELANIA_QEMU_DM_STARTUP_REFUSAL_THEN_LABWC_PASS=true', runner)
        refused = subprocess.run(["bash", ROOT / "scripts/run-qemu-native-diagnostic-package.sh"],
                                 env={"PATH": "/usr/bin:/bin", "MELANIA_QEMU_NATIVE_VM": "YES_DISPOSABLE_QEMU",
                                      "MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD": "startup-refusal"},
                                 text=True, capture_output=True)
        self.assertEqual(refused.returncode, 78)
        self.assertIn("requires the disposable display-manager probe", refused.stderr)


    def test_only_exact_guest_opt_in_can_prepare_a_login_manager(self):
        shell = ROOT / "scripts/qemu-native-login-guest.sh"
        checked = subprocess.run(["bash", shell], env={"PATH": "/usr/bin:/bin"}, capture_output=True, text=True)
        self.assertEqual(checked.returncode, 1)
        self.assertIn("disposable_QEMU_only", checked.stdout)
        source = shell.read_text()
        self.assertLess(source.index("QEMU_DMI_required"), source.index('useradd --create-home'))
        self.assertIn('greetd --config "$base/greetd.toml"', source)
        self.assertNotIn("[initial_session]", source)
        self.assertNotIn("greetd-greeter", source)

    def test_native_session_and_fallback_require_distinct_real_session_ids_and_release(self):
        source = (ROOT / "scripts/qemu-native-login-session.sh").read_text()
        collector = (ROOT / "scripts/qemu-native-login-guest.sh").read_text()
        self.assertIn('loginctl show-session "$XDG_SESSION_ID" -p Service --value', source)
        self.assertIn('readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native', source)
        self.assertIn('frame<restore && restore<closed', source)
        self.assertIn('"$native_id" != "$labwc_id"', collector)
        self.assertIn('n<bad && bad<first && first<l && l<second && second<d', collector)

    def test_only_the_disposable_labwc_fallback_uses_software_on_real_drm(self):
        source = (ROOT / "scripts/qemu-native-login-session.sh").read_text()
        renderer = "WLR_BACKENDS=drm,libinput WLR_RENDERER=pixman"
        self.assertEqual(source.count(renderer), 1)
        self.assertLess(source.index("MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true"),
                        source.index(renderer))
        self.assertLess(source.index(renderer), source.index("no_real_labwc_client"))
        self.assertLess(source.index("labwc_shutdown_failed"),
                        source.index("MELANIA_QEMU_DM_LABWC_PIXMAN_DRM_FIXTURE=true"))
        self.assertNotIn("WLR_BACKENDS=headless", source)

    def test_persistent_load_without_an_authenticated_qemu_login_is_rejected(self):
        launcher=ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
        outside=subprocess.run(["bash",launcher],
            env={"PATH":"/usr/bin:/bin","MELANIA_QEMU_NATIVE_VM":"YES_DISPOSABLE_QEMU",
                 "MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD":"persistent"},
            text=True,capture_output=True,check=False)
        self.assertEqual(outside.returncode,78)
        self.assertIn("requires the disposable display-manager probe",outside.stderr)

    def test_measured_idle_is_between_real_client_and_ordered_native_shutdown(self):
        source=(ROOT / "scripts/qemu-native-login-session.sh").read_text()
        self.assertIn('frames=24 client_timeout=100s',source)
        self.assertIn('frames=48 client_timeout=175s',source)
        self.assertIn('MELANIA_QEMU_CONTINUOUS_CLIENT_IDLE_AFTER=24',source)
        self.assertIn('MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true',source)
        measured=source.index('login-measure.py" "$child" --seconds 12 --workload idle --memory-interval 3')
        self.assertLess(source.index('actual_Wayland_client_failed'),measured)
        self.assertLess(source.index('fail idle_scene_not_settled'),measured)
        self.assertGreater(source.index('fail compositor_submitted_during_idle_sample'),measured)
        self.assertLess(measured,source.index('persistent_native_did_not_accept_shutdown_signal'))
        self.assertGreater(source.index('persistent_native_shutdown_or_restore_missing'),measured)
        self.assertIn('doc.get("pid")!=int(sys.argv[2])',source)
        self.assertIn('MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=" final_frame',source)

    def test_idle_witness_requires_the_disconnect_repaint_and_no_later_submissions(self):
        source=(ROOT / "scripts/qemu-native-login-session.sh").read_text()
        fn="idle_scene_settled() {"+source.split("idle_scene_settled() {",1)[1].split("\n}\n",1)[0]+"\n}\n"
        events=[
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=48",
            "MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED=49 generation=49",
            "MELANIA_NATIVE_WINDOW_REMOVED=1",
            "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=49",
            "MELANIA_NATIVE_CONTINUOUS_KMS_ACK=49 generation=49",
        ]
        for lines, expected in (
            (events, 0), (events[:-1], 1),
            (events[:2]+[events[3],events[2],events[4]], 1),
            (events+[events[-1]], 1),
            (events+["MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED=50 generation=50"], 1),
        ):
            result=subprocess.run(["bash","-c",fn+'idle_scene_settled /dev/stdin 48'],
                                  input="\n".join(lines)+"\n",text=True,check=False)
            self.assertEqual(result.returncode,expected,lines)

    def test_previous_package_requires_complete_persistent_disposable_opt_in(self):
        launcher=ROOT / "scripts/run-qemu-native-diagnostic-package.sh"
        old={"MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS":"/nonexistent/previous.deb",
             "MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT":"1"*40}
        for options in ({}, {"MELANIA_QEMU_INSTALLED_NATIVE_LOGIN":"YES_DISPOSABLE_QEMU"},
                        {"MELANIA_QEMU_INSTALLED_NATIVE_LOGIN":"YES_DISPOSABLE_QEMU",
                         "MELANIA_QEMU_INSTALLED_NATIVE_LOGIN_LOAD":"persistent",
                         "MELANIA_QEMU_INSTALLED_NATIVE_PREVIOUS_COMMIT":""}):
            with self.subTest(options=options):
                result=subprocess.run(["bash",launcher],
                    env={"PATH":"/usr/bin:/bin","MELANIA_QEMU_NATIVE_VM":"YES_DISPOSABLE_QEMU",**old,**options},
                    capture_output=True,text=True,check=False)
                self.assertEqual(result.returncode,78)
                self.assertIn("requires the persistent disposable display-manager probe",result.stderr)

    def test_transition_verifier_requires_exact_ordered_lifecycle_observations(self):
        host=(ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        start=host.index("      $0==\"MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED=")
        end=host.index("    ' \"$normalized\"",start)
        validator=host[start:end]
        old=f"{'1'*40} 0.1~vm1"
        new=f"{'2'*40} 0.1~vm2"
        rows=[f"MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED={old}",
              f"MELANIA_QEMU_DM_ARCHIVE_UPGRADE_VERIFIED={new}",
              "MELANIA_QEMU_DM_AUTHENTICATED_NATIVE_THEN_LABWC_PASS=true",
              f"MELANIA_QEMU_DM_ARCHIVE_DOWNGRADE_VERIFIED={old}",
              "MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true"]
        def verify(input_rows):
            return subprocess.run(["awk","-v",f"old={old}","-v",f"new={new}",validator],
                                  input="\n".join(input_rows)+"\n",text=True,check=False).returncode
        self.assertEqual(verify(rows),0)
        self.assertNotEqual(verify(rows[:2]+rows[3:]),0)
        self.assertNotEqual(verify(rows[:2]+[rows[3],rows[2],rows[4]]),0)
        self.assertNotEqual(verify(rows[:3]+[rows[3].replace(old,new),rows[4]]),0)
        self.assertNotEqual(verify(rows+[rows[0]]),0)

    def test_payload_and_workflow_enable_real_login_only_on_explicit_probe_ref(self):
        host = (ROOT / "scripts/run-qemu-native-diagnostic-package.sh").read_text()
        workflow = (ROOT / ".github/workflows/qemu-native-installed-package.yml").read_text()
        self.assertIn('files+=(login-greeter.py login-guest.sh login-session.sh login-labwc-client.sh login-opt-in)', host)
        self.assertIn("'probe/packaging/native-greetd/**'", workflow)
        self.assertIn("mask, --runtime, greetd.service", host)
        self.assertIn("MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true", host)

    def test_installed_workflow_probe_selection_never_silently_downgrades(self):
        workflow=(ROOT / ".github/workflows/qemu-native-installed-package.yml").read_text()
        selector=textwrap.dedent(workflow.split("- name: Select the requested QEMU probe",1)[1]
                                 .split("run: |\n",1)[1].split("      - uses:",1)[0])
        prefix="probe/packaging/native-"
        with tempfile.TemporaryDirectory() as work:
            output=Path(work)/"output"
            ordinary = ("greetd", "greetd-persistent", "greetd-upgrade", "greetd-refusal", "greetd-runtime",
                        "greetd-packaged-preview-lock", "greetd-packaged-preview-s3")
            choices = [(kind, kind, "no") for kind in ordinary]
            choices.append(("greetd-packaged-preview-s3-awake", "greetd-packaged-preview-s3", "YES_DISPOSABLE_QEMU"))
            for kind, variant, awake in choices:
                for suffix, expected in (("9f0abcd",variant),("a"*40,variant),
                                         ("settled-idle-r1",None),("ab12",None),("a"*41,None)):
                    output.unlink(missing_ok=True)
                    result=subprocess.run(["bash","-c",selector],capture_output=True,check=False,text=True,
                                          env={**os.environ,"GITHUB_EVENT_NAME":"push",
                                               "GITHUB_REF_NAME":f"{prefix}{kind}/{suffix}",
                                               "GITHUB_OUTPUT":str(output)})
                    self.assertEqual(result.returncode,0 if expected else 1,(kind,suffix,result.stderr))
                    self.assertEqual(output.read_text() if output.exists() else None,
                                     f"awake={awake}\nname={expected}\n" if expected else None)
            for event, ref in (("push",prefix+"installed/manual-package-smoke"),
                               ("pull_request","12/merge")):
                output.unlink(missing_ok=True)
                subprocess.run(["bash","-c",selector],capture_output=True,check=True,text=True,
                               env={**os.environ,"GITHUB_EVENT_NAME":event,"GITHUB_REF_NAME":ref,
                                    "GITHUB_OUTPUT":str(output)})
                self.assertEqual(output.read_text(),"awake=no\nname=package-only\n")


if __name__ == "__main__":
    unittest.main()
