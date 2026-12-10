//! Reversible multi-output mode change policy. The backend must supply
//! actual atomic TEST_ONLY, modesets, verified CRTC receipts and plane
//! rotation readback. This module owns the confirmation/rollback policy,
//! not KMS resources, user authentication or a production settings endpoint.

use crate::{
    native_output_dispatch::MultiOutputFlipReceipt,
    native_presentation_guard::PresentationToken,
    output_layout::MAX_LAYOUT_OUTPUTS,
};
use std::time::{Duration, Instant};

pub const MODE_CONFIRMATION_WINDOW:Duration=Duration::from_secs(50);
const APPLY_WATCHDOG:Duration=Duration::from_secs(8);

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum OutputOrientation {Normal,Degrees90,Degrees180,Degrees270}

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct OutputMode<M> {
    pub connector:u32,
    pub crtc:u32,
    /// Full native timing, not just the UI width, height or rounded Hz.
    pub timing:M,
    pub orientation:OutputOrientation,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PreviewState {
    Applying,
    AwaitingConfirmation(Instant),
    RestoreRequired,
    Restoring,
    Kept,
    Restored,
    ReprobeRequired,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PreviewError {InvalidPlan,InvalidState,StaleRequest,UnverifiedReadback}

/// Combine the active DRM lease with a connector/CRTC inventory revision.
/// The backend must increment routing_revision on hotplug or reprobe which
/// invalidates objects. The preview's own mode timing change is not a new
/// object inventory, so it must not increment the revision by itself.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ModePreviewEpoch {
    pub presentation:PresentationToken,
    pub routing_revision:u64,
}

/// Selected-only diagnostic receipt identity. It is not a DRM event or a
/// grant to submit; the real provider must verify the exclusive tagged queue.
#[allow(dead_code)] // Not wired to the live selected-only bridge yet.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct TaggedModeIdentity {
    pub(crate) epoch:ModePreviewEpoch,
    pub(crate) generation:u64,
    pub(crate) queue:std::num::NonZeroU64,
    pub(crate) cookie:std::num::NonZeroU64,
    pub(crate) route:(u32,u32),
}

pub struct NativeModePreview<M> {
    epoch:ModePreviewEpoch,
    proposed_generation:u64,
    restore_generation:Option<u64>,
    before:Vec<OutputMode<M>>,
    proposed:Vec<OutputMode<M>>,
    seen:Vec<(u32,u32)>,
    tagged:Option<(TaggedModeIdentity,Instant)>,
    state:PreviewState,
    watchdog:Instant,
}

fn exact_preview_readback<M:Eq>(mut actual:Vec<OutputMode<M>>,expected:&[OutputMode<M>])->bool{
    actual.sort_unstable_by_key(|head|head.connector);
    actual==expected
}

fn inventory<M>(outputs:&[OutputMode<M>])->Option<Vec<(u32,u32)>> {
    if outputs.is_empty() || outputs.len()>MAX_LAYOUT_OUTPUTS {return None;}
    let mut keys=Vec::with_capacity(outputs.len());
    for out in outputs {
        if out.connector==0 || out.crtc==0 ||
            keys.iter().any(|&(connector,crtc)|connector==out.connector || crtc==out.crtc) {
            return None;
        }
        keys.push((out.connector,out.crtc));
    }
    keys.sort_unstable();
    Some(keys)
}

impl<M:Eq> NativeModePreview<M> {
    /// Start after the backend has prepared the complete, tested atomic
    /// request, immediately before submitting it. Keep the original plans
    /// alive until a verified reversion or successful confirmation.
    pub fn new(epoch:ModePreviewEpoch,generation:u64,
        mut before:Vec<OutputMode<M>>,mut proposed:Vec<OutputMode<M>>,now:Instant,
    )->Result<Self,PreviewError> {
        let routes=inventory(&before).ok_or(PreviewError::InvalidPlan)?;
        if generation==0 || generation==u64::MAX || inventory(&proposed)!=Some(routes) {
            return Err(PreviewError::InvalidPlan);
        }
        before.sort_unstable_by_key(|out|out.connector);
        proposed.sort_unstable_by_key(|out|out.connector);
        if before==proposed {return Err(PreviewError::InvalidPlan);}
        let watchdog=now.checked_add(APPLY_WATCHDOG).ok_or(PreviewError::InvalidPlan)?;
        Ok(Self{epoch,proposed_generation:generation,restore_generation:None,
            before,proposed,seen:Vec::new(),tagged:None,state:PreviewState::Applying,watchdog})
    }

    /// Drive from the compositor's monotonic timer even if no user or
    /// Wayland input arrives. A revoked VT/topology requires fresh probing:
    /// restoring old CRTC/plane state on an unrelated lease is forbidden.
    pub fn tick(&mut self,active:Option<ModePreviewEpoch>,now:Instant)->PreviewState {
        if matches!(self.state,PreviewState::Kept|PreviewState::Restored|PreviewState::ReprobeRequired) {
            return self.state;
        }
        if active!=Some(self.epoch) {
            self.state=PreviewState::ReprobeRequired;
        } else {
            self.state=match self.state {
                PreviewState::Applying if now>=self.watchdog=>PreviewState::RestoreRequired,
                PreviewState::AwaitingConfirmation(deadline) if now>=deadline=>PreviewState::RestoreRequired,
                PreviewState::Restoring if now>=self.watchdog=>PreviewState::ReprobeRequired,
                state=>state,
            };
        }
        self.state
    }

