//! Fixture-only scope/revocation contract. No password, PAM success receipt,
//! display, input or authorization is created/consumed. A future bridge must
//! still run the actual nonroot supervisor, receive a real scope-bound receipt,
//! and separately prove both new KMS fronts and their optical pair.
use super::qemu_ordinary_lock_gate::{Front,OrdinaryLock};
use std::{num::NonZeroU64,sync::atomic::{AtomicU64,Ordering},time::{Duration,Instant}};

static NEXT_ATTEMPT:AtomicU64=AtomicU64::new(1);

#[derive(Copy,Clone,Debug,Eq,PartialEq)]
pub(super) struct Attempt<L,M> {
    id:NonZeroU64,
    lease:L,
    owner:u32,
    black:[Front<M>;2],
    scenes:[NonZeroU64;2],
}

pub(super) struct Current<'a,L,P,M> {
    pub lease:L,
    pub peer:&'a P,
    pub owner:u32,
    pub black:[Front<M>;2],
    // Readback providers for future use must pin each to the original owned
    // app role and a live retained commit, never a synthetic fill.
    pub scenes:[NonZeroU64;2],
}

impl<L:Copy,P,M:Copy> Copy for Current<'_,L,P,M> {}
impl<L:Copy,P,M:Copy> Clone for Current<'_,L,P,M> {
    fn clone(&self)->Self { *self }
}

pub(super) struct DualPamPlan<'a,L,P,M> {
    held:&'a OrdinaryLock<L,P,M>,
    initial:Current<'a,L,P,M>,
    active:Option<(Attempt<L,M>,Instant,Instant)>,
    invalidated:bool,
}

impl<'a,L:Copy+Eq,P:Eq,M:Copy+Eq> DualPamPlan<'a,L,P,M> {
    pub(super) fn bind(held:&'a OrdinaryLock<L,P,M>,initial:Current<'a,L,P,M>)->Option<Self> {
        if initial.owner==0 || initial.scenes[0]==initial.scenes[1] ||
           !held.post_death_coverage_for(initial.lease,initial.peer,&initial.black) {
            return None;
        }
        Some(Self{held,initial,active:None,invalidated:false})
    }

    fn current(&self,live:&Current<'_,L,P,M>)->bool {
        !self.invalidated && self.initial.lease==live.lease &&
        self.initial.peer==live.peer && self.initial.owner==live.owner &&
        self.initial.black==live.black && self.initial.scenes==live.scenes &&
        self.held.post_death_coverage_for(live.lease,live.peer,&live.black)
    }

    pub(super) fn begin(&mut self,live:&Current<'_,L,P,M>,now:Instant)->Option<Attempt<L,M>> {
        if !self.current(live) {self.invalidate();return None;}
        if self.active.is_some() {return None;}
        let deadline=now.checked_add(Duration::from_secs(8))?;
        let mut previous=NEXT_ATTEMPT.load(Ordering::Acquire);
        let id=loop {
            let next=previous.checked_add(1)?;
            match NEXT_ATTEMPT.compare_exchange_weak(previous,next,Ordering::AcqRel,Ordering::Acquire) {
                Ok(_)=>break NonZeroU64::new(previous)?,
                Err(current)=>previous=current,
            }
        };
        let scope=Attempt{id,lease:live.lease,owner:live.owner,black:live.black,scenes:live.scenes};
        self.active=Some((scope,now,deadline));
        Some(scope)
    }

    /// Validate context only to permit polling/checking an actual supervisor.
    /// Returning true is not PAM success, permission to restore, or unlock.
    pub(super) fn scope_current(&mut self,live:&Current<'_,L,P,M>,scope:Attempt<L,M>,now:Instant)->bool {
        if !self.current(live) {self.invalidate();return false;}
        let Some((expected,start,end))=self.active else {return false;};
        if now<start || now>=end {self.revoke_attempt();return false;}
        scope==expected
    }

