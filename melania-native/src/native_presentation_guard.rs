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
    pub(crate) fn owner_generation(self)->NonZeroU64 {self.owner}
    /// An independent guard with a larger counter is still not this lease.
    pub(crate) fn is_newer_than(self,previous:Self)->bool {
        self.owner==previous.owner && self.epoch>previous.epoch
    }
    pub(crate) fn protected_generation(self)->Option<NonZeroU64> {
        self.protected_only.then(||NonZeroU64::new(self.epoch)).flatten()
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

/// Same-master installed connector withdrawal. The old normal token and
/// routing revision identify the confirmed scene; the new routing
/// revision must come from the actual survivor dispatcher after detach.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledTopologyKey {
    pub previous_routing:u64,
    pub generation:u64,
    pub survivor:u32,
    pub removed:u32,
}
impl InstalledTopologyKey {
    fn valid(self)->bool {
        self.previous_routing!=0 && self.generation!=0 && self.survivor!=0 &&
            self.removed!=0 && self.survivor!=self.removed
    }
}
pub struct InstalledTopologyFence {
    previous:PresentationToken,
    next_epoch:u64,
    key:InstalledTopologyKey,
    deadline:Instant,
}

/// A fresh actual survivor repaint, produced only inside the KMS worker.
/// This is not a user decision, ordinary frame credit or device lease.
#[derive(Clone,Copy,Debug)]
pub struct InstalledSurvivorProof {
    before:PresentationToken,
    key:InstalledTopologyKey,
    new_routing:u64,
    crtc:u32,
    old_fb:u32,
    actual_fb:u32,
}
impl InstalledSurvivorProof {
    #[allow(dead_code)]
    pub(crate) fn from_verified_flip(
        before:PresentationToken,key:InstalledTopologyKey,new_routing:u64,old_fb:u32,
        receipt:&crate::native_output_dispatch::MultiOutputFlipReceipt,
    )->Option<Self> {
        let crtc=u32::from(receipt.crtc);
        let actual_fb=u32::from(receipt.framebuffer);
        (key.valid() && new_routing!=0 && new_routing!=key.previous_routing &&
            receipt.generation==key.generation && u32::from(receipt.connector)==key.survivor &&
            crtc!=0 && old_fb!=0 && actual_fb!=0 && old_fb!=actual_fb)
            .then_some(Self{before,key,new_routing,crtc,old_fb,actual_fb})
    }
    pub fn routing_revision(self)->u64 {self.new_routing}
    pub fn scanout(self)->(u32,u32,u32) {(self.crtc,self.old_fb,self.actual_fb)}
    pub fn scope(self)->InstalledTopologyKey {self.key}
}

