//! Draft: one narrow decision race between the KMS worker and calloop.
//! This is an IPC scheduling latch, not DRM authority or a frame ticket.
//! Do not perform kernel, protocol, IPC or rendering I/O while holding it.
use std::{sync::Mutex,time::{Duration,Instant}};

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct PreviewFingerprint {
    pub device:u64,
    pub catalog:u64,
    pub survivor:u32,
    pub departing:u32,
}
impl PreviewFingerprint {
    fn valid(self)->bool {
        self.device!=0 && self.catalog!=0 && self.survivor!=0 &&
            self.departing!=0 && self.survivor!=self.departing
    }
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum Phase {
    Idle,
    Open(PreviewFingerprint,Instant),
    Settled(PreviewFingerprint),
    Rechecking(PreviewFingerprint,Instant),
    Recovered,
    Closed,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum HotplugAdmission { Check(PreviewFingerprint,Instant), Revoked }

pub struct SharedPreviewDecision(Mutex<Phase>);
impl SharedPreviewDecision {
    pub fn new()->Self {Self(Mutex::new(Phase::Idle))}
    pub const RECHECK_LIMIT:Duration=Duration::from_secs(8);

    pub fn open(&self,key:PreviewFingerprint,now:Instant,deadline:Instant)->bool {
        let Ok(mut state)=self.0.lock() else {return false;};
        if *state!=Phase::Idle || !key.valid() || now>=deadline {return false;}
        *state=Phase::Open(key,deadline);
        true
    }

    pub fn can_offer_status(&self,catalog:u64,now:Instant)->bool {
        self.0.lock().is_ok_and(|state|matches!(*state,
            Phase::Open(key,deadline) if key.catalog==catalog && now<deadline))
    }

    /// Call inside the typed IPC handler before reporting Accepted to its
    /// peer. This never approves flipping a frame or publishing outputs.
    pub fn claim_explicit_decision(&self,catalog:u64,now:Instant)->bool {
        let Ok(mut state)=self.0.lock() else {return false;};
        let Phase::Open(key,deadline)=*state else {return false;};
        if key.catalog!=catalog || now>=deadline {return false;}
        *state=Phase::Settled(key);
        true
    }

    /// Close ordinary publication before calloop processes more input.
    /// An exact event alone establishes neither disconnection nor KMS.
    pub fn device_changed(&self,device:u64,quiescent:bool,now:Instant)->HotplugAdmission {
        let Ok(mut state)=self.0.lock() else {return HotplugAdmission::Revoked;};
        if let (Phase::Open(key,deadline),Some(at))=(*state,now.checked_add(Self::RECHECK_LIMIT)) {
            if quiescent && key.device==device && now<deadline {
                let bound=deadline.min(at);
                *state=Phase::Rechecking(key,bound);
                return HotplugAdmission::Check(key,bound);
            }
        }
        *state=Phase::Closed;
        HotplugAdmission::Revoked
    }

    /// Evaluate after the actual borrowed-FD readback, not before. The
    /// caller still must rotate its independent presentation guard.
    pub fn finish_readback(&self,key:PreviewFingerprint,completed:Instant,
        seat_and_readback_verified:bool,
    )->bool {
        let Ok(mut state)=self.0.lock() else {return false;};
        if seat_and_readback_verified && matches!(*state,
            Phase::Rechecking(expected,bound) if expected==key && completed<bound) {
            *state=Phase::Recovered;
            true
        } else {
            *state=Phase::Closed;
            false
        }
    }

    /// Clear a verified normal settlement only if the worker has
    /// already claimed its decision, or the actual window expired.
    pub fn finish_ordinary(&self,key:PreviewFingerprint,now:Instant)->bool {
        let Ok(mut state)=self.0.lock() else {return false;};
        if matches!(*state,Phase::Settled(expected) if expected==key) ||
            matches!(*state,Phase::Open(expected,bound) if expected==key && now>=bound) {
            *state=Phase::Idle;
            true
        } else {false}
    }

    pub fn close(&self) {
        if let Ok(mut state)=self.0.lock() {*state=Phase::Closed;}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn armed(now:Instant,lifetime:u64)->(SharedPreviewDecision,PreviewFingerprint) {
        let key=PreviewFingerprint{device:226,catalog:8,survivor:36,departing:43};
        let decision=SharedPreviewDecision::new();
        assert!(decision.open(key,now,now+Duration::from_secs(lifetime)));
        (decision,key)
    }
    #[test]
    fn concurrent_typed_keep_and_topology_hint_never_both_win_the_old_preview() {
        for _ in 0..64 {
            let at=Instant::now();
            let (gate,key)=armed(at,50);
            let start=std::sync::Barrier::new(2);
            let (kept,changed)=std::thread::scope(|scope|{
                let ipc=scope.spawn(||{start.wait(); gate.claim_explicit_decision(key.catalog,at)});
                start.wait();
                let changed=gate.device_changed(key.device,true,at);
                (ipc.join().unwrap(),changed)
            });
            assert_ne!(kept,matches!(changed,HotplugAdmission::Check(_, _)));
            assert!(!gate.can_offer_status(key.catalog,at));
            assert!(!gate.claim_explicit_decision(key.catalog,at));
        }
    }
    #[test]
    fn candidate_identity_and_stable_old_decision_are_separate_from_recovered_images() {
        let now=Instant::now();
        let (gate,key)=armed(now,50);
        assert!(gate.can_offer_status(key.catalog,now));
        assert!(!gate.claim_explicit_decision(key.catalog+1,now));
        assert!(!gate.finish_ordinary(key,now));
        assert!(gate.claim_explicit_decision(key.catalog,now));
        assert!(gate.finish_ordinary(key,now));
        assert!(!gate.can_offer_status(key.catalog,now));
    }
    #[test]
    fn receipt_and_first_changed_must_match_exact_scope_and_original_deadline() {
        let now=Instant::now();
        for (limit,delta,verified,success) in [(2,1,true,true),(2,2,true,false),
            (50,8,true,false),(50,1,false,false)] {
            let (gate,key)=armed(now,limit);
            assert_eq!(gate.device_changed(key.device,true,now),
                HotplugAdmission::Check(key,now+Duration::from_secs(limit.min(8))));
            assert!(!gate.finish_ordinary(key,now+Duration::from_secs(50)));
            assert_eq!(gate.finish_readback(key,now+Duration::from_secs(delta),verified),success);
            assert!(!gate.finish_readback(key,now,true));
        }
    }
    #[test]
    fn foreign_repeated_nonquiet_or_missing_seat_event_never_reopens() {
        let now=Instant::now();
        for n in 0..4 {
            let (gate,key)=armed(now,50);
            if n>1 { assert!(matches!(gate.device_changed(key.device,true,now),HotplugAdmission::Check(_, _))); }
            if n==3 { gate.close(); }
            assert_eq!(gate.device_changed(if n==0 {key.device+1}else{key.device},n!=1,now),
                HotplugAdmission::Revoked);
            assert!(!gate.claim_explicit_decision(key.catalog,now));
            assert!(!gate.finish_readback(key,now,true));
        }
    }
}