    // The future caller must also revoke the actual PAM worker, which may
    // still be alive. This pure planner does not manage a worker or its slot.
    pub(super) fn revoke_attempt(&mut self) {self.active=None;}
    pub(super) fn invalidate(&mut self) {
        self.revoke_attempt();
        self.invalidated=true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const LEASE:u64=7;
    static PEER:u64=25;
    const TAG:[u8;16]=[9;16];
    const OLD:[Front<u8>;2]=[Front{connector:1,encoder:2,crtc:3,fb:4,timing:60},
        Front{connector:5,encoder:6,crtc:7,fb:8,timing:75}];
    const BLACK:[Front<u8>;2]=[Front{fb:9,..OLD[0]},Front{fb:10,..OLD[1]}];

    fn scene(v:u64)->NonZeroU64 {NonZeroU64::new(v).unwrap()}
    fn exact()->Current<'static,u64,u64,u8> {
        Current{lease:LEASE,peer:&PEER,owner:1001,black:BLACK,scenes:[scene(31),scene(32)]}
    }
    fn gate(now:Instant,death:bool)->OrdinaryLock<u64,u64,u8> {
        let mut held=OrdinaryLock::begin(LEASE,PEER,&OLD,now).unwrap();
        assert!(held.record_black(LEASE,now,OLD[1].fb,BLACK[1]));
        assert!(held.record_black(LEASE,now,OLD[0].fb,BLACK[0]));
        assert!(held.arm_capture(LEASE,now,&BLACK,TAG));
        assert!(held.confirm(LEASE,now,&PEER,&BLACK,TAG,||{}));
        if death {assert!(held.locker_died(LEASE,&PEER,&BLACK));}
        held
    }
    #[test]
    fn requires_published_then_exact_original_death_and_both_black_fronts() {
        let now=Instant::now();
        let l=gate(now,true);
        assert!(DualPamPlan::bind(&l,exact()).is_some());
        assert!(DualPamPlan::bind(&gate(now,false),exact()).is_none());
        for invalid in [Current{owner:0,..exact()},Current{peer:&99,..exact()},
            Current{scenes:[scene(31),scene(31)],..exact()},Current{black:[BLACK[0],OLD[1]],..exact()}] {
            assert!(DualPamPlan::bind(&l,invalid).is_none());
        }
    }
    #[test]
    fn revoked_or_expired_attempt_never_matches_new_scope_even_on_identical_live_routes() {
        let t=Instant::now();let l=gate(t,true);let live=exact();
        let mut p=DualPamPlan::bind(&l,live).unwrap();
        let first=p.begin(&live,t).unwrap();
        assert!(p.begin(&live,t).is_none());
        assert!(p.scope_current(&live,first,t+Duration::from_secs(7)));
        assert!(!p.scope_current(&live,first,t+Duration::from_secs(8)));
        let second=p.begin(&live,t+Duration::from_secs(8)).unwrap();
        assert_ne!(first,second);
        assert!(!p.scope_current(&live,first,t+Duration::from_secs(8)));
        p.revoke_attempt();
        assert!(!p.scope_current(&live,second,t+Duration::from_secs(8)));
        let mut other=DualPamPlan::bind(&l,live).unwrap();
        let foreign=other.begin(&live,t).unwrap();
        assert_ne!(second,foreign);
        assert!(!other.scope_current(&live,second,t));
    }
    #[test]
    fn any_peer_seat_owned_scene_or_head_change_permanently_revokes_even_when_it_returns() {
        let t=Instant::now();let l=gate(t,true);let live=exact();
        for foreign in [Current{lease:9,..live},Current{peer:&99,..live},Current{owner:1002,..live},
            Current{black:[BLACK[1],BLACK[0]],..live},Current{black:[BLACK[0],OLD[1]],..live},
            Current{scenes:[scene(41),scene(32)],..live}] {
            let mut p=DualPamPlan::bind(&l,live).unwrap();
            let attempt=p.begin(&live,t).unwrap();
            assert!(!p.scope_current(&foreign,attempt,t));
            assert!(!p.scope_current(&live,attempt,t));
            assert!(p.begin(&live,t).is_none());
        }
    }
}
