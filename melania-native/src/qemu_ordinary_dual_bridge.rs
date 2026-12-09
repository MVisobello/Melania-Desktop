//! A trusted real Wayland locker supplies the advertised primary lock role.
//! BOTH real CRTCs have to be black although the secondary has no lock role.
//! The ordinary session input gate is never opened.
use super::*;
use super::qemu_ordinary_lock_echo::{EchoChannel,EchoError};
use super::qemu_ordinary_lock_gate::{Front,OrdinaryLock};
use super::qemu_ordinary_dual_pam_plan::{Current,DualPamPlan};
use super::qemu_ordinary_dual_restore_evidence::{Desktop,DualRestoreEvidence};
use super::qemu_ordinary_lock_pam::{credentials,await_receipt};
use melania_native::native_wake_auth::{Password,ScopedAuthSupervisor};
use std::num::NonZeroU64;
use super::qemu_ordinary_lock_role_optics::fresh_nonce;
use melania_native::native_gbm_scanout::{OrdinaryDualHead,OrdinaryDualPhase,BlackRoundtripPhase,ProtectedRoundtripContent,ObservedInjectedReplay,qemu_ordinary_dual_optics};

#[path = "qemu_ordinary_neutral_positive.rs"]
mod neutral_positive;

fn challenge(phase:&str,pair:[OrdinaryDualHead;2],nonce:[u8;16],deadline:Instant,
    verify:&dyn Fn()->Result<(),Box<dyn Error>>)->Result<[u8;16],Box<dyn Error>> {
    verify().map_err(|e|format!("{phase} exact KMS fence before QMP: {e}"))?;
    let channel=EchoChannel::open_private().map_err(|e|format!("{phase} private optical channel open: {e}"))?;
    for head in pair {
        println!("MELANIA_NATIVE_ORDINARY_DUAL_HEAD phase={phase} index={} connector={} encoder={} crtc={} old_fb={} fb={} size={}x{}",
            head.head,head.connector,head.encoder,head.crtc,head.previous_fb,head.fb,head.mode.size().0,head.mode.size().1);
    }
    let tag=nonce.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    println!("MELANIA_NATIVE_ORDINARY_DUAL_AWAITING phase={phase} nonce={tag}");
    std::io::stdout().flush()?;
    let ack=channel.receive(nonce,deadline).map_err(|e|format!("{phase} private optical echo: {e}"))?.into_nonce();
    verify().map_err(|e|format!("{phase} exact KMS fence after QMP: {e}"))?;
    if ack!=nonce {return Err(format!("{phase} foreign dual optical echo").into());}
    if Instant::now()>=deadline {return Err(format!("{phase} optical echo arrived after deadline").into());}
    println!("MELANIA_NATIVE_ORDINARY_DUAL_RECEIVED={phase}");
    Ok(ack)
}

// Disposable denial only. No supervisor success or restore receipt exists.
fn run_denial_witness(deadline:Instant, mut hold:impl FnMut()->Result<(),Box<dyn Error>>)
    ->Result<(),Box<dyn Error>> {
    use std::{io::{Read,Write},os::unix::fs::MetadataExt,path::Path,process::{Child,Command,Stdio}};
    const MARKER:&[u8]=b"MELANIA_QEMU_WRONG_PAM_EXACT_AUTH_ERR=true\n";
    let path=Path::new("/usr/libexec/melania/qemu-pam-rejection-witness");
    for (i,p) in path.ancestors().enumerate() {
        let m=std::fs::symlink_metadata(p)?;
        if m.uid()!=0 || m.mode()&0o022!=0 ||
            (i==0 && (!m.is_file() || m.mode()&0o6111!=0o111)) ||
            (i>0 && !m.is_dir()) {
            return Err("untrusted private PAM rejection witness".into());
        }
    }
    struct Reap(Child);
    impl Drop for Reap {
        fn drop(&mut self) {
            if !matches!(self.0.try_wait(),Ok(Some(_))) {
                let _=self.0.kill();
                let _=self.0.wait();
            }
        }
    }
    hold()?;
    let mut child=Reap(Command::new(path).env_clear().current_dir("/")
        .env("MELANIA_QEMU_ORDINARY_PAM_REJECTION","YES_DISPOSABLE_QEMU")
        .stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::null()).spawn()?);
    {
        let mut input=child.0.stdin.take().ok_or("missing private denial input")?;
        // Never a real password: the ephemeral profile's credential is hex.
        input.write_all(&[0,64])?;
        input.write_all(&[b'z';64])?;
    }
    loop {
        hold()?;
        if Instant::now()>=deadline {return Err("private PAM rejection witness timed out".into());}
        if let Some(status)=child.0.try_wait()? {
            let out=child.0.stdout.take().ok_or("missing private denial output")?;
            // No pipe blocking on inherited writers, including on failure.
            let flags=unsafe{libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&out),libc::F_GETFL)};
            if flags<0 || unsafe{libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&out),libc::F_SETFL,flags|libc::O_NONBLOCK)}<0 {
                return Err("cannot fence private denial output".into());
            }
            let mut proof=Vec::new();
            out.take((MARKER.len()+1) as u64).read_to_end(&mut proof)?;
            if status.code()!=Some(1) || proof!=MARKER {
                return Err("helper has no exact completed PAM wrong-password rejection".into());
            }
            return hold();
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ReplayMode { Baseline, Fault, ScopedInput }

