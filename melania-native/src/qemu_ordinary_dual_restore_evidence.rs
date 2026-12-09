//! QEMU-only evidence planner; deliberately not connected to PAM or Wayland.
//! A completed plan carries no authority to show pixels, release lock, or admit input.
//! A future caller must independently own two retained Wayland surfaces and authenticate
//! the original nonroot owner against this whole black cohort under the live seat lease.
use super::qemu_ordinary_lock_gate::Front;
use std::{num::NonZeroU64, time::{Duration,Instant}};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub(super) struct Desktop<M> {
    pub front:Front<M>,
    // Caller must pin this to an original retained application commit, not a fixture fill.
    pub source_epoch:NonZeroU64,
    // Exact pending KMS generation and slot, not a raw sequence shared by different CRTCs.
    pub generation:NonZeroU64,
}

#[derive(Copy,Clone,Eq,PartialEq)]
enum Phase { WaitingFlips, WaitingCapture, Finished, Fault }

pub(super) struct DualRestoreEvidence<L,M> {
    lease:L,
    black:[Front<M>;2],
    expected:[Desktop<M>;2],
    seen:[bool;2],
    start:Instant,
    deadline:Instant,
    phase:Phase,
    challenge:Option<([u8;16],Instant)>,
}

impl<L:Copy+Eq,M:Copy+Eq> DualRestoreEvidence<L,M> {
    pub(super) fn plan(lease:L,visible:[Front<M>;2],black:[Front<M>;2],expected:[Desktop<M>;2],
        start:Instant,deadline:Instant)->Option<Self> {
        if deadline<=start || deadline>start.checked_add(Duration::from_secs(2))? ||
           black[0].connector==black[1].connector || black[0].encoder==black[1].encoder ||
           black[0].crtc==black[1].crtc || black[0].fb==black[1].fb || visible[0].fb==visible[1].fb ||
           expected[0].front.fb==expected[1].front.fb || expected[0].source_epoch==expected[1].source_epoch ||
           (0..2).any(|i|{
               let b=black[i];let v=visible[i];let e=expected[i].front;
               b.connector==0||b.encoder==0||b.crtc==0||b.fb==0||v.fb==0||e.fb==0||
               (Front{fb:b.fb,..v})!=b || (Front{fb:b.fb,..e})!=b ||
               visible.iter().any(|p|p.fb==b.fb||p.fb==e.fb) ||
               black.iter().any(|p|p.fb==e.fb)
           }) {return None;}
        Some(Self{lease,black,expected,seen:[false;2],start,deadline,phase:Phase::WaitingFlips,challenge:None})
    }

    fn valid(&self,lease:L,now:Instant,phase:Phase)->bool {
        lease==self.lease && now>=self.start && now<self.deadline && phase==self.phase
    }
    fn fault(&mut self)->bool {self.phase=Phase::Fault;self.challenge=None;false}

    pub(super) fn record_readback(&mut self,lease:L,now:Instant,prior:Front<M>,actual:Desktop<M>)->bool {
        if !self.valid(lease,now,Phase::WaitingFlips) {return self.fault();}
        let Some(i)=self.black.iter().position(|b|*b==prior) else {return self.fault()};
        if self.seen[i]||self.expected[i]!=actual {return self.fault();}
        self.seen[i]=true;
        true
    }

    pub(super) fn arm_pair_capture(&mut self,lease:L,now:Instant,fronts:[Front<M>;2],
        nonce:[u8;16],already_seen:&[[u8;16]])->bool {
        if !self.valid(lease,now,Phase::WaitingFlips)||self.seen!=[true;2]||
           fronts!=self.expected.map(|d|d.front)||nonce==[0;16]||already_seen.contains(&nonce) {
            return self.fault();
        }
        self.challenge=Some((nonce,now));
        self.phase=Phase::WaitingCapture;
        true
    }