    /// Accept only a receipt the native dispatcher has verified against
    /// the live kernel CRTC. Unlike ordinary frame coverage, a successor
    /// generation cannot substitute for this exact mode change.
    pub fn observe(&mut self,receipt:&MultiOutputFlipReceipt,active:Option<ModePreviewEpoch>,
        now:Instant,
    )->bool {
        if self.tagged.is_some() {return false;}
        let (generation,expected)=match self.tick(active,now) {
            PreviewState::Applying=>(self.proposed_generation,&self.proposed),
            PreviewState::Restoring=>(self.restore_generation.unwrap(),&self.before),
            _=>return false,
        };
        let route=(u32::from(receipt.connector),u32::from(receipt.crtc));
        if receipt.generation!=generation || self.seen.contains(&route) ||
            !expected.iter().any(|out|(out.connector,out.crtc)==route) {
            return false;
        }
        self.seen.push(route);
        true
    }

    /// Read all modes and plane orientations back from the same live epoch.
    /// No dialog is shown for a partial receipt set or mismatched timing.
    pub fn verify_scanout(&mut self,readback:Vec<OutputMode<M>>,
        active:Option<ModePreviewEpoch>,now:Instant,
    )->Result<PreviewState,PreviewError> {
        if self.tagged.is_some() {return Err(PreviewError::InvalidState);}
        let state=self.tick(active,now);
        let expected=match state {
            PreviewState::Applying=>&self.proposed,
            PreviewState::Restoring=>&self.before,
            _=>return Err(PreviewError::InvalidState),
        };
        if self.seen.len()!=expected.len() {return Err(PreviewError::UnverifiedReadback);}
        let observed_routes=inventory(&readback);
        if !exact_preview_readback(readback,expected) {
            self.state=if state==PreviewState::Applying && observed_routes==inventory(expected) {
                PreviewState::RestoreRequired
            } else {PreviewState::ReprobeRequired};
            return Err(PreviewError::UnverifiedReadback);
        }
        if state==PreviewState::Applying {return self.enter_confirmation(now);}
        self.state=PreviewState::Restored;
        Ok(self.state)
    }

    /// Accept a selected-only tagged KMS completion and a full independent
    /// readback, but do not publish or start the confirmation clock. The
    /// event provider must verify the raw cookie/lease before calling this.
    #[allow(dead_code)] // Await exact diagnostic bridge wiring.
    pub(crate) fn verify_selected_before_publication(
        &mut self, ticket:TaggedModeIdentity, readback:Vec<OutputMode<M>>,
        active:Option<ModePreviewEpoch>, now:Instant,
    )->Result<(),PreviewError> {
        if self.tick(active,now)!=PreviewState::Applying || self.tagged.is_some() || !self.seen.is_empty() {
            return Err(PreviewError::InvalidState);
        }
        let mut changed=self.before.iter().zip(&self.proposed).filter(|(old,new)|old!=new);
        let Some((old,new))=changed.next() else {return Err(PreviewError::InvalidPlan);};
        if changed.next().is_some() || old.orientation!=new.orientation || old.timing==new.timing ||
            ticket.route!=(old.connector,old.crtc) || ticket.generation!=self.proposed_generation ||
            ticket.epoch!=self.epoch {
            return Err(PreviewError::StaleRequest);
        }
        if !exact_preview_readback(readback,&self.proposed) {
            self.state=PreviewState::ReprobeRequired;
            return Err(PreviewError::UnverifiedReadback);
        }
        self.tagged=Some((ticket,now));
        Ok(())
    }

    /// The caller must receive this same identity from the actual publication
    /// consumer after it has verified and exposed the mode on the live output.
    /// The existing APPLY watchdog still bounds the time before publication.
    #[allow(dead_code)] // Await exact diagnostic bridge wiring.
    pub(crate) fn acknowledge_selected_publication(
        &mut self,published:TaggedModeIdentity,active:Option<ModePreviewEpoch>,now:Instant,
    )->Result<PreviewState,PreviewError>{
        if self.tick(active,now)!=PreviewState::Applying {return Err(PreviewError::InvalidState);}
        let Some((expected,observed))=self.tagged else {return Err(PreviewError::UnverifiedReadback);};
        if published!=expected || now<observed {return Err(PreviewError::StaleRequest);}
        self.enter_confirmation(now)
    }