impl ReplayMode {
    pub(super) fn select(fault: bool, scoped_input: bool) -> Result<Self, &'static str> {
        match (fault, scoped_input) {
            (false, false) => Ok(Self::Baseline),
            (true, false) => Ok(Self::Fault),
            (false, true) => Ok(Self::ScopedInput),
            (true, true) => Err("dual replay fault and scoped input cannot run together"),
        }
    }
}

// Only an explicitly paired disposable host and guest select this
// held-black turn. The separate offscreen opt-in still cannot present.
fn preprompt_selected(flag:Option<&str>,incompatible:bool)->Result<bool,&'static str>{
    match (flag,incompatible) {
        (None,_)=>Ok(false),
        (Some("YES_DISPOSABLE_QEMU"),false)=>Ok(true),
        _=>Err("preprompt proof requires exclusive dual-held diagnostic"),
    }
}

#[cfg(test)]
mod tests {
    use super::{preprompt_selected,ReplayMode};
    #[test]
    fn preprompt_is_absent_by_default_and_excludes_other_plans(){
        assert_eq!(preprompt_selected(None,false),Ok(false));
        assert_eq!(preprompt_selected(None,true),Ok(false));
        assert_eq!(preprompt_selected(Some("YES_DISPOSABLE_QEMU"),false),Ok(true));
        assert!(preprompt_selected(Some("YES_DISPOSABLE_QEMU"),true).is_err());
        assert!(preprompt_selected(Some("true"),false).is_err());
    }
    #[test]
    fn replay_mode_is_exclusive_and_defaults_to_baseline() {
        assert_eq!(ReplayMode::select(false, false), Ok(ReplayMode::Baseline));
        assert_eq!(ReplayMode::select(true, false), Ok(ReplayMode::Fault));
        assert_eq!(ReplayMode::select(false, true), Ok(ReplayMode::ScopedInput));
        assert!(ReplayMode::select(true, true).is_err());
    }
}

