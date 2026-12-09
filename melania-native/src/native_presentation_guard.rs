//! Stage 89: epoch-bound presentation authorization for the isolated QEMU bridge.
//!
//! An ACK from an external DRM/KMS worker cannot grant wl_surface.frame or
//! wl_buffer.release after libseat loses the VT. The *same* generation must
//! be active at queue time and at CRTC acknowledgement time.
//!
//! Deliberately fail-closed: after a pause, a later ActivateSession does not
//! re-arm this guard. Re-arming requires a separate, real re-acquisition and
//! revalidation of the DRM master, output configuration and framebuffer
//! lifetime. This is NOT production KMS ownership or a native login session.

use std::{num::NonZeroU64,sync::atomic::{AtomicU64,Ordering},time::{Duration,Instant}};

static NEXT_PRESENTATION_OWNER:AtomicU64=AtomicU64::new(1);

pub(crate) fn fresh_generation(counter:&AtomicU64)->Option<NonZeroU64> {
    let mut current=counter.load(Ordering::Relaxed);
    loop {
        let next=current.checked_add(1)?;
        match counter.compare_exchange_weak(current,next,Ordering::Relaxed,Ordering::Relaxed) {
            Ok(_) => return NonZeroU64::new(current),
            Err(observed) => current=observed,
        }
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct PresentationToken { owner:NonZeroU64, epoch:u64, protected_only:bool }
impl PresentationToken {
    /// An independent guard with a larger counter is still not this lease.
    pub(crate) fn is_newer_than(self,previous:Self)->bool {
        self.owner==previous.owner && self.epoch>previous.epoch
    }
    pub(crate) fn normal_generation(self)->Option<NonZeroU64> {
        (!self.protected_only).then(||NonZeroU64::new(self.epoch)).flatten()
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PresentationPhase { Cold, Active, TopologyQuarantined, Revoked }

impl Default for PresentationPhase {
    fn default()->Self {Self::Cold}
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PresentationError { SeatInactive, AlreadyStarted, GenerationExhausted, UnverifiedTopology }

/// A single, known secondary withdrawal from one exact live QEMU preview.
/// This represents previously observed topology, not a local request.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct QemuPreviewTopologyKey {
    pub catalog_revision:u64,
    pub survivor:u32,
    pub removed:u32,
}
impl QemuPreviewTopologyKey {
    fn valid(self)->bool {
        self.catalog_revision!=0 && self.survivor!=0 && self.removed!=0 && self.survivor!=self.removed
    }
}

/// One-shot capability for the currently quarantined topology generation.
/// Not a lease or permission to enable input while the output changes.
pub struct QemuPreviewTopologyFence {
    previous:PresentationToken,
    next_epoch:u64,
    key:QemuPreviewTopologyKey,
    deadline:Instant,
}

/// A fresh survivor page flip after rollback, pinned by the KMS worker.
/// Only native library implementation code can construct this receipt;
/// neither Settings nor any Wayland message can provide one.
#[derive(Clone,Copy,Debug)]
pub struct QemuPreviewSurvivorProof {
    before:PresentationToken,
    key:QemuPreviewTopologyKey,
    crtc:u32,
    old_fb:u32,
    actual_fb:u32,
}
impl QemuPreviewSurvivorProof {
    pub(crate) fn from_verified_flip(
        before:PresentationToken,key:QemuPreviewTopologyKey,crtc:u32,old_fb:u32,actual_fb:u32,
    )->Option<Self> {
        (key.valid() && crtc!=0 && old_fb!=0 && actual_fb!=0 && old_fb!=actual_fb)
            .then_some(Self{before,key,crtc,old_fb,actual_fb})
    }
    pub fn scanout(self)->(u32,u32,u32) {(self.crtc,self.old_fb,self.actual_fb)}
}

#[derive(Default,Debug)]
pub struct NativePresentationGuard {
    phase:PresentationPhase,
    epoch:u64,
    owner:Option<NonZeroU64>,
    protected_only:bool,
}

impl NativePresentationGuard {
    /// Called exactly once on the initially active QEMU libseat generation.
    /// Merely receiving ActivateSession later must not bypass VT rollback.
    pub fn arm_initial(&mut self,seat_active:bool)->Result<(),PresentationError> {
        if self.phase!=PresentationPhase::Cold {
            return Err(PresentationError::AlreadyStarted);
        }
        if !seat_active {return Err(PresentationError::SeatInactive);}
        let owner=fresh_generation(&NEXT_PRESENTATION_OWNER)
            .ok_or(PresentationError::GenerationExhausted)?;
        self.owner=Some(owner);
        self.epoch=1;
        self.phase=PresentationPhase::Active;
        Ok(())
    }

    /// Reopen only for a separately validated fresh KMS lease. The caller
    /// must keep protocol and input admission closed through first scanout.
    /// ActivateSession alone must never call this method.
    pub fn arm_fresh_lease(&mut self, fresh_verified_lease:bool)->Result<(),PresentationError> {
        if self.phase!=PresentationPhase::Revoked {
            return Err(PresentationError::AlreadyStarted);
        }
        if !fresh_verified_lease {return Err(PresentationError::SeatInactive);}
        if self.owner.is_none() {return Err(PresentationError::AlreadyStarted);}
        self.epoch=self.epoch.checked_add(1).ok_or(PresentationError::GenerationExhausted)?;
        self.phase=PresentationPhase::Active;
        Ok(())
    }

    /// Quarantine one exact same-master connector loss. Only the isolated
    /// preview bridge may request this while the independent seat remains
    /// active; a SeatPause, removal of the DRM node, or unknown GPU event
    /// still calls revoke() and can never be recovered by this path.
    pub fn begin_qemu_preview_withdrawal(
        &mut self,before:PresentationToken,seat_active:bool,key:QemuPreviewTopologyKey,now:Instant,
    )->Result<QemuPreviewTopologyFence,PresentationError> {
        self.begin_qemu_preview_withdrawal_before(before,seat_active,key,now,None)
    }

    /// The caller can pin the earlier deadline from a verified preview.
    /// A topology hint must never extend the confirmation window.
    pub fn begin_qemu_preview_withdrawal_before(
        &mut self,before:PresentationToken,seat_active:bool,key:QemuPreviewTopologyKey,
        now:Instant,preview_deadline:Option<Instant>,
    )->Result<QemuPreviewTopologyFence,PresentationError> {
        if before.protected_only || !self.accepts(before,seat_active) || !key.valid() {
            return Err(PresentationError::UnverifiedTopology);
        }
        let limit=now.checked_add(Duration::from_secs(8)).ok_or(PresentationError::UnverifiedTopology)?;
        let deadline=preview_deadline.map_or(limit,|at|at.min(limit));
        if deadline<=now {
            self.revoke();
            return Err(PresentationError::UnverifiedTopology);
        }
        let next_epoch=self.epoch.checked_add(1).ok_or(PresentationError::GenerationExhausted)?;
        self.phase=PresentationPhase::TopologyQuarantined;
        self.epoch=next_epoch;
        Ok(QemuPreviewTopologyFence{previous:before,next_epoch,key,deadline})
    }

    /// The caller checks the still-owned current FD, exact live survivor
    /// connector/CRTC/full timing/framebuffer and exact withdrawn route.
    /// No pending client ACK or input grab can be resumed from the epoch
    /// before the fence. A failed/unverified withdrawal stays fail-closed.
    pub fn finish_qemu_preview_withdrawal(
        &mut self,fence:QemuPreviewTopologyFence,proof:QemuPreviewSurvivorProof,
        seat_active:bool,now:Instant,
        verify_live_scanout:impl FnOnce(QemuPreviewSurvivorProof)->(bool,Instant),
    )->Result<PresentationToken,PresentationError> {
        if self.phase!=PresentationPhase::TopologyQuarantined {
            return Err(PresentationError::UnverifiedTopology);
        }
        if !seat_active || now>=fence.deadline || self.owner!=Some(fence.previous.owner) ||
            self.epoch!=fence.next_epoch || fence.previous!=proof.before ||
            fence.key!=proof.key {
            self.revoke();
            return Err(PresentationError::UnverifiedTopology);
        }
        let (verified,completed)=verify_live_scanout(proof);
        if !verified || completed<now || completed>=fence.deadline {
            self.revoke();
            return Err(PresentationError::UnverifiedTopology);
        }
        self.phase=PresentationPhase::Active;
        self.ticket(seat_active).ok_or(PresentationError::UnverifiedTopology)
    }

    /// One-shot QEMU protection probe: give the black-only presenter an
    /// isolated newer token without ever rearming the Wayland admission guard.
    pub(crate) fn qemu_protected_successor(&self, fresh_verified_lease:bool)->Result<Self,PresentationError> {
        let mut protected=Self{
            phase:self.phase,epoch:self.epoch,owner:self.owner,protected_only:true,
        };
        protected.arm_fresh_lease(fresh_verified_lease)?;
        Ok(protected)
    }

    /// Reacquisition for the disposable authenticated-wake presenter.
    /// The caller's live Wayland guard remains revoked.
    pub(crate) fn qemu_replay_successor(&self, verified:bool)->Result<Self,PresentationError> {
        if self.protected_only {return Err(PresentationError::AlreadyStarted);}
        let mut local=Self{phase:self.phase,epoch:self.epoch,owner:self.owner,protected_only:false};
        local.arm_fresh_lease(verified)?;
        Ok(local)
    }

    pub fn phase(&self)->PresentationPhase {self.phase}

    /// A seat pause or libinput resume failure invalidates every outstanding
    /// worker job, whether or not the worker later reports an actual FB_ID.
    pub fn revoke(&mut self) {
        self.epoch=self.epoch.saturating_add(1);
        self.phase=PresentationPhase::Revoked;
    }

    /// A token proves only that the caller observed an active seat when
    /// enqueueing the frame. It is NOT permission to acquire DRM master.
    pub fn ticket(&self,seat_active:bool)->Option<PresentationToken> {
        (seat_active && self.phase==PresentationPhase::Active)
            .then_some(PresentationToken{owner:self.owner?,epoch:self.epoch,protected_only:self.protected_only})
    }

    /// The KMS presenter and callback path must both check the original
    /// ticket, even if libseat has since emitted ActivateSession.
    pub fn accepts(&self,token:PresentationToken,seat_active:bool)->bool {
        self.ticket(seat_active)==Some(token)
    }

    pub fn permanently_revoked(&self)->bool {
        self.phase==PresentationPhase::Revoked
    }

    /// This guard alone never authorizes an installable native login session.
    pub fn native_login_authorized(&self)->bool {false}
}

/// An epoch stamp belongs to the Wayland buffer resource, not to the
/// cached EGL texture (which may have been retired on wl_buffer.release).
/// Keys must be backend object identities, not reusable wire object ids.
pub struct DmabufEpochs<K>(std::collections::HashMap<K,PresentationToken>);

impl<K> Default for DmabufEpochs<K> {
    fn default()->Self {Self(std::collections::HashMap::new())}
}

impl<K:Eq+std::hash::Hash> DmabufEpochs<K> {
    const MAX_LIVE_BUFFERS:usize=256;

    pub fn has_capacity(&self)->bool {self.0.len()<Self::MAX_LIVE_BUFFERS}

    pub fn remember(&mut self,object:K,epoch:PresentationToken)->bool {
        if !self.has_capacity() {return false;}
        match self.0.entry(object) {
            std::collections::hash_map::Entry::Vacant(slot)=>{slot.insert(epoch);true},
            std::collections::hash_map::Entry::Occupied(_)=>false,
        }
    }

    pub fn admits(&self,object:&K,epoch:Option<PresentationToken>)->bool {
        epoch.is_some_and(|epoch| self.0.get(object)==Some(&epoch))
    }

    pub fn forget(&mut self,object:&K) {self.0.remove(object);}
    pub fn revoke(&mut self) {self.0.clear();}
}

#[cfg(test)]
mod tests {
    use super::*;

    fn topology_key()->QemuPreviewTopologyKey {
        QemuPreviewTopologyKey{catalog_revision:7,survivor:36,removed:43}
    }

    #[test]
    fn connector_departure_fences_old_presentations_until_exact_live_confirmation() {
        let now=Instant::now();
        let key=topology_key();
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let old=guard.ticket(true).unwrap();
        let fence=guard.begin_qemu_preview_withdrawal(old,true,key,now).unwrap();
        assert_eq!(guard.phase(),PresentationPhase::TopologyQuarantined);
        assert!(guard.ticket(true).is_none());
        assert_eq!(guard.arm_fresh_lease(true),Err(PresentationError::AlreadyStarted));
        assert!(QemuPreviewSurvivorProof::from_verified_flip(old,key,35,52,52).is_none());
        let proof=QemuPreviewSurvivorProof::from_verified_flip(old,key,35,52,51).unwrap();
        let fresh=guard.finish_qemu_preview_withdrawal(fence,proof,true,now,|proof|
            (proof.scanout()==(35,52,51),now)).unwrap();
        assert!(fresh.is_newer_than(old));
        assert!(guard.accepts(fresh,true));
        assert!(!guard.accepts(old,true));
        assert!(!guard.native_login_authorized());
    }

    #[test]
    fn unmatched_expired_or_unreadable_withdrawal_permanently_revokes_that_lease() {
        for failure in 0..4 {
            let now=Instant::now();
            let key=topology_key();
            let mut guard=NativePresentationGuard::default();
            guard.arm_initial(true).unwrap();
            let old=guard.ticket(true).unwrap();
            let fence=guard.begin_qemu_preview_withdrawal(old,true,key,now).unwrap();
            let wrong=QemuPreviewTopologyKey{catalog_revision:8,..key};
            let proof=QemuPreviewSurvivorProof::from_verified_flip(old,if failure==0 {wrong}else{key},35,52,51).unwrap();
            assert_eq!(guard.finish_qemu_preview_withdrawal(fence,proof,failure!=1,
                now+Duration::from_secs(if failure==2 {8}else{0}),|_|(failure!=3,now)),
                Err(PresentationError::UnverifiedTopology));
            assert!(guard.permanently_revoked());
            assert!(guard.ticket(true).is_none());
        }
    }

    #[test]
    fn connector_proof_cannot_outlive_the_preview_or_count_readback_after_the_fence() {
        let now=Instant::now();
        let key=topology_key();
        for (limit,completed,reopens) in [(2,1,true),(2,2,false),(50,8,false)] {
            let mut guard=NativePresentationGuard::default();
            guard.arm_initial(true).unwrap();
            let old=guard.ticket(true).unwrap();
            let fence=guard.begin_qemu_preview_withdrawal_before(
                old,true,key,now,Some(now+Duration::from_secs(limit))).unwrap();
            assert!(guard.ticket(true).is_none());
            let proof=QemuPreviewSurvivorProof::from_verified_flip(old,key,35,52,51).unwrap();
            let result=guard.finish_qemu_preview_withdrawal(fence,proof,true,now,
                |_|(true,now+Duration::from_secs(completed)));
            assert_eq!(result.is_ok(),reopens);
            assert_eq!(guard.permanently_revoked(),!reopens);
        }
        let mut expired=NativePresentationGuard::default();
        expired.arm_initial(true).unwrap();
        let old=expired.ticket(true).unwrap();
        assert!(expired.begin_qemu_preview_withdrawal_before(old,true,key,now,Some(now)).is_err());
        assert!(expired.permanently_revoked());
    }

    #[test]
    fn seat_loss_wins_even_with_a_correct_survivor_receipt() {
        let now=Instant::now();
        let key=topology_key();
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let old=guard.ticket(true).unwrap();
        let fence=guard.begin_qemu_preview_withdrawal(old,true,key,now).unwrap();
        let proof=QemuPreviewSurvivorProof::from_verified_flip(old,key,35,52,51).unwrap();
        guard.revoke();
        assert_eq!(guard.finish_qemu_preview_withdrawal(fence,proof,true,now,|_|panic!("lost seat must not recheck")),
            Err(PresentationError::UnverifiedTopology));
        assert!(guard.ticket(true).is_none());
    }

    #[test]
    fn dmabuf_resource_remains_current_after_render_but_not_across_lease() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let initial=guard.ticket(true).unwrap();
        let mut resources=DmabufEpochs::default();
        assert!(resources.remember(45u32,initial));
        assert!(resources.admits(&45,guard.ticket(true)));
        assert!(!resources.admits(&45,guard.ticket(false)));
        assert!(!resources.remember(45,initial));
        guard.revoke();
        assert!(!resources.admits(&45,guard.ticket(true)));
        guard.arm_fresh_lease(true).unwrap();
        assert!(!resources.admits(&45,guard.ticket(true)));
        resources.revoke();
        let fresh=guard.ticket(true).unwrap();
        assert!(resources.remember(46,fresh));
        assert!(!resources.admits(&45,Some(fresh)));
        assert!(resources.admits(&46,Some(fresh)));
        resources.forget(&46);
        assert!(!resources.admits(&46,Some(fresh)));
    }

    #[test]
    fn dmabuf_resource_ids_are_bounded_independently_of_texture_cache() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let token=guard.ticket(true).unwrap();
        let mut resources=DmabufEpochs::default();
        for object in 0..DmabufEpochs::<usize>::MAX_LIVE_BUFFERS {
            assert!(resources.remember(object,token));
        }
        assert!(!resources.has_capacity());
        assert!(!resources.remember(512,token));
        resources.forget(&0);
        assert!(resources.remember(512,token));
        assert!(resources.admits(&512,Some(token)));
    }

    #[test]
    fn cold_seat_and_inactive_seat_never_present() {
        let mut guard=NativePresentationGuard::default();
        assert_eq!(guard.phase(),PresentationPhase::Cold);
        assert!(guard.ticket(true).is_none());
        assert_eq!(guard.arm_initial(false),Err(PresentationError::SeatInactive));
        assert!(guard.ticket(false).is_none());
        assert!(!guard.native_login_authorized());
    }

    #[test]
    fn in_flight_frame_is_valid_only_on_its_original_active_seat() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let token=guard.ticket(true).unwrap();
        assert!(guard.accepts(token,true));
        assert!(!guard.accepts(token,false));
        guard.revoke();
        assert_eq!(guard.phase(),PresentationPhase::Revoked);
        assert!(!guard.accepts(token,true));
        assert!(guard.ticket(true).is_none());
    }

    #[test]
    fn resume_without_full_drm_rollback_is_not_rearmed() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        guard.revoke();
        assert_eq!(guard.arm_initial(true),Err(PresentationError::AlreadyStarted));
        assert!(guard.permanently_revoked());
        assert!(guard.ticket(true).is_none());
        assert!(!guard.native_login_authorized());
    }

    #[test]
    fn reopening_a_verified_lease_does_not_resurrect_stale_tickets() {
        let mut guard=NativePresentationGuard::default();
        assert_eq!(guard.arm_fresh_lease(true),Err(PresentationError::AlreadyStarted));
        guard.arm_initial(true).unwrap();
        let stale=guard.ticket(true).unwrap();
        guard.revoke();
        assert_eq!(guard.arm_fresh_lease(false),Err(PresentationError::SeatInactive));
        assert!(guard.ticket(true).is_none());
        guard.arm_fresh_lease(true).unwrap();
        let fresh=guard.ticket(true).unwrap();
        assert_ne!(stale,fresh);
        assert!(guard.accepts(fresh,true));
        assert!(!guard.accepts(stale,true));
    }

    #[test]
    fn presentation_generation_exhaustion_cannot_wrap_to_a_prior_owner() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        guard.epoch=u64::MAX-1;
        guard.revoke();
        assert_eq!(guard.arm_fresh_lease(true),Err(PresentationError::GenerationExhausted));
        assert!(guard.ticket(true).is_none());
    }

    #[test]
    fn repeated_revocation_cannot_revalidate_queued_frames() {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let old=guard.ticket(true).unwrap();
        guard.revoke();
        guard.revoke();
        assert!(!guard.accepts(old,true));
        assert!(guard.ticket(true).is_none());
    }
}