    /// Complete a separately submitted restore under the same queue and seat
    /// with a fresh tagged completion, pinned selected route and full readback.
    /// Any already-observed foreign completion is terminal to this attempt.
    #[allow(dead_code)] // Await exact diagnostic bridge wiring.
    pub(crate) fn verify_selected_restore(
        &mut self,ticket:TaggedModeIdentity,readback:Vec<OutputMode<M>>,
        active:Option<ModePreviewEpoch>,now:Instant,
    )->Result<PreviewState,PreviewError>{
        if self.tick(active,now)!=PreviewState::Restoring {return Err(PreviewError::InvalidState);}
        let Some((candidate,_))=self.tagged else {return Err(PreviewError::InvalidState);};
        self.state=PreviewState::ReprobeRequired;
        if ticket.epoch!=candidate.epoch || ticket.queue!=candidate.queue ||
            ticket.cookie<=candidate.cookie || ticket.route!=candidate.route ||
            Some(ticket.generation)!=self.restore_generation {
            return Err(PreviewError::StaleRequest);
        }
        if !exact_preview_readback(readback,&self.before) {return Err(PreviewError::UnverifiedReadback);}
        self.state=PreviewState::Restored;
        Ok(self.state)
    }

    fn enter_confirmation(&mut self,now:Instant)->Result<PreviewState,PreviewError>{
        self.state=PreviewState::AwaitingConfirmation(
            now.checked_add(MODE_CONFIRMATION_WINDOW).ok_or(PreviewError::InvalidState)?);
        Ok(self.state)
    }

    /// Reconnecting callers may read the one real preview generation and
    /// remaining time without acquiring ownership or extending the timer.
    pub fn confirmation_window(&mut self,active:Option<ModePreviewEpoch>,now:Instant)
        ->Option<(u64,Duration)> {
        match self.tick(active,now) {
            PreviewState::AwaitingConfirmation(deadline)=>
                Some((self.proposed_generation,deadline.saturating_duration_since(now))),
            _=>None,
        }
    }

    pub fn confirm(&mut self,generation:u64,active:Option<ModePreviewEpoch>,now:Instant)
        ->Result<(),PreviewError> {
        let state=self.tick(active,now);
        if generation!=self.proposed_generation {return Err(PreviewError::StaleRequest);}
        if !matches!(state,PreviewState::AwaitingConfirmation(_)) {
            return Err(PreviewError::InvalidState);
        }
        self.state=PreviewState::Kept;
        Ok(())
    }

    pub fn request_revert(&mut self,generation:u64,active:Option<ModePreviewEpoch>,now:Instant)
        ->Result<(),PreviewError> {
        let state=self.tick(active,now);
        if generation!=self.proposed_generation {return Err(PreviewError::StaleRequest);}
        if !matches!(state,PreviewState::Applying|PreviewState::AwaitingConfirmation(_)|PreviewState::RestoreRequired) {
            return Err(PreviewError::InvalidState);
        }
        self.state=PreviewState::RestoreRequired;
        Ok(())
    }

    /// Obtain the original complete settings exactly once for a fresh
    /// rollback request. The caller still needs a new TEST_ONLY and must
    /// prove rollback through the same receipt and readback path.
    pub fn begin_restore(&mut self,generation:u64,active:Option<ModePreviewEpoch>,now:Instant)
        ->Result<&[OutputMode<M>],PreviewError> {
        if self.tick(active,now)!=PreviewState::RestoreRequired {return Err(PreviewError::InvalidState);}
        if generation<=self.proposed_generation {return Err(PreviewError::StaleRequest);}
        self.watchdog=now.checked_add(APPLY_WATCHDOG).ok_or(PreviewError::InvalidState)?;
        self.restore_generation=Some(generation);
        self.seen.clear();
        self.state=PreviewState::Restoring;
        Ok(&self.before)
    }
}

/// A mode receipt is deliberately separate from a Wayland frame ACK.
/// Kernel event counters may be zero on VirtIO; the DRM worker must have
/// matched each event to its own submission, then verified this full state.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ModeReadback<M> {
    pub route:[u32;3], // connector, CRTC, encoder
    pub framebuffer:u32,
    pub timing:M,
    pub orientation:OutputOrientation,
}
/// Select the only writable BO after a verified readback of the live front.
pub(crate) fn candidate_back_slot<T:Eq>(pair:&[T;2],front:&T)->Option<usize> {
    if pair[0]==pair[1] {return None;}
    if front==&pair[0] {Some(1)}
    else if front==&pair[1] {Some(0)}
    else {None}
}

