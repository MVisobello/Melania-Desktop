//! Session lock sequencing: a state machine, not a secure lockscreen.
//! The UI must cover ALL outputs and input isolation must be confirmed
//! before a session may report Locked. No password handling occurs here.
use crate::native_wake_auth::{
    Password, ScopedAttemptStatus, SessionAuthReceipt, SessionAuthSupervisor, SessionReauthScope,
};
use std::io;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReauthProgress {
    Idle,
    Verifying,
    Denied,
    Restoring,
}

/// Session-owned adapter for a protected password UI. The UI can request
/// verification and observe progress, but cannot create a receipt.
/// The bridge owns this instance and may revoke it during seat loss.
/// This does not expose a credential request to Wayland clients.
#[derive(Default)]
pub struct SessionReauth {
    auth: SessionAuthSupervisor,
    live_outputs: Option<Vec<u32>>,
}

impl SessionReauth {
    pub(crate) fn submit(
        &mut self, lock: &SessionLock, scope: SessionReauthScope,
        active_outputs: &[u32], password: Password,
    ) -> io::Result<()> {
        if !lock.current_auth_target(scope, active_outputs) {
            self.revoke();
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        self.auth.begin_session(scope, password)?;
        self.live_outputs = Some(active_outputs.to_vec());
        Ok(())
    }

    pub(crate) fn poll(
        &mut self, lock: &mut SessionLock, scope: SessionReauthScope, active_outputs: &[u32],
    ) -> ReauthProgress {
        if self.live_outputs.as_deref() != Some(active_outputs)
            || !lock.current_auth_target(scope, active_outputs) {
            self.revoke();
        }
        match self.auth.poll(scope) {
            ScopedAttemptStatus::Idle => ReauthProgress::Idle,
            ScopedAttemptStatus::Waiting => ReauthProgress::Verifying,
            ScopedAttemptStatus::Denied => {
                self.live_outputs = None;
                ReauthProgress::Denied
            }
            ScopedAttemptStatus::Verified(receipt) => {
                self.live_outputs = None;
                if lock.request_authenticated_unlock(&mut self.auth, receipt, scope, active_outputs) {
                    ReauthProgress::Restoring
                } else {
                    self.revoke();
                    ReauthProgress::Denied
                }
            }
        }
    }

    pub(crate) fn revoke(&mut self) {
        self.live_outputs = None;
        self.auth.revoke();
    }

    /// Called by the bridge before clearing the current seat's focus and grabs.
    /// Pending auth and rendering evidence are invalid after any such loss.
    /// Leave an ordinary unlocked session unlocked; a protected session
    /// stays isolated and must prove coverage again before authentication.
    pub fn invalidate_for_seat_loss(&mut self, lock: &mut SessionLock) {
        self.revoke();
        if lock.input_blocked() {
            lock.revoke_on_output_change();
        }
    }
}


#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LockPhase {Unlocked,LockRequested,Locked,UnlockRequested}
/// One expected output of the authenticated restore transaction. The token
/// does not itself prove a presentation; the backend must verify its receipt.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct DesktopRestoreTicket { revision:u64, output:u32 }

#[derive(Debug,Default)]
pub struct SessionLock {
    phase:LockPhase,revision:u64,
    restore:Vec<(DesktopRestoreTicket,bool)>,
}
impl Default for LockPhase {fn default()->Self {Self::Unlocked}}
impl SessionLock {
    pub fn phase(&self)->LockPhase {self.phase}
    pub fn revision(&self)->u64 {self.revision}
    fn set(&mut self,new:LockPhase) {
        self.phase=new;
        self.revision=self.revision.wrapping_add(1);
    }
    pub fn request_lock(&mut self)->bool {
        if self.phase!=LockPhase::Unlocked {return false;}
        self.set(LockPhase::LockRequested);true
    }
    // The model can stand in for the backend in unit tests only. A
    // production renderer must supply verified output and seat evidence.
    #[cfg(test)]
    fn confirm_outputs_covered(&mut self,all_outputs:bool,input_isolated:bool)->bool{
        if self.phase!=LockPhase::LockRequested || !all_outputs || !input_isolated {
            return false;
        }
        self.set(LockPhase::Locked);true
    }
    /// Consumes only an ordinary, current-session PAM receipt. Even a
    /// successful result starts restore, not permission to route input.
    fn request_authenticated_unlock(
        &mut self, auth: &mut SessionAuthSupervisor, receipt: SessionAuthReceipt,
        current: SessionReauthScope, active_outputs: &[u32],
    ) -> bool {
        if !self.current_auth_target(current, active_outputs)
            || !auth.consume(receipt, current) {
            return false;
        }
        self.start_restore(active_outputs);
        true
    }
    fn current_auth_target(&self, scope: SessionReauthScope, outputs: &[u32]) -> bool {
        scope.lock.get() == self.revision && self.can_restore(outputs)
    }
    fn can_restore(&self, active_outputs: &[u32]) -> bool {
        self.phase == LockPhase::Locked && !active_outputs.is_empty() &&
            active_outputs.len() <= crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS &&
            active_outputs.iter().enumerate().all(|(i,id)| *id != 0 && !active_outputs[..i].contains(id))
    }
    fn start_restore(&mut self,active_outputs:&[u32]) {
        self.set(LockPhase::UnlockRequested);
        self.restore=active_outputs.iter().map(|&output|
            (DesktopRestoreTicket {revision:self.revision,output},false)).collect();
    }
    #[cfg(test)]
    fn request_model_restore(&mut self,active_outputs:&[u32])->bool {
        if !self.can_restore(active_outputs) {return false;}
        self.start_restore(active_outputs);
        true
    }
    pub fn pending_restore_ticket(&self,output:u32)->Option<DesktopRestoreTicket>{
        if self.phase!=LockPhase::UnlockRequested {return None;}
        self.restore.iter().find(|(ticket,confirmed)|ticket.output==output && !*confirmed)
            .map(|(ticket,_)|*ticket)
    }
    /// Backend-only: call for an accepted desktop presentation on this output
    /// after verifying the actual route, not on request, callback or timeout.
    pub(crate) fn confirm_restored_output(&mut self,ticket:DesktopRestoreTicket)->bool {
        if self.phase!=LockPhase::UnlockRequested || ticket.revision!=self.revision {return false;}
        let Some((_,confirmed))=self.restore.iter_mut()
            .find(|(current,confirmed)|*current==ticket && !*confirmed) else {return false;};
        *confirmed=true;
        true
    }
    pub fn confirm_unlocked(&mut self)->bool {
        if self.phase!=LockPhase::UnlockRequested || self.restore.is_empty() ||
            self.restore.iter().any(|(_,confirmed)|!*confirmed) {return false;}
        self.restore.clear();
        self.set(LockPhase::Unlocked);true
    }
    /// A VT pause or output hotplug must cancel unlock and require
    /// verification of screen coverage before processing further input.
    pub fn revoke_on_output_change(&mut self){
        self.restore.clear();
        // A second hotplug or seat change may arrive while the renderer
        // is still covering outputs. It must retire that attempt too.
        self.set(LockPhase::LockRequested);
    }
    pub fn input_blocked(&self)->bool {self.phase!=LockPhase::Unlocked}
}
/// Blackout receipts for one topology/seat epoch. This is coverage
/// bookkeeping, NOT authentication, actual KMS ownership or input routing.
/// Only a backend that has completed a real flip and verified the expected
/// framebuffer may provide the receipt. Each route needs its own fresh ACK.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BlackoutTicket<T>{epoch:u64,output:T,sequence:u64}
#[derive(Debug)]
pub struct BlackoutCoverage<T>{
    epoch:u64,
    outputs:Vec<(T,u64,Option<BlackoutTicket<T>>,bool)>,
    revoked:bool,
}
impl<T:Copy+Eq> BlackoutCoverage<T>{
    pub fn new(epoch:u64,outputs:&[T])->Option<Self>{
        if epoch==0||outputs.is_empty()||outputs.len()>crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS||
            outputs.iter().enumerate().any(|(i,id)|outputs[..i].contains(id)){return None;}
        Some(Self{epoch,outputs:outputs.iter().map(|id|(*id,0,None,false)).collect(),revoked:false})
    }
    /// Reserve exactly one blackout frame for an output. A newer repaint
    /// invalidates that output's earlier proof until the new frame is ACKed.
    pub fn queue(&mut self,output:T,sequence:u64)->Option<BlackoutTicket<T>>{
        if self.revoked{return None;}
        let entry=self.outputs.iter_mut().find(|e|e.0==output)?;
        if entry.2.is_some()||sequence==0||sequence<=entry.1{return None;}
        let ticket=BlackoutTicket{epoch:self.epoch,output,sequence};
        entry.1=sequence;entry.2=Some(ticket);entry.3=false;Some(ticket)
    }
    /// Backend-only: call after successful GPU completion, black pixel
    /// verification (in the probe), a real flip and verified DRM route.
    pub(crate) fn confirm_verified(&mut self,ticket:BlackoutTicket<T>)->bool{
        if self.revoked||ticket.epoch!=self.epoch{return false;}
        let Some(entry)=self.outputs.iter_mut().find(|e|e.0==ticket.output)else{return false;};
        if entry.2!=Some(ticket){return false;}
        entry.2=None;entry.3=true;true
    }
    pub fn complete(&self)->bool{
        !self.revoked&&self.outputs.iter().all(|e|e.2.is_none()&&e.3)
    }
    /// Discard every pending receipt on hotplug, VT pause or failure.
    /// This instance cannot be re-armed. A fresh epoch must be acquired.
    pub fn revoke(&mut self){
        self.revoked=true;
        for entry in &mut self.outputs{entry.2=None;entry.3=false;}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn coverage_requires_distinct_outputs_and_matching_fresh_receipts(){
        assert!(BlackoutCoverage::<u32>::new(1,&[]).is_none());
        assert!(BlackoutCoverage::new(1,&[1,1]).is_none());
        let mut coverage=BlackoutCoverage::new(1,&[1,2]).unwrap();
        let a=coverage.queue(1,1).unwrap();
        let b=coverage.queue(2,1).unwrap();
        assert!(!coverage.complete());
        assert!(coverage.queue(1,2).is_none());
        assert!(coverage.confirm_verified(a));assert!(!coverage.complete());
        assert!(!coverage.confirm_verified(a));
        assert!(coverage.confirm_verified(b));assert!(coverage.complete());
        let repaint=coverage.queue(1,2).unwrap();
        assert!(!coverage.complete());assert!(!coverage.confirm_verified(a));
        assert!(coverage.confirm_verified(repaint));assert!(coverage.complete());
        coverage.revoke();assert!(!coverage.complete());
        assert!(coverage.queue(2,2).is_none());
        let mut fresh=BlackoutCoverage::new(2,&[1,2]).unwrap();
        fresh.queue(1,2).unwrap();assert!(!fresh.confirm_verified(repaint));
    }
    #[test]
    fn lock_requires_full_output_coverage_and_isolated_input() {
        let mut s=SessionLock::default();
        assert!(s.request_lock());
        assert!(s.input_blocked());
        assert!(!s.confirm_outputs_covered(true,false));
        assert!(!s.confirm_outputs_covered(false,true));
        assert_eq!(s.phase(),LockPhase::LockRequested);
        assert!(s.confirm_outputs_covered(true,true));
        assert!(s.input_blocked());
        for invalid in [&[][..],&[0],&[1,1]] {
            assert!(!s.request_model_restore(invalid));
        }
        assert!(s.request_model_restore(&[1,2]));
        assert!(s.input_blocked());
        assert!(s.pending_restore_ticket(3).is_none());
        let left=s.pending_restore_ticket(1).unwrap();
        let right=s.pending_restore_ticket(2).unwrap();
        assert!(s.confirm_restored_output(left));
        assert!(!s.confirm_unlocked());
        assert!(s.input_blocked());
        assert!(s.confirm_restored_output(right));
        assert!(s.confirm_unlocked());
        assert!(!s.input_blocked());
    }
    #[test]
    fn bridge_seat_loss_preserves_isolation_without_locking_an_unlocked_session() {
        let mut reauth=SessionReauth::default();
        let mut lock=SessionLock::default();
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::Unlocked);
        assert!(!lock.input_blocked());
        assert!(lock.request_lock());
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.confirm_outputs_covered(true,true));
        assert!(lock.request_model_restore(&[1,2]));
        let obsolete=lock.pending_restore_ticket(1).unwrap();
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
        assert!(!lock.confirm_restored_output(obsolete));
        assert!(!lock.confirm_unlocked());
    }
    #[test]
    fn protected_ui_does_not_submit_outside_the_live_lock() {
        use std::num::NonZeroU64;
        let mut reauth = SessionReauth::default();
        let credential = || Password::from_owned(Box::from(&b"test"[..])).unwrap();
        let mut lock = SessionLock::default();
        let mut scope = SessionReauthScope {
            lock: NonZeroU64::MIN, seat: NonZeroU64::MIN,
            lease: NonZeroU64::MIN, topology: NonZeroU64::MIN,
        };
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        assert!(lock.request_lock());
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        assert!(lock.confirm_outputs_covered(true,true));
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        scope.lock = NonZeroU64::new(lock.revision()).unwrap();
        for unavailable in [&[][..], &[1,1], &[0,2]] {
            assert_eq!(reauth.submit(&lock, scope, unavailable, credential()).unwrap_err().kind(),
                       io::ErrorKind::PermissionDenied);
        }
        lock.revoke_on_output_change();
        assert_eq!(reauth.poll(&mut lock, scope, &[1,2]), ReauthProgress::Idle);
        assert!(lock.input_blocked());
    }

