//! Dormant retained worker transport. No ordinary/event-loop caller until
//! its bridge supplies authenticated same-client wire observations and owns
//! terminal process quarantine on every armed error path.
use super::qemu_selected_rate_tagged::{self,CandidateDisposition,TaggedFronts,TaggedPhase};
use crate::native_mode_preview::{ModePreviewEpoch,MODE_CONFIRMATION_WINDOW,QemuSelectedKeep,QemuSelectedManualRestore};
use smithay::backend::drm::DrmDeviceFd;
use std::{error::Error,num::NonZeroU64,sync::mpsc::{Receiver,SyncSender,RecvTimeoutError},
    time::{Duration,Instant}};

const POLL:Duration=Duration::from_millis(5);
const PUBLICATION_RECEIPT_BOUND:Duration=Duration::from_secs(8);
const EXPIRED_CONTROL_MARGIN:Duration=Duration::from_secs(2);

#[allow(dead_code)]
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(crate) struct Scope {
    pub(crate) epoch:ModePreviewEpoch,
    pub(super) queue:NonZeroU64,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Leg {
    scope:Scope,
    cookie:NonZeroU64,
}

pub type PreviewFrameReceipt=crate::native_output_dispatch::MultiOutputFlipReceipt;

/// A non-authorizing witness connecting exactly one ordinary frame to a live
/// candidate. The bridge still has to verify its own role and output state.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct PreviewFrameWindow {
    leg:Leg,
    pub selected:drm::control::connector::Handle,
    pub deadline:Instant,
}

#[derive(Default)]
enum PreviewFramePhase {
    #[default] Idle,
    Offered(PreviewFrameWindow),
    Admitted(PreviewFrameWindow),
    Presented(PreviewFrameWindow),
    Closed,
}

#[allow(dead_code)]
pub(super) enum BridgeReceipt {
    /// Metadata publication is independently acknowledged; it is not proof
    /// that an original Wayland resource observed wl_output.done.
    MetadataPublished(Scope,NonZeroU64,Instant),
    OriginalClientObserved(Scope,NonZeroU64,Instant),
    FrameAdmitted(PreviewFrameWindow),
    FrameParked(PreviewFrameWindow),
    RestoreExpired(Scope,NonZeroU64),
    RestoreRequested(QemuSelectedManualRestore),
    KeepRequested(QemuSelectedKeep),
    RestoredMetadataPublished(Scope,NonZeroU64,Instant),
}

#[allow(dead_code)]
#[doc(hidden)]
pub struct RetainedLane {
    pub(crate) scope:Scope,
    pub(crate) start:Receiver<Scope>,
    pub(super) receipts:Receiver<BridgeReceipt>,
    pub(super) fronts:SyncSender<TaggedFronts>,
    frame_offer:SyncSender<PreviewFrameWindow>,
    frame_result:SyncSender<(PreviewFrameWindow,PreviewFrameReceipt)>,
    settled:SyncSender<(Scope,bool)>,
}

impl RetainedLane {
    pub(crate) fn report_dispatcher_rejoined(&self,kept:bool)->Result<(),&'static str>{
        self.settled.try_send((self.scope,kept)).map_err(|_|"retained controller lost final rejoin receipt")
    }
}

#[doc(hidden)]
pub struct RetainedBridgeControl {
    scope:Scope,
    start:SyncSender<Scope>,
    receipts:SyncSender<BridgeReceipt>,
    fronts:Receiver<TaggedFronts>,
    frame_offer:Receiver<PreviewFrameWindow>,
    frame_result:Receiver<(PreviewFrameWindow,PreviewFrameReceipt)>,
    frame_phase:PreviewFramePhase,
    settled:Receiver<(Scope,bool)>,
    owner:crate::qemu_retained_terminal_owner::RetainedTerminalOwner,
    stage:u8,
}