pub struct ModeRoundtripReceipt<M> {
    pub epoch:PresentationToken,
    pub before:ModeReadback<M>,
    pub applied:ModeReadback<M>,
    pub continued:ModeReadback<M>,
    pub repainted:ModeReadback<M>,
    pub restored:ModeReadback<M>,
}
impl<M:Eq> ModeRoundtripReceipt<M> {
    /// Used once by the compositor side after the worker completed both
    /// DRM events. The boot inventory pins full timing and route but NOT
    /// the console FB: that is replaced by the verified live swapchain.
    pub fn matches_session(&self,epoch:Option<PresentationToken>,route:[u32;3],
        initial_timing:&M,restore_fb:u32)->bool {
        epoch==Some(self.epoch) && route.iter().all(|id|*id!=0) &&
            self.before.route==route && self.applied.route==route &&
            self.before.framebuffer!=0 && self.applied.framebuffer!=0 &&
            self.before.framebuffer!=self.applied.framebuffer &&
            &self.before.timing==initial_timing && self.applied.timing!=self.before.timing &&
            self.before.orientation==self.applied.orientation &&
            self.continued.route==route && self.continued.orientation==self.applied.orientation &&
            self.continued.timing==self.applied.timing && self.continued.framebuffer!=0 &&
            self.continued.framebuffer!=self.applied.framebuffer &&
            self.continued.framebuffer!=self.before.framebuffer && self.repainted==self.applied &&
            restore_fb!=0 && restore_fb!=self.before.framebuffer &&
            restore_fb!=self.applied.framebuffer && restore_fb!=self.continued.framebuffer &&
            self.restored.framebuffer==restore_fb && self.restored.route==route &&
            self.restored.timing==self.before.timing && self.restored.orientation==self.before.orientation
    }
}
/// Worker-only channel for the disposable embedded roundtrip. Only
/// ClientPresented can acknowledge the separate candidate callback.
/// It never acknowledges an ordinary in-flight frame or releases its buffer.
pub enum ModeTransitionNotice<M> {
    Candidate{epoch:PresentationToken,before:ModeReadback<M>,visible:ModeReadback<M>,
        restore_fb:u32,layout:crate::retained_gpu_layout::RetainedGpuLayout},
    ClientPresented{epoch:PresentationToken,visible:ModeReadback<M>,
        observed:std::sync::mpsc::SyncSender<PresentationToken>},
    Restored(ModeRoundtripReceipt<M>),
}
pub type QemuModeClientFrame=(PresentationToken,crate::owned_shm::RetainedShmPixels);
pub type QemuModeReceiptSender=(PresentationToken,
    std::sync::mpsc::SyncSender<ModeTransitionNotice<drm::control::Mode>>,
    std::sync::mpsc::Receiver<QemuModeClientFrame>);

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_presentation_guard::NativePresentationGuard;

    #[test]
    fn back_slot_alternates_only_for_a_distinct_owned_pair() {
        assert_eq!(candidate_back_slot(&[21,22],&21),Some(1));
        assert_eq!(candidate_back_slot(&[21,22],&22),Some(0));
        assert_eq!(candidate_back_slot(&[21,22],&19),None);
        assert_eq!(candidate_back_slot(&[21,21],&21),None);
    }

    #[test]
    fn roundtrip_receipt_rejects_stale_lease_or_inexact_restoration() {
        let (mut owner,lease)=guard();
        let before=ModeReadback{route:[12,19,23],framebuffer:32,timing:1,
            orientation:OutputOrientation::Normal};
        let mut receipt=ModeRoundtripReceipt{epoch:lease.presentation,before,
            applied:ModeReadback{framebuffer:33,timing:2,..before},
            continued:ModeReadback{framebuffer:34,timing:2,..before},
            repainted:ModeReadback{framebuffer:33,timing:2,..before},
            restored:ModeReadback{framebuffer:35,..before}};
        assert!(receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        assert!(!receipt.matches_session(owner.ticket(false),[12,19,23],&1,35));
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,24],&1,35));
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&2,35));
        receipt.restored.framebuffer=99;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.restored=before;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.restored.framebuffer=35;
        receipt.applied.framebuffer=32;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.applied.framebuffer=33;
        receipt.continued.framebuffer=33;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.continued.framebuffer=34;
        receipt.continued.timing=1;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.continued.timing=2;
        receipt.repainted.framebuffer=34;
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
        receipt.repainted=receipt.applied;
        owner.revoke();
        owner.arm_fresh_lease(true).unwrap();
        assert!(!receipt.matches_session(owner.ticket(true),[12,19,23],&1,35));
    }

    fn guard()->(NativePresentationGuard,ModePreviewEpoch) {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let lease=ModePreviewEpoch{presentation:guard.ticket(true).unwrap(),routing_revision:1};
        (guard,lease)
    }
    fn plan()->(Vec<OutputMode<u32>>,Vec<OutputMode<u32>>) {
        let before=vec![
            OutputMode{connector:1,crtc:11,timing:59940,orientation:OutputOrientation::Normal},
            OutputMode{connector:2,crtc:12,timing:144000,orientation:OutputOrientation::Normal},
        ];
        let mut new=before.clone();
        new[0].timing=60000;
        new[1].orientation=OutputOrientation::Degrees90;
        (before,new)
    }
    fn ack(connector:u32,crtc:u32,generation:u64)->MultiOutputFlipReceipt {
        MultiOutputFlipReceipt{connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            framebuffer:drm::control::from_u32(21).unwrap(),generation,vblank:1}
    }

    #[test]
    fn fifty_seconds_start_only_after_exact_receipts_and_readback() {
        let (_,lease)=guard();
        let (before,new)=plan();
        let start=Instant::now();
        let mut p=NativeModePreview::new(lease,7,before.clone(),new.clone(),start).unwrap();
        assert!(!p.observe(&ack(1,11,8),Some(lease),start));
        assert!(!p.observe(&ack(2,11,7),Some(lease),start));
        assert!(p.observe(&ack(1,11,7),Some(lease),start));
        assert!(!p.observe(&ack(1,11,7),Some(lease),start));
        assert_eq!(p.verify_scanout(new.clone(),Some(lease),start),Err(PreviewError::UnverifiedReadback));
        let shown=start+Duration::from_secs(3);
        assert!(p.observe(&ack(2,12,7),Some(lease),shown));
        let deadline=shown+Duration::from_secs(50);
        assert_eq!(p.verify_scanout(new,Some(lease),shown),Ok(PreviewState::AwaitingConfirmation(deadline)));
        assert_eq!(p.confirm(6,Some(lease),shown),Err(PreviewError::StaleRequest));
        assert_eq!(p.tick(Some(lease),deadline-Duration::from_millis(1)),PreviewState::AwaitingConfirmation(deadline));
        assert_eq!(p.confirmation_window(Some(lease),deadline-Duration::from_millis(1)),
            Some((7,Duration::from_millis(1))));
        assert_eq!(p.confirmation_window(Some(lease),deadline),None);
        assert_eq!(p.confirm(7,Some(lease),deadline),Err(PreviewError::InvalidState));
        assert_eq!(p.begin_restore(7,Some(lease),deadline),Err(PreviewError::StaleRequest));
        assert_eq!(p.begin_restore(9,Some(lease),deadline).unwrap(),before.as_slice());
        assert!(!p.observe(&ack(1,11,7),Some(lease),deadline));
        assert!(p.observe(&ack(1,11,9),Some(lease),deadline));
        assert!(p.observe(&ack(2,12,9),Some(lease),deadline));
        assert_eq!(p.verify_scanout(before,Some(lease),deadline),Ok(PreviewState::Restored));
    }

    #[test]
    fn broken_or_revoked_lease_never_forces_a_stale_rollback() {
        let (mut owner,lease)=guard();
        let (before,new)=plan();
        let start=Instant::now();
        let mut p=NativeModePreview::new(lease,7,before,new,start).unwrap();
        p.request_revert(7,Some(lease),start).unwrap();
        owner.revoke();
        owner.arm_fresh_lease(true).unwrap();
        let fresh=ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),..lease};
        assert_eq!(p.tick(Some(fresh),start),PreviewState::ReprobeRequired);
        assert_eq!(p.begin_restore(9,Some(fresh),start),Err(PreviewError::InvalidState));
    }

    #[test]
    fn hung_apply_or_partial_rollback_does_not_count_as_success() {
        let (_,lease)=guard();
        let (before,new)=plan();
        let start=Instant::now();
        let mut p=NativeModePreview::new(lease,7,before,new,start).unwrap();
        let timeout=start+APPLY_WATCHDOG;
        assert_eq!(p.tick(Some(lease),timeout),PreviewState::RestoreRequired);
        p.begin_restore(8,Some(lease),timeout).unwrap();
        assert!(p.observe(&ack(1,11,8),Some(lease),timeout));
        assert_eq!(p.tick(Some(lease),timeout+APPLY_WATCHDOG),PreviewState::ReprobeRequired);
    }

    #[test]
    fn connector_inventory_change_cancels_confirmation_even_on_same_lease() {
        let (_,lease)=guard();
        let (before,new)=plan();
        let start=Instant::now();
        let mut p=NativeModePreview::new(lease,7,before,new.clone(),start).unwrap();
        assert!(p.observe(&ack(1,11,7),Some(lease),start));
        assert!(p.observe(&ack(2,12,7),Some(lease),start));
        p.verify_scanout(new,Some(lease),start).unwrap();
        let changed=ModePreviewEpoch{routing_revision:2,..lease};
        assert_eq!(p.confirm(7,Some(changed),start),Err(PreviewError::InvalidState));
        assert_eq!(p.tick(Some(changed),start),PreviewState::ReprobeRequired);
    }

    #[test]
    fn confirmed_settings_survive_the_old_timeout() {
        let (_,lease)=guard();
        let (before,new)=plan();
        let start=Instant::now();
        let mut p=NativeModePreview::new(lease,7,before,new.clone(),start).unwrap();
        assert!(p.observe(&ack(1,11,7),Some(lease),start));
        assert!(p.observe(&ack(2,12,7),Some(lease),start));
        p.verify_scanout(new,Some(lease),start).unwrap();
        p.confirm(7,Some(lease),start).unwrap();
        assert_eq!(p.tick(None,start+MODE_CONFIRMATION_WINDOW),PreviewState::Kept);
    }
    fn selected_plan()->(Vec<OutputMode<u32>>,Vec<OutputMode<u32>>) {
        let (before,mut target)=plan();
        target[1]=before[1].clone(); // no spectator orientation or timing change
        (before,target)
    }

    fn selected_ticket(lease:ModePreviewEpoch)->TaggedModeIdentity {
        TaggedModeIdentity{epoch:lease,generation:4,queue:std::num::NonZeroU64::new(77).unwrap(),
            cookie:std::num::NonZeroU64::new(100).unwrap(),route:(1,11)}
    }

    #[test]
    fn exact_selected_publication_not_commit_anchors_existing_50_second_expiry() {
        let (_,lease)=guard();
        let original=Instant::now();
        let (before,candidate)=selected_plan();
        let mut p=NativeModePreview::new(lease,4,before.clone(),candidate.clone(),original).unwrap();
        let tagged=selected_ticket(lease);
        assert!(p.acknowledge_selected_publication(tagged,Some(lease),original).is_err());
        let observed=original+Duration::from_secs(1);
        p.verify_selected_before_publication(tagged,candidate.clone(),Some(lease),observed).unwrap();
        assert_eq!(p.confirmation_window(Some(lease),observed),None);
        assert_eq!(p.acknowledge_selected_publication(tagged,Some(lease),original),Err(PreviewError::StaleRequest));
        let other=TaggedModeIdentity{cookie:std::num::NonZeroU64::new(101).unwrap(),..tagged};
        let shown=original+Duration::from_secs(2);
        assert!(p.acknowledge_selected_publication(other,Some(lease),shown).is_err());
        assert_eq!(p.acknowledge_selected_publication(tagged,Some(lease),shown),
            Ok(PreviewState::AwaitingConfirmation(shown+MODE_CONFIRMATION_WINDOW)));
        assert_eq!(p.confirmation_window(Some(lease),shown),Some((4,Duration::from_secs(50))));
        let almost=shown+Duration::from_millis(49_999);
        assert!(p.begin_restore(5,Some(lease),almost).is_err());
        let expires=shown+Duration::from_secs(50);
        assert_eq!(p.tick(Some(lease),expires),PreviewState::RestoreRequired);
        assert_eq!(p.begin_restore(5,Some(lease),expires),Ok(before.as_slice()));
        let rollback=TaggedModeIdentity{generation:5,..other};
        assert_eq!(p.verify_selected_restore(rollback,before,Some(lease),expires+Duration::from_millis(1)),
            Ok(PreviewState::Restored));
    }

    #[test]
    fn selected_expiry_refuses_spectator_drift_or_ambiguous_reverse_cookie() {
        let (_,lease)=guard();
        let now=Instant::now();
        let (before,mut candidate)=selected_plan();
        let tagged=selected_ticket(lease);
        let mut drift=candidate.clone();
        drift[1].timing+=1;
        let mut p=NativeModePreview::new(lease,4,before.clone(),candidate.clone(),now).unwrap();
        assert_eq!(p.verify_selected_before_publication(tagged,drift,Some(lease),now),
            Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.tick(Some(lease),now),PreviewState::ReprobeRequired);
        let mut p=NativeModePreview::new(lease,4,before.clone(),candidate.clone(),now).unwrap();
        candidate.reverse(); // enumeration order is not authority
        p.verify_selected_before_publication(tagged,candidate,Some(lease),now).unwrap();
        p.acknowledge_selected_publication(tagged,Some(lease),now).unwrap();
        let expiry=now+MODE_CONFIRMATION_WINDOW;
        p.begin_restore(5,Some(lease),expiry).unwrap();
        let reused=TaggedModeIdentity{generation:5,..tagged};
        assert_eq!(p.verify_selected_restore(reused,before,Some(lease),expiry),
            Err(PreviewError::StaleRequest));
        assert_eq!(p.tick(Some(lease),expiry),PreviewState::ReprobeRequired);
    }
}

