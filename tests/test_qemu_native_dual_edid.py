"""Safety and exact raw EDID contracts for the isolated QEMU path."""
import contextlib
import hashlib
import importlib.util
import io
from pathlib import Path
import stat
import tempfile
from types import SimpleNamespace
import unittest
from unittest import mock

ROOT=Path(__file__).resolve().parents[1]
def script(name):
    spec=importlib.util.spec_from_file_location(name, ROOT / "scripts" / (name+".py"))
    module=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module
host=script("qemu-native-dual-edid-host")
guest=script("qemu-native-refresh-probe")


class DisposableEdid(unittest.TestCase):
    def test_requires_raw_exact_modes_and_valid_checksums(self):
        raw=bytearray(128)
        raw[:8]=bytes.fromhex("00ffffffffffff00")
        raw[36]=8
        raw[54:62]=bytes.fromhex("2520006641001a30")  # 82290 kHz, h=1024+358, v=768+26
        raw[-1]=(-sum(raw))%256
        guest.validate_secondary_edid(raw)
        corrupt = raw.copy()
        corrupt[-1] ^= 1
        with self.assertRaisesRegex(ValueError,"checksums"):
            guest.validate_secondary_edid(corrupt)
        for offset in (36,54):
            changed = raw.copy()
            changed[offset] ^= 8
            changed[-1]=(-sum(changed[:-1]))%256
            with self.assertRaises(ValueError):
                guest.validate_secondary_edid(changed)

    def test_hotplug_fence_requires_kernel_and_pinned_card(self):
        path=b"/devices/pci0000:00/0000:00:02.0/virtio0/drm/card0"
        data=b"\0".join([b"change@"+path,b"ACTION=change",b"DEVPATH="+path,
                          b"SUBSYSTEM=drm",b"HOTPLUG=1",b"SEQNUM=42",b""])
        self.assertTrue(guest.is_card_hotplug(data,0,path))
        self.assertFalse(guest.is_card_hotplug(data,21,path))
        self.assertFalse(guest.is_card_hotplug(data,0,path.replace(b"card0",b"card1")))
        self.assertFalse(guest.is_card_hotplug(data.replace(b"HOTPLUG=1",b"HOTPLUG=0"),0,path))

    def test_secondary_fence_rejects_bound_encoder_wrong_phase_or_route(self):
        for state,opened in ((2,False),(1,True)):
            guest.validate_unowned_right(state,0,15,2,opened)
            for args in ((state,37,15,2,opened),(state,0,15,1,opened),
                         (state,0,15,2,not opened),(state,0,14,2,opened)):
                with self.assertRaisesRegex(ValueError,"must be unowned"):
                    guest.validate_unowned_right(*args)

    def test_ownership_boundary_executes_stderr_and_checks_realistic_route(self):
        for stage, status, connection, enabled, returned_id, error in (
                ("closed","disconnected",2,"disabled",43,None),
                ("open","connected",1,"disabled",43,None),
                ("open","connected",1,"enabled",43,"sysfs disagrees"),
                ("open","connected",1,"disabled",99,"connector identity changed")):
            with self.subTest(stage=stage, enabled=enabled, returned_id=returned_id), tempfile.TemporaryDirectory() as tmp:
                right=Path(tmp)/"card0-Virtual-2"
                right.mkdir()
                for name,value in (("connector_id","43"),("status",status),("enabled",enabled)):
                    (right/name).write_text(value+"\n")
                conn=guest.Connector(id=returned_id,encoder=0,kind=15,kind_id=2,connection=connection)
                count=guest.Mode(clock=65000,hdisplay=1024,hsync_start=1048,hsync_end=1184,htotal=1344,
                    vdisplay=768,vsync_start=771,vsync_end=777,vtotal=806)
                modes=(guest.Mode*1)(count)
                conn.count_modes=1
                conn.modes=modes

                lib=mock.Mock()
                lib.drmModeGetConnectorCurrent.return_value=guest.C.pointer(conn)
                left=dict(connector=36,encoder=37,crtc=35,framebuffer=39,refresh_millihz=74994)
                output=io.StringIO()
                with mock.patch.dict(guest.os.environ,{guest.DUAL_OPT_IN:"YES_DISPOSABLE_QEMU"}), \
                     mock.patch.object(guest,"Path",return_value=right), \
                     mock.patch.object(guest,"guest_connector",return_value=(36,57856)), \
                     mock.patch.object(guest,"read",return_value=left), \
                     mock.patch.object(guest.C,"CDLL",return_value=lib), \
                     mock.patch.object(guest.os,"open",return_value=11), \
                     mock.patch.object(guest.os,"fstat",return_value=SimpleNamespace(st_mode=stat.S_IFCHR,st_rdev=57856)), \
                     mock.patch.object(guest.os,"close") as close, contextlib.redirect_stderr(output):
                    if error:
                        with self.assertRaisesRegex(ValueError,error):
                            guest.edid_ownership_boundary(stage)
                    else:
                        self.assertEqual(guest.edid_ownership_boundary(stage),dict(device=57856,right=43,left=left))
                        self.assertEqual(lib.drmModeGetConnectorCurrent.call_count,2)
                    close.assert_called_once_with(11)
                lib.drmModeGetConnectorCurrent.assert_called_with(11,43)
                self.assertIn(f"stage={stage} status={status} enabled={enabled}",output.getvalue())
                self.assertIn(f"stage={stage} connector={returned_id} connection={connection} encoder=0",
                              output.getvalue())

    def test_posts_received_raw_edid_only_after_the_right_is_unowned(self):
        raw=bytearray(128)
        raw[:8]=bytes.fromhex("00ffffffffffff00")
        raw[36]=8
        raw[54:62]=bytes.fromhex("2520006641001a30")
        raw[-1]=(-sum(raw))%256
        with tempfile.TemporaryDirectory() as tmp:
            root=Path(tmp)
            for head in (1,2):
                directory=root/f"card0-Virtual-{head}"
                directory.mkdir()
                (directory/"edid").write_bytes(b"left-pinned" if head==1 else raw)
            right=root/"card0-Virtual-2"
            (right/"status").write_text("connected\n")
            (right/"enabled").write_text("disabled\n")
            def map_sysfs(path):
                return root/Path(path).name
            left_hash=hashlib.sha256(b"left-pinned").hexdigest()
            old_right=hashlib.sha256(b"").hexdigest()
            output=io.StringIO()
            with mock.patch.dict(guest.os.environ,{guest.DUAL_OPT_IN:"YES_DISPOSABLE_QEMU"}), \
                 mock.patch.object(guest,"Path",side_effect=map_sysfs), \
                 mock.patch.object(guest,"guest_connector",return_value=(36,57856)), \
                 contextlib.redirect_stdout(output):
                guest.verify_secondary_edid(left_hash,old_right)
                self.assertIn(hashlib.sha256(raw).hexdigest(),output.getvalue())
                (right/"enabled").write_text("enabled\n")
                with self.assertRaisesRegex(ValueError,"became owned"):
                    guest.verify_secondary_edid(left_hash,old_right)

    def test_only_right_head_receives_a_request_or_reset(self):
        commands=[]
        def gdbus(address,path,method,*args):
            self.assertEqual(address,"unix:path=/tmp/isolated-test")
            if method.endswith(".SetUIInfo"):
                commands.append((path,args))
                return "()"
            if args[-1]=="Head":
                return f"(<uint32 {path[-1]}>,)"
            return "(<'pci/0000/02.0'>,)"
        address="unix:path=/tmp/isolated-test"
        identity=host.console_identities(address,gdbus)
        host.set_right(address,identity,1024,768,gdbus)
        host.set_right(address,identity,0,0,gdbus)
        self.assertEqual(commands,[("/org/qemu/Display1/Console_1",(0,0,0,0,1024,768)),
                                   ("/org/qemu/Display1/Console_1",(0,0,0,0,0,0))])
        with self.assertRaisesRegex(ValueError,"identity changed"):
            host.set_right(address,"unrelated",1024,768,gdbus)
        self.assertEqual(len(commands),2)

    def test_never_accepts_another_pci_display_or_an_unapproved_shape(self):
        def wrong(address,path,method,*args):
            if args[-1]=="Head":
                return f"(<uint32 {path[-1]}>,)"
            return f"(<'pci/0000/0{path[-1]}.0'>,)"
        with self.assertRaisesRegex(ValueError,"not heads of the same"):
            host.console_identities("fixture",wrong)
        with self.assertRaisesRegex(ValueError,"unapproved"):
            host.set_right("fixture","unrelated",1280,800,wrong)