impl RetainedBridgeControl {
    pub fn new(epoch:ModePreviewEpoch)->Result<(Self,RetainedLane,
        crate::qemu_retained_terminal_owner::RetainedTerminalOwner),&'static str>{
        use std::sync::atomic::AtomicU64;
        static NEXT_QUEUE:AtomicU64=AtomicU64::new(1);
        if epoch.routing_revision==0 {return Err("retained controller lacks real routing context");}
        let queue=crate::native_presentation_guard::fresh_generation(&NEXT_QUEUE).ok_or("retained queue generation exhausted")?;
        let scope=Scope{epoch,queue};
        let owner=crate::qemu_retained_terminal_owner::RetainedTerminalOwner::new_disposable();
        let (start,worker_start)=std::sync::mpsc::sync_channel(1);
        let (receipts,worker_receipts)=std::sync::mpsc::sync_channel(1);
        let (worker_fronts,fronts)=std::sync::mpsc::sync_channel(1);
        let (worker_settled,settled)=std::sync::mpsc::sync_channel(1);
        let (worker_offer,frame_offer)=std::sync::mpsc::sync_channel(1);
        let (worker_result,frame_result)=std::sync::mpsc::sync_channel(1);
        Ok((Self{scope,start,receipts,fronts,frame_offer,frame_result,frame_phase:PreviewFramePhase::Idle,
                settled,owner:owner.clone(),stage:0},
            RetainedLane{scope,start:worker_start,receipts:worker_receipts,fronts:worker_fronts,
                frame_offer:worker_offer,frame_result:worker_result,settled:worker_settled},
            owner))
    }

    pub fn queue(&self)->NonZeroU64{self.scope.queue}
    pub fn epoch(&self)->ModePreviewEpoch{self.scope.epoch}

    fn phase(&self,stage:u8,current:Option<ModePreviewEpoch>)->Result<(),&'static str>{
        if self.stage!=stage || current!=Some(self.scope.epoch) || self.owner.verify_live().is_err() {
            return Err("retained controller phase or live seat is no longer exact");
        }
        Ok(())
    }

    pub fn start(&mut self,current:Option<ModePreviewEpoch>)->Result<(),&'static str>{
        self.phase(0,current)?;
        self.start.try_send(self.scope).map_err(|_|"retained worker could not take the unique grant")?;
        self.stage=1;
        Ok(())
    }

    pub fn take_fronts(&mut self,wanted:TaggedPhase,current:Option<ModePreviewEpoch>)
        ->Result<Option<TaggedFronts>,&'static str>{
        use std::sync::mpsc::TryRecvError;
        self.phase(match wanted {TaggedPhase::Candidate=>1,TaggedPhase::Restored=>5},current)?;
        match self.fronts.try_recv() {
            Ok(fronts) if fronts.phase==wanted=>{self.stage+=1;Ok(Some(fronts))},
            Ok(_)=>Err("retained worker reported the wrong leg"),
            Err(TryRecvError::Empty)=>Ok(None),
            Err(TryRecvError::Disconnected)=>Err("retained worker disappeared before its real leg receipt"),
        }
    }

    fn send(&mut self,phase:u8,current:Option<ModePreviewEpoch>,receipt:BridgeReceipt)->Result<(),&'static str>{
        self.phase(phase,current)?;
        self.receipts.try_send(receipt).map_err(|_|"retained worker lost its exact phase receipt")?;
        self.stage+=1;
        Ok(())
    }
    pub fn candidate_metadata(&mut self,current:Option<ModePreviewEpoch>,cookie:NonZeroU64,shown:Instant)->Result<(),&'static str>{
        self.send(2,current,BridgeReceipt::MetadataPublished(self.scope,cookie,shown))
    }
    pub fn original_client_observed(&mut self,current:Option<ModePreviewEpoch>,cookie:NonZeroU64,seen:Instant)->Result<(),&'static str>{
        self.send(3,current,BridgeReceipt::OriginalClientObserved(self.scope,cookie,seen))
    }
    pub fn take_frame_offer(&mut self,current:Option<ModePreviewEpoch>,cookie:NonZeroU64,
        selected:drm::control::connector::Handle,deadline:Instant)->Result<Option<PreviewFrameWindow>,&'static str>{
        use std::sync::mpsc::TryRecvError;
        self.phase(4,current)?;
        if !matches!(self.frame_phase,PreviewFramePhase::Idle) {return Err("duplicate preview frame offer");}
        match self.frame_offer.try_recv(){
            Ok(window) if window.leg==(Leg{scope:self.scope,cookie}) && window.selected==selected &&
                window.deadline==deadline && Instant::now()<deadline=>{
                self.frame_phase=PreviewFramePhase::Offered(window);
                Ok(Some(window))
            }
            Err(TryRecvError::Empty)=>Ok(None),
            _=>Err("preview frame offer was foreign, expired, or closed"),
        }
    }
    pub fn admit_frame(&mut self,current:Option<ModePreviewEpoch>,window:PreviewFrameWindow)->Result<(),&'static str>{
        self.phase(4,current)?;
        if !matches!(self.frame_phase,PreviewFramePhase::Offered(expected) if expected==window) ||
            Instant::now()>=window.deadline {return Err("preview frame admission did not match a live offer");}
        self.receipts.try_send(BridgeReceipt::FrameAdmitted(window)).map_err(|_|"preview frame admission queue lost")?;
        self.frame_phase=PreviewFramePhase::Admitted(window);
        Ok(())
    }
    pub fn take_frame_receipt(&mut self,current:Option<ModePreviewEpoch>,window:PreviewFrameWindow)
        ->Result<Option<PreviewFrameReceipt>,&'static str>{
        use std::sync::mpsc::TryRecvError;
        self.phase(4,current)?;
        if !matches!(self.frame_phase,PreviewFramePhase::Admitted(expected) if expected==window) ||
            Instant::now()>=window.deadline {return Err("preview frame receipt did not match a live admission");}
        match self.frame_result.try_recv(){
            Ok((actual,receipt)) if actual==window && receipt.connector==window.selected=>{
                self.frame_phase=PreviewFramePhase::Presented(window);
                Ok(Some(receipt))
            }
            Err(TryRecvError::Empty)=>Ok(None),
            _=>Err("preview frame result was foreign or closed"),
        }
    }
    pub fn confirm_frame_parked(&mut self,current:Option<ModePreviewEpoch>,window:PreviewFrameWindow)
        ->Result<(),&'static str>{
        self.phase(4,current)?;
        if !matches!(self.frame_phase,PreviewFramePhase::Presented(expected) if expected==window) ||
            Instant::now()>=window.deadline {return Err("preview frame producer park did not match settled frame");}
        self.receipts.try_send(BridgeReceipt::FrameParked(window)).map_err(|_|"preview frame final park queue lost")?;
        self.frame_phase=PreviewFramePhase::Closed;
        Ok(())
    }
    pub fn authorized_expiry(&mut self,current:Option<ModePreviewEpoch>,cookie:NonZeroU64)->Result<(),&'static str>{
        if !matches!(self.frame_phase,PreviewFramePhase::Idle|PreviewFramePhase::Closed) {
            return Err("preview reverse before the ordinary frame producers were parked");
        }
        self.send(4,current,BridgeReceipt::RestoreExpired(self.scope,cookie))
    }
    pub fn authorized_manual_restore(&mut self,current:Option<ModePreviewEpoch>,
        request:QemuSelectedManualRestore)->Result<(),&'static str>{
        if !matches!(self.frame_phase,PreviewFramePhase::Idle) ||
            request.epoch!=self.scope.epoch || request.queue!=self.scope.queue {
            return Err("retained manual reverse belongs to a different candidate queue");
        }
        self.send(4,current,BridgeReceipt::RestoreRequested(request))
    }
    pub fn authorized_keep(&mut self,current:Option<ModePreviewEpoch>,
        request:QemuSelectedKeep)->Result<(),&'static str>{
        if !matches!(self.frame_phase,PreviewFramePhase::Idle) ||
            request.epoch!=self.scope.epoch || request.queue!=self.scope.queue {
            return Err("retained Keep belongs to a different candidate queue");
        }
        self.send(4,current,BridgeReceipt::KeepRequested(request))
    }
    pub fn kept(&mut self,current:Option<ModePreviewEpoch>)->Result<bool,&'static str>{
        self.take_settlement(5,current,true)
    }
    pub fn restored_metadata(&mut self,current:Option<ModePreviewEpoch>,cookie:NonZeroU64,shown:Instant)->Result<(),&'static str>{
        self.send(6,current,BridgeReceipt::RestoredMetadataPublished(self.scope,cookie,shown))
    }
    pub fn rejoined(&mut self,current:Option<ModePreviewEpoch>)->Result<bool,&'static str>{
        self.take_settlement(7,current,false)
    }
    fn take_settlement(&mut self,phase:u8,current:Option<ModePreviewEpoch>,kept:bool)->Result<bool,&'static str>{
        use std::sync::mpsc::TryRecvError;
        self.phase(phase,current)?;
        match self.settled.try_recv() {
            Ok((scope,adopted)) if scope==self.scope && adopted==kept &&
                !self.owner.uncertainty().load(std::sync::atomic::Ordering::Acquire)=>{
                self.stage=8;
                Ok(true)
            }
            Err(TryRecvError::Empty)=>Ok(false),
            _=>Err("retained worker failed to settle the exact candidate decision"),
        }
    }
    pub fn abort(&self){
        self.owner.revoke();
        self.owner.terminate_if_unsettled();
    }
}