/// Diagnostic-only consumer of externally verified raw tagged completion.
/// This adapter binds publication to the existing state machine; it cannot
/// mint a kernel event, authorize writes, or certify an unconfirmed readback.
#[doc(hidden)]
pub struct QemuSelectedModePolicy<M> {
    inner:NativeModePreview<M>,
    event:TaggedModeIdentity,
    advanced_front:bool,
}

/// Authority for one manual reverse in the retained diagnostic. Only the
/// published preview policy can mint it; the worker checks its own exact
/// candidate and independently captured confirmation deadline.
#[doc(hidden)]
pub struct QemuSelectedManualRestore {
    pub(crate) epoch:ModePreviewEpoch,
    pub(crate) queue:std::num::NonZeroU64,
    pub(crate) cookie:std::num::NonZeroU64,
    pub(crate) received:Instant,
}

/// One same-generation request to adopt an already published candidate.
/// It represents an accepted decision, not a successful live adoption.
#[doc(hidden)]
pub struct QemuSelectedKeep {
    pub(crate) epoch:ModePreviewEpoch,
    pub(crate) queue:std::num::NonZeroU64,
    pub(crate) cookie:std::num::NonZeroU64,
    pub(crate) received:Instant,
}

impl<M:Eq> QemuSelectedModePolicy<M> {
    #[doc(hidden)]
    pub fn from_verified_candidate(
        epoch:ModePreviewEpoch, generation:u64, queue:std::num::NonZeroU64,
        cookie:std::num::NonZeroU64, route:(u32,u32), before:Vec<OutputMode<M>>,
        target:Vec<OutputMode<M>>, actual:Vec<OutputMode<M>>,
        submit_started:Instant, independently_verified:Instant,
    )->Result<Self,PreviewError>{
        if epoch.routing_revision==0 || independently_verified<submit_started {
            return Err(PreviewError::StaleRequest);
        }
        let event=TaggedModeIdentity{epoch,generation,queue,cookie,route};
        let mut inner=NativeModePreview::new(epoch,generation,before,target,submit_started)?;
        inner.verify_selected_before_publication(event,actual,Some(epoch),independently_verified)?;
        Ok(Self{inner,event,advanced_front:false})
    }

