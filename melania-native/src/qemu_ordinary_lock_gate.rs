//! Evidence state only; no authority to alter KMS, authenticate or unlock.
//! Callers must derive each Front from the held DRM lease and each capture
//! response from the private QMP test channel, never from Wayland clients.
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct Front<M> {
    pub connector: u32,
    pub encoder: u32,
    pub crtc: u32,
    pub fb: u32,
    pub timing: M,
}

#[derive(Debug, PartialEq, Eq)]
enum Phase { Pending, AwaitCapture, Confirmed, Dead, Fault }

pub(super) struct OrdinaryLock<L,P,M> {
    lease: L,
    peer: P,
    deadline: Instant,
    start: Instant,
    phase: Phase,
    old: Vec<Front<M>>,
    black: Vec<Front<M>>,
    challenge: Option<([u8;16], Instant)>,
}

impl<L:Copy+Eq,P:Eq,M:Copy+Eq> OrdinaryLock<L,P,M> {
    pub(super) fn begin(lease:L,peer:P,old:&[Front<M>],now:Instant)->Option<Self> {
        if !inventory(old) {return None;}
        Some(Self {lease,peer,deadline:now.checked_add(Duration::from_secs(8))?,
            start:now,phase:Phase::Pending,old:old.to_vec(),black:Vec::new(),challenge:None})
    }

    fn fault(&mut self)->bool {
        self.phase=Phase::Fault;
        self.challenge=None;
        false
    }

    pub(super) fn record_black(&mut self,lease:L,now:Instant,old_fb:u32,front:Front<M>)->bool {
        if self.phase!=Phase::Pending || lease!=self.lease || now<self.start || now>=self.deadline ||
            front.fb==0 || self.old.iter().any(|f|f.fb==front.fb) ||
            self.black.iter().any(|f|f.connector==front.connector||f.fb==front.fb) ||
            !self.old.contains(&Front{fb:old_fb,..front}) {return self.fault();}
        self.black.push(front);
        true
    }

    pub(super) fn arm_capture(&mut self,lease:L,now:Instant,live:&[Front<M>],nonce:[u8;16])->bool {
        if self.phase!=Phase::Pending || lease!=self.lease || now<self.start || now>=self.deadline ||
            self.black.len()!=self.old.len() || !exact(&self.black,live) || nonce==[0;16] {return self.fault();}
        self.challenge=Some((nonce,now));
        self.phase=Phase::AwaitCapture;
        true
    }

    pub(super) fn confirm(&mut self,lease:L,now:Instant,peer:&P,live:&[Front<M>],echo:[u8;16],
        locked:impl FnOnce())->bool {
        if self.phase!=Phase::AwaitCapture || lease!=self.lease || &self.peer!=peer ||
            now>=self.deadline || self.challenge.take().is_none_or(|(nonce,at)|nonce!=echo||now<at) ||
            !exact(&self.black,live) {return self.fault();}
        self.phase=Phase::Confirmed;
        locked();
        true
    }

    pub(super) fn locker_died(&mut self,lease:L,peer:&P,live:&[Front<M>])->bool {
        if self.phase!=Phase::Confirmed || lease!=self.lease || &self.peer!=peer ||
            !exact(&self.black,live) {return self.fault();}
        self.phase=Phase::Dead;
        true
    }

    pub(super) fn post_death_coverage(&self,lease:L,live:&[Front<M>])->bool {
        self.post_death_coverage_for(lease,&self.peer,live)
    }

    pub(super) fn post_death_coverage_for(&self,lease:L,peer:&P,live:&[Front<M>])->bool {
        self.phase==Phase::Dead && lease==self.lease && peer==&self.peer && exact(&self.black,live)
    }

    pub(super) fn invalidate(&mut self) {self.fault();}
}