impl Drop for RetainedBridgeControl {
    fn drop(&mut self){if self.stage!=8 {self.abort();}}
}

fn read_until(
    receipts:&Receiver<BridgeReceipt>,limit:Instant, mut check:impl FnMut()->Result<(),Box<dyn Error>>,
)->Result<BridgeReceipt,Box<dyn Error>>{
    loop {
        check()?;
        let remain=limit.checked_duration_since(Instant::now())
            .filter(|t|!t.is_zero()).ok_or("selected retained transport receipt expired")?;
        match receipts.recv_timeout(remain.min(POLL)) {
            Ok(receipt)=>{
                check()?;
                if Instant::now()>=limit {return Err("selected retained receipt arrived after bound".into());}
                return Ok(receipt);
            }
            Err(RecvTimeoutError::Disconnected)=>return Err("selected retained bridge disconnected".into()),
            Err(RecvTimeoutError::Timeout)=>{},
        }
    }
}

fn metadata_deadline(leg:Leg,event_time:Instant,now:Instant,receipt:BridgeReceipt)
    ->Result<Instant,&'static str>{
    match receipt {
        BridgeReceipt::MetadataPublished(scope,cookie,shown)
            if Leg{scope,cookie}==leg && event_time<=shown && shown<=now =>
            shown.checked_add(MODE_CONFIRMATION_WINDOW).ok_or("selected expiry clock overflow"),
        _=>Err("selected retained candidate publication receipt is stale or mismatched"),
    }
}

