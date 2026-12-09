//! Session lock sequencing: a state machine, not a secure lockscreen.
//! The UI must cover ALL outputs and input isolation must be confirmed
//! before a session may report Locked. No password handling occurs here.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LockPhase {Unlocked,LockRequested,Locked,UnlockRequested}
#[derive(Debug,Default)]
pub struct SessionLock {
    phase:LockPhase,revision:u64,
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
    pub fn confirm_outputs_covered(&mut self,all_outputs:bool,input_isolated:bool)->bool{
        if self.phase!=LockPhase::LockRequested || !all_outputs || !input_isolated {
            return false;
        }
        self.set(LockPhase::Locked);true
    }
    /// Authentication is external to this reducer; false never unlocks.
    pub fn request_unlock(&mut self,authenticated:bool)->bool {
        if self.phase!=LockPhase::Locked || !authenticated {return false;}
        self.set(LockPhase::UnlockRequested);true
    }
    pub fn confirm_unlocked(&mut self)->bool {
        if self.phase!=LockPhase::UnlockRequested {return false;}
        self.set(LockPhase::Unlocked);true
    }
    /// A VT pause or output hotplug must cancel unlock and require
    /// verification of screen coverage before processing further input.
    pub fn revoke_on_output_change(&mut self){
        if self.phase!=LockPhase::LockRequested {
            self.set(LockPhase::LockRequested);
        }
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
    /// Complete coverage for this exact route inventory, not merely a
    /// previous unrelated complete blackout. Still not a KMS or lease proof.
    pub(crate) fn complete_for(&self, routes:&[T])->bool {
        self.complete() && self.outputs.len()==routes.len()
            && self.outputs.iter().all(|entry|routes.iter().filter(|r|**r==entry.0).count()==1)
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
        assert!(coverage.complete_for(&[2,1]));
        assert!(!coverage.complete_for(&[1,3]));
        assert!(!coverage.complete_for(&[1,1]));
        assert!(!coverage.complete_for(&[1]));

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
        assert!(!s.request_unlock(false));
        assert!(s.request_unlock(true));
        assert!(s.input_blocked());
        assert!(s.confirm_unlocked());
        assert!(!s.input_blocked());
    }
    #[test]
    fn hotplug_cancels_unlock_and_requires_fresh_coverage() {
        let mut s=SessionLock::default();
        s.request_lock();
        s.confirm_outputs_covered(true,true);
        s.request_unlock(true);
        s.revoke_on_output_change();
        assert_eq!(s.phase(),LockPhase::LockRequested);
        assert!(!s.confirm_unlocked());
        assert!(s.input_blocked());
    }
}