/// Same owned DRM node, actual returning known connector. The previous
/// one-head routing is quarantined until both actual fresh repaint
/// receipts and independent bridge output publication agree.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledReconnectKey {
    pub previous_routing:u64,
    pub generation:u64,
    pub survivor:u32,
    pub returning:u32,
}
impl InstalledReconnectKey {
    fn valid(self)->bool {
        self.previous_routing!=0 && self.generation!=0 && self.survivor!=0 &&
            self.returning!=0 && self.survivor!=self.returning
    }
}
pub struct InstalledReconnectFence {
    previous:PresentationToken,
    next_epoch:u64,
    key:InstalledReconnectKey,
    deadline:Instant,
}
#[derive(Clone,Copy,Debug)]
pub struct InstalledReconnectProof {
    before:PresentationToken,
    key:InstalledReconnectKey,
    new_routing:u64,
    // (connector, CRTC, actual old front, actual acknowledged new front)
    fronts:[(u32,u32,u32,u32);2],
}
impl InstalledReconnectProof {
    #[allow(dead_code)]
    pub(crate) fn from_verified_flips(
        before:PresentationToken,key:InstalledReconnectKey,new_routing:u64,
        original_fronts:[(u32,u32,u32);2],
        receipts:&[crate::native_output_dispatch::MultiOutputFlipReceipt],
    )->Option<Self> {
        if before.normal_generation().is_none() || !key.valid() || new_routing==0 ||
            new_routing==key.previous_routing || receipts.len()!=2 {return None;}
        let mut fronts=[(0,0,0,0);2];
        let mut fb_ids=std::collections::BTreeSet::new();
        let mut crtcs=std::collections::BTreeSet::new();
        for (i,id) in [key.survivor,key.returning].into_iter().enumerate() {
            let mut matching=original_fronts.iter().filter(|(connector,_,_)|*connector==id);
            let (_,crtc,old)=*matching.next()?;
            if matching.next().is_some() || crtc==0 || old==0 || !crtcs.insert(crtc) || !fb_ids.insert(old) {
                return None;
            }
            let mut observed=receipts.iter().filter(|receipt|u32::from(receipt.connector)==id);
            let receipt=observed.next()?;
            let actual=u32::from(receipt.framebuffer);
            if observed.next().is_some() || receipt.generation!=key.generation ||
                u32::from(receipt.crtc)!=crtc || actual==0 || !fb_ids.insert(actual) {
                return None;
            }
            fronts[i]=(id,crtc,old,actual);
        }
        Some(Self{before,key,new_routing,fronts})
    }
    pub fn routing_revision(self)->u64 {self.new_routing}
    pub fn scanout(self)->[(u32,u32,u32,u32);2] {self.fronts}
    pub fn scope(self)->InstalledReconnectKey {self.key}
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
        if before.protected_only || !self.accepts(before,seat_active) || !key.valid() {
            return Err(PresentationError::UnverifiedTopology);
        }
        let deadline=now.checked_add(Duration::from_secs(8)).ok_or(PresentationError::UnverifiedTopology)?;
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
        seat_active:bool,now:Instant,verify_live_scanout:impl FnOnce(QemuPreviewSurvivorProof)->bool,
    )->Result<PresentationToken,PresentationError> {
        if self.phase!=PresentationPhase::TopologyQuarantined {
            return Err(PresentationError::UnverifiedTopology);
        }
        if !seat_active || now>=fence.deadline || self.owner!=Some(fence.previous.owner) ||
            self.epoch!=fence.next_epoch || fence.previous!=proof.before ||
            fence.key!=proof.key || !verify_live_scanout(proof) {
            self.revoke();
            return Err(PresentationError::UnverifiedTopology);
        }
        self.phase=PresentationPhase::Active;
        self.ticket(seat_active).ok_or(PresentationError::UnverifiedTopology)
    }

    /// Quarantine the old ordinary token before installed output recovery.
    /// The caller must fence ordinary frame submission and independently
    /// check the named actual same-master connector loss first.
    pub fn begin_installed_withdrawal(
        &mut self,before:PresentationToken,seat_active:bool,key:InstalledTopologyKey,now:Instant,
    )->Result<InstalledTopologyFence,PresentationError> {
        if before.protected_only || !self.accepts(before,seat_active) || !key.valid() {
            return Err(PresentationError::UnverifiedTopology);
        }
        let deadline=now.checked_add(Duration::from_secs(8)).ok_or(PresentationError::UnverifiedTopology)?;
        let next_epoch=self.epoch.checked_add(1).ok_or(PresentationError::GenerationExhausted)?;
        self.phase=PresentationPhase::TopologyQuarantined;
        self.epoch=next_epoch;
        Ok(InstalledTopologyFence{previous:before,next_epoch,key,deadline})
    }

    /// The bridge must independently verify the exact same live DRM node,
    /// actual surviving KMS route/mode/front, detached orphan and new
    /// scene publication. Expired, wrong or uncertain proof fails closed.
    pub fn finish_installed_withdrawal(
        &mut self,fence:InstalledTopologyFence,proof:InstalledSurvivorProof,
        seat_active:bool,now:Instant,verify_live_scanout:impl FnOnce(InstalledSurvivorProof)->bool,
    )->Result<PresentationToken,PresentationError> {
        if self.phase!=PresentationPhase::TopologyQuarantined {
            return Err(PresentationError::UnverifiedTopology);
        }
        if !seat_active || now>=fence.deadline || self.owner!=Some(fence.previous.owner) ||
            self.epoch!=fence.next_epoch || fence.previous!=proof.before ||
            fence.key!=proof.key || proof.new_routing==fence.key.previous_routing ||
            !verify_live_scanout(proof) {
            self.revoke();
            return Err(PresentationError::UnverifiedTopology);
        }
        self.phase=PresentationPhase::Active;
        self.ticket(seat_active).ok_or(PresentationError::UnverifiedTopology)
    }

    pub fn begin_installed_reconnect(
        &mut self,before:PresentationToken,seat_active:bool,key:InstalledReconnectKey,now:Instant,
    )->Result<InstalledReconnectFence,PresentationError> {
        if before.protected_only || !self.accepts(before,seat_active) || !key.valid() {
            return Err(PresentationError::UnverifiedTopology);
        }
        let deadline=now.checked_add(Duration::from_secs(8)).ok_or(PresentationError::UnverifiedTopology)?;
        let next_epoch=self.epoch.checked_add(1).ok_or(PresentationError::GenerationExhausted)?;
        self.phase=PresentationPhase::TopologyQuarantined;
        self.epoch=next_epoch;
        Ok(InstalledReconnectFence{previous:before,next_epoch,key,deadline})
    }

    pub fn finish_installed_reconnect(
        &mut self,fence:InstalledReconnectFence,proof:InstalledReconnectProof,
        seat_active:bool,now:Instant,verify_live_scanout:impl FnOnce(InstalledReconnectProof)->bool,
    )->Result<PresentationToken,PresentationError> {
        if self.phase!=PresentationPhase::TopologyQuarantined {
            return Err(PresentationError::UnverifiedTopology);
        }
        if !seat_active || now>=fence.deadline || self.owner!=Some(fence.previous.owner) ||
            self.epoch!=fence.next_epoch || fence.previous!=proof.before ||
            fence.key!=proof.key || proof.new_routing==fence.key.previous_routing ||
            !verify_live_scanout(proof) {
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

    /// Mint a renderer-only successor without reopening the revoked bridge.
    /// The installed wake renderer additionally checks the fresh DRM route.
    #[doc(hidden)]
    pub fn installed_protected_successor(&self)->Result<Self,PresentationError> {
        let mut protected=Self{
            phase:self.phase,epoch:self.epoch,owner:self.owner,protected_only:true,
        };
        protected.arm_fresh_lease(true)?;
        Ok(protected)
    }

    /// Stage a new ordinary epoch for a checked installed wake receipt.
    /// The caller still needs the worker's confirmation and must not
    /// replace the live bridge guard while staging this epoch.
    pub(crate) fn stage_installed_normal_successor(
        &self,protected:PresentationToken,seat_active:bool,
    )->Result<Self,PresentationError> {
        if !seat_active {return Err(PresentationError::SeatInactive);}
        if !self.permanently_revoked() || self.protected_only ||
            self.owner!=Some(protected.owner) || !protected.protected_only ||
            self.epoch.checked_add(1)!=Some(protected.epoch) {
            return Err(PresentationError::UnverifiedTopology);
        }
        let epoch=protected.epoch.checked_add(1).ok_or(PresentationError::GenerationExhausted)?;
        Ok(Self{phase:PresentationPhase::Active,epoch,owner:self.owner,protected_only:false})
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

    /// A topology fence has no ordinary presentation ticket. It may
    /// retain an unsampled same-role repaint while the active seat remains
    /// owned; this is not authority to submit or complete a frame.
    pub fn topology_quarantined(&self,seat_active:bool)->bool {
        seat_active && self.owner.is_some() && !self.protected_only &&
            self.phase==PresentationPhase::TopologyQuarantined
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
    #[test]
    fn installed_scale_plan_withdrawal_retires_old_token_and_rejects_stale_survivor_receipt() {
        use crate::native_output_dispatch::MultiOutputFlipReceipt;
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let before=guard.ticket(true).unwrap();
        let key=InstalledTopologyKey{previous_routing:7,generation:99,survivor:4,removed:5};
        let now=Instant::now();
        let receipt=MultiOutputFlipReceipt{connector:drm::control::from_u32(4).unwrap(),
            crtc:drm::control::from_u32(12).unwrap(),framebuffer:drm::control::from_u32(23).unwrap(),
            generation:99,vblank:100};
        assert!(InstalledSurvivorProof::from_verified_flip(before,key,7,22,&receipt).is_none());
        let proof=InstalledSurvivorProof::from_verified_flip(before,key,8,22,&receipt).unwrap();
        assert!(!guard.topology_quarantined(true));
        let fence=guard.begin_installed_withdrawal(before,true,key,now).unwrap();
        assert_eq!(guard.ticket(true),None);
        assert!(guard.topology_quarantined(true));
        assert!(!guard.topology_quarantined(false));
        let next=guard.finish_installed_withdrawal(fence,proof,true,now,|owned|
            owned.scanout()==(12,22,23) && owned.routing_revision()==8).unwrap();
        assert_ne!(before,next);
        assert!(!guard.accepts(before,true));
        assert!(guard.accepts(next,true));
        assert!(!guard.topology_quarantined(true));
        let fence=guard.begin_installed_withdrawal(next,true,key,now).unwrap();
        assert!(guard.finish_installed_withdrawal(fence,proof,true,now,|_|true).is_err());
        assert!(guard.permanently_revoked());
        assert!(!guard.topology_quarantined(true));
    }


    #[test]
    fn installed_scale_plan_reconnect_requires_two_new_distinct_actual_receipts_and_new_routing() {
        use crate::native_output_dispatch::MultiOutputFlipReceipt;
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let before=guard.ticket(true).unwrap();
        let key=InstalledReconnectKey{previous_routing:8,generation:101,survivor:4,returning:5};
        let now=Instant::now();
        let receipt=|connector,crtc,fb,generation|MultiOutputFlipReceipt{
            connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            framebuffer:drm::control::from_u32(fb).unwrap(),generation,vblank:100};
        let old=[(4,12,23),(5,13,30)];
        let good=[receipt(4,12,22,101),receipt(5,13,31,101)];
        assert!(InstalledReconnectProof::from_verified_flips(before,key,8,old,&good).is_none());
        assert!(InstalledReconnectProof::from_verified_flips(before,key,9,old,&good[..1]).is_none());
        assert!(InstalledReconnectProof::from_verified_flips(before,key,9,old,&[good[0],receipt(5,13,23,101)]).is_none());
        assert!(InstalledReconnectProof::from_verified_flips(before,key,9,old,&[good[0],receipt(5,13,31,100)]).is_none());
        let proof=InstalledReconnectProof::from_verified_flips(before,key,9,old,&good).unwrap();
        let fence=guard.begin_installed_reconnect(before,true,key,now).unwrap();
        assert_eq!(guard.ticket(true),None);
        let fresh=guard.finish_installed_reconnect(fence,proof,true,now,|owned|
            owned.scanout()==[(4,12,23,22),(5,13,30,31)] && owned.routing_revision()==9).unwrap();
        assert!(!guard.accepts(before,true));
        assert!(guard.accepts(fresh,true));
        let fence=guard.begin_installed_reconnect(fresh,true,key,now).unwrap();
        assert!(guard.finish_installed_reconnect(fence,proof,true,now,|_|true).is_err());
        assert!(guard.permanently_revoked());
    }

    #[test]
    fn installed_wake_token_cannot_reopen_the_revoked_bridge() {
        let mut bridge=NativePresentationGuard::default();
        bridge.arm_initial(true).unwrap();
        let stale=bridge.ticket(true).unwrap();
        assert!(bridge.installed_protected_successor().is_err());
        bridge.revoke();
        let local=bridge.installed_protected_successor().unwrap();
        let fresh=local.ticket(true).unwrap();
        assert!(fresh.is_newer_than(stale));
        assert!(fresh.normal_generation().is_none());
        assert!(!local.accepts(stale,true));
        assert!(!bridge.accepts(fresh,true));
        assert!(bridge.permanently_revoked());
    }


    #[test]
    fn installed_normal_successor_rejects_stale_and_foreign_protected_epochs() {
        let mut original=NativePresentationGuard::default();
        original.arm_initial(true).unwrap();
        let initial=original.ticket(true).unwrap();
        assert!(original.stage_installed_normal_successor(initial,true).is_err());
        original.revoke();
        let protected=original.installed_protected_successor().unwrap();
        let current=protected.ticket(true).unwrap();
        assert!(original.stage_installed_normal_successor(current,false).is_err());
        let next=original.stage_installed_normal_successor(current,true).unwrap();
        assert!(next.ticket(true).unwrap().is_newer_than(current));
        assert!(next.ticket(true).unwrap().normal_generation().is_some());
        assert!(!next.accepts(current,true) && !next.accepts(initial,true));
        assert!(original.ticket(true).is_none());
        let mut foreign=NativePresentationGuard::default();
        foreign.arm_initial(true).unwrap();
        foreign.revoke();
        let foreign=foreign.installed_protected_successor().unwrap().ticket(true).unwrap();
        assert!(original.stage_installed_normal_successor(foreign,true).is_err());
        original.revoke();
        assert!(original.stage_installed_normal_successor(current,true).is_err());
    }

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
            proof.scanout()==(35,52,51)).unwrap();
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
                now+Duration::from_secs(if failure==2 {8}else{0}),|_|failure!=3),
                Err(PresentationError::UnverifiedTopology));
            assert!(guard.permanently_revoked());
            assert!(guard.ticket(true).is_none());
        }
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