fn authorized_reverse(leg:Leg,witnessed:Instant,expiry:Instant,now:Instant,receipt:BridgeReceipt)
    ->Result<(),&'static str>{
    match receipt {
        BridgeReceipt::RestoreExpired(scope,cookie) if Leg{scope,cookie}==leg && now>=expiry=>Ok(()),
        BridgeReceipt::RestoreRequested(request) if request.epoch==leg.scope.epoch &&
            request.queue==leg.scope.queue && request.cookie==leg.cookie &&
            witnessed<=request.received && request.received<expiry && request.received<=now=>Ok(()),
        _=>Err("selected retained restore request is wrong or precedes confirmation expiry"),
    }
}

fn accepted_keep(leg:Leg,witnessed:Instant,deadline:Instant,now:Instant,request:&QemuSelectedKeep)->bool {
    request.epoch==leg.scope.epoch && request.queue==leg.scope.queue && request.cookie==leg.cookie &&
        witnessed<=request.received && request.received<deadline && request.received<=now
}

/// Actual backend with the existing raw tagged MODE_ID writer. The diagnostic
/// caller must have granted the worker exclusive DRM events and parked both
/// producers, supplied a live seat/device guard and empty-input check, and
/// arranged terminal quarantine if `attempted` is armed on error. This
/// transport intentionally cannot catch such an error and retry/restore.
#[allow(dead_code)]
pub(crate) fn exercise_retained(
    card:&DrmDeviceFd,owner:&crate::qemu_retained_terminal_owner::RetainedTerminalOwner,lane:&RetainedLane,
    mut guard:impl FnMut()->Result<(),String>,mut exclusive_inputs:impl FnMut()->Result<(),Box<dyn Error>>,
    presenter:&mut crate::native_output_dispatch::NativeMultiOutputFlips<'_,DrmDeviceFd>,
    fresh_client_frame:bool,
    mut paint_candidate:impl FnMut(&mut crate::native_output_dispatch::NativeMultiOutputFlips<'_,DrmDeviceFd>,
        &mut dyn FnMut()->Result<(),String>,Instant,Option<PreviewFrameWindow>)
        ->Result<Option<PreviewFrameReceipt>,Box<dyn Error>>,
)->Result<bool,Box<dyn Error>>{
    if lane.scope.epoch.routing_revision==0 {return Err("selected retained scope lacks pinned routing".into());}
    let mut candidate_cookie=None;
    exclusive_inputs()?;
    let attempted=owner.uncertainty();
    // The *same* cage must already guard the outer libseat/GBM ownership.
    // In addition guard the inner callback/transport before any caller
    // could translate a fatal unsettled result into ordinary cleanup.
    let _terminal=owner.before_worker_cleanup();
    let result=qemu_selected_rate_tagged::exercise_classified(card,&attempted,||{
        owner.verify_live()?;
        guard()
    },Some(&mut *presenter),Some((lane.scope.epoch,lane.scope.queue)),Some(&mut |fronts,guard,presenter|{
        let (_crtc,cookie,submitted,event_time)=fronts.event.identity();
        let phase=fronts.phase;
        let selected=fronts.selected;
        let leg=Leg{scope:lane.scope,cookie};
        let mut next=|until|read_until(&lane.receipts,until,||{guard()?;exclusive_inputs()});
        match phase {
            TaggedPhase::Candidate=>{
                if candidate_cookie.replace(cookie).is_some() {return Err("duplicate selected candidate".into());}
                lane.fronts.try_send(fronts).map_err(|_|"selected retained candidate observation not delivered")?;
                let publication=next(submitted+PUBLICATION_RECEIPT_BOUND)?;
                let deadline=metadata_deadline(leg,event_time,Instant::now(),publication)?;
                let witnessed=match next(deadline)? {
                    BridgeReceipt::OriginalClientObserved(scope,observed,when)
                        if Leg{scope,cookie:observed}==leg &&
                            deadline-MODE_CONFIRMATION_WINDOW<=when && when<=Instant::now()=>when,
                    _=>return Err("selected retained original Wayland witness absent or mismatched".into()),
                };
                // Give the existing initial candidate readback its own
                // acquisition interval. The test paints only inside the
                // original confirmation window, never extending its timer.
                let ready_at=deadline-MODE_CONFIRMATION_WINDOW+Duration::from_secs(10);
                drop(next);
                while Instant::now()<ready_at {
                    guard()?;
                    exclusive_inputs()?;
                    std::thread::sleep(POLL);
                }
                if Instant::now()>=deadline {return Err("candidate repaint missed the real preview window".into());}
                let fresh=if fresh_client_frame {
                    exclusive_inputs()?;
                    let window=PreviewFrameWindow{leg,selected,deadline};
                    lane.frame_offer.try_send(window)?;
                    let limit=(Instant::now()+PUBLICATION_RECEIPT_BOUND).min(deadline);
                    // The exact bridge can place the admitted buffer in the
                    // ordinary stream just after sending FrameAdmitted.
                    match read_until(&lane.receipts,limit,||{guard()?;Ok(())})? {
                        BridgeReceipt::FrameAdmitted(actual) if actual==window=>{},
                        _=>return Err("selected client frame lacked the exact admission".into()),
                    }
                    let receipt=paint_candidate(presenter,guard,limit,Some(window))?
                        .ok_or("admitted client produced no real selected CRTC receipt")?;
                    if receipt.connector!=selected {return Err("preview client reached a foreign output".into());}
                    lane.frame_result.try_send((window,receipt))?;
                    match read_until(&lane.receipts,limit,||{guard()?;exclusive_inputs()})? {
                        BridgeReceipt::FrameParked(actual) if actual==window=>{},
                        _=>return Err("preview client producer did not repark".into()),
                    }
                    Some(receipt)
                } else {
                    if paint_candidate(presenter,guard,deadline,None)?.is_some() {
                        return Err("parked scene unexpectedly advanced a client front".into());
                    }
                    None
                };
                guard()?;
                exclusive_inputs()?;
                if Instant::now()>=deadline {return Err("candidate repaint ran past expiry".into());}
                let decision=read_until(&lane.receipts,deadline+EXPIRED_CONTROL_MARGIN,||{guard()?;exclusive_inputs()})?;
                let now=Instant::now();
                match decision {
                    BridgeReceipt::KeepRequested(request) if fresh.is_none() && accepted_keep(leg,witnessed,deadline,now,&request)=>{
                        if !matches!(lane.receipts.try_recv(),Err(std::sync::mpsc::TryRecvError::Empty)) {
                            return Err("retained Keep found a trailing or disconnected control queue".into());
                        }
                        return Ok(CandidateDisposition::Keep);
                    },
                    other=>authorized_reverse(leg,witnessed,deadline,now,other)?,
                }
                if let Some(receipt)=fresh {
                    return Ok(CandidateDisposition::ReverseAfterFrame{generation:receipt.generation,receipt});
                }
            }
            TaggedPhase::Restored=>{
                if candidate_cookie.is_none_or(|old|cookie<=old) {
                    return Err("selected retained reverse lost the forward cookie identity".into());
                }
                lane.fronts.try_send(fronts).map_err(|_|"selected retained restore observation not delivered")?;
                match next(submitted+PUBLICATION_RECEIPT_BOUND)? {
                    BridgeReceipt::RestoredMetadataPublished(scope,observed,when)
                        if Leg{scope,cookie:observed}==leg && event_time<=when && when<=Instant::now()=>{},
                    _=>return Err("selected retained restore publication receipt is mismatched".into()),
                }
                if !matches!(lane.receipts.try_recv(),Err(std::sync::mpsc::TryRecvError::Empty)) {
                    return Err("selected retained restore found a trailing or disconnected control queue".into());
                }
            }
        }
        Ok(CandidateDisposition::Reverse)
    })).map_err(|error|{
        // Keep the terminal fence; expose only this disposable graphics
        // operation's failure before the fence can retire the guest.
        eprintln!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_WORKER_FAILED={error}");
        error
    })?;
    let kept=result.is_some();
    if let Some(proof)=result {
        owner.verify_live()?;
        guard()?;
        exclusive_inputs()?;
        // The leg adapter already adopted only the target timing before
        // publishing. Confirm the ledger and all actual fronts again on Keep.
        let (live,modes)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        crate::native_output_topology::verify_unchanged_scanout_epoch(&proof.routes,&proof.target,&live,&modes)?;
        if !presenter.verify_quiescent_topology()? ||
            presenter.active_output_modes()?.get(u32::from(proof.selected)).is_none() {
            return Err("retained Keep lost the presenter-adopted timing".into());
        }
        println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_GENERIC_COHORT_ADOPTED=true");
        guard()?;
    }
    // Both branches verify the final kernel timing after blob cleanup.
    // Keep clears uncertainty only after the existing dispatcher adopts.
    attempted.store(false,std::sync::atomic::Ordering::Release);
    Ok(kept)
}