    #[doc(hidden)]
    pub fn may_publish(&self,current:Option<ModePreviewEpoch>,now:Instant)->bool {
        current==Some(self.event.epoch) && self.inner.state==PreviewState::Applying &&
            self.inner.tagged.is_some_and(|(event,observed)|event==self.event && observed<=now) &&
            now<self.inner.watchdog
    }

    /// The bridge must revalidate the real seat before applying this ack.
    #[doc(hidden)]
    pub fn accept_publication(
        &mut self, queue:std::num::NonZeroU64, cookie:std::num::NonZeroU64,
        current:Option<ModePreviewEpoch>, shown:Instant,
    )->Result<PreviewState,PreviewError>{
        self.inner.acknowledge_selected_publication(
            TaggedModeIdentity{queue,cookie,..self.event},current,shown)
    }

    /// Accept only a live, already published candidate before its deadline.
    /// The caller still needs a fresh verified rollback receipt.
    #[doc(hidden)]
    pub fn begin_manual_restore(&mut self,preview_generation:u64,restore_generation:u64,
        current:Option<ModePreviewEpoch>,received:Instant,now:Instant)
        ->Result<QemuSelectedManualRestore,PreviewError>{
        if current!=Some(self.event.epoch) {
            self.inner.tick(current,now);
            return Err(PreviewError::StaleRequest);
        }
        if preview_generation!=self.event.generation ||
            self.event.generation.checked_add(1)!=Some(restore_generation) {
            return Err(PreviewError::StaleRequest);
        }
        let PreviewState::AwaitingConfirmation(deadline)=self.inner.state
            else {return Err(PreviewError::InvalidState);};
        let shown=deadline.checked_sub(MODE_CONFIRMATION_WINDOW).ok_or(PreviewError::InvalidState)?;
        // Leave an expired request to the existing automatic path, without
        // consuming that path's AwaitingConfirmation transition.
        if received<shown || received>now || now>=deadline {
            return Err(PreviewError::InvalidState);
        }
        self.inner.request_revert(preview_generation,current,now)?;
        self.inner.begin_restore(restore_generation,current,now)?;
        Ok(QemuSelectedManualRestore{epoch:self.event.epoch,queue:self.event.queue,
            cookie:self.event.cookie,received})
    }