class KernelOffers(unittest.TestCase):
    @staticmethod
    def serial():
        import json
        right=guest.EXPECTED_FULL_RIGHT
        base=dict(device=57856, right=43,
                  left=dict(connector=36, encoder=37, crtc=35, framebuffer=46,
                            refresh_millihz=74994,rows={"74994":{"clock":125000}}))
        def phase(name, rates=()):
            offers={rate:[right[rate]] for rate in rates} if rates else None
            return "MELANIA_QEMU_KERNEL_OFFERS_"+name+"="+json.dumps(dict(base,offers=offers))
        return [
            phase("ORIGINAL"), phase("STOCK",[60004]), phase("ARMED"),
            "MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RIGHT=true",
            "MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_HOTPLUG=true",
            phase("NOTIFIED"), phase("CHANGED",[60004,74993]), phase("RESET_ARMED"),
            "MELANIA_QEMU_VIRTUAL_EDID_REQUEST_RESET=true",
            "MELANIA_QEMU_VIRTUAL_EDID_PINNED_CARD_RAW_RESET_HOTPLUG=true",
            phase("RESTORED",[60004]), phase("FINAL"),
            "MELANIA_QEMU_KERNEL_OFFERS_INVENTORY_COMPLETE=true",
            "MELANIA_QEMU_NATIVE_GUEST_EXIT=0",
        ]

    def test_exact_oracle_uses_actual_host_cli(self):
        import subprocess
        import sys
        with tempfile.TemporaryDirectory() as tmp:
            path=Path(tmp)/"serial"
            path.write_text("\n".join(self.serial())+"\n")
            result=subprocess.run([sys.executable, str(ROOT/"scripts/qemu-native-refresh-probe.py"),
                                   "--kernel-offers-serial",str(path)],capture_output=True,text=True)
            self.assertEqual(result.returncode,0,result.stderr)
            self.assertEqual(result.stdout.strip(),"MELANIA_QEMU_KERNEL_OFFERS_STOCK_CHANGED_RESTORED=true")

    def test_fails_wrong_full_timing_stale_reset_changed_front_and_out_of_order(self):
        pristine=self.serial()
        for changed in (
            pristine[:6]+[pristine[6].replace('"hsync_end": 1310','"hsync_end": 1311')]+pristine[7:],
            pristine[:10]+[pristine[6].replace("_CHANGED=","_RESTORED=")]+pristine[11:],
            pristine[:11]+[pristine[11].replace('"framebuffer": 46','"framebuffer": 47')]+pristine[12:],
            pristine[:9]+[pristine[10],pristine[9]]+pristine[11:],
            pristine+["MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2"],
            pristine+["MELANIA_QEMU_VIRTUAL_EDID_RIGHT_RAW_SHA256=not-a-claim"],
        ):
            with self.assertRaises(ValueError):
                guest.validate_kernel_offers_serial(changed)

    def test_host_mode_is_explicit_and_never_uses_worker_or_raw_edid_profile(self):
        runner=(ROOT/"scripts/run-qemu-direct-gpu-focused.sh").read_text()
        mode=runner.split("  dual-refresh-kernel-offers)",1)[1].split("  dual-refresh-exact-dmt-startup)",1)[0]
        self.assertIn("dual_refresh_kernel_offers=1",mode)
        self.assertNotIn("dual_refresh_edid=1",mode)
        script=(ROOT/"scripts/melania-qemu-native-guest.sh").read_text()
        branch=script.split('  if [[ -n "$offers" ]]; then',1)[1].split('  if [[ "$edid" == YES_DISPOSABLE_QEMU ]]; then',1)[0]
        self.assertIn('-z "$edid"',branch)
        self.assertIn("kernel_offers_sample FINAL closed",branch)
        self.assertIn("return 0",branch)
        self.assertNotIn("dual_refresh_exact_active=1",mode)
        active_case=branch.split('case "${MELANIA_QEMU_DUAL_REFRESH_EXACT_ACTIVE:-}"',1)[1]
        self.assertEqual(branch.count("run_native_xdg_multihead_shm_probe"),1)
        self.assertIn("run_native_xdg_multihead_shm_probe",active_case.split("''",1)[0])
        self.assertNotIn("--verify-secondary-edid",branch)


    def test_exact_active_receipt_requires_distinct_fronts_exact_rate_and_cleanup(self):
        import json
        records=self.serial()
        current=json.loads(records[6].split("=",1)[1])
        left=dict(current["left"],framebuffer=481)
        right=dict(connector=43,encoder=44,crtc=42,framebuffer=482,refresh_millihz=60004,
                   rows=dict(result="eligible_exact_pair",offered=current["offers"]))
        prefix="MELANIA_QEMU_NATIVE_DUAL_REFRESH_CAPABILITY="
        live=dict(left=left,right=right,device=current["device"])
        after=records[6].replace("_CHANGED=","_AFTER_WORKER=")
        inserted=["MELANIA_QEMU_DUAL_REFRESH_TWO_FRONT_SAMPLE_START=true",
                  prefix+json.dumps(live),
                  "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2",
                  "MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true",
                  after]
        def check(new):
            guest.validate_kernel_offers_serial(records[:7]+new+records[7:],exact_active=True)
        check(inserted)
        label="MELANIA_NATIVE_QEMU_RIGHT_RATE_R0=left:36:37:35:481 right:43:44:42:482 from:60004 trial:74993 test_only:1"
        def r0(new):
            guest.validate_kernel_offers_serial(records[:7]+new+records[7:],exact_active=True,test_only=True)
        r0(inserted[:3]+[label]+inserted[3:])
        queued="MELANIA_NATIVE_QEMU_RIGHT_RATE_R1_READ_ONLY=device:57856 heads:36:35:481,43:42:482 polls:2 ready:0 events_read:0"
        def r1(new):
            guest.validate_kernel_offers_serial(records[:7]+new+records[7:],exact_active=True,test_only=True,r1_read_only=True)
        grant="MELANIA_NATIVE_QEMU_R1_BRIDGE_ESCROW=live_dispatch_no_producer"
        proof=inserted[:3]+[label,grant,queued]+inserted[3:]
        r1(proof)
        def tagged(new):
            guest.validate_kernel_offers_serial(records[:7]+new+records[7:],exact_active=True,test_only=True,
                                                 r1_read_only=True,tagged=True)
        cookie=(100<<32)+1
        candidate=f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=candidate right:43:42:482 left:36:35:481 cookie:{cookie}"
        restored=f"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE=restored right:43:42:482 left:36:35:481 cookie:{cookie+1}"
        tagged(proof[:6]+[candidate,restored]+proof[6:])
        for pair in ([candidate],[restored,candidate],
                     [candidate,restored.replace(str(cookie+1),str(cookie))],
                     [candidate.replace("left:36:35:481","left:36:35:510"),restored],
                     [candidate,restored,"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_QUARANTINED=true"],
                     [candidate,restored,"MELANIA_NATIVE_QEMU_SELECTED_TAGGED_TERMINAL_DISPOSABLE=true"]):
            with self.assertRaises(ValueError):
                tagged(proof[:6]+pair+proof[6:])

        with self.assertRaises(ValueError):
            r1(proof[:4]+proof[5:])
        for replacement in ([],[queued,queued],[queued.replace("events_read:0","events_read:1")],
                            [queued.replace("ready:0","ready:1")],[queued.replace("43:42:482","43:42:483")],
                            [queued.replace("device:57856","device:57857")]):
            with self.assertRaises(ValueError):
                r1(proof[:5]+replacement+proof[6:])

        for bad in (inserted,inserted[:2]+[label]+inserted[2:],
                    inserted[:3]+[label,label]+inserted[3:],
                    inserted[:3]+[label.replace("36:37:35:481","36:37:35:483")]+inserted[3:],
                    inserted[:3]+[label.replace("test_only:1","test_only:0")]+inserted[3:],
                    inserted[:3]+[label,"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE=candidate viewport=2304x768"]+inserted[3:]):
            with self.assertRaises(ValueError):
                r0(bad)

        for wrong in (dict(right,framebuffer=481),dict(right,refresh_millihz=74993),dict(right,crtc=35)):
            with self.assertRaises(ValueError):
                check(inserted[:1]+[prefix+json.dumps(dict(live,right=wrong))]+inserted[2:])
        with self.assertRaises(ValueError):
            check([line for line in inserted if "outputs=2 verified=2" not in line])
        with self.assertRaises(ValueError):
            check(inserted[:-1])

    def test_r0_is_only_one_selected_test_only_atomic_operation(self):
        rust=(ROOT/"melania-native/src/native_atomic_output_test.rs").read_text()
        body=rust.split("fn qemu_exact_right_rate_test_only(",1)[1].split("fn selected_mode_id_r0_request(",1)[0]
        expected="card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,req)?;"
        self.assertEqual(body.count("atomic_commit("),1)
        self.assertIn(expected,body)
        self.assertNotIn("PAGE_FLIP_EVENT",body)
        self.assertLess(body.index("verify(&mut guard)?;"),body.index(expected))
        self.assertEqual(body.count("verify(&mut guard)?;"),3)
        shape=rust.split("fn selected_mode_id_r0_request(",1)[1].split("fn guardless_exact_r0_pair(",1)[0]
        self.assertEqual(shape.count("add_property("),1)
        self.assertIn("result.add_property(crtc,property,property::Value::Blob(value));",shape)

    def test_r1_bridge_dispatches_before_grant_and_before_first_client(self):
        bridge=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
        stage=bridge.split("fn stage_embedded_multi_shm(",1)[1].split("struct LivePreviewRevision",1)[0]
        self.assertLess(stage.index("lifecycle_pulse()"),stage.index("grant.try_send(())"))
        self.assertLess(stage.index("grant.try_send(())"),stage.index("ready_rx.try_recv()"))
        self.assertIn("lease_live.store(false,Ordering::Release)",stage)
        self.assertIn("worker_lease.load(std::sync::atomic::Ordering::Acquire)",stage)
        self.assertIn("ready_rx.recv_timeout(startup_budget)",stage)
        callsite=bridge.split("let (staged,ready,modes)=stage_embedded_multi_shm",1)[1]
        self.assertLess(callsite.index("events.dispatch("),callsite.index("state.continuous_worker=Some(staged.worker)"))
        self.assertIn("native_presentation_guard.accepts(epoch,state.lifecycle.seat_active())",callsite)
        worker=(ROOT/"melania-native/src/native_gbm_multi_worker.rs").read_text()
        body=worker.split("let (request,grant)=escrow.ok_or",1)[1]
        self.assertLess(body.index("grant.recv_timeout"),body.index("qemu_read_only_queue_boundary(&card"))
        self.assertNotIn("qemu_exact_right_rate_test_only",body.split("qemu_read_only_queue_boundary(&card",1)[0])

    def test_tagged_host_never_resets_before_explicit_successful_guest_request(self):
        for terminal,uncertain,expected in ((True,True,[(1024,768)]),
                                            (False,True,[(1024,768),(0,0)]),
                                            (True,False,[(1024,768),(0,0)])):
            operations=[]
            side_effect=ValueError("uncertain tagged guest") if uncertain else None
            with mock.patch.object(host,"set_right",side_effect=lambda _,__,w,h:operations.append((w,h))), \
                 mock.patch.object(host,"wait_serial",side_effect=side_effect), \
                 contextlib.redirect_stdout(io.StringIO()):
                if uncertain:
                    with self.assertRaises(ValueError):
                        host.request_then_restore("private","device",Path("serial"),terminal_disposable=terminal)
                else:
                    host.request_then_restore("private","device",Path("serial"),terminal_disposable=terminal)
            self.assertEqual(operations,expected)