fn inventory<M>(f:&[Front<M>])->bool {
    (1..=2).contains(&f.len()) && f.iter().enumerate().all(|(i,x)|
        x.connector!=0&&x.encoder!=0&&x.crtc!=0&&x.fb!=0&&
        f[..i].iter().all(|y| y.connector!=x.connector&&y.encoder!=x.encoder&&y.crtc!=x.crtc&&y.fb!=x.fb))
}
fn exact<M:Eq>(wanted:&[Front<M>],live:&[Front<M>])->bool {
    wanted.len()==live.len()&&inventory(live)&&wanted.iter().all(|f|live.contains(f))
}

#[cfg(test)]
mod tests {
    use super::*;
    const TAG:[u8;16]=[7;16];
    const OLD:[Front<u32>;2]=[Front{connector:41,encoder:43,crtc:40,fb:57,timing:60_000},
        Front{connector:49,encoder:51,crtc:48,fb:59,timing:75_000}];
    const BLACK:[Front<u32>;2]=[Front{fb:58,..OLD[0]},Front{fb:60,..OLD[1]}];
    fn stage(now:Instant)->OrdinaryLock<u64,u64,u32> {
        let mut gate=OrdinaryLock::begin(10,123,&OLD,now).unwrap();
        assert!(gate.record_black(10,now,OLD[1].fb,BLACK[1]));
        assert!(gate.record_black(10,now,OLD[0].fb,BLACK[0]));
        gate
    }
    #[test]
    fn exact_dual_coverage_then_observer_then_confirm_then_death() {
        let now=Instant::now();
        let mut gate=stage(now);
        assert!(gate.arm_capture(10,now,&BLACK,TAG));
        let mut called=0;
        assert!(gate.confirm(10,now,&123,&BLACK,TAG,||called+=1));
        assert_eq!(called,1);
        assert!(gate.locker_died(10,&123,&[BLACK[1],BLACK[0]]));
        assert!(gate.post_death_coverage(10,&BLACK));
        assert!(!gate.post_death_coverage(11,&BLACK));
        gate.invalidate();
        assert!(!gate.post_death_coverage(10,&BLACK));
    }
    #[test]
    fn premature_partial_or_forged_evidence_never_calls_locked() {
        let now=Instant::now();
        let mut gate=stage(now);
        assert!(!gate.confirm(10,now,&123,&BLACK,TAG,||panic!("premature lock")));
        assert!(!gate.arm_capture(10,now,&BLACK,TAG));
        let mut gate=OrdinaryLock::begin(10,123,&OLD,now).unwrap();
        assert!(gate.record_black(10,now,OLD[0].fb,BLACK[0]));
        assert!(!gate.arm_capture(10,now,&BLACK[..1],TAG));
        let mut gate=OrdinaryLock::begin(10,123,&OLD,now).unwrap();
        assert!(!gate.record_black(10,now,OLD[0].fb,Front{timing:75_000,..BLACK[0]}));
    }
    #[test]
    fn stale_wrong_peer_and_replayed_echos_fail_closed() {
        let now=Instant::now();
        for (lease,peer,replacement,nonce,at) in [(11,123,None,TAG,now),(10,124,None,TAG,now),
            (10,123,None,[8;16],now),(10,123,None,TAG,now+Duration::from_secs(8)),(10,123,Some(99),TAG,now)] {
            let mut gate=stage(now);
            assert!(gate.arm_capture(10,now,&BLACK,TAG));
            let mut live=BLACK;
            if let Some(fb)=replacement {live[1].fb=fb;}
            assert!(!gate.confirm(lease,at,&peer,&live,nonce,||panic!("invalid lock")));
            assert!(!gate.confirm(10,now,&123,&BLACK,TAG,||panic!("resurrected lock")));
        }
    }
    #[test]
    fn rejected_death_never_authenticates_or_reopens() {
        let now=Instant::now();
        let mut gate=stage(now);
        assert!(gate.arm_capture(10,now,&BLACK,TAG));
        assert!(gate.confirm(10,now,&123,&BLACK,TAG,||{}));
        assert!(!gate.locker_died(10,&124,&BLACK));
        assert!(!gate.locker_died(10,&123,&BLACK));
        assert!(!gate.post_death_coverage(10,&BLACK));
    }
}
