//! Pure ordinary-lock policy prototype; deliberately not wired into any binary.
//! A future single-threaded compositor adapter must close routing before calling
//! begin, supply fresh trusted observations (never client-produced), and serialize
//! topology/lease invalidation with every input decision. This does not run PAM,
//! allocate buffers, paint black or authorize a production session by itself.

use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

static NEXT: AtomicU64 = AtomicU64::new(1);
fn next() -> Option<NonZeroU64> {
    let mut current = NEXT.load(Ordering::Relaxed);
    loop {
        let following = current.checked_add(1)?;
        match NEXT.compare_exchange_weak(current, following, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => return NonZeroU64::new(current),
            Err(actual) => current = actual,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Owner {
    pub session: NonZeroU64,
    pub uid: NonZeroU32,
}

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Route {
    pub device: NonZeroU64,
    pub connector: NonZeroU32,
    pub crtc: NonZeroU32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Live {
    pub owner: Owner,
    pub lease: NonZeroU64,
    pub topology: NonZeroU64,
    pub locker: NonZeroU64,
    pub outputs: BTreeSet<Route>,
}
impl Live {
    fn complete(&self) -> bool {
        !self.outputs.is_empty()
            && self
                .outputs
                .iter()
                .map(|r| (r.device, r.connector))
                .collect::<BTreeSet<_>>()
                .len()
                == self.outputs.len()
            && self
                .outputs
                .iter()
                .map(|r| (r.device, r.crtc))
                .collect::<BTreeSet<_>>()
                .len()
                == self.outputs.len()
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FrameUse {
    Black,
    Desktop,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Front {
    pub framebuffer: NonZeroU32,
    // Monotonic presenter-owned transaction generation, not raw KMS sequence.
    pub present: NonZeroU64,
    pub purpose: FrameUse,
}

pub type Cohort = BTreeMap<Route, Front>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Generation(NonZeroU64);

#[derive(Debug, Eq, PartialEq)]
pub struct AuthAttempt(NonZeroU64, Generation, Owner, NonZeroU64);

#[derive(Debug, Eq, PartialEq)]
pub enum Fault {
    Context,
    Order,
    Evidence,
    Deadline,
    Exhausted,
}

#[derive(Debug)]
enum Phase {
    RecoveryBlack, // means "must verify/rebuild black", never a claim of black
    Closing {
        by: Instant,
    },
    Black(Cohort),
    Auth {
        id: NonZeroU64,
        by: Instant,
        black: Cohort,
    },
    Authorized {
        by: Instant,
        black: Cohort,
    },
    Restore {
        by: Instant,
        expected: Cohort,
    },
    Desktop,
}

pub struct Gate {
    owner: Owner,
    context: Option<(Generation, Live)>,
    phase: Phase,
    seen: Option<Instant>,
    last_lease: Option<NonZeroU64>,
    last_topology: Option<(NonZeroU64, BTreeSet<Route>)>,
    last_locker: Option<NonZeroU64>,
    // Kept across rejected tickets and new lock generations during this seat owner lifetime.
    presentation_floor: Option<NonZeroU64>,
}

impl Gate {
    pub fn new(owner: Owner) -> Self {
        Self {
            owner,
            context: None,
            phase: Phase::RecoveryBlack,
            seen: None,
            last_lease: None,
            last_topology: None,
            last_locker: None,
            presentation_floor: None,
        }
    }

    pub fn invalidate(&mut self) {
        self.phase = Phase::RecoveryBlack;
        self.context = None;
    }

    fn fail<T>(&mut self, err: Fault) -> Result<T, Fault> {
        self.invalidate();
        Err(err)
    }

    fn clock(&mut self, now: Instant) -> Result<(), Fault> {
        if self.seen.is_some_and(|t| t > now) {
            return self.fail(Fault::Deadline);
        }
        self.seen = Some(now);
        Ok(())
    }

    fn check(&mut self, g: Generation, live: &Live, now: Instant) -> Result<(), Fault> {
        self.clock(now)?;
        if self
            .context
            .as_ref()
            .is_some_and(|(current, scope)| *current == g && scope == live)
        {
            Ok(())
        } else {
            self.fail(Fault::Context)
        }
    }

    // Closing grants no auth, restore or ordinary input. A trusted replacement
    // locker/topology/lease starts a different generation and must re-prove black.
    pub fn begin(&mut self, live: &Live, now: Instant) -> Result<Generation, Fault> {
        self.invalidate();
        self.clock(now)?;
        if live.owner != self.owner
            || !live.complete()
            || self.last_lease.is_some_and(|n| live.lease < n)
            || self.last_topology.as_ref().is_some_and(|(n, r)| {
                live.topology < *n || (live.topology == *n && &live.outputs != r)
            })
            || self.last_locker.is_some_and(|n| live.locker < n)
        {
            return Err(Fault::Context);
        }
        let by = now
            .checked_add(Duration::from_secs(8))
            .ok_or(Fault::Deadline)?;
        let g = Generation(next().ok_or(Fault::Exhausted)?);
        self.last_lease = Some(live.lease);
        self.last_topology = Some((live.topology, live.outputs.clone()));
        self.last_locker = Some(live.locker);
        self.context = Some((g, live.clone()));
        self.phase = Phase::Closing { by };
        Ok(g)
    }

    fn complete_fresh(&self, live: &Live, purpose: FrameUse, fronts: &Cohort) -> bool {
        fronts.keys().copied().eq(live.outputs.iter().copied())
            && fronts.values().all(|f| {
                f.purpose == purpose
                    && self
                        .presentation_floor
                        .is_none_or(|floor| f.present > floor)
            })
    }

    pub fn prove_black(
        &mut self,
        g: Generation,
        live: &Live,
        now: Instant,
        expected: &Cohort,
        observed: Cohort,
    ) -> Result<(), Fault> {
        self.check(g, live, now)?;
        let Phase::Closing { by } = self.phase else {
            return self.fail(Fault::Order);
        };
        if now >= by {
            return self.fail(Fault::Deadline);
        }
        if expected != &observed || !self.complete_fresh(live, FrameUse::Black, &observed) {
            return self.fail(Fault::Evidence);
        }
        self.presentation_floor = observed.values().map(|f| f.present).max();
        self.phase = Phase::Black(observed);
        Ok(())
    }

    pub fn start_auth(
        &mut self,
        g: Generation,
        live: &Live,
        now: Instant,
        requested: Duration,
        observed_black: &Cohort,
    ) -> Result<AuthAttempt, Fault> {
        self.check(g, live, now)?;
        let Phase::Black(black) = std::mem::replace(&mut self.phase, Phase::RecoveryBlack) else {
            return self.fail(Fault::Order);
        };
        if &black != observed_black {
            return self.fail(Fault::Evidence);
        }
        let Some(by) = now
            .checked_add(requested.min(Duration::from_secs(30)))
            .filter(|d| *d > now)
        else {
            return self.fail(Fault::Deadline);
        };
        let Some(id) = next() else {
            return self.fail(Fault::Exhausted);
        };
        self.phase = Phase::Auth { id, by, black };
        Ok(AuthAttempt(id, g, live.owner, live.locker))
    }

    // Only the trusted, scoped PAM supervisor adapter may call this method.
    // A negative reply returns to the exact already-proven black cohort.
    pub fn auth_result(
        &mut self,
        g: Generation,
        live: &Live,
        now: Instant,
        attempt: AuthAttempt,
        accepted: bool,
        observed_black: &Cohort,
    ) -> Result<(), Fault> {
        self.check(g, live, now)?;
        let Phase::Auth { id, by, black } =
            std::mem::replace(&mut self.phase, Phase::RecoveryBlack)
        else {
            return self.fail(Fault::Order);
        };
        if now >= by {
            return self.fail(Fault::Deadline);
        }
        if attempt != AuthAttempt(id, g, live.owner, live.locker) || &black != observed_black {
            return self.fail(Fault::Evidence);
        }
        let Some(by) = now.checked_add(Duration::from_secs(2)) else {
            return self.fail(Fault::Deadline);
        };
        self.phase = if accepted {
            Phase::Authorized { by, black }
        } else {
            Phase::Black(black)
        };
        Ok(())
    }

    pub fn stage_restore(
        &mut self,
        g: Generation,
        live: &Live,
        now: Instant,
        observed_black: &Cohort,
        expected: Cohort,
    ) -> Result<(), Fault> {
        self.check(g, live, now)?;
        let Phase::Authorized { by, black } =
            std::mem::replace(&mut self.phase, Phase::RecoveryBlack)
        else {
            return self.fail(Fault::Order);
        };
        if now >= by {
            return self.fail(Fault::Deadline);
        }
        if &black != observed_black
            || !self.complete_fresh(live, FrameUse::Desktop, &expected)
            || expected.iter().any(|(r, f)| {
                black
                    .iter()
                    .any(|(old, b)| old.device == r.device && b.framebuffer == f.framebuffer)
            })
        {
            return self.fail(Fault::Evidence);
        }
        // Reserve all prepared presentation stamps even if KMS never confirms.
        self.presentation_floor = expected.values().map(|f| f.present).max();
        self.phase = Phase::Restore { by, expected };
        Ok(())
    }

    pub fn prove_restored(
        &mut self,
        g: Generation,
        live: &Live,
        now: Instant,
        observed: &Cohort,
    ) -> Result<(), Fault> {
        self.check(g, live, now)?;
        let Phase::Restore { by, expected } =
            std::mem::replace(&mut self.phase, Phase::RecoveryBlack)
        else {
            return self.fail(Fault::Order);
        };
        if now >= by {
            return self.fail(Fault::Deadline);
        }
        if &expected != observed {
            return self.fail(Fault::Evidence);
        }
        self.phase = Phase::Desktop;
        Ok(())
    }

    // Evaluate immediately before routing an event, against authoritative live
    // observations from the same serialized loop. Never retain a cached permit.
    pub fn ordinary_input(&mut self, g: Generation, live: &Live, now: Instant) -> bool {
        self.check(g, live, now).is_ok() && matches!(self.phase, Phase::Desktop)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn n64(n: u64) -> NonZeroU64 {
        NonZeroU64::new(n).unwrap()
    }
    fn n32(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }
    fn route(dev: u64, id: u32) -> Route {
        Route {
            device: n64(dev),
            connector: n32(id),
            crtc: n32(id + 10),
        }
    }
    fn context() -> Live {
        Live {
            owner: Owner {
                session: n64(4),
                uid: n32(1000),
            },
            lease: n64(5),
            topology: n64(6),
            locker: n64(7),
            outputs: BTreeSet::from([route(1, 1), route(1, 2)]),
        }
    }
    fn frames(live: &Live, fb: u32, present: u64, purpose: FrameUse) -> Cohort {
        live.outputs
            .iter()
            .enumerate()
            .map(|(i, r)| {
                (
                    *r,
                    Front {
                        framebuffer: n32(fb + i as u32),
                        present: n64(present),
                        purpose,
                    },
                )
            })
            .collect()
    }
    fn protected() -> (Gate, Live, Generation, Instant, Cohort) {
        let live = context();
        let mut gate = Gate::new(live.owner);
        let now = Instant::now();
        let g = gate.begin(&live, now).unwrap();
        let black = frames(&live, 12, 10, FrameUse::Black);
        gate.prove_black(g, &live, now, &black, black.clone())
            .unwrap();
        (gate, live, g, now, black)
    }
    fn accepted(gate: &mut Gate, live: &Live, g: Generation, now: Instant, black: &Cohort) {
        let attempt = gate
            .start_auth(g, live, now, Duration::from_secs(3), black)
            .unwrap();
        assert!(!gate.ordinary_input(g, live, now));
        gate.auth_result(g, live, now, attempt, true, black)
            .unwrap();
        assert!(!gate.ordinary_input(g, live, now));
    }
    #[test]
    fn only_matching_prepared_and_presented_whole_cohort_can_open_input() {
        let (mut gate, live, g, t, black) = protected();
        assert!(!gate.ordinary_input(g, &live, t));
        accepted(&mut gate, &live, g, t, &black);
        let fresh = frames(&live, 14, 11, FrameUse::Desktop);
        gate.stage_restore(g, &live, t, &black, fresh.clone())
            .unwrap();
        assert!(!gate.ordinary_input(g, &live, t));
        gate.prove_restored(g, &live, t, &fresh).unwrap();
        assert!(gate.ordinary_input(g, &live, t));
        let mut changed = live.clone();
        changed.topology = n64(9);
        assert!(!gate.ordinary_input(g, &changed, t));
        assert!(!gate.ordinary_input(g, &live, t));
    }
    #[test]
    fn wrong_missing_stale_or_prepared_black_fb_never_releases() {
        for kind in 0..5 {
            let (mut gate, live, g, t, black) = protected();
            accepted(&mut gate, &live, g, t, &black);
            let fresh = frames(&live, 14, 11, FrameUse::Desktop);
            let last = *live.outputs.last().unwrap();
            let mut bad = fresh.clone();
            match kind {
                0 => {
                    bad.remove(&last);
                }
                1 => {
                    bad.get_mut(&last).unwrap().present = n64(10);
                }
                2 => {
                    bad.get_mut(&last).unwrap().framebuffer =
                        black.values().next().unwrap().framebuffer;
                }
                3 => {
                    bad.get_mut(&last).unwrap().purpose = FrameUse::Black;
                }
                _ => {
                    let replaced = bad.remove(&last).unwrap();
                    bad.insert(route(2, 1), replaced);
                }
            }
            assert_eq!(
                gate.stage_restore(g, &live, t, &black, bad),
                Err(Fault::Evidence)
            );
            assert!(gate.prove_restored(g, &live, t, &fresh).is_err());
            assert!(!gate.ordinary_input(g, &live, t));
        }
    }
    #[test]
    fn incomplete_or_different_present_is_terminal_until_new_proof() {
        let (mut gate, live, g, t, black) = protected();
        accepted(&mut gate, &live, g, t, &black);
        let mut post = frames(&live, 14, 11, FrameUse::Desktop);
        gate.stage_restore(g, &live, t, &black, post.clone())
            .unwrap();
        let route = *live.outputs.last().unwrap();
        let old = post.remove(&route).unwrap();
        assert_eq!(
            gate.prove_restored(g, &live, t, &post),
            Err(Fault::Evidence)
        );
        post.insert(route, old);
        assert!(gate.prove_restored(g, &live, t, &post).is_err());
        let new_g = gate.begin(&live, t).unwrap();
        assert_ne!(new_g, g);
        assert_eq!(
            gate.prove_black(new_g, &live, t, &black, black.clone()),
            Err(Fault::Evidence)
        );
    }
    #[test]
    fn old_attempt_does_not_authenticate_after_lease_topology_or_locker_change() {
        for transition in 0..3 {
            let (mut gate, mut live, g, t, old) = protected();
            let a = gate
                .start_auth(g, &live, t, Duration::from_secs(3), &old)
                .unwrap();
            match transition {
                0 => live.lease = n64(20),
                1 => {
                    live.topology = n64(21);
                    live.outputs.remove(&route(1, 2));
                }
                _ => live.locker = n64(22),
            }
            assert!(!gate.ordinary_input(g, &live, t));
            let new = gate.begin(&live, t).unwrap();
            let black = frames(&live, 22, 12, FrameUse::Black);
            gate.prove_black(new, &live, t, &black, black.clone())
                .unwrap();
            let _original = gate
                .start_auth(new, &live, t, Duration::from_secs(3), &black)
                .unwrap();
            assert_eq!(
                gate.auth_result(new, &live, t, a, true, &black),
                Err(Fault::Evidence)
            );
            assert!(!gate.ordinary_input(new, &live, t));
        }
    }
    #[test]
    fn two_gates_for_same_uid_and_scope_cannot_exchange_attempts() {
        let (mut one, live, g1, t, black) = protected();
        let (mut two, _, g2, t2, _) = protected();
        let a = one
            .start_auth(g1, &live, t, Duration::from_secs(3), &black)
            .unwrap();
        let b = two
            .start_auth(g2, &live, t2, Duration::from_secs(3), &black)
            .unwrap();
        assert_eq!(
            one.auth_result(g1, &live, t, b, true, &black),
            Err(Fault::Evidence)
        );
        assert_eq!(
            two.auth_result(g2, &live, t2, a, true, &black),
            Err(Fault::Evidence)
        );
    }
    #[test]
    fn expired_password_and_restore_cannot_be_resurrected_by_clock_regression() {
        let (mut gate, live, g, t, black) = protected();
        let a = gate
            .start_auth(g, &live, t, Duration::from_secs(3), &black)
            .unwrap();
        assert_eq!(
            gate.auth_result(g, &live, t + Duration::from_secs(3), a, true, &black),
            Err(Fault::Deadline)
        );
        assert_eq!(gate.begin(&live, t), Err(Fault::Deadline));
        let (mut gate, live, g, t, black) = protected();
        accepted(&mut gate, &live, g, t, &black);
        let fresh = frames(&live, 14, 11, FrameUse::Desktop);
        gate.stage_restore(g, &live, t, &black, fresh.clone())
            .unwrap();
        assert_eq!(
            gate.prove_restored(g, &live, t + Duration::from_secs(2), &fresh),
            Err(Fault::Deadline)
        );
        assert!(!gate.ordinary_input(g, &live, t));
    }
    #[test]
    fn bad_password_can_retry_but_black_identity_must_still_match() {
        let (mut gate, live, g, t, black) = protected();
        let a = gate
            .start_auth(g, &live, t, Duration::from_secs(1), &black)
            .unwrap();
        gate.auth_result(g, &live, t, a, false, &black).unwrap();
        assert!(!gate.ordinary_input(g, &live, t));
        assert!(gate
            .start_auth(g, &live, t, Duration::from_secs(1), &black)
            .is_ok());
        let (mut gate, live, g, t, black) = protected();
        let a = gate
            .start_auth(g, &live, t, Duration::from_secs(1), &black)
            .unwrap();
        let forged = frames(&live, 12, 11, FrameUse::Black);
        assert_eq!(
            gate.auth_result(g, &live, t, a, true, &forged),
            Err(Fault::Evidence)
        );
    }
    #[test]
    fn no_auth_without_exact_all_output_black() {
        let live = context();
        let t = Instant::now();
        let black = frames(&live, 12, 10, FrameUse::Black);
        for before_black_proof in [true, false] {
            let mut gate = Gate::new(live.owner);
            let g = gate.begin(&live, t).unwrap();
            if !before_black_proof {
                let mut partial = black.clone();
                partial.pop_last();
                assert_eq!(
                    gate.prove_black(g, &live, t, &black, partial),
                    Err(Fault::Evidence)
                );
            }
            assert!(gate
                .start_auth(g, &live, t, Duration::from_secs(1), &black)
                .is_err());
            assert!(!gate.ordinary_input(g, &live, t));
        }
    }

    #[test]
    fn output_lease_loss_after_present_staging_revokes_the_release_attempt() {
        let (mut gate, live, g, t, black) = protected();
        accepted(&mut gate, &live, g, t, &black);
        let fresh = frames(&live, 14, 11, FrameUse::Desktop);
        gate.stage_restore(g, &live, t, &black, fresh.clone())
            .unwrap();
        let mut replaced = live.clone();
        replaced.lease = n64(20);
        replaced.topology = n64(21);
        replaced.outputs.insert(route(2, 1));
        assert_eq!(
            gate.prove_restored(g, &replaced, t, &fresh),
            Err(Fault::Context)
        );
        assert!(!gate.ordinary_input(g, &live, t));
        assert!(gate.prove_restored(g, &live, t, &fresh).is_err());
    }

    #[test]
    fn black_after_deadline_cannot_create_auth_authority() {
        let live = context();
        let mut gate = Gate::new(live.owner);
        let t = Instant::now();
        let g = gate.begin(&live, t).unwrap();
        let black = frames(&live, 12, 10, FrameUse::Black);
        let late = t + Duration::from_secs(8);
        assert_eq!(
            gate.prove_black(g, &live, late, &black, black.clone()),
            Err(Fault::Deadline)
        );
        assert!(gate
            .start_auth(g, &live, late, Duration::from_secs(1), &black)
            .is_err());
        assert!(!gate.ordinary_input(g, &live, late));
    }
    #[test]
    fn empty_aliased_or_same_epoch_changed_cohort_does_not_begin() {
        let (mut gate, mut live, g, t, _) = protected();
        live.outputs.remove(&route(1, 2));
        assert!(!gate.ordinary_input(g, &live, t));
        assert_eq!(gate.begin(&live, t), Err(Fault::Context));
        live.topology = n64(12);
        live.outputs.insert(Route {
            device: n64(1),
            connector: n32(9),
            crtc: n32(11),
        });
        assert_eq!(gate.begin(&live, t), Err(Fault::Context));
        live.outputs.clear();
        assert_eq!(gate.begin(&live, t), Err(Fault::Context));
    }
}

#[cfg(test)]
#[path = "ordinary_lock_prompt_render.rs"]
mod ordinary_lock_prompt_render;
