"""Exact retained selected-rate evidence/cage contracts, no virtual hardware mock pass."""
import copy
import json
import os
from pathlib import Path
import unittest
from unittest import mock

from test_qemu_native_dual_edid import guest,host


class ActiveSelectedEvidence(unittest.TestCase):
    def records(self):
        left=dict(connector=36,crtc=35,encoder=37,framebuffer=52,refresh_millihz=74994,rows={})
        right=dict(connector=43,crtc=42,encoder=44,framebuffer=54,refresh_millihz=74993,
            rows={"result":"eligible_exact_pair","offered":{key:[val] for key,val in guest.EXPECTED_FULL_RIGHT.items()}})
        changed=dict(device=57856,left=left,right=right)
        original=copy.deepcopy(changed)
        original["right"]["refresh_millihz"]=60004
        old=(1090<<32)|1
        reverse=old+1
        return [
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_74993="+json.dumps(changed),
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_60004="+json.dumps(original),
            f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate right:43:42:54 left:36:35:52 cookie:{old}",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS=50007",
            f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=restored right:43:42:54 left:36:35:52 cookie:{reverse}",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_RETURNED_ORIGINALS=true",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=3 generation=3 connector=43 crtc=42 fb=53",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=3 generation=3",
            "MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true",
            f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={old} mode=1024x768 refresh_millihz=74993 right_proxy=7 right_surface=12",
            f"MELANIA_QEMU_ACTIVE_SELECTED_ORIGINAL_WL_OUTPUT_DONE cookie={reverse} mode=1024x768 refresh_millihz=60004 right_proxy=7 right_surface=12",
            "MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT=surface:12 output:7",
            "MELANIA_QEMU_ACTIVE_SELECTED_CLIENT_EXIT_AFTER_CONSOLE=true",
            "MELANIA_QEMU_KERNEL_OFFERS_AFTER_WORKER={}",
        ]

    def test_exact_active_receipts(self):
        guest.validate_active_selected_serial(self.records())

    def test_original_preview_frame_has_distinct_pixels_callback_and_survives_restore(self):
        rows=self.records()
        candidate=json.loads(rows[0].split("=",1)[1])
        advanced=copy.deepcopy(candidate)
        advanced["right"]["framebuffer"]=53
        restored=copy.deepcopy(advanced)
        restored["right"]["refresh_millihz"]=60004
        rows[1]="MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_60004="+json.dumps(restored)
        rows[4]=rows[4].replace("right:43:42:54","right:43:42:53")
        rows[6]="MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=4 generation=4 connector=43 crtc=42 fb=54"
        rows[7]="MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=4 generation=4"
        rows.insert(10,"MELANIA_QEMU_ACTIVE_SELECTED_PREVIEW_FRAME_CALLBACK=surface:12 output:7 sequence:3")
        rows[3:3]=[
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence=3 connector=43 fb=53",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_SCANOUT=sequence=3 generation=3 connector=43 crtc=42 fb=53",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRONT_VERIFIED=generation=3 connector=43 crtc=42 old_fb=54 fb=53",
        ]
        rows.insert(1,"MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_AFTER_CLIENT="+json.dumps(advanced))
        guest.validate_active_selected_serial(rows,fresh_frame=True)
        for before,after in [("sequence:3","sequence:2"),("surface:12 output:7 sequence:3","surface:13 output:7 sequence:3"),
                             ("50007","49999"),("old_fb=54 fb=53","old_fb=52 fb=53"),("right:43:42:53","right:43:42:54")]:
            with self.subTest(before=before),self.assertRaises(ValueError):
                guest.validate_active_selected_serial([line.replace(before,after) for line in rows],fresh_frame=True)
        with self.assertRaises(ValueError):
            guest.validate_active_selected_serial([line for line in rows if "PIXELS sequence=3" not in line],fresh_frame=True)
        with self.assertRaises(ValueError):
            guest.validate_active_selected_serial(self.records(),fresh_frame=True)

    def test_refuses_early_reverse_stale_cookie_left_drift_wrong_peer_or_kms_head(self):
        for index,change in [
            (3,lambda line:line.replace("50007","49999")),
            (4,lambda line:line[:-1]+"1"),
            (1,lambda line:line.replace('"framebuffer": 52','"framebuffer": 61')),
            (10,lambda line:line.replace("right_proxy=7","right_proxy=8")),
            (6,lambda line:line.replace("connector=43","connector=36")),
        ]:
            with self.subTest(index=index),self.assertRaises(ValueError):
                rows=self.records()
                rows[index]=change(rows[index])
                guest.validate_active_selected_serial(rows)
        with self.assertRaises(ValueError):
            guest.validate_active_selected_serial(self.records()+
                ["MELANIA_QEMU_ACTIVE_SELECTED_TERMINAL_NO_RESET=true"])

    def test_manual_restore_requires_distinct_receipt_and_keeps_default_expiry_separate(self):
        rows=self.records()
        rows[3]="MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_MANUAL_RESTORE_MS=1011"
        request="MELANIA_QEMU_ACTIVE_SETTINGS_REVERT_QUEUED=generation:1 remaining_ms:49001"
        rows.insert(1,request)
        guest.validate_active_selected_serial(rows,manual=True)
        for bad in (self.records(),rows[1:]+rows[:1],
                    [row.replace("generation:1 remaining_ms","generation:2 remaining_ms") for row in rows],
                    [row.replace("=1011","=50011") for row in rows]):
            with self.assertRaises(ValueError):
                guest.validate_active_selected_serial(bad,manual=True)
        with self.assertRaises(ValueError):
            guest.validate_active_selected_serial(rows)

    def test_kept_refresh_oracle_requires_after_deadline_paint_and_same_peer(self):
        old=self.records()
        candidate=json.loads(old[0].split("=",1)[1])
        after=copy.deepcopy(candidate)
        after["right"]["framebuffer"]=53
        rows=[old[0],"MELANIA_QEMU_ACTIVE_SETTINGS_KEEP_QUEUED=generation:1 remaining_ms:49001",
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_KEPT_HELD="+json.dumps(candidate),
            "MELANIA_QEMU_ACTIVE_SELECTED_KEEP_HELD_MS=50007",
            "MELANIA_QEMU_ACTIVE_SELECTED_CAPTURE_KEPT_AFTER_DEADLINE="+json.dumps(after),
            "MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_TRY_VERIFIED=true",old[2],
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_REQUEST_MS=1011",
            "MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_ADOPTED=true",
            old[6],old[7],"MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_CONSOLE_PAIR_RESTORED=true",
            old[8],old[9],old[11],old[12],old[13]]
        guest.validate_active_kept_serial(rows)
        for index,bad in ((3,"49999"),(4,json.dumps(candidate)),(8,"false"),(10,"false"),(14,"surface:19 output:7")):
            with self.subTest(index=index),self.assertRaises(ValueError):
                copy_rows=rows.copy()
                copy_rows[index]=copy_rows[index].split("=",1)[0]+"="+bad
                guest.validate_active_kept_serial(copy_rows)
        with self.assertRaises(ValueError):
            guest.validate_active_kept_serial(rows+[old[4]])
        for bad in (rows[:10]+rows[11:],rows[:9]+[rows[10],rows[9]]+rows[11:]):
            with self.assertRaises(ValueError):
                guest.validate_active_kept_serial(bad)

    def test_candidate_sampler_requires_isolated_explicit_scope(self):
        with mock.patch.dict(os.environ,{guest.DUAL_OPT_IN:"YES_DISPOSABLE_QEMU"},clear=True),              mock.patch.object(guest,"guest_connector") as query:
            with self.assertRaisesRegex(ValueError,"explicit selected-retained"):
                guest.scan_dual(exact_active=True,active_rate=74993)
            query.assert_not_called()

    def test_terminal_observer_does_not_send_reset(self):
        runner=(Path(__file__).resolve().parents[1]/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        self.assertIn('if [[ "$dual_refresh_tagged" == 1 || "$dual_refresh_active_selected" == 1 ]]; then',runner)
        with mock.patch.object(host,"set_right") as write,              mock.patch.object(host,"wait_serial",side_effect=ValueError("terminal code 74")):
            with self.assertRaisesRegex(ValueError,"terminal code 74"):
                host.request_then_restore("bus","right","serial",terminal_disposable=True)
            write.assert_called_once_with("bus","right",1024,768)


class ActiveSelectedGuestClose(unittest.TestCase):
    def exercise(self,active,pid,wait_status=0):
        """Execute the actual post-handoff Bash decision, no display IO."""
        from subprocess import run
        root=Path(__file__).resolve().parents[1]
        script=(root/"scripts/melania-qemu-native-guest.sh").read_text()
        start=script.index('    if [[ "$active_selected" == YES_DISPOSABLE_QEMU ]]; then\n      # The active branch above')
        end=script.index("    if grep -Eq '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_(MODE_SELECTION|",start)
        preamble="""
active_selected=$1
server_pid=$2
wait_status=$3
kill(){ printf 'kill=<%s>\n' "$2"; [[ -n "$2" ]]; }
wait(){ printf 'wait=<%s>\n' "$1"; return "$wait_status"; }
fatal(){ printf 'fatal=%s\n' "$1"; exit 1; }
"""
        end_check='\n[[ -z "$server_pid" ]] || fatal "pid_not_retired"\nprintf "continue_to_independent_readback\\n"'
        return run(["bash","-eu","-c",preamble+script[start:end]+end_check,"probe",
                    active,pid,str(wait_status)],capture_output=True,text=True)

    def test_completed_active_shutdown_does_not_signal_or_wait_twice(self):
        completed=self.exercise("YES_DISPOSABLE_QEMU","")
        self.assertEqual(completed.returncode,0,completed.stderr)
        self.assertEqual(completed.stdout,"continue_to_independent_readback\n")
        not_retired=self.exercise("YES_DISPOSABLE_QEMU","6348")
        self.assertEqual(not_retired.returncode,1)
        self.assertEqual(not_retired.stdout,"fatal=active_selected_server_not_retired_once\n")

    def test_nonactive_still_requires_exact_real_signal_and_successful_wait(self):
        live=self.exercise("","6348")
        self.assertEqual(live.returncode,0)
        self.assertEqual(live.stdout,"kill=<6348>\nwait=<6348>\ncontinue_to_independent_readback\n")
        for pid,status in (("",0),("6348",74)):
            with self.subTest(pid=pid,status=status):
                failed=self.exercise("",pid,status)
                self.assertEqual(failed.returncode,1)
                self.assertIn("fatal=dual_refresh_inventory_worker_restore_failed",failed.stdout)
                self.assertNotIn("continue_to_independent_readback",failed.stdout)


class ActiveSelectedCapturePublication(unittest.TestCase):
    def test_receipt_is_not_visible_until_readback_and_complete_write(self):
        from subprocess import run
        from tempfile import TemporaryDirectory
        root=Path(__file__).resolve().parents[1]
        script=(root/"scripts/melania-qemu-native-guest.sh").read_text()
        scope_start=script.index('  local settings_try="${MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY:-}"')
        scope_end=script.index('  local late_queue=',scope_start)
        start=script.index("      local held_proof='restored-observed'")
        end=script.index("      wait_active_selected \"$dir/client.log\" '^MELANIA_QEMU_ACTIVE_SELECTED_FRESH_RIGHT='",start)
        preamble=r"""
dir=$1
readback_expected=$2
MELANIA_QEMU_DUAL_REFRESH_SETTINGS_TRY=$3
expected=$4
active_selected=YES_DISPOSABLE_QEMU
server_environment=()
capture_gate="$dir/active-selected-captured"
wait_active_selected(){ return 0; }
capture_active_selected(){
    if [[ "$expected" == kept-observed ]]; then
        [[ "$1:$2" == 74993:KEPT_HELD ]] || exit 9
    else
        [[ "$1:$2" == 60004:60004 ]] || exit 9
    fi
    [[ ! -e "$capture_gate" && "$readback_expected" == yes ]] || exit 9
    printf 'observed\n' >"$dir/readback"
}
fatal(){ exit 8; }
mv(){
    [[ -s "$dir/readback" && ! -e "$capture_gate" && "$1" == -T && "$2" == -- ]] || return 7
    [[ "$4" == "$capture_gate" && "$3" == "$dir/"* ]] || return 7
    cmp -s "$3" <(printf '%s\n' "$expected") || return 7
    command mv "$@"
}
"""
        snippet=script[scope_start:scope_end]+script[start:end]
        for mode,expected in (("YES_DISPOSABLE_QEMU",b"restored-observed\n"),
                              ("YES_DISPOSABLE_QEMU_GTK_REVERT",b"restored-observed\n"),
                              ("YES_DISPOSABLE_QEMU_KEEP",b"kept-observed\n"),
                              ("YES_DISPOSABLE_QEMU_GTK_KEEP",b"kept-observed\n")):
            for readback in ("no","yes"):
                with self.subTest(readback=readback,mode=mode),TemporaryDirectory() as d:
                    result=run(["bash","-eu","-c",preamble+"\npublish(){\n"+snippet+
                        "\n}\npublish","probe",d,readback,mode,expected.decode().strip()],
                        capture_output=True,text=True)
                    final=Path(d)/"active-selected-captured"
                    if readback=="no":
                        self.assertEqual(result.returncode,9,result.stderr)
                        self.assertFalse(final.exists())
                    else:
                        self.assertEqual(result.returncode,0,result.stderr)
                        self.assertEqual(final.read_bytes(),expected)
                        self.assertFalse(list(Path(d).glob(".active-selected-captured.*")))


class MultiheadScopeIsolation(unittest.TestCase):
    def test_inventory_and_translated_dispatch_cannot_alias(self):
        from subprocess import run
        script=(Path(__file__).resolve().parents[1]/"scripts/melania-qemu-native-guest.sh").read_text()
        start=script.index("run_native_xdg_multihead_shm_probe() (")
        end=script.index('  if [[ "$unplug" == ROTATE_REMOVED_DISPOSABLE_QEMU ]]; then',start)
        preamble="fatal(){ exit 78; }\n"
        tail='printf "%s:%s\\n" "$inventory" "$translated"\n)\nrun_native_xdg_multihead_shm_probe "$@"'
        exact="YES_DISPOSABLE_QEMU"
        base="0 {manual} ipc primary no no no no no no no"
        active=(base.format(manual=0)+" "+exact).split()
        shifted=(base.format(manual=1)+" no "+exact).split()
        for args,expected in ((active,exact+":no"),(shifted,"no:"+exact),([], "no:no")):
            with self.subTest(args=args):
                r=run(["bash","-eu","-c",preamble+script[start:end]+tail,"scope",*args],
                    capture_output=True,text=True)
                self.assertEqual((r.returncode,r.stdout.strip()),(0,expected),r.stderr)
        for args in (active+[exact],shifted+["no"],shifted[:-1]+["bogus"],
                     (base.format(manual=0)+" no "+exact).split()):
            with self.subTest(args=args):
                r=run(["bash","-eu","-c",preamble+script[start:end]+tail,"scope",*args],
                    capture_output=True,text=True)
                self.assertEqual(r.returncode,78,r.stderr)
        self.assertIn("run_native_xdg_multihead_shm_probe "+" ".join(shifted),script)

class SettingsRefreshWire(unittest.TestCase):
    @staticmethod
    def replies():
        return {
            "DISP LIST":"DISP CATALOG 3 2",
            "DISP HEAD 3 0":"DISP HEAD 3 36 0 1 1",
            # Each monitor's modes are read immediately after its head.
            "DISP MODE 3 36 0":"DISP MODE 3 36 0 1280 800 74994",
            "DISP HEAD 3 1":"DISP HEAD 3 43 0 2 1",
            "DISP MODE 3 43 0":"DISP MODE 3 43 0 1024 768 60004",
            "DISP MODE 3 43 1":"DISP MODE 3 43 1 1024 768 74993",
            "DISP TRY 4 43 1 0":"DISP REJECTED",
            "DISP TRY 3 36 0 0":"DISP REJECTED",
            "DISP TRY 3 43 1 180":"DISP REJECTED",
            "DISP TRY 3 43 1 0":"DISP QUEUED",
        }
    def test_only_exact_catalogue_row_can_queue(self):
        rows=self.replies()
        self.assertEqual(guest.request_exact_settings_refresh(None,rows.__getitem__),(3,43,1))
        for request,reply in (("DISP MODE 3 43 1","DISP MODE 3 43 1 1024 768 75000"),
                              ("DISP TRY 3 36 0 0","DISP QUEUED"),
                              ("DISP HEAD 3 1","DISP HEAD 3 36 0 2 1")):
            with self.subTest(request=request),self.assertRaises(ValueError):
                guest.request_exact_settings_refresh(None,dict(rows,**{request:reply}).__getitem__)

    def test_real_unix_socket_exchanges_single_lf_and_write_eof(self):
        import socket
        import tempfile
        from concurrent.futures import ThreadPoolExecutor

        rows=self.replies()
        with tempfile.TemporaryDirectory() as runtime, socket.socket(socket.AF_UNIX) as server:
            path=Path(runtime)/"display.sock"
            server.bind(str(path))
            path.chmod(0o600)
            server.listen()
            server.settimeout(1)

            def peer():
                for request,response in rows.items():
                    with server.accept()[0] as stream:
                        stream.settimeout(1)
                        with stream.makefile("rb") as reader:
                            self.assertEqual(reader.read(129),(request+"\n").encode("ascii"))
                        stream.sendall((response+"\n").encode("ascii"))

            with ThreadPoolExecutor(max_workers=1) as pool, mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR":runtime}):
                task=pool.submit(peer)
                try:
                    actual=guest.request_exact_settings_refresh(path)
                finally:
                    task.result()
                self.assertEqual(actual,(3,43,1))

    def test_wire_client_does_not_treat_backslash_n_as_newline(self):
        import io
        import socket
        import stat
        from types import SimpleNamespace

        peer=mock.MagicMock()
        peer.__enter__.return_value=peer
        path=Path("/tmp/melania-wire-contract/display.sock")
        info=SimpleNamespace(st_mode=stat.S_IFSOCK|0o600, st_uid=os.geteuid())

        def reply():
            expected={k.encode("ascii")+bytes([10]):v.encode("ascii")+bytes([10])
                      for k,v in self.replies().items()}
            [request]=peer.sendall.call_args.args
            peer.shutdown.assert_called_with(socket.SHUT_WR)
            self.assertIn(request,expected)
            return io.BytesIO(expected[request])

        with mock.patch.object(Path,"lstat",return_value=info), \
             mock.patch.object(socket,"socket",return_value=peer), \
             mock.patch.dict(os.environ, {"XDG_RUNTIME_DIR":str(path.parent)}):
            peer.makefile.side_effect=lambda *args: reply()
            self.assertEqual(guest.request_exact_settings_refresh(path),(3,43,1))
            peer.makefile.side_effect=lambda *args: io.BytesIO(b"DISP CATALOG 3 2\nTRAIL\n")
            with self.assertRaisesRegex(ValueError,"invalid bounded display response"):
                guest.request_exact_settings_refresh(path)

    def test_revert_uses_only_the_live_exact_preview_generation(self):
        replies={"MODE STATUS":"MODE PREVIEW 1 48999","MODE KEEP 1":"MODE REJECTED",
            "MODE REVERT 2":"MODE REJECTED","MODE REVERT 1":"MODE OK"}
        self.assertEqual(guest.request_exact_settings_revert(None,replies.__getitem__),48999)
        for key,bad in (("MODE STATUS","MODE PREVIEW 2 48999"),("MODE STATUS","MODE PREVIEW 1 1000"),
                        ("MODE REVERT 2","MODE OK"),("MODE KEEP 1","MODE OK"),("MODE REVERT 1","MODE IDLE")):
            with self.subTest(key=key,bad=bad),self.assertRaises(ValueError):
                guest.request_exact_settings_revert(None,dict(replies,**{key:bad}).__getitem__)

    def test_keep_rejects_stale_preview_and_other_generation(self):
        replies={"MODE STATUS":"MODE PREVIEW 1 48999","MODE KEEP 2":"MODE REJECTED",
            "MODE REVERT 2":"MODE REJECTED","MODE KEEP 1":"MODE OK"}
        self.assertEqual(guest.request_exact_settings_keep(None,replies.__getitem__),48999)
        for key,bad in (("MODE STATUS","MODE PREVIEW 1 1000"),
                        ("MODE REVERT 2","MODE OK"),("MODE KEEP 2","MODE OK"),("MODE KEEP 1","MODE IDLE")):
            with self.subTest(key=key,bad=bad),self.assertRaises(ValueError):
                guest.request_exact_settings_keep(None,dict(replies,**{key:bad}).__getitem__)
