"""The host must withhold the shared dual nonce on incomplete/changed evidence."""
import importlib.util
from pathlib import Path
import tempfile
import subprocess
import unittest
from unittest.mock import patch

ROOT=Path(__file__).resolve().parents[1]
SPEC=importlib.util.spec_from_file_location("dual_lock",ROOT/"scripts/observe-qemu-native-lock-dual.py")
D=importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(D)


def stage(phase,front=(43,67),old=(41,66),routes=((36,37,35),(39,40,38))):
    lines=[f"{D.D}HEAD phase={phase} index={i} connector={r[0]} encoder={r[1]} crtc={r[2]} "
           f"old_fb={old[i]} fb={front[i]} size={w}x{h}"
           for i,((w,h),r) in enumerate(zip(D.SIZES,routes))]
    lines.append(f"{D.D}AWAITING phase={phase} nonce={'a'*32}")
    return lines


class OrdinaryDualHost(unittest.TestCase):
    def test_combined_positive_host_requires_exact_scoped_mode_neutral_and_black_before_pam(self):
        names=("NEUTRAL_POSITIVE","PREPROMPT_PROOF","BLACK_ROUNDTRIP","NEUTRAL_PROMPT_OPTICS")
        allowed={f"MELANIA_QEMU_NATIVE_{n}":"YES_DISPOSABLE_QEMU" for n in names}
        mode="dual-pam-replay-input"
        self.assertFalse(D.combined_host_mode(mode,{}))
        self.assertTrue(D.combined_host_mode(mode,allowed))
        for wrong in ("dual-held","dual-pam-replay","dual-pam-replay-fault"):
            with self.assertRaises(RuntimeError):
                D.combined_host_mode(wrong,allowed)
        for key in ("MELANIA_QEMU_NATIVE_NEUTRAL_DENIAL","MELANIA_QEMU_NATIVE_PREPROMPT_EXPECT_OFFSCREEN"):
            with self.assertRaises(RuntimeError):
                D.combined_host_mode(mode,dict(allowed,**{key:"YES_DISPOSABLE_QEMU"}))
        for key in allowed:
            with self.assertRaises(RuntimeError):
                D.combined_host_mode(mode,dict(allowed,**{key:"true"}))
        lines=[D.D+"RECEIVED=protected-prompt",D.D+"RECEIVED=original-black",
               D.D+"POSITIVE_NEUTRAL_HANDOFF=true",D.D+"NEUTRAL_PROMPT_RETURNED_EXACT_BLACK=true",
               D.D+"PAM_DENIED_WITH_BOTH_BLACK=true"]
        D.combined_pam_order(lines,lines[-1])
        for bad in ([lines[0],lines[2],lines[1],*lines[3:]], lines[1:], [*lines[:3],*lines[2:]],
                    [*lines[:2],*lines[3:]], [lines[-1],*lines[:-1]]):
            with self.assertRaises(RuntimeError):
                D.combined_pam_order(bad,lines[-1])

    def test_combined_bridge_reads_credentials_only_after_real_echo_and_consumed_handoff(self):
        src=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        stages=("positive.take().ok_or", 'challenge("preprompt",heads,preprompt_nonce,by,verify)?',
                'challenge(step,actual,next,deadline,verify_current)?', 'proof.record(&current,phase,readback,echo',
                'proof.handoff(&current,Instant::now())', 'POSITIVE_NEUTRAL_HANDOFF=true',
                'DualPamPlan::bind(gate,current)', 'combined_history.take().ok_or',
                'let (poison,correct)=credentials()?;', 'supervisor.begin(scope,password)?')
        pos=0
        for stage in stages:
            pos=src.index(stage,pos)+len(stage)

    def test_denial_requires_exact_pam_error_then_unforwarded_input_and_same_black(self):
        black=stage("black")
        original=D.exact_pair(black,"black",black[-1])
        new=stage("denied-black")
        order=[D.D+"RECEIVED=original-black",D.D+"NEUTRAL_PROMPT_RETURNED_EXACT_BLACK=true",
               D.D+"DENIAL_EXACT_PAM_AUTH_ERR=true",D.D+"DENIAL_INPUT_ARMED=true",
               D.D+"DENIAL_INPUT_DROPPED=2,2 forwarded=0,0"]
        D.post_denial_order(order+new,new[-1],require_input=True)
        self.assertEqual(D.exact_pair(new,"denied-black",new[-1],original),original)
        for indices in ((0,1,3,4),(0,1,3,2,4),(0,1,2,3),(0,1,2,2,3,4)):
            with self.assertRaises(RuntimeError):
                D.post_denial_order([order[i] for i in indices]+new,new[-1],require_input=True)
        with self.assertRaises(RuntimeError):
            D.post_denial_order(order[:-1]+[order[-1].replace("0,0","1,0")]+new,new[-1],require_input=True)
        wrong=stage("denied-black",front=(93,67))
        with self.assertRaises(RuntimeError):
            D.exact_pair(wrong,"denied-black",wrong[-1],original)

    def test_neutral_prompt_full_pixels_and_no_cross_head_or_all_black_accept(self):
        images=[]
        for head,(w,h) in enumerate(D.SIZES):
            header=f"P6\n{w} {h}\n255\n".encode()
            pixels=bytearray(w*h*3)
            for y in range((h-12)//2,(h+12)//2):
                start=(y*w+(w-72)//2)*3
                pixels[start:start+72*3]=bytes((96,96,96))*72
            exact=header+pixels
            D.require_neutral_prompt_ppm(exact,head)
            for index in (0,((h//2)*w+w//2)*3+2,w*h*3-1):
                corrupt=bytearray(exact)
                corrupt[len(header)+index]^=1
                with self.assertRaises(RuntimeError):
                    D.require_neutral_prompt_ppm(corrupt,head)
            with self.assertRaises(RuntimeError):
                D.require_neutral_prompt_ppm(header+bytes(w*h*3),head)
            images.append(exact)
        with self.assertRaises(RuntimeError):
            D.require_neutral_prompt_ppm(images[1],0)

    def test_wrong_forward_phase_rejected_before_sampling_or_echo(self):
        with patch.object(D,"capture") as capture, patch.object(D.socket,"socket") as sock:
            with self.assertRaisesRegex(RuntimeError,"foreign protected roundtrip content"):
                D.observe_roundtrip(None,None,None,None,"protected-prompt",None,None,None,None,set(),"replacement-black")
            capture.assert_not_called()
            sock.assert_not_called()

    def test_roundtrip_requires_exact_paired_original_routes_no_echo_on_route_change(self):
        black=stage("black")
        original=D.exact_pair(black,"black",black[-1])
        def proof(phase,front,old):
            stages=stage(phase,front=front,old=old)
            rows=[f"{D.D}ROUNDTRIP_EVENT phase={phase} index={i} crtc={c} sequence={20+i}"
                  for i,c in enumerate((35,38))]
            return rows+stages
        replacement_lines=proof("replacement-black",(91,92),(43,67))
        replacement,seq=D.roundtrip_receipt(replacement_lines,"replacement-black",replacement_lines[-1],original)
        returned=proof("original-black",(43,67),(91,92))
        self.assertEqual(D.roundtrip_receipt(returned,"original-black",returned[-1],replacement,original)[1],seq)
        for rejected in (returned[1:], [returned[0],returned[0],*returned[1:]],
                         [*returned[:2],returned[2].replace(" fb=43 "," fb=95 "),*returned[3:]]):
            with self.assertRaises(RuntimeError):
                D.roundtrip_receipt(rejected,"original-black",returned[-1],replacement,original)

        nonce="b"*32
        returned[-1]=returned[-1].replace("a"*32,nonce)
        lines=[D.D+"RECEIVED=preprompt",D.D+"PREPROMPT_HELD_BLACK_PREPARE_ONLY=true",
               D.D+"RECEIVED=replacement-black",*returned]
        ready=(returned[-1],nonce)
        with patch.object(D,"capture") as capture, patch.object(D.socket,"socket") as sock:
            wrong_order=lines[:3]+[lines[4],lines[3]]+lines[5:]
            with self.assertRaisesRegex(RuntimeError,"unmatched exact roundtrip CRTC"):
                D.observe_roundtrip(None,None,None,None,"original-black",ready,wrong_order,replacement,original,set())
            capture.assert_not_called()
            sock.assert_not_called()
        with patch.object(D,"capture") as capture, patch.object(D,"read",return_value=lines[:-1]), \
                patch.object(D.socket,"socket") as sock:
            with self.assertRaises(RuntimeError):
                D.observe_roundtrip(None,None,None,None,"original-black",ready,lines,replacement,original,set())
            capture.assert_called_once()
            sock.assert_not_called()

    def test_offscreen_requires_exactly_two_released_slots_after_nonce_and_in_time(self):
        before=D.D+"PREPROMPT_HELD_BLACK_PREPARE_ONLY=true"
        check=D.D+"PREPROMPT_OFFSCREEN_READY_DISCARDED=2 elapsed_ms="
        after=["MELANIA_NATIVE_SESSION_READY=false",D.D+"PASS=true"]
        D.require_offscreen_result([before,check+"1999",*after],True)
        D.require_offscreen_result([before,*after],False)
        for lines, enabled in (([before,*after],True),
                               ([before,check+"2000",*after],True),
                               ([check+"0",before,*after],True),
                               ([before,check+"0",check+"1",*after],True),
                               ([before,check+"0",*after],False)):
            with self.subTest(lines=lines,enabled=enabled), self.assertRaises(RuntimeError):
                D.require_offscreen_result(lines,enabled)

    def test_post_locked_roundtrip_is_serviced_by_protected_pump(self):
        dual=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        pump=dual.split("let pump=",1)[1].split("qemu_ordinary_dual_optics(fd",1)[0]
        self.assertRegex(pump,r"display\.dispatch_clients\(state\)\?;[\s\S]*?"
                              r"display\.flush_clients\(\)\?;\s*verify\(\)\?;")
        stages=("challenge(\"black\"", "gate.confirm(", "locker.lock()",
                "MELANIA_NATIVE_ORDINARY_DUAL_PUBLISHED=true", "while !watched.load(",
                "pump(state,display,events,Duration::from_millis(12),true,verify)?;",
                "gate.locker_died(")
        start=0
        for stage in stages:
            start=dual.index(stage,start)+len(stage)
        self.assertEqual(dual.count("locker.lock()"),1)
        locker=(ROOT/"melania-native/src/bin/qemu-lock-wire-client.rs").read_text()
        self.assertRegex(locker,r"if s\.locked\{break;\}[\s\S]*?"
                               r"queue\.roundtrip\(&mut s\)\?;\s*"
                               r"if s\.finished[^\n]+\n\s*"
                               r'println!\("MELANIA_NATIVE_LOCK_WIRE_CLIENT_LOCKED_EXIT=true"\)')

    def test_exact_dual_client_receipts_wait_for_second_and_reject_extra_or_reused(self):
        runner=(ROOT/"scripts/run-qemu-native-lock-role-optics.sh").read_text()
        helper=runner[runner.index("notes_process_birth()"):runner.index("clear_failed_dual_detection()")]
        helper=helper.replace("/run/melania-native-qemu/notes-", "$FIXTURE_NOTES/notes-")
        with tempfile.TemporaryDirectory() as tmp:
            subprocess.run(["bash","-euo","pipefail","-c",helper+"""
FIXTURE_NOTES="$1"
sleep 5 &
a=$!
sleep 5 &
b=$!
trap 'kill "$a" "$b" 2>/dev/null || true; wait "$a" "$b" 2>/dev/null || true' EXIT
notes_pids=("$a" "$b")
notes_births=("$(notes_process_birth "$a")" "$(notes_process_birth "$b")")
expected=MELANIA_ORDINARY_NOTES_KMS_FRAME_CALLBACK=true
: > "$FIXTURE_NOTES/notes-0.err"
: > "$FIXTURE_NOTES/notes-1.err"
printf '%s\n' "$expected" > "$FIXTURE_NOTES/notes-0.log"
: > "$FIXTURE_NOTES/notes-1.log"
(sleep .12; printf '%s\n' "$expected" > "$FIXTURE_NOTES/notes-1.log") &
writer=$!
confirm_dual_notes_clients
wait "$writer"
printf x > "$FIXTURE_NOTES/notes-1.err"
if confirm_dual_notes_clients; then exit 93; fi
: > "$FIXTURE_NOTES/notes-1.err"
printf '%s\n' "$expected" >> "$FIXTURE_NOTES/notes-1.log"
if confirm_dual_notes_clients; then exit 91; fi
printf '%s\n' "$expected" > "$FIXTURE_NOTES/notes-1.log"
notes_births[1]="$((notes_births[1]+1))"
if confirm_dual_notes_clients; then exit 92; fi
""","receipt-probe",tmp],check=True,capture_output=True,timeout=4)
        driver=(ROOT/"scripts/observe-qemu-native-lock-dual.py").read_text()
        self.assertLess(driver.index("_,lines=wait(serial,guest_notes,end)"),driver.index("\n            inject_keys(qmp)"))

    def test_owned_lobby_does_not_reuse_the_desktop_time_as_lock_request(self):
        dual=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        stages=('challenge("visible"', 'NOTES_READY_FOR_LOCK_MS=', 'accept_prepared_lock_peer(',
                'let exact=capture_locker(state)?', 'OrdinaryLock::begin(lease,peer.clone(),&fronts,*requested)',
                'BLACK_REQUEST_REMAINING_MS=', 'challenge("black"', 'locker.lock()')
        indices=[dual.index(stage) for stage in stages]
        self.assertEqual(indices,sorted(set(indices)))
        self.assertIn('requested.checked_add(Duration::from_secs(8))',dual)
        runner=(ROOT/"scripts/run-qemu-native-lock-role-optics.sh").read_text()
        guard=runner.index('^MELANIA_NATIVE_ORDINARY_DUAL_NOTES_READY_FOR_LOCK_MS=')
        self.assertLess(guard,runner.index('stage=trusted_role'))
        self.assertIn('locker admitted before both original Notes optics',
                      (ROOT/"scripts/observe-qemu-native-lock-dual.py").read_text())

    def test_owned_optics_rejects_solid_flat_or_swapped_pair(self):
        def sample(head,accent,flat=False):
            w,h=D.SIZES[head]
            x,y=(w-624)//2,(h-384)//2
            pixels=bytearray(bytes((33,46,64))*(w*h))
            def fill(px,py,rgb):
                start=(py*w+px)*3
                pixels[start:start+3]=bytes(rgb)
            fill(x+8,y+8,accent)
            fill(x+600,y+60,(245,245,232))
            if not flat:
                for i in range(128):
                    fill(x+i,y+120,(i,255-i,50))
            return f"P6\n{w} {h}\n255\n".encode()+bytes(pixels)
        accent=((20,48,74),(74,30,56))
        # These mocks only exercise the host validator. No KMS proof is claimed.
        for i in (0,1):
            D.require_notes_window(sample(i,accent[i]),i)
            for bad in (sample(i,accent[1-i]),sample(i,accent[i],flat=True)):
                with self.assertRaises(RuntimeError):
                    D.require_notes_window(bad,i)

    def test_dual_pam_has_no_restore_or_input_authority(self):
        dual=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        probe=dual.split("let sources=notes.as_ref().ok_or",1)[1]
        markers=('DualPamPlan::bind(gate,current)', 'supervisor.begin(scope,password)?',
                 'await_receipt(&mut supervisor,scope,&mut hold)?',
                 'supervisor.revoke()', 'supervisor.consume(allowed,scope)',
                 'PAM_ACCEPTED_NO_RELEASE=true', 'challenge(phase,heads,echo',
                 'PAM_HELD_NO_RESTORE=true', 'MELANIA_NATIVE_SESSION_READY=false')
        order=[probe.index(x) for x in markers]
        self.assertEqual(order,sorted(set(order)))
        for bypass in ("unlock", "report_presented", "locker.lock()", "finish_restore", "forward_key"):
            self.assertNotIn(bypass,probe)
        with tempfile.TemporaryDirectory() as tmp:
            serial=Path(tmp)/"serial"
            serial.write_text(D.D+"PAM_ACCEPTED_NO_RELEASE=true\n")
            with patch.dict(D.os.environ,{"MELANIA_LOCK_ROLE_VM_PLAN":"dual-owned"}):
                with self.assertRaises(RuntimeError):
                    D.read(serial)
            with patch.dict(D.os.environ,{"MELANIA_LOCK_ROLE_VM_PLAN":"dual-pam"}):
                self.assertEqual(D.read(serial),[D.D+"PAM_ACCEPTED_NO_RELEASE=true"])

    def test_authenticated_replay_refuses_one_head_mismatch_and_actually_restores_black(self):
        native=(ROOT/"melania-native/src/native_gbm_ordinary_dual.rs").read_text()
        attempt=native.index("let result=(||->Result<(),Box<dyn Error>>")
        submit=native.index("commit_pair(card,master,&front_set,&timings,black,restored,Some(deadline))",attempt)
        rollback=native.index("commit_pair(card,master,&front_set,&timings,restored,black,None)",submit)
        report=native.index("result?;",rollback)
        self.assertLess(submit,rollback)
        self.assertLess(rollback,report)
        with tempfile.TemporaryDirectory() as tmp:
            p=Path(tmp)
            images=[b"original head zero",b"original head one"]
            for head,data in enumerate(images):
                (p/f"dual-visible-{head}.ppm").write_bytes(data)
            def qmp(_,cmd,arg):
                self.assertEqual(cmd,"screendump")
                Path(arg["filename"]).write_bytes(images[arg["head"]] if arg["head"]==0 else images[0])
            with patch.object(D.QMP,"qmp",side_effect=qmp):
                with self.assertRaisesRegex(RuntimeError,"head 1"):
                    D.capture(p/"qmp",p,"restored",[(0,),(1,)],notes=True)

    def test_post_present_fault_is_typed_real_stale_echo_before_black_rollback(self):
        now=bytes([11])*16
        previous=bytes([22])*16
        self.assertEqual(D.canary_echo(now,previous),b"P"+previous)
        for not_previous in (None,bytes(16),now,b"short"):
            with self.assertRaises(RuntimeError):
                D.canary_echo(now,not_previous)
        bridge=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        sequence=("plan.observe_pair(lease,Instant::now(),fronts,echo)",
                  "FAULT_VISIBLE_INPUT_ARMED=true", "FAULT_VISIBLE_INPUT_DROPPED=2,2 forwarded=0,0",
                  "Err(EchoError::Mismatch)", "return Err(Box::new(ObservedInjectedReplay))")
        pos=[bridge.index(x) for x in sequence]
        self.assertEqual(pos,sorted(set(pos)))
        native=(ROOT/"melania-native/src/native_gbm_ordinary_dual.rs").read_text()
        order=("let rollback_result=commit_pair", "RESTORE_BLACK_ROLLBACK_EXACT=true",
               "FAULT_BLACK_ROLLBACK_MS=", "observe(OrdinaryDualPhase::RolledBack",
               "error.is::<ObservedInjectedReplay>()","FAULT_REPLAY_ROLLBACK_PASS=true")
        pos=[native.index(x) for x in order]
        self.assertEqual(pos,sorted(set(pos)))

    def test_primary_scoped_input_requires_paired_restored_optics_and_the_second_observer(self):
        bridge=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        readback=bridge.index('challenge("restored",heads')
        exact=bridge.index("plan.observe_pair(",readback)
        target=bridge.index("let target=pair[0].0.wl_surface()",exact)
        deliver=bridge.index("probe_qemu_ordinary_restored_notes_input(",target)
        revoke=bridge.index("SCOPED_TARGET_FOCUS_REVOKED=true",deliver)
        after=bridge.index('challenge("scoped-input",heads',revoke)
        self.assertLess(readback,after)
        self.assertNotIn("mark_unlocked",bridge[target:after])
        guest=(ROOT/"scripts/qemu-ordinary-lock-account.py").read_text()
        self.assertIn('read_exact(second[1],len(exact))!=exact',guest)
        self.assertIn('if i==1:app_env["MELANIA_QEMU_ORDINARY_NOTES_APP_INPUT_OBSERVER"]',guest)
        client=(ROOT/"scripts/qemu-ordinary-lock-notes.c").read_text()
        self.assertIn("app->input_observer || !app->done",client)
        host=(ROOT/"scripts/observe-qemu-native-lock-dual.py").read_text()
        self.assertIn('phase in ("restored","post-present-canary","scoped-input")',host)

    def test_combined_workflow_changes_only_explicit_dual_selection(self):
        workflow=(ROOT/".github/workflows/qemu-ordinary-lock-gate.yml").read_text()
        matrix=next(line for line in workflow.splitlines() if "plan:" in line and "fromJSON" in line)
        self.assertIn("""'probe/lock/ordinary-dual-replay-combined-vm/') && fromJSON('["dual-pam-replay-fault", "dual-pam-replay-input"]')""",matrix)
        self.assertTrue(matrix.endswith("""fromJSON('["refusal", "auth", "restore", "restore-input"]') }}"""))
        runner=(ROOT/"scripts/run-qemu-native-lock-role-optics.sh").read_text()
        self.assertIn('plan="${MELANIA_LOCK_ROLE_VM_PLAN:-refusal}"',runner)
        bridge=(ROOT/"melania-native/src/wayland_bridge.rs").read_text()
        guard=bridge.index("let dual_replay_mode=qemu_ordinary_dual_bridge::ReplayMode::select")
        self.assertIn("if lock_wire_dual_replay=>true",bridge[guard-512:guard])

    def test_needs_both_unique_complete_routes(self):
        visible=stage("visible")
        self.assertEqual(len(D.exact_pair(visible,"visible",visible[-1])),2)
        for damaged in ([visible[0],visible[-1]], [visible[0],visible[0],visible[-1]],
                        [visible[1],visible[0],visible[-1]],
                        stage("visible",routes=((36,37,35),(39,37,38)))):
            with self.assertRaises(RuntimeError):
                D.exact_pair(damaged,"visible",damaged[-1])

    def test_black_and_death_cannot_exchange_another_head_or_frame(self):
        visible=stage("visible")
        old=D.exact_pair(visible,"visible",visible[-1])
        good=stage("black",front=(41,66),old=(43,67))
        black=D.exact_pair(good,"black",good[-1],old)
        dead=stage("dead",front=(41,66),old=(43,67))
        self.assertEqual(D.exact_pair(dead,"dead",dead[-1],black),black)
        for invalid in (stage("black",front=(67,41),old=(43,67)),
                        stage("black",front=(41,66),old=(43,67),routes=((36,37,35),(39,45,38))),
                        stage("black",front=(41,66),old=(43,42))):
            with self.assertRaises(RuntimeError):
                D.exact_pair(invalid,"black",invalid[-1],old)
        changed=stage("dead",front=(41,99),old=(43,67))
        with self.assertRaises(RuntimeError):
            D.exact_pair(changed,"dead",changed[-1],black)

    def test_a_failed_second_capture_cannot_write_a_nonce(self):
        # The underlying fake QMP returns accurate visible PPM 0 and a
        # corrupted PPM 1; the real host runner must never touch serial echo.
        with tempfile.TemporaryDirectory() as root:
            p=Path(root)
            lines=[D.W+"PEER_TRUSTED=true",D.W+"CONFIGURED_BUFFER=true",*stage("visible")]
            (p/"serial").write_text("\n".join(lines)+"\n")
            def qmp(_socket,command,options):
                self.assertEqual(command,"screendump")
                i=options["head"]
                w,h=D.SIZES[i]
                pixels=bytes(D.COLORS[i])*(w*h) if i==0 else bytes(w*h*3)
                Path(options["filename"]).write_bytes(f"P6\n{w} {h}\n255\n".encode()+pixels)
            with patch.dict(D.os.environ,{"MELANIA_QEMU_NATIVE_VM":"YES_DISPOSABLE_QEMU",
                                         "MELANIA_LOCK_ROLE_VM_PLAN":"dual-held"}), \
                 patch.object(D.QMP,"qmp",side_effect=qmp),patch.object(D.socket,"socket") as connect:
                with self.assertRaisesRegex(RuntimeError,"mapped head"):
                    D.run(p/"qmp",p/"barrier",p/"serial",p)
                connect.assert_not_called()

    def preprompt_lines(self):
        ordered=[
            D.D+"RECEIVED=black",D.D+"PUBLISHED=true",D.W+"CLIENT_LOCKED_EXIT=true",
            "MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true",D.D+"EXACT_DISCONNECT=true",
            D.D+"RECEIVED=dead",D.D+"INPUT_DROPPED=2,2 forwarded=0,0",D.D+"RECEIVED=input",
        ]
        lines=stage("preprompt")
        ready=(lines[-1],"a"*32)
        black=D.exact_pair(lines,"preprompt",ready[0])
        return ready,ordered+lines,black

    def test_preprompt_is_absent_by_default_and_requires_exact_dual_held_opt_in(self):
        self.assertFalse(D.preprompt_mode("dual-held",None))
        self.assertTrue(D.preprompt_mode("dual-held","YES_DISPOSABLE_QEMU"))
        for plan,flag in [("dual-owned","YES_DISPOSABLE_QEMU"),("dual-pam","YES_DISPOSABLE_QEMU"),("dual-held","true")]:
            with self.assertRaises(RuntimeError):
                D.preprompt_mode(plan,flag)
        guest=(ROOT/"melania-native/src/qemu_ordinary_dual_bridge.rs").read_text()
        branch=guest.split("if preprompt {",1)[1].split("if dual_pam",1)[0]
        self.assertLess(branch.index("post_death_coverage_for"),branch.index('challenge("preprompt"'))
        self.assertGreater(branch.rindex("post_death_coverage_for"),branch.index('challenge("preprompt"'))
        self.assertNotIn("commit_pair",branch)
        before, offscreen = branch.split("if offscreen_requested {",1)
        self.assertNotIn("prepare(",before)
        self.assertIn("challenge(\"preprompt\"",before)
        self.assertIn("prepare(prepare_by)?;",offscreen)
        self.assertIn("gate.post_death_coverage_for",offscreen)
        self.assertNotIn("commit_pair(",branch)
        self.assertNotIn("locker.lock",branch)

    def test_preprompt_echo_occurs_only_after_two_exact_independent_qmp_requests(self):
        ready,lines,black=self.preprompt_lines()
        req=[]
        def sample(qmp,command,args):
            self.assertEqual(command,"screendump")
            self.assertEqual(args["device"],"lockgpu")
            index=args["head"]
            req.append(index)
            w,h=D.SIZES[index]
            Path(args["filename"]).write_bytes(f"P6\n{w} {h}\n255\n".encode()+bytes(w*h*3))
        with tempfile.TemporaryDirectory() as t, patch.object(D.QMP,"qmp",side_effect=sample), \
                   patch.object(D,"read",return_value=lines),patch.object(D.socket,"socket") as sock:
            dst=Path(t)
            sock.return_value.__enter__.return_value.sendall.side_effect=lambda _:self.assertEqual(req,[0,1])
            seen=set()
            D.observe_preprompt(dst/"qmp",dst/"host",dst/"serial",dst,ready,lines,black,seen)
            self.assertEqual(req,[0,1])
            sock.return_value.__enter__.return_value.sendall.assert_called_once_with(b"P"+bytes.fromhex(ready[1]))
            self.assertEqual(seen,{bytes.fromhex(ready[1])})
            with self.assertRaisesRegex(RuntimeError,"replayed"):
                D.observe_preprompt(dst/"qmp",dst/"host",dst/"serial",dst,ready,lines,black,seen)

    def test_preprompt_withholds_socket_on_second_head_pixels_or_route_change(self):
        ready,lines,black=self.preprompt_lines()
        for bad in ("pix","route","reap","stale","challenge"):
            req=[]
            def sample(qmp,command,args):
                index=args["head"]
                req.append(index)
                w,h=D.SIZES[index]
                first=1 if bad=="pix" and index==1 else 0
                Path(args["filename"]).write_bytes(f"P6\n{w} {h}\n255\n".encode()+bytes([first])+bytes(w*h*3-1))
            latest=lines.copy()
            if bad=="route":
                latest[-2]=latest[-2].replace("crtc=38","crtc=91")
            elif bad=="reap":
                latest.remove("MELANIA_LOCK_ROLE_VM_EXACT_CLIENT_REAPED=true")
            elif bad=="challenge":
                latest.append(ready[0].replace("a"*32,"b"*32))
            with tempfile.TemporaryDirectory() as t,patch.object(D.QMP,"qmp",side_effect=sample),\
                       patch.object(D,"read",return_value=latest),patch.object(D.socket,"socket") as sock:
                dst=Path(t)
                seen=set()
                if bad=="stale":
                    (dst/"dual-preprompt-1.ppm").write_bytes(b"old")
                with self.assertRaises((RuntimeError, ValueError)):
                    D.observe_preprompt(dst/"qmp",dst/"host",dst/"serial",dst,ready,lines,black,seen)
                sock.assert_not_called()
                self.assertEqual(req, [0] if bad=="stale" else [0,1])
                self.assertIn(bytes.fromhex(ready[1]),seen)

    def test_preprompt_expired_host_sends_nothing_even_after_two_successful_captures(self):
        ready,lines,black=self.preprompt_lines()
        paths=(Path("qmp"),Path("sock"),Path("serial"),Path("report"))
        with patch.object(D,"capture") as images, patch.object(D,"read",return_value=lines), \
             patch.object(D.time,"monotonic",side_effect=[1.0,3.0]),patch.object(D.socket,"socket") as sock:
            with self.assertRaisesRegex(RuntimeError,"deadline"):
                D.observe_preprompt(*paths,ready,lines,black,set())
            images.assert_called_once_with(paths[0],paths[3],"preprompt",black)
            sock.assert_not_called()