pub(super) fn observe(
    fd:OwnedFd,eligible:&dyn Fn()->bool,trusted_pid:u32,dual_pam:bool,replay:bool,replay_mode:ReplayMode,
    state:&mut BridgeState,display:&mut Display<BridgeState>,events:&mut calloop::EventLoop<'_,BridgeState>,
    mut desktop_admission:Option<(&ListeningSocket,&mut DisplayHandle)>,
)->Result<(),Box<dyn Error>> {
    let flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_PREPROMPT_PROOF") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid preprompt proof opt-in".into()),
    };
    let offscreen_flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_PROMPT_PREPARE") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid offscreen protected prompt opt-in".into()),
    };
    let roundtrip_flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_BLACK_ROUNDTRIP") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid strict black roundtrip opt-in".into()),
    };
    let prompt_flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid protected prompt optics opt-in".into()),
    };
    let denial_flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_DENIAL") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid neutral denial opt-in".into()),
    };
    let combined_flag=match std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_POSITIVE") {
        Ok(v)=>Some(v),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid combined neutral/PAM opt-in".into()),
    };
    let uid=unsafe{libc::getuid()};
    let exact=|flag:&Option<String>|flag.as_deref()==Some("YES_DISPOSABLE_QEMU");
    let mut positive=neutral_positive::Selected::select(combined_flag.as_deref(),replay_mode,uid,
        unsafe{libc::geteuid()},neutral_positive::Route {
            dual_pam,replay,desktop_admission:desktop_admission.is_some(),
            two_original_notes:state.ordinary_dual_notes.as_ref().is_some_and(|notes|
                notes.iter().all(|note|note.frame.is_some())),
            preprompt:exact(&flag),
            strict_roundtrip:exact(&roundtrip_flag)&&exact(&offscreen_flag),
            neutral_prompt:exact(&prompt_flag),denial:denial_flag.is_some(),
            prepare_only:offscreen_flag.is_some()&&!exact(&roundtrip_flag),
        })?;
    let combined=positive.is_some();
    let preprompt=preprompt_selected(flag.as_deref(),!combined&&(dual_pam||replay||
        replay_mode!=ReplayMode::Baseline||desktop_admission.is_some()||state.ordinary_dual_notes.is_some()))?;
    let offscreen_requested=preprompt_selected(offscreen_flag.as_deref(),!preprompt)?;
    let roundtrip_requested=preprompt_selected(roundtrip_flag.as_deref(),!preprompt||!offscreen_requested)?;
    let prompt_requested=preprompt_selected(prompt_flag.as_deref(),!roundtrip_requested)?;
    let denial=preprompt_selected(denial_flag.as_deref(),!prompt_requested)?;
    if denial && (uid==0 || uid!=unsafe{libc::geteuid()}) {
        return Err("neutral denial requires its own nonroot locked account".into());
    }
    if dual_pam && (uid==0 || uid!=unsafe{libc::geteuid()} || desktop_admission.is_none()) {
        return Err("dual ordinary PAM requires its nonroot same-seat owner".into());
    }
    let capture_locker=|state:&BridgeState|->Result<_,Box<dyn Error>>{
        let locker=state.lock_wire_pending.as_ref().ok_or("dual fixture lacks its pending locker")?;
        let lock=locker.ext_session_lock().clone();
        let client=lock.client().ok_or("dual locker died before black")?;
        let data=client.get_data::<BridgeClientState>().ok_or("dual locker lacks kernel credentials")?;
        if data.kernel_peer_pid!=Some(trusted_pid) ||
            ((dual_pam||denial) && data.kernel_peer_uid!=Some(uid)) || !state.lock_wire_optical_commit ||
            !state.lock_input.input_blocked() {
            return Err("dual locker is not the exact trusted pending optical role".into());
        }
        let peer=client.id();
        let watched=data.lock_held_disconnected.clone().ok_or("missing exact dual locker watcher")?;
        let role=state.lock_wire_surface.as_ref().ok_or("missing real Wayland lock role")?.wl_surface().clone();
        if !role.client().is_some_and(|owner|owner.id()==peer) {return Err("dual locker role is foreign".into());}
        let requested=state.lock_wire_requested_at.ok_or("missing dual request time")?;
        let deadline=requested.checked_add(Duration::from_secs(8)).ok_or("invalid ordinary dual deadline")?;
        if Instant::now()>=deadline {return Err("dual configure deadline expired".into());}
        Ok((lock,peer,watched,role,requested,deadline))
    };
    let mut wire=if desktop_admission.is_some() {
        if state.lock_wire_requested_at.is_some() || state.ordinary_dual_notes.is_none() {
            return Err("dual Notes must be presented before the trusted lock request".into());
        }
        None
    } else {Some(capture_locker(state)?)};
    let notes=state.ordinary_dual_notes.as_ref().map(|slots|->Result<_,Box<dyn Error>>{
        let snapshot=|i:usize|->Result<_,Box<dyn Error>>{
            let slot=&slots[i];
            let top=slot.role.clone().filter(|top|top.alive()).ok_or("unknown original dual Notes role")?;
            let client=top.wl_surface().client().filter(|c|slot.pid!=trusted_pid &&
                c.get_data::<BridgeClientState>().is_some_and(|data|data.kernel_peer_pid==Some(slot.pid) &&
                    (!dual_pam || data.kernel_peer_uid==Some(uid))))
                .ok_or("dual Notes role lacks exact nonlocker peer")?;
            let source=NonZeroU64::new((u64::from(slot.pid)<<32)|u64::from(top.wl_surface().id().protocol_id()))
                .ok_or("missing exact original dual Notes source epoch")?;
            Ok((top,client.id(),slot.pixels.clone().ok_or("missing dual Notes SHM")?,source))
        };
        let pair=[snapshot(0)?,snapshot(1)?];
        if pair[0].1==pair[1].1 || pair[0].2.bytes()==pair[1].2.bytes() ||
           slots.iter().any(|slot|slot.frame.is_none()) {
            return Err("duplicate or already retired ordinary dual Notes evidence".into());
        }
        Ok(pair)
    }).transpose()?;
    let notes_live=|| notes.as_ref().is_none_or(|pair|pair.iter().all(|(top,client,_,_)|
        top.alive() && top.wl_surface().is_alive() &&
        top.wl_surface().client().is_some_and(|owner|owner.id()==*client)));
    let lease=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .ok_or("missing live dual seat token")?;
    let arranging=Instant::now();
    let published=std::cell::Cell::new(false);
    let (mut proof,mut pre_nonce)=(None,None);
    let (mut visible_pair,mut black_pair,mut grant,mut replay_proof)=(None,None,None,None);
    let mut replay_nonces=Vec::new();
    let generation=NonZeroU64::new(3).unwrap();
    let pump=|state:&mut BridgeState,display:&mut Display<BridgeState>,
        events:&mut calloop::EventLoop<'_,BridgeState>,wait:Duration,require_blocked:bool,
        verify:&dyn Fn()->Result<(),Box<dyn Error>>|->Result<(),Box<dyn Error>> {
        events.dispatch(Some(wait),state)?;
        display.dispatch_clients(state)?;
        // The trusted locker performs a sync roundtrip after receiving LOCKED.
        // Send its callback as part of each protected dispatch, not only once.
        display.flush_clients()?;
        verify()?;
        if !notes_live() || state.lock_wire_error || (require_blocked && !state.lock_input.input_blocked()) || state.focused.is_some() ||
            state.delivered_keys!=0 || state.delivered_buttons!=0 ||
            state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(lease) {
            return Err("dual optics lost exact seat or isolated input".into());
        }
        Ok(())
    };
    let notes_pixels=notes.as_ref().map(|pair|[pair[0].2.as_ref(),pair[1].2.as_ref()]);
    if prompt_requested {
        if let Some((_,_,_,_,requested,_))=wire.as_ref() {
            println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=bridge-entry request_ms={}",
                requested.elapsed().as_millis());
        }
    }
    qemu_ordinary_dual_optics(fd,eligible,&published,notes_pixels,replay,replay_mode == ReplayMode::Fault,&mut |phase,heads,verify,offscreen,roundtrip|{
        if !matches!(phase,OrdinaryDualPhase::RolledBack) && !notes_live() {
            return Err("dual Notes original role vanished".into());
        }
        let fronts=heads.map(|h|Front{connector:h.connector,encoder:h.encoder,crtc:h.crtc,
            fb:h.fb,timing:(h.mode,h.position)});
        if matches!(phase,OrdinaryDualPhase::RestorePrepared(_)|OrdinaryDualPhase::Restored(_)) {
            let (prepared_at,deadline)=grant.ok_or("no actual accepted dual scoped PAM grant")?;
            let pair=notes.as_ref().ok_or("no original retained dual Notes identities")?;
            let desktop=std::array::from_fn(|i|Desktop{front:fronts[i],source_epoch:pair[i].3,generation});
            let black=black_pair.ok_or("no original held dual black receipt")?;
            verify()?;
            match phase {
                OrdinaryDualPhase::RestorePrepared(by) if by==deadline=>{
                    let visible=visible_pair.ok_or("no initial original dual images")?;
                    if replay_proof.is_some() {return Err("replayed dual restoration plan".into());}
                    replay_proof=DualRestoreEvidence::plan(lease,visible,black,desktop,prepared_at,deadline);
                    if replay_proof.is_none() {return Err("fresh paired dual restoration planning rejected".into());}
                    return Ok(None);
                }
                OrdinaryDualPhase::Restored(by) if by==deadline=>{
                    let plan=replay_proof.as_mut().ok_or("no fresh dual restoration plan")?;
                    let now=Instant::now();
                    if !(0..2).all(|i|plan.record_readback(lease,now,black[i],desktop[i])) {
                        return Err("dual atomic replay received foreign or late readback".into());
                    }
                    let nonce=fresh_nonce(&replay_nonces)?;
                    if !plan.arm_pair_capture(lease,Instant::now(),fronts,nonce,&replay_nonces) {
                        return Err("dual replay optical challenge lacks both fresh front receipts".into());
                    }
                    let echo=challenge("restored",heads,nonce,deadline,verify)?;
                    pump(state,display,events,Duration::ZERO,true,verify)?;
                    if !plan.observe_pair(lease,Instant::now(),fronts,echo) {
                        return Err("incorrect or expired original paired restored optics".into());
                    }
                    replay_nonces.push(echo);
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_OPTICAL_REMAINING_MS={}",
                        deadline.saturating_duration_since(Instant::now()).as_millis());
                    if replay_mode == ReplayMode::Fault {
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_FAULT_VISIBLE_INPUT_ARMED=true");
                        std::io::stdout().flush()?;
                        let end=Instant::now()+Duration::from_secs(2);
                        while state.blocked_keys!=4 || state.blocked_buttons!=4 {
                            if Instant::now()>=end || state.blocked_keys>4 || state.blocked_buttons>4 {
                                return Err("dual replay did not block both real USB input pairs".into());
                            }
                            pump(state,display,events,Duration::from_millis(12),true,verify)?;
                        }
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_FAULT_VISIBLE_INPUT_DROPPED=2,2 forwarded=0,0");
                        let expected=fresh_nonce(&replay_nonces)?;
                        verify()?;
                        let channel=EchoChannel::open_private()?;
                        for h in heads {
                            println!("MELANIA_NATIVE_ORDINARY_DUAL_HEAD phase=post-present-canary index={} connector={} encoder={} crtc={} old_fb={} fb={} size={}x{}",
                                h.head,h.connector,h.encoder,h.crtc,h.previous_fb,h.fb,h.mode.size().0,h.mode.size().1);
                        }
                        let tag=expected.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_AWAITING phase=post-present-canary nonce={tag}");
                        std::io::stdout().flush()?;
                        match channel.receive(expected,Instant::now()+Duration::from_secs(2)) {
                            Err(EchoError::Mismatch)=>{
                                verify()?;
                                println!("MELANIA_NATIVE_ORDINARY_DUAL_FAULT_STALE_ECHO_REJECTED=true");
                                return Err(Box::new(ObservedInjectedReplay));
                            }
                            Err(error)=>return Err(error.into()),
                            Ok(_)=>return Err("negative fault canary did not send stale optical evidence".into()),
                        }
                    } else if replay_mode == ReplayMode::ScopedInput {
                        let target=pair[0].0.wl_surface();
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_SCOPED_TARGET_HEAD=0");
                        std::io::stdout().flush()?;
                        // The shared diagnostic helper sends only the necessary
                        // pointer/key events to this surface. The real general
                        // lock gate never opens, and its focus is always revoked.
                        probe_qemu_ordinary_restored_notes_input(state,display,events,target,lease,&notes_live,verify)?;
                        pump(state,display,events,Duration::ZERO,true,verify)?;
                        if state.ordinary_notes_input.is_some() || state.focused.is_some() ||
                            !state.lock_input.input_blocked() || state.blocked_keys!=2 || state.blocked_buttons!=2 {
                            return Err("dual scoped probe did not revoke all input routing".into());
                        }
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_SCOPED_TARGET_FOCUS_REVOKED=true");
                        let bounded=fresh_nonce(&replay_nonces)?;
                        challenge("scoped-input",heads,bounded,Instant::now()+Duration::from_secs(5),verify)?;
                        replay_nonces.push(bounded);
                    }
                    state.ordinary_dual_replay_unmap=Some((pair[1].0.wl_surface().clone(),false));
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_ALLOW_EXACT_UNMAP=true");
                    std::io::stdout().flush()?;
                    let end=Instant::now()+Duration::from_secs(3);
                    while !state.ordinary_dual_replay_unmap.as_ref().is_some_and(|(_,seen)|*seen) {
                        if Instant::now()>=end {return Err("original second Notes did not unmap".into());}
                        pump(state,display,events,Duration::from_millis(12),true,verify)?;
                    }
                    state.ordinary_dual_replay_unmap=None;
                    if state.blocked_keys!=2||state.blocked_buttons!=2 {return Err("unplanned input during dual replay".into());}
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_EXACT_UNMAP=true");
                    return Ok(None);
                }
                _=>return Err("foreign or unordered dual PAM restore phase".into()),
            }
        }
        if phase==OrdinaryDualPhase::RolledBack {
            state.ordinary_dual_replay_unmap=None;
            let nonce=fresh_nonce(&replay_nonces)?;
            challenge("rollback",heads,nonce,Instant::now()+Duration::from_secs(5),verify)?;
            verify()?;
            return Ok(None);
        }
        if phase==OrdinaryDualPhase::Visible {
            if proof.is_some() {return Err("duplicate dual visible phase".into());}
            let nonce=fresh_nonce(&[])?;
            let cold=wire.is_none();
            // Separate clocks: this disposable pre-lock picture must still
            // complete within its original bounded preflight. The actual
            // lock's eight seconds only begin after the expected wire request.
            const DESKTOP_WITNESS_BUDGET:Duration=Duration::from_secs(8);
            let visible_by=wire.as_ref().map(|t|t.5)
                .unwrap_or_else(||arranging+DESKTOP_WITNESS_BUDGET);
            if cold {
                let ready=Instant::now();
                println!("MELANIA_NATIVE_ORDINARY_DUAL_PRELOCK_FENCE_READY elapsed_ms={} remaining_ms={} primary_fb={} secondary_fb={}",
                    ready.duration_since(arranging).as_millis(),visible_by.saturating_duration_since(ready).as_millis(),
                    heads[0].fb,heads[1].fb);
            }
            let visible_sent=prompt_requested.then(Instant::now);
            let visible_echo=challenge("visible",heads,nonce,visible_by,verify);
            if let (Some(visible_sent),Some((_,_,_,_,requested,_)))=(visible_sent,wire.as_ref()) {
                println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=visible-echo request_ms={} challenge_ms={} accepted={}",
                    requested.elapsed().as_millis(),visible_sent.elapsed().as_millis(),visible_echo.is_ok());
            }
            if let Err(error)=visible_echo {
                if cold {
                    let failed=Instant::now();
                    eprintln!("MELANIA_NATIVE_ORDINARY_DUAL_PRELOCK_WITNESS_FAILED elapsed_ms={} remaining_ms={} expired={} reason={error}",
                        failed.duration_since(arranging).as_millis(),visible_by.saturating_duration_since(failed).as_millis(),
                        failed>=visible_by);
                }
                return Err(error);
            }
            pump(state,display,events,Duration::ZERO,!cold,verify)?;
            if let Some(slots)=state.ordinary_dual_notes.as_mut() {
                for (index,slot) in slots.iter_mut().enumerate() {
                    let (buffer,callback)=slot.frame.take().ok_or("missing original dual Notes callback")?;
                    buffer.release();
                    callback.done(0);
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_NOTES_FRONT_PRESENTED={index}");
                }
                display.flush_clients()?;
            }
            if let Some((listener,handle))=desktop_admission.take() {
                if state.lock_wire_requested_at.is_some() {
                    return Err("trusted locker arrived before original dual desktop optics".into());
                }
                let armed=Instant::now();
                println!("MELANIA_NATIVE_ORDINARY_DUAL_NOTES_READY_FOR_LOCK_MS={}",armed.duration_since(arranging).as_millis());
                std::io::stdout().flush()?;
                let end=armed+Duration::from_secs(5);
                while !state.lock_wire_optical_commit {
                    if Instant::now()>=end {return Err("trusted locker did not configure after dual Notes readiness".into());}
                    accept_prepared_lock_peer(listener,handle,trusted_pid)?;
                    pump(state,display,events,Duration::from_millis(12),false,verify)?;
                }
                let exact=capture_locker(state)?;
                if exact.4<armed {return Err("dual request preceded desktop readiness".into());}
                println!("MELANIA_NATIVE_ORDINARY_DUAL_WIRE_AFTER_NOTES_MS={}",exact.4.duration_since(armed).as_millis());
                wire=Some(exact);
            }
            let (_,peer,_,_,requested,_)=wire.as_ref().ok_or("missing trusted dual locker after preparation")?;
            proof=OrdinaryLock::begin(lease,peer.clone(),&fronts,*requested);
            pre_nonce=Some(nonce);
            visible_pair=Some(fronts);
            return Ok(None);
        }
        let gate=proof.as_mut().ok_or("missing complete dual visible proof")?;
        let (lock,peer,watched,role,requested,deadline)=wire.as_ref().ok_or("missing exact black locker")?;
        let now=Instant::now();
        if prompt_requested {
            println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=both-black-ready request_ms={}",
                now.duration_since(*requested).as_millis());
        }
        if now>=*deadline {
            return Err(format!("dual both-head black receipt exhausted the unchanged request deadline ({}ms)",
                now.duration_since(*requested).as_millis()).into());
        }
        println!("MELANIA_NATIVE_ORDINARY_DUAL_BLACK_REQUEST_REMAINING_MS={}",deadline.duration_since(now).as_millis());
        for i in 0..2 {
            if !gate.record_black(lease,now,heads[i].previous_fb,fronts[i]) {
                return Err(format!("black receipt did not replace exact visible head index={} connector={} encoder={} crtc={} old_fb={} fb={}",
                    i,heads[i].connector,heads[i].encoder,heads[i].crtc,heads[i].previous_fb,heads[i].fb).into());
            }
        }
        let prev=pre_nonce.ok_or("no dual prior challenge")?;
        let nonce=fresh_nonce(&[prev])?;
        if !gate.arm_capture(lease,Instant::now(),&fronts,nonce) {
            return Err("ordinary dual requires complete current coverage".into());
        }
        let ack=challenge("black",heads,nonce,*deadline,verify)?;
        pump(state,display,events,Duration::ZERO,true,verify)?;
        if watched.load(Ordering::Acquire) || !lock.is_alive() || !role.is_alive() ||
            !role.client().is_some_and(|owner|owner.id()==*peer) {
            return Err("dual locker died before kernel and host verification".into());
        }
        let locker=state.lock_wire_pending.take().ok_or("dual locker vanished")?;
        if !gate.confirm(lease,Instant::now(),peer,&fronts,ack,||{
            if state.lock_input.confirm_outputs_covered(true,true) {
                locker.lock();
                published.set(true);
            }
        }) || !published.get() {return Err("dual proof rejected LOCKED".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_PUBLISHED=true");
        display.flush_clients()?;
        let end=Instant::now()+Duration::from_secs(5);
        while !watched.load(Ordering::Acquire) {
            if Instant::now()>=end {return Err("dual locker did not close exact connection".into());}
            pump(state,display,events,Duration::from_millis(12),true,verify)?;
        }
        pump(state,display,events,Duration::ZERO,true,verify)?;
        if lock.is_alive() || !gate.locker_died(lease,peer,&fronts) ||
            !gate.post_death_coverage(lease,&fronts) {return Err("dual role-death mismatch".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_EXACT_DISCONNECT=true");
        let post=fresh_nonce(&[prev,nonce])?;
        challenge("dead",heads,post,Instant::now()+Duration::from_secs(5),verify)?;
        pump(state,display,events,Duration::ZERO,true,verify)?;
        if state.blocked_keys!=0 || state.blocked_buttons!=0 {return Err("unplanned dual input".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_INPUT_ARMED=true");
        std::io::stdout().flush()?;
        let end=Instant::now()+Duration::from_secs(5);
        while state.blocked_keys!=2 || state.blocked_buttons!=2 {
            if Instant::now()>=end || state.blocked_keys>2 || state.blocked_buttons>2 {
                return Err("did not block exactly 2+2 real dual input events".into());
            }
            pump(state,display,events,Duration::from_millis(12),true,verify)?;
        }
        println!("MELANIA_NATIVE_ORDINARY_DUAL_INPUT_DROPPED=2,2 forwarded=0,0");
        let after=fresh_nonce(&[prev,nonce,post])?;
        challenge("input",heads,after,Instant::now()+Duration::from_secs(5),verify)?;
        pump(state,display,events,Duration::ZERO,true,verify)?;
        if !gate.post_death_coverage(lease,&fronts) {return Err("dual black lost after input".into());}
        let mut combined_history=None;
        if preprompt {
            let begin=Instant::now();
            let by=begin.checked_add(Duration::from_secs(3)).ok_or("preprompt deadline overflow")?;
            let preprompt_nonce=fresh_nonce(&[prev,nonce,post,after])?;
            if !gate.post_death_coverage_for(lease,peer,&fronts) || !watched.load(Ordering::Acquire) ||
                lock.is_alive() || !state.lock_input.input_blocked() ||
                state.blocked_keys!=2 || state.blocked_buttons!=2 {
                return Err("preprompt lost held-black scope before challenge".into());
            }
            let live=if combined {
                let sources=notes.as_ref().ok_or("combined neutral/PAM lost the actual original Notes")?;
                Some(Current{lease,peer,owner:uid,black:fronts,scenes:[sources[0].3,sources[1].3]})
            } else {None};
            let mut join=if let Some(current)=live {
                Some(neutral_positive::PromptJoin::bind(
                    positive.take().ok_or("combined neutral/PAM selection already consumed")?,
                    gate,current,[prev,nonce,post,after],begin)
                    .ok_or("combined neutral/PAM missing exact post-lock source proof")?)
            } else {None};
            let preprompt_echo=challenge("preprompt",heads,preprompt_nonce,by,verify)?;
            pump(state,display,events,Duration::ZERO,true,verify)?;
            if Instant::now()>=by || !gate.post_death_coverage_for(lease,peer,&fronts) ||
                !watched.load(Ordering::Acquire) || lock.is_alive() ||
                !state.lock_input.input_blocked() || state.blocked_keys!=2 || state.blocked_buttons!=2 {
                return Err("preprompt lost held-black scope after challenge".into());
            }
            if let (Some(proof),Some(current))=(join.as_mut(),live) {
                if !proof.record(&current,neutral_positive::Phase::Preprompt,fronts,
                    preprompt_echo,Instant::now(),by) {
                    return Err("combined neutral/PAM refused its preprompt evidence".into());
                }
            }
            // Not a KMS or allocator grant. Both old black BOs remain owned.
            println!("MELANIA_NATIVE_ORDINARY_DUAL_PREPROMPT_HELD_BLACK_PREPARE_ONLY=true");
            if roundtrip_requested {
                let execute=roundtrip.ok_or("no current KMS owner for strict black roundtrip")?;
                let mut history=vec![prev,nonce,post,after,preprompt_nonce];
                let content=if combined {ProtectedRoundtripContent::NeutralPromptForScopedReplay}
                    else if prompt_requested {ProtectedRoundtripContent::NeutralPrompt}
                    else {ProtectedRoundtripContent::Black};
                execute(content,&mut |phase,actual,sequences,deadline,verify_current| {
                    let step=match phase {
                        BlackRoundtripPhase::Replacement if !prompt_requested => "replacement-black",
                        BlackRoundtripPhase::Prompt if prompt_requested => "protected-prompt",
                        BlackRoundtripPhase::Replacement | BlackRoundtripPhase::Prompt =>
                            return Err("foreign private protected content phase".into()),
                        BlackRoundtripPhase::Original=>"original-black",
                    };
                    pump(state,display,events,Duration::ZERO,true,verify_current)?;
                    if lock.is_alive() || !watched.load(Ordering::Acquire) ||
                        !gate.post_death_coverage_for(lease,peer,&fronts) ||
                        state.blocked_keys!=2 || state.blocked_buttons!=2 {
                        return Err("strict black observation lost original locked peer or lease".into());
                    }
                    for (h,sequence) in actual.iter().zip(sequences) {
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_ROUNDTRIP_EVENT phase={step} index={} crtc={} sequence={sequence}",h.head,h.crtc);
                    }
                    let next=fresh_nonce(&history)?;
                    let echo=challenge(step,actual,next,deadline,verify_current)?;
                    history.push(echo);
                    pump(state,display,events,Duration::ZERO,true,verify_current)?;
                    if Instant::now()>=deadline || !gate.post_death_coverage_for(lease,peer,&fronts) ||
                        state.blocked_keys!=2 || state.blocked_buttons!=2 {
                        return Err("strict black observation expired or lost blocked input".into());
                    }
                    if let (Some(proof),Some(current))=(join.as_mut(),live) {
                        let phase=match phase {
                            BlackRoundtripPhase::Prompt=>neutral_positive::Phase::Prompt,
                            BlackRoundtripPhase::Original=>neutral_positive::Phase::OriginalBlack,
                            _=>return Err("foreign combined neutral/PAM proof phase".into()),
                        };
                        let readback=actual.map(|h|Front{connector:h.connector,encoder:h.encoder,
                            crtc:h.crtc,fb:h.fb,timing:(h.mode,h.position)});
                        if !proof.record(&current,phase,readback,echo,Instant::now(),deadline) {
                            return Err("combined neutral/PAM rejected actual optical phase".into());
                        }
                    }
                    Ok(())
                })?;
                pump(state,display,events,Duration::ZERO,true,verify)?;
                if let (Some(proof),Some(current))=(join.take(),live) {
                    combined_history=Some(proof.handoff(&current,Instant::now())
                        .ok_or("combined neutral/PAM refused exact original black return")?);
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_POSITIVE_NEUTRAL_HANDOFF=true");
                }
                if prompt_requested {
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_PROMPT_RETURNED_EXACT_BLACK=true");
                } else {
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_ROUNDTRIP_RETURNED_EXACT=true");
                }
                if denial {
                    let until=Instant::now().checked_add(Duration::from_secs(8)).ok_or("denial clock overflow")?;
                    let exact=|state:&BridgeState| !lock.is_alive() && watched.load(Ordering::Acquire) &&
                        gate.post_death_coverage_for(lease,peer,&fronts) && state.lock_input.input_blocked();
                    run_denial_witness(until,|| {
                        pump(state,display,events,Duration::from_millis(12),true,verify)?;
                        if !exact(state) || state.blocked_keys!=2 || state.blocked_buttons!=2 {
                            return Err("PAM denial lost exact original black or got unarmed input".into());
                        }
                        Ok(())
                    })?;
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_DENIAL_EXACT_PAM_AUTH_ERR=true");
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_DENIAL_INPUT_ARMED=true");
                    std::io::stdout().flush()?;
                    while state.blocked_keys!=4 || state.blocked_buttons!=4 {
                        if Instant::now()>=until || !exact(state) || state.blocked_keys>4 || state.blocked_buttons>4 {
                            return Err("post-denial input did not remain closed".into());
                        }
                        pump(state,display,events,Duration::from_millis(12),true,verify)?;
                    }
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_DENIAL_INPUT_DROPPED=2,2 forwarded=0,0");
                    let next=fresh_nonce(&history)?;
                    challenge("denied-black",heads,next,until,verify)?;
                    pump(state,display,events,Duration::ZERO,true,verify)?;
                    if Instant::now()>=until || !exact(state) || state.blocked_keys!=4 || state.blocked_buttons!=4 {
                        return Err("post-denial final exact black or input changed".into());
                    }
                }
            } else if offscreen_requested {
                let started=Instant::now();
                let prepare_by=started.checked_add(Duration::from_secs(2)).ok_or("offscreen deadline overflow")?;
                let prepare=offscreen.ok_or("no current KMS owner for offscreen probe")?;
                prepare(prepare_by)?;
                pump(state,display,events,Duration::ZERO,true,verify)?;
                if Instant::now()>=prepare_by || !gate.post_death_coverage_for(lease,peer,&fronts) ||
                    !watched.load(Ordering::Acquire) || lock.is_alive() || !state.lock_input.input_blocked() ||
                    state.blocked_keys!=2 || state.blocked_buttons!=2 {
                    return Err("offscreen probe expired or lost held-black scope".into());
                }
                println!("MELANIA_NATIVE_ORDINARY_DUAL_PREPROMPT_OFFSCREEN_READY_DISCARDED=2 elapsed_ms={}",
                    started.elapsed().as_millis());
            }
        }
        if dual_pam {
            let sources=notes.as_ref().ok_or("dual PAM requires both original Notes surfaces")?;
            let current=Current{lease,peer,owner:uid,black:fronts,scenes:[sources[0].3,sources[1].3]};
            let mut plan=DualPamPlan::bind(gate,current).ok_or("dual PAM lost exact black, death, or owner proof")?;
            // No credential FD is read until the selected combined actor has
            // consumed the actual fresh original-black echo and the existing
            // PAM planner has checked the still-exact held scope independently.
            let mut history=if combined {
                combined_history.take().ok_or("combined PAM is missing its neutral-to-black proof")?
            } else {vec![prev,nonce,post,after]};
            let (poison,correct)=credentials()?;
            let wrong=Password::from_owned(vec![b'z';64].into_boxed_slice()).ok_or("missing dual denial canary")?;
            let mut supervisor=ScopedAuthSupervisor::default();
            for (phase,password) in [("pam-denied",wrong),("pam-poison",poison),("pam-staged",correct)] {
                let scope=plan.begin(&current,Instant::now()).ok_or("cannot open current dual PAM scope")?;
                supervisor.begin(scope,password)?;
                let mut hold=||->Result<(),Box<dyn Error>> {
                    pump(state,display,events,Duration::ZERO,true,verify)?;
                    if lock.is_alive() || !watched.load(Ordering::Acquire) ||
                        state.blocked_keys!=2 || state.blocked_buttons!=2 ||
                        !plan.scope_current(&current,scope,Instant::now()) {
                        return Err("dual PAM lost exact protected source/store/owner evidence".into());
                    }
                    Ok(())
                };
                let receipt=await_receipt(&mut supervisor,scope,&mut hold)?;
                hold()?;
                match phase {
                    "pam-denied" if receipt.is_none()=> {
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_PAM_DENIED_WITH_BOTH_BLACK=true");
                    }
                    "pam-poison"=> {
                        let revoked=receipt.ok_or("dual PAM poison credential was rejected unexpectedly")?;
                        let mut other=DualPamPlan::bind(gate,current).ok_or("cannot make independent dual scope")?;
                        let foreign=other.begin(&current,Instant::now()).ok_or("cannot make foreign dual scope")?;
                        if plan.scope_current(&current,foreign,Instant::now()) {
                            return Err("foreign dual PAM scope accepted".into());
                        }
                        supervisor.revoke();
                        plan.revoke_attempt();
                        if supervisor.consume(revoked,scope) || plan.scope_current(&current,scope,Instant::now()) {
                            return Err("revoked dual PAM receipt was accepted".into());
                        }
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_PAM_FOREIGN_AND_REVOKED_REJECTED=true");
                    }
                    "pam-staged"=> {
                        let allowed=receipt.ok_or("correct dual PAM credential was denied")?;
                        if !plan.scope_current(&current,scope,Instant::now()) || !supervisor.consume(allowed,scope) {
                            return Err("correct dual PAM result was not scoped to both original black heads".into());
                        }
                        // No compositor restore or input capability is produced here.
                        if replay {
                            let now=Instant::now();
                            grant=Some((now,now+Duration::from_secs(2)));
                        }
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_PAM_ACCEPTED_NO_RELEASE=true");
                    }
                    _=>return Err("wrong dual PAM credential was accepted".into()),
                }
                plan.revoke_attempt();
                let echo=fresh_nonce(&history)?;
                challenge(phase,heads,echo,Instant::now()+Duration::from_secs(5),verify)?;
                history.push(echo);
                pump(state,display,events,Duration::ZERO,true,verify)?;
                if !gate.post_death_coverage_for(lease,peer,&fronts) ||
                    state.blocked_keys!=2 || state.blocked_buttons!=2 {
                    return Err("dual PAM changed the current black fronts or protected input".into());
                }
            }
            if replay {
                replay_nonces=history;
                black_pair=Some(fronts);
                return Ok(Some(grant.ok_or("missing current bounded dual PAM stage")?.1));
            }
            println!("MELANIA_NATIVE_ORDINARY_DUAL_PAM_HELD_NO_RESTORE=true");
        }
        println!("MELANIA_NATIVE_SESSION_READY=false");
        println!("MELANIA_NATIVE_ORDINARY_DUAL_PASS=true");
        std::io::stdout().flush()?;
        Ok(None)
    })
}