    #[doc(hidden)]
    pub fn authorize_keep(&mut self,preview_generation:u64,current:Option<ModePreviewEpoch>,
        received:Instant,now:Instant)->Result<QemuSelectedKeep,PreviewError>{
        if current!=Some(self.event.epoch) {
            self.inner.tick(current,now);
            return Err(PreviewError::StaleRequest);
        }
        if preview_generation!=self.event.generation {return Err(PreviewError::StaleRequest);}
        let PreviewState::AwaitingConfirmation(deadline)=self.inner.state
            else {return Err(PreviewError::InvalidState);};
        let shown=deadline.checked_sub(MODE_CONFIRMATION_WINDOW).ok_or(PreviewError::InvalidState)?;
        if received<shown || received>now || now>=deadline {
            return Err(PreviewError::InvalidState);
        }
        self.inner.confirm(preview_generation,current,now)?;
        Ok(QemuSelectedKeep{epoch:self.event.epoch,queue:self.event.queue,cookie:self.event.cookie,received})
    }

    #[doc(hidden)]
    pub fn begin_expired_restore(&mut self,generation:u64,current:Option<ModePreviewEpoch>,now:Instant)
        ->Result<bool,PreviewError>{
        if current!=Some(self.event.epoch) {
            self.inner.tick(current,now);
            return Err(PreviewError::StaleRequest);
        }
        match self.inner.state {
            PreviewState::AwaitingConfirmation(deadline) if now<deadline=>Ok(false),
            PreviewState::AwaitingConfirmation(_)=>{
                self.inner.begin_restore(generation,current,now)?;
                Ok(true)
            }
            _=>Err(PreviewError::InvalidState),
        }
    }

    #[doc(hidden)]
    pub fn verify_restored(&mut self,generation:u64,cookie:std::num::NonZeroU64,route:(u32,u32),
        actual:Vec<OutputMode<M>>,current:Option<ModePreviewEpoch>,now:Instant)->Result<(),PreviewError>{
        self.inner.verify_selected_restore(TaggedModeIdentity{generation,cookie,route,..self.event},actual,current,now)?;
        Ok(())
    }

    /// No fallback: a revoked epoch must be reported as ReprobeRequired,
    /// never as a request to restore on an unrelated queue or seat.
    #[doc(hidden)]
    pub fn tick(&mut self,current:Option<ModePreviewEpoch>,now:Instant)->PreviewState {
        self.inner.tick(current,now)
    }
}