#[cfg(test)]
#[test]
fn retained_transport_rejects_early_reverse_duplicate_publication_and_foreign_scope(){
    let mut owner=crate::native_presentation_guard::NativePresentationGuard::default();
    owner.arm_initial(true).unwrap();
    let scope=Scope{epoch:ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),routing_revision:1},
        queue:NonZeroU64::MIN};
    let cookie=NonZeroU64::new(77).unwrap();
    let leg=Leg{scope,cookie};
    let event=Instant::now();
    let shown=event+Duration::from_secs(1);
    assert!(metadata_deadline(leg,event,event,BridgeReceipt::MetadataPublished(scope,cookie,shown)).is_err());
    let expiry=metadata_deadline(leg,event,shown,BridgeReceipt::MetadataPublished(scope,cookie,shown)).unwrap();
    assert!(authorized_reverse(leg,shown,expiry,expiry-Duration::from_millis(1),BridgeReceipt::RestoreExpired(scope,cookie)).is_err());
    assert!(authorized_reverse(leg,shown,expiry,expiry,BridgeReceipt::MetadataPublished(scope,cookie,shown)).is_err());
    let foreign=Scope{queue:NonZeroU64::new(2).unwrap(),..scope};
    assert!(authorized_reverse(leg,shown,expiry,expiry,BridgeReceipt::RestoreExpired(foreign,cookie)).is_err());
    assert!(authorized_reverse(leg,shown,expiry,expiry,BridgeReceipt::RestoreExpired(scope,cookie)).is_ok());
}