    pub(super) fn observe_pair(&mut self,lease:L,now:Instant,fronts:[Front<M>;2],echo:[u8;16])->bool {
        if !self.valid(lease,now,Phase::WaitingCapture)||fronts!=self.expected.map(|d|d.front)||
           self.challenge.take().is_none_or(|(nonce,armed)|echo!=nonce||now<armed) {
            return self.fault();
        }
        self.phase=Phase::Finished;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const OLD:[Front<u32>;2]=[Front{connector:1,encoder:2,crtc:3,fb:4,timing:60},
        Front{connector:5,encoder:6,crtc:7,fb:8,timing:75}];
    const BLACK:[Front<u32>;2]=[Front{fb:9,..OLD[0]},Front{fb:10,..OLD[1]}];
    const NONCE:[u8;16]=[7;16];
    fn n(v:u64)->NonZeroU64 {NonZeroU64::new(v).unwrap()}
    fn candidates()->[Desktop<u32>;2] {
        [Desktop{front:Front{fb:11,..BLACK[0]},source_epoch:n(3),generation:n(14)},
         Desktop{front:Front{fb:12,..BLACK[1]},source_epoch:n(4),generation:n(14)}]
    }
    fn plan(now:Instant)->DualRestoreEvidence<u32,u32> {
        DualRestoreEvidence::plan(13,OLD,BLACK,candidates(),now,now+Duration::from_secs(2)).unwrap()
    }
    #[test]
    fn exact_replacement_may_arrive_out_of_order_but_optical_pair_is_ordered() {
        let now=Instant::now();let c=candidates();let live=c.map(|d|d.front);let mut p=plan(now);
        assert!(p.record_readback(13,now,BLACK[1],c[1]));
        assert!(p.record_readback(13,now,BLACK[0],c[0]));
        assert!(p.arm_pair_capture(13,now,live,NONCE,&[[8;16]]));
        assert!(p.observe_pair(13,now,live,NONCE));
        assert!(!p.observe_pair(13,now,live,NONCE));
    }
    #[test]
    fn wrong_owned_scene_or_generation_cannot_recover_after_first_failure() {
        let now=Instant::now();let c=candidates();
        for wrong in [Desktop{generation:n(3),..c[0]}, Desktop{source_epoch:n(4),..c[0]},
                      Desktop{front:Front{timing:75,..c[0].front},..c[0]},c[1]] {
            let mut p=plan(now);
            assert!(!p.record_readback(13,now,BLACK[0],wrong));
            assert!(!p.record_readback(13,now,BLACK[0],c[0]));
        }
    }
    #[test]
    fn partial_reused_foreign_or_stale_cohort_never_confirms() {
        let now=Instant::now();let c=candidates();let live=c.map(|d|d.front);
        let mut p=plan(now);
        assert!(p.record_readback(13,now,BLACK[0],c[0]));
        assert!(!p.arm_pair_capture(13,now,live,NONCE,&[]));
        for (lease,fronts,echo,at) in [(99,live,NONCE,now),(13,BLACK,NONCE,now),
            (13,[live[1],live[0]],NONCE,now),(13,live,[8;16],now),
            (13,live,NONCE,now+Duration::from_secs(2))] {
            let mut p=plan(now);
            assert!(p.record_readback(13,now,BLACK[0],c[0]));
            assert!(p.record_readback(13,now,BLACK[1],c[1]));
            assert!(p.arm_pair_capture(13,now,live,NONCE,&[]));
            assert!(!p.observe_pair(lease,at,fronts,echo));
            assert!(!p.observe_pair(13,now,live,NONCE));
        }
        let mut p=plan(now);
        assert!(p.record_readback(13,now,BLACK[0],c[0]));
        assert!(p.record_readback(13,now,BLACK[1],c[1]));
        assert!(!p.arm_pair_capture(13,now,live,NONCE,&[NONCE]));
    }
    #[test]
    fn stage_refuses_old_active_or_shared_framebuffers_and_wider_deadline() {
        let now=Instant::now();let c=candidates();
        let dl=now+Duration::from_secs(2);
        for wrong in [Desktop{front:OLD[1],..c[1]},Desktop{front:BLACK[1],..c[1]},
            Desktop{front:Front{fb:c[0].front.fb,..c[1].front},..c[1]},
            Desktop{source_epoch:c[0].source_epoch,..c[1]}] {
            assert!(DualRestoreEvidence::plan(13,OLD,BLACK,[c[0],wrong],now,dl).is_none());
        }
        assert!(DualRestoreEvidence::plan(13,OLD,BLACK,c,now,dl+Duration::from_nanos(1)).is_none());
    }
}