/// The diagnostic has an independent checked readback before calling this.
/// A new ordinary client frame changes one framebuffer, not the mode or timer.
impl QemuSelectedModePolicy<(drm::control::Mode,(u32,u32),drm::control::framebuffer::Handle,drm::control::encoder::Handle)> {
    #[doc(hidden)]
    pub fn record_verified_front(&mut self,cookie:std::num::NonZeroU64,
        old:drm::control::framebuffer::Handle,receipt:&crate::native_output_dispatch::MultiOutputFlipReceipt,
        current:Option<ModePreviewEpoch>,now:Instant)->Result<(),PreviewError>{
        if self.advanced_front || current!=Some(self.event.epoch) || self.event.cookie!=cookie ||
            self.event.route!=(u32::from(receipt.connector),u32::from(receipt.crtc)) ||
            receipt.generation==0 || receipt.framebuffer==old ||
            !matches!(self.inner.state,PreviewState::AwaitingConfirmation(deadline) if now<deadline) {
            return Err(PreviewError::StaleRequest);
        }
        let route=self.event.route;
        let lookup=|heads:&[_]|heads.iter().position(|head:&OutputMode<_>|
            (head.connector,head.crtc)==route);
        let before=lookup(&self.inner.before).ok_or(PreviewError::UnverifiedReadback)?;
        let proposed=lookup(&self.inner.proposed).ok_or(PreviewError::UnverifiedReadback)?;
        if self.inner.before[before].timing.2!=old || self.inner.proposed[proposed].timing.2!=old ||
           self.inner.before.iter().chain(&self.inner.proposed).any(|head|head.timing.2==receipt.framebuffer) {
            return Err(PreviewError::UnverifiedReadback);
        }
        self.inner.before[before].timing.2=receipt.framebuffer;
        self.inner.proposed[proposed].timing.2=receipt.framebuffer;
        self.advanced_front=true;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn selected_qemu_adapter_does_not_arm_before_matching_publication_ack() {
    use crate::native_presentation_guard::NativePresentationGuard;
    use std::num::NonZeroU64;
    let mut seat=NativePresentationGuard::default();
    seat.arm_initial(true).unwrap();
    let epoch=ModePreviewEpoch{presentation:seat.ticket(true).unwrap(),routing_revision:1};
    let now=Instant::now();
    let queue=NonZeroU64::new(1).unwrap();
    let cookie=NonZeroU64::new(15).unwrap();
    let mode=|timing|OutputMode{connector:1,crtc:2,timing,orientation:OutputOrientation::Normal};
    let mut preview=QemuSelectedModePolicy::from_verified_candidate(epoch,1,queue,cookie,(1,2),
        vec![mode(60004)],vec![mode(74993)],vec![mode(74993)],now,now+Duration::from_secs(1)).unwrap();
    let shown=now+Duration::from_secs(2);
    assert_eq!(preview.tick(Some(epoch),shown),PreviewState::Applying);
    assert!(!preview.may_publish(Some(epoch),now+APPLY_WATCHDOG));
    assert_eq!(preview.accept_publication(queue,queue,Some(epoch),shown),Err(PreviewError::StaleRequest));
    assert!(preview.may_publish(Some(epoch),shown));
    let expires=shown+MODE_CONFIRMATION_WINDOW;
    assert_eq!(preview.accept_publication(queue,cookie,Some(epoch),shown),Ok(PreviewState::AwaitingConfirmation(expires)));
    assert_eq!(preview.tick(Some(epoch),expires-Duration::from_millis(1)),PreviewState::AwaitingConfirmation(expires));
    assert_eq!(preview.tick(None,expires),PreviewState::ReprobeRequired);
}

#[cfg(test)]
#[test]
fn retained_controller_uses_existing_accepted_publication_deadline_and_one_reverse(){
    use crate::native_presentation_guard::NativePresentationGuard;
    use std::num::NonZeroU64;
    let mut seat=NativePresentationGuard::default();
    seat.arm_initial(true).unwrap();
    let epoch=ModePreviewEpoch{presentation:seat.ticket(true).unwrap(),routing_revision:1};
    let now=Instant::now();
    let queue=NonZeroU64::MIN;
    let cookie=NonZeroU64::new(95).unwrap();
    let restore=NonZeroU64::new(96).unwrap();
    let mode=|timing|OutputMode{connector:1,crtc:2,timing,orientation:OutputOrientation::Normal};
    let mut preview=QemuSelectedModePolicy::from_verified_candidate(epoch,1,queue,cookie,(1,2),
        vec![mode(60004)],vec![mode(74993)],vec![mode(74993)],now,now).unwrap();
    assert_eq!(preview.begin_expired_restore(2,Some(epoch),now),Err(PreviewError::InvalidState));
    let shown=now+Duration::from_secs(2);
    preview.accept_publication(queue,cookie,Some(epoch),shown).unwrap();
    let end=shown+MODE_CONFIRMATION_WINDOW;
    assert_eq!(preview.begin_expired_restore(2,Some(epoch),end-Duration::from_millis(1)),Ok(false));
    assert_eq!(preview.begin_expired_restore(2,Some(epoch),end),Ok(true));
    assert_eq!(preview.begin_expired_restore(3,Some(epoch),end),Err(PreviewError::InvalidState));
    preview.verify_restored(2,restore,(1,2),vec![mode(60004)],Some(epoch),end+Duration::from_millis(1)).unwrap();
}