    #[test]
    fn hotplug_cancels_unlock_and_requires_fresh_coverage() {
        let mut s=SessionLock::default();
        s.request_lock();
        s.confirm_outputs_covered(true,true);
        assert!(s.request_model_restore(&[1,2]));
        let unfinished=s.pending_restore_ticket(1).unwrap();
        s.revoke_on_output_change();
        assert_eq!(s.phase(),LockPhase::LockRequested);
        assert!(!s.confirm_unlocked());
        assert!(s.input_blocked());
        assert!(s.confirm_outputs_covered(true,true));
        assert!(s.request_model_restore(&[1]));
        let current=s.pending_restore_ticket(1).unwrap();
        assert_ne!(unfinished,current);
        assert!(!s.confirm_restored_output(unfinished));
        assert!(s.input_blocked());
        assert!(s.confirm_restored_output(current));
        assert!(s.confirm_unlocked());
    }

    #[test]
    fn every_protected_output_invalidation_retires_the_unfinished_attempt() {
        let mut lock=SessionLock::default();
        let mut reauth=SessionReauth::default();
        assert!(lock.request_lock());
        let initial=lock.revision();
        lock.revoke_on_output_change();
        let after_hotplug=lock.revision();
        assert_ne!(after_hotplug,initial);
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_ne!(lock.revision(),after_hotplug);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
    }

}