#[cfg(test)]
#[test]
fn retained_transport_controller_grant_is_single_and_refuses_foreign_epoch(){
    use crate::native_presentation_guard::NativePresentationGuard;
    let token=||{
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        guard.ticket(true).unwrap()
    };
    let epoch=ModePreviewEpoch{presentation:token(),routing_revision:1};
    let (mut bridge,worker,owner)=RetainedBridgeControl::new(epoch).unwrap();
    let foreign=ModePreviewEpoch{presentation:token(),routing_revision:1};
    assert!(bridge.start(Some(foreign)).is_err());
    assert!(bridge.original_client_observed(Some(epoch),NonZeroU64::MIN,Instant::now()).is_err());
    assert!(matches!(worker.start.try_recv(),Err(std::sync::mpsc::TryRecvError::Empty)));
    bridge.start(Some(epoch)).unwrap();
    assert_eq!(worker.start.try_recv().unwrap(),worker.scope);
    assert!(bridge.start(Some(epoch)).is_err());
    drop(bridge);
    assert!(owner.verify_live().is_err());
}

#[cfg(test)]
#[test]
fn retained_manual_restore_requires_published_exact_live_choice_and_original_witness(){
    use crate::native_mode_preview::{OutputMode, OutputOrientation, PreviewState, QemuSelectedModePolicy};
    let mut owner=crate::native_presentation_guard::NativePresentationGuard::default();
    owner.arm_initial(true).unwrap();
    let scope=Scope{epoch:ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),routing_revision:1},
        queue:NonZeroU64::MIN};
    let cookie=NonZeroU64::new(77).unwrap();
    let leg=Leg{scope,cookie};
    let submit=Instant::now();
    let shown=submit+Duration::from_secs(2);
    let expiry=shown+MODE_CONFIRMATION_WINDOW;
    let witnessed=shown+Duration::from_millis(100);
    let picked=shown+Duration::from_secs(3);
    let modes=|timing|vec![OutputMode{connector:43,crtc:42,timing,orientation:OutputOrientation::Normal}];
    let make=||QemuSelectedModePolicy::from_verified_candidate(scope.epoch,1,scope.queue,cookie,(43,42),
        modes(60004),modes(74993),modes(74993),submit,submit+Duration::from_millis(1)).unwrap();
    let publish=||{
        let mut policy=make();
        assert_eq!(policy.accept_publication(scope.queue,cookie,Some(scope.epoch),shown),
            Ok(PreviewState::AwaitingConfirmation(expiry)));
        policy
    };
    assert!(make().begin_manual_restore(1,2,Some(scope.epoch),picked,picked).is_err());
    let mut policy=publish();
    assert!(policy.begin_manual_restore(2,3,Some(scope.epoch),picked,picked).is_err());
    assert!(policy.begin_manual_restore(1,3,Some(scope.epoch),picked,picked).is_err());
    assert!(policy.begin_manual_restore(1,2,Some(scope.epoch),submit,picked).is_err());
    assert!(policy.begin_manual_restore(1,2,Some(scope.epoch),picked,shown).is_err());

    let request=policy.begin_manual_restore(1,2,Some(scope.epoch),picked,picked).unwrap();
    assert!(authorized_reverse(leg,witnessed,expiry,picked,BridgeReceipt::RestoreRequested(request)).is_ok());
    assert!(policy.begin_manual_restore(1,2,Some(scope.epoch),picked,picked).is_err());
    assert!(policy.verify_restored(2,NonZeroU64::new(78).unwrap(),(43,42),
        modes(60004),Some(scope.epoch),picked+Duration::from_millis(8)).is_ok());

    let mut after=publish();
    assert!(after.begin_manual_restore(1,2,Some(scope.epoch),picked,expiry).is_err());
    assert_eq!(after.begin_expired_restore(2,Some(scope.epoch),expiry),Ok(true));
    assert!(publish().begin_manual_restore(1,2,None,picked,picked).is_err());

    let receipt=|received|BridgeReceipt::RestoreRequested(
        publish().begin_manual_restore(1,2,Some(scope.epoch),received,received).unwrap());
    assert!(authorized_reverse(leg,witnessed,expiry,picked,receipt(shown)).is_err());
    assert!(authorized_reverse(leg,witnessed,expiry,shown,receipt(picked)).is_err());
    let wrong=Leg{cookie:NonZeroU64::new(78).unwrap(),..leg};
    assert!(authorized_reverse(wrong,witnessed,expiry,picked,receipt(picked)).is_err());
}

#[cfg(test)]
#[test]
fn retained_keep_authority_never_replaces_publication_or_the_original_witness(){
    use crate::native_mode_preview::{OutputMode, OutputOrientation, PreviewState, QemuSelectedModePolicy};
    let mut owner=crate::native_presentation_guard::NativePresentationGuard::default();
    owner.arm_initial(true).unwrap();
    let scope=Scope{epoch:ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),routing_revision:1},
        queue:NonZeroU64::MIN};
    let cookie=NonZeroU64::new(77).unwrap();
    let leg=Leg{scope,cookie};
    let submitted=Instant::now();
    let shown=submitted+Duration::from_secs(2);
    let deadline=shown+MODE_CONFIRMATION_WINDOW;
    let witnessed=shown+Duration::from_millis(100);
    let picked=shown+Duration::from_secs(3);
    let modes=|timing|vec![OutputMode{connector:43,crtc:42,timing,orientation:OutputOrientation::Normal}];
    let mut policy=QemuSelectedModePolicy::from_verified_candidate(scope.epoch,1,scope.queue,cookie,(43,42),
        modes(60004),modes(74993),modes(74993),submitted,submitted+Duration::from_millis(1)).unwrap();
    assert!(policy.authorize_keep(1,Some(scope.epoch),picked,picked).is_err());
    assert_eq!(policy.accept_publication(scope.queue,cookie,Some(scope.epoch),shown),Ok(PreviewState::AwaitingConfirmation(deadline)));
    assert!(policy.authorize_keep(2,Some(scope.epoch),picked,picked).is_err());
    assert!(policy.authorize_keep(1,Some(scope.epoch),picked,deadline).is_err());
    let ticket=policy.authorize_keep(1,Some(scope.epoch),picked,picked).unwrap();
    assert!(accepted_keep(leg,witnessed,deadline,picked,&ticket));
    assert!(!accepted_keep(Leg{cookie:NonZeroU64::new(78).unwrap(),..leg},witnessed,deadline,picked,&ticket));
    assert!(!accepted_keep(leg,witnessed,deadline,shown,&ticket));
    assert!(!accepted_keep(leg,picked+Duration::from_millis(1),deadline,picked,&ticket));
    assert!(policy.authorize_keep(1,Some(scope.epoch),picked,picked).is_err());
    assert!(policy.begin_expired_restore(2,Some(scope.epoch),deadline).is_err());
}
