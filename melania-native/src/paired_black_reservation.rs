//! Dormant accounting contract for the installed DRM worker, not a DRM API,
//! login permit, lock state, or input gate. No production call site.
//!
//! The eventual worker must construct snapshots from its own current libseat
//! lease, drained seat/hotplug events and complete kernel readback. Generation
//! numbers are internal owner identities, not PIDs, raw FDs or external claims.
//! It must independently prove that candidate memory is opaque black, enforce
//! single renderer ownership, and preserve BOs on ambiguous hardware failure.
//! QMP is an external witness only and is deliberately absent from this API.

use crate::native_presentation_guard::PresentationToken;
use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Instant,
};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct BlackScope {
    pub(crate) uid: u32,
    pub(crate) session_generation: NonZeroU64,
    pub(crate) fd_generation: NonZeroU64,
    pub(crate) topology_generation: NonZeroU64,
    pub(crate) presentation: PresentationToken,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Head<M> {
    pub(crate) connector: NonZeroU32,
    pub(crate) encoder: NonZeroU32,
    pub(crate) crtc: NonZeroU32,
    pub(crate) fb: NonZeroU32,
    pub(crate) position: (u32, u32),
    pub(crate) full_mode: M,
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CurrentPair<M> {
    pub(crate) scope: BlackScope,
    /// Canonical CRTC order and the full active cohort, never a subset.
    pub(crate) heads: [Head<M>; 2],
}

impl<M> CurrentPair<M> {
    fn valid(&self) -> bool {
        let [a, b] = &self.heads;
        self.scope.uid >= 1000
            && self.scope.presentation.normal_generation().is_some()
            && a.crtc < b.crtc
            && a.connector != b.connector
            && a.encoder != b.encoder
            && a.fb != b.fb
    }
}

pub(crate) struct BlackCompletion {
    pub(crate) submission: NonZeroU64,
    pub(crate) crtc: NonZeroU32,
    pub(crate) observed: Instant,
}

/// Non-cloneable, one-use. Drop on pause, hotplug, FD retirement or any unknown
/// worker state. A newer fail-closed attempt must never reuse a submission ID.
pub(crate) struct BlackReservation<M> {
    before: CurrentPair<M>,
    targets: [NonZeroU32; 2],
    submission: NonZeroU64,
    started: Instant,
    deadline: Instant,
}

/// Records only validated worker-side completion accounting; does not confer
/// permission to release input, expose other pixels, destroy BOs or proceed.
pub(crate) struct BlackReceipt<M> {
    pair: CurrentPair<M>,
    attested: Instant,
    deadline: Instant,
}

impl<M> BlackReceipt<M> {
    pub(crate) fn matches_snapshot(&self, current: Option<&CurrentPair<M>>, now: Instant) -> bool
    where
        M: Eq,
    {
        self.attested <= now && now < self.deadline && current == Some(&self.pair)
    }
}

impl<M: Eq> BlackReservation<M> {
    pub(crate) fn reserve(
        current: CurrentPair<M>,
        targets: [NonZeroU32; 2],
        submission: NonZeroU64,
        started: Instant,
        deadline: Instant,
    ) -> Option<Self> {
        (current.valid()
            && started < deadline
            && targets[0] != targets[1]
            && current.heads.iter().all(|head| !targets.contains(&head.fb)))
        .then_some(Self {
            before: current,
            targets,
            submission,
            started,
            deadline,
        })
    }

    /// Wait/dispatch/readback must be done by the worker before calling this.
    /// No current snapshot means the seat or exact cohort cannot be attested.
    pub(crate) fn complete(
        mut self,
        current: Option<CurrentPair<M>>,
        events: [BlackCompletion; 2],
        now: Instant,
    ) -> Option<BlackReceipt<M>> {
        let current = current?;
        if now >= self.deadline
            || now < self.started
            || events.iter().any(|e| {
                e.submission != self.submission || e.observed < self.started || e.observed > now
            })
            || self
                .before
                .heads
                .iter()
                .any(|head| events.iter().filter(|e| e.crtc == head.crtc).count() != 1)
        {
            return None;
        }
        for (head, fb) in self.before.heads.iter_mut().zip(self.targets) {
            head.fb = fb;
        }
        (current == self.before).then_some(BlackReceipt {
            pair: current,
            attested: now,
            deadline: self.deadline,
        })
    }
}

/// Conservative control-plane model for the disposable installed path. The
/// renderer and central input/dispatch loop must establish an actual barrier
/// before constructing this in runtime; this module does not close either.
/// No ordinary scene, Wayland locker, auth or teardown authority is exposed.
pub(crate) struct BlackOnlyHold<M> {
    pending: Option<BlackReservation<M>>,
    held: Option<BlackReceipt<M>>,
    requested_at: Instant,
    requester: Option<NonZeroU64>,
    may_acknowledge: bool,
}

impl<M: Eq> BlackOnlyHold<M> {
    /// 'requester' is a private lifecycle generation, not a UID, commodity
    /// socket identity or caller-supplied PID. A fresh reservation must be
    /// created *after* this attempt's local request and closed intake barrier.
    pub(crate) fn begin(
        requester: NonZeroU64,
        requested_at: Instant,
        intake_closed_at: Instant,
        reservation: BlackReservation<M>,
    ) -> Option<Self> {
        let last = requested_at.checked_add(std::time::Duration::from_secs(8))?;
        (requested_at <= intake_closed_at
            && intake_closed_at <= reservation.started
            && reservation.deadline <= last)
            .then_some(Self {
                pending: Some(reservation),
                held: None,
                requested_at,
                requester: Some(requester),
                may_acknowledge: false,
            })
    }

    /// The original atomic submission and same-worker post-drain kernel
    /// readback must arrive here. A pre-lock or foreign completed receipt
    /// cannot be supplied instead of the reservation this model consumed.
    pub(crate) fn verified(
        &mut self,
        observed: Option<CurrentPair<M>>,
        events: [BlackCompletion; 2],
        now: Instant,
    ) -> bool {
        let Some(pending) = self.pending.take() else {
            return false;
        };
        let Some(receipt) = pending.complete(observed, events, now) else {
            self.invalidate();
            return false;
        };
        self.held = Some(receipt);
        self.may_acknowledge = self.requester.is_some();
        true
    }

    /// Peer abandonment never relaxes protection. A flight already submitted
    /// can still retire to an internally verified black hold.
    pub(crate) fn requester_departed(&mut self, requester: NonZeroU64) {
        if self.requester == Some(requester) {
            self.requester = None;
            self.may_acknowledge = false;
        }
    }

    /// Drain compositor-owned lifecycle events before checking; on a pause,
    /// detach or worker/FD retirement, capture cannot be reused even if the
    /// original outputs later look identical. Invalidate before any reuse.
    pub(crate) fn invalidate(&mut self) {
        self.pending = None;
        self.held = None;
        self.requester = None;
        self.may_acknowledge = false;
    }

    /// Called only by the owner after an immediate current read and liveness
    /// check. Returns a one-time ordering decision, NOT a protocol event or
    /// permission to reopen input, replace protected buffers, or unlock.
    pub(crate) fn take_acknowledgement(
        &mut self,
        current_requester: Option<NonZeroU64>,
        current: Option<&CurrentPair<M>>,
        now: Instant,
    ) -> bool {
        if !self.may_acknowledge {
            return false;
        }
        self.may_acknowledge = false;
        self.requester.is_some()
            && self.requester == current_requester
            && self.requested_at <= now
            && self
                .held
                .as_ref()
                .is_some_and(|receipt| receipt.matches_snapshot(current, now))
    }

    /// State exists solely while the entire ordinary route remains sealed.
    /// Loss of a proof is not evidence that the framebuffer is safe to show.
    pub(crate) fn ordinary_route_allowed(&self) -> bool {
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_presentation_guard::NativePresentationGuard;
    use std::time::Duration;

    fn id(n: u32) -> NonZeroU32 {
        NonZeroU32::new(n).unwrap()
    }
    fn generation(n: u64) -> NonZeroU64 {
        NonZeroU64::new(n).unwrap()
    }
    fn pair() -> CurrentPair<[u32; 3]> {
        let mut guard = NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let head = |n| Head {
            connector: id(n),
            encoder: id(n + 4),
            crtc: id(n + 8),
            fb: id(n + 12),
            position: (0, n * 800),
            full_mode: [1280, 800, 60000],
        };
        CurrentPair {
            scope: BlackScope {
                uid: 1001,
                session_generation: generation(1),
                fd_generation: generation(2),
                topology_generation: generation(3),
                presentation: guard.ticket(true).unwrap(),
            },
            heads: [head(1), head(2)],
        }
    }
    fn reserve(pair: CurrentPair<[u32; 3]>, at: Instant) -> Option<BlackReservation<[u32; 3]>> {
        BlackReservation::reserve(
            pair,
            [id(20), id(21)],
            generation(4),
            at,
            at + Duration::from_secs(2),
        )
    }
    fn targets(mut pair: CurrentPair<[u32; 3]>) -> CurrentPair<[u32; 3]> {
        pair.heads[0].fb = id(20);
        pair.heads[1].fb = id(21);
        pair
    }
    fn events(at: Instant) -> [BlackCompletion; 2] {
        [10, 9].map(|n| BlackCompletion {
            crtc: id(n),
            submission: generation(4),
            observed: at,
        })
    }

    #[test]
    fn protected_ack_is_one_shot_after_exact_fresh_completion() {
        let request = Instant::now();
        let armed = request + Duration::from_millis(5);
        let old = pair();
        let new = targets(old.clone());
        assert!(BlackOnlyHold::begin(
            generation(8),
            armed,
            armed,
            reserve(old.clone(), request).unwrap()
        )
        .is_none());
        let mut state =
            BlackOnlyHold::begin(generation(8), request, armed, reserve(old, armed).unwrap())
                .unwrap();
        assert!(!state.take_acknowledgement(Some(generation(8)), Some(&new), armed));
        assert!(state.verified(Some(new.clone()), events(armed), armed));
        assert!(state.take_acknowledgement(Some(generation(8)), Some(&new), armed));
        assert!(!state.take_acknowledgement(Some(generation(8)), Some(&new), armed));
        state.requester_departed(generation(8));
        assert!(!state.ordinary_route_allowed());
    }

    #[test]
    fn no_ack_after_death_foreign_peer_or_unreadable_or_expired_front() {
        let t = Instant::now();
        let old = pair();
        let new = targets(old.clone());
        for case in 0..5 {
            let mut state =
                BlackOnlyHold::begin(generation(8), t, t, reserve(old.clone(), t).unwrap())
                    .unwrap();
            if case == 0 {
                state.requester_departed(generation(8));
            }
            assert!(state.verified(Some(new.clone()), events(t), t));
            if case == 4 {
                state.invalidate();
            }
            assert!(!state.take_acknowledgement(
                Some(generation(if case == 1 { 9 } else { 8 })),
                if case == 2 { None } else { Some(&new) },
                if case == 3 {
                    t + Duration::from_secs(2)
                } else {
                    t
                }
            ));
            assert!(!state.take_acknowledgement(Some(generation(8)), Some(&new), t));
            assert!(!state.ordinary_route_allowed());
        }
    }

    #[test]
    fn closing_intake_does_not_restart_the_eight_second_bound() {
        let t = Instant::now();
        let armed = t + Duration::from_secs(7);
        let old = pair();
        assert!(BlackOnlyHold::begin(
            generation(8),
            t,
            armed,
            reserve(old.clone(), armed).unwrap()
        )
        .is_none());
        let exactly = BlackReservation::reserve(
            old,
            [id(20), id(21)],
            generation(4),
            armed,
            t + Duration::from_secs(8),
        )
        .unwrap();
        assert!(BlackOnlyHold::begin(generation(8), t, armed, exactly).is_some());
    }

    #[test]
    fn failed_or_invalidated_submissions_cannot_be_revived() {
        let t = Instant::now();
        let old = pair();
        let new = targets(old.clone());
        let mut state =
            BlackOnlyHold::begin(generation(8), t, t, reserve(old.clone(), t).unwrap()).unwrap();
        assert!(!state.verified(Some(old.clone()), events(t), t));
        assert!(!state.verified(Some(new.clone()), events(t), t));
        let mut state =
            BlackOnlyHold::begin(generation(8), t, t, reserve(old, t).unwrap()).unwrap();
        state.invalidate();
        assert!(!state.verified(Some(new), events(t), t));
        assert!(!state.ordinary_route_allowed());
    }

    #[test]
    fn exact_reversed_events_and_full_readback_only() {
        let t = Instant::now();
        let old = pair();
        let new = targets(old.clone());
        let receipt = reserve(old.clone(), t)
            .unwrap()
            .complete(Some(new.clone()), events(t), t)
            .unwrap();
        assert!(receipt.matches_snapshot(Some(&new), t));
        assert!(!receipt.matches_snapshot(Some(&old), t));
        assert!(!receipt.matches_snapshot(None, t));
        assert!(!receipt.matches_snapshot(Some(&new), t + Duration::from_secs(2)));
    }

    #[test]
    fn reject_root_shared_route_front_alias_and_expired_reservation() {
        let t = Instant::now();
        let old = pair();
        let mut root = old.clone();
        root.scope.uid = 0;
        assert!(reserve(root, t).is_none());
        let mut duplicate = old.clone();
        duplicate.heads[1].encoder = duplicate.heads[0].encoder;
        assert!(reserve(duplicate, t).is_none());
        for fronts in [[id(20), id(20)], [id(20), old.heads[0].fb]] {
            assert!(BlackReservation::reserve(
                old.clone(),
                fronts,
                generation(4),
                t,
                t + Duration::from_secs(2)
            )
            .is_none());
        }
        assert!(BlackReservation::reserve(old, [id(20), id(21)], generation(4), t, t).is_none());
    }

    #[test]
    fn stale_session_fd_topology_presentation_and_route_all_refused() {
        let t = Instant::now();
        let old = pair();
        let new = targets(old.clone());
        let future = pair().scope.presentation;
        for change in 0..8 {
            let mut observed = new.clone();
            match change {
                0 => observed.scope.session_generation = generation(2),
                1 => observed.scope.fd_generation = generation(3),
                2 => observed.scope.topology_generation = generation(4),
                3 => observed.scope.presentation = future,
                4 => observed.heads[0].full_mode[2] = 74994,
                5 => observed.heads[0].encoder = id(28),
                6 => observed.heads[0].position = (800, 0),
                _ => observed.heads.swap(0, 1),
            }
            assert!(reserve(old.clone(), t)
                .unwrap()
                .complete(Some(observed), events(t), t)
                .is_none());
        }
        assert!(reserve(old, t)
            .unwrap()
            .complete(None, events(t), t)
            .is_none());
    }

    #[test]
    fn reject_partial_front_duplicate_foreign_stale_and_late_completion() {
        let t = Instant::now();
        let old = pair();
        let new = targets(old.clone());
        let mut partial = new.clone();
        partial.heads[1].fb = old.heads[1].fb;
        assert!(reserve(old.clone(), t)
            .unwrap()
            .complete(Some(partial), events(t), t)
            .is_none());
        for change in 0..5 {
            let mut records = events(t);
            match change {
                0 => records[0].crtc = records[1].crtc,
                1 => records[0].crtc = id(24),
                2 => records[0].submission = generation(3),
                3 => records[0].observed = t - Duration::from_millis(1),
                _ => records[0].observed = t + Duration::from_millis(1),
            }
            assert!(reserve(old.clone(), t)
                .unwrap()
                .complete(Some(new.clone()), records, t)
                .is_none());
        }
        assert!(reserve(old, t)
            .unwrap()
            .complete(Some(new), events(t), t + Duration::from_secs(2))
            .is_none());
    }
}

/// Only the existing DRM worker may call this, after draining libseat/udev
/// and quiescing its own pending presents. Borrow its current registered
/// lease: no open, dup, DRM master transition, CRTC mutation or framebuffer
/// ownership. The worker must discard the result on any later seat event.
/// Greetd's current single-head finite fixture cannot supply this cohort.
pub(crate) fn read_current_worker_pair(
    fd: std::os::fd::BorrowedFd<'_>,
    mut live_scope: impl FnMut() -> Option<BlackScope>,
) -> Result<CurrentPair<drm::control::Mode>, String> {
    use crate::{
        native_drm_master::verify_drm_master,
        native_output_topology::inspect_stable_active_outputs_with_timings,
    };
    use std::os::fd::{AsFd, BorrowedFd};
    struct Readback<'a>(BorrowedFd<'a>);
    impl AsFd for Readback<'_> {
        fn as_fd(&self) -> BorrowedFd<'_> {
            self.0
        }
    }
    impl drm::Device for Readback<'_> {}
    impl drm::control::Device for Readback<'_> {}
    let scope = live_scope().ok_or("no installed worker scope before readback")?;
    verify_drm_master(fd).map_err(|e| e.to_string())?;
    let (outputs, timings) = inspect_stable_active_outputs_with_timings(&Readback(fd))?;
    verify_drm_master(fd).map_err(|e| e.to_string())?;
    if live_scope() != Some(scope) {
        return Err("worker scope changed while taking the read-only cohort".into());
    }
    exact_pair(scope, outputs, timings).ok_or_else(|| "not an exact independent active pair".into())
}

fn exact_pair<M>(
    scope: BlackScope,
    outputs: crate::native_output_topology::NativeOutputTopology,
    timings: Vec<crate::native_output_topology::ActiveOutputTiming<M>>,
) -> Option<CurrentPair<M>> {
    let [a, b]: [_; 2] = outputs.active.try_into().ok()?;
    let [ta, tb]: [_; 2] = timings.try_into().ok()?;
    let head = |route: crate::native_output_topology::ActiveOutputRoute,
                timing: crate::native_output_topology::ActiveOutputTiming<M>| {
        if route.crtc != timing.crtc {
            return None;
        }
        Some(Head {
            connector: NonZeroU32::new(route.connector.into())?,
            encoder: NonZeroU32::new(route.original_encoder.into())?,
            crtc: NonZeroU32::new(route.crtc.into())?,
            fb: NonZeroU32::new(route.original_fb.into())?,
            position: timing.position,
            full_mode: timing.mode,
        })
    };
    let mut heads = if a.crtc == ta.crtc {
        [head(a, ta)?, head(b, tb)?]
    } else {
        [head(a, tb)?, head(b, ta)?]
    };
    heads.sort_unstable_by_key(|head| head.crtc);
    let result = CurrentPair { scope, heads };
    result.valid().then_some(result)
}

#[cfg(test)]
mod worker_pair_tests {
    use super::*;
    use crate::{
        native_output_topology::{ActiveOutputRoute, ActiveOutputTiming, NativeOutputTopology},
        native_presentation_guard::NativePresentationGuard,
    };
    use drm::control::from_u32;

    fn scope() -> BlackScope {
        let mut guard = NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        BlackScope {
            uid: 1001,
            session_generation: 1.try_into().unwrap(),
            fd_generation: 2.try_into().unwrap(),
            topology_generation: 3.try_into().unwrap(),
            presentation: guard.ticket(true).unwrap(),
        }
    }

    fn route(id: u32) -> ActiveOutputRoute {
        ActiveOutputRoute {
            connector: from_u32(id).unwrap(),
            crtc: from_u32(id + 4).unwrap(),
            original_encoder: from_u32(id + 8).unwrap(),
            original_fb: from_u32(id + 12).unwrap(),
            width: 1280,
            height: 800,
        }
    }
    fn timing(id: u32) -> ActiveOutputTiming<u32> {
        ActiveOutputTiming {
            crtc: route(id).crtc,
            mode: 60_000 + id,
            position: (0, 0),
        }
    }
    #[test]
    fn exact_pair_includes_full_independent_routes_in_canonical_order() {
        let active = vec![route(2), route(1)];
        let pair = exact_pair(
            scope(),
            NativeOutputTopology { active },
            vec![timing(1), timing(2)],
        )
        .unwrap();
        assert_eq!(pair.heads[0].crtc.get(), 5);
        assert_eq!(pair.heads[0].full_mode, 60_001);
        assert_eq!(pair.heads[1].encoder.get(), 10);
        assert_eq!(pair.heads[1].fb.get(), 14);
    }

    #[test]
    fn no_partial_foreign_aliased_or_third_head_snapshot() {
        for active in [
            vec![route(1)],
            vec![route(1), route(2), route(3)],
            vec![route(1), route(1)],
            vec![route(1), route(3)],
        ] {
            let timings = vec![timing(1), timing(2)];
            assert!(exact_pair(scope(), NativeOutputTopology { active }, timings).is_none());
        }
        let mut alias = route(2);
        alias.original_fb = route(1).original_fb;
        assert!(exact_pair(
            scope(),
            NativeOutputTopology {
                active: vec![route(1), alias]
            },
            vec![timing(1), timing(2)]
        )
        .is_none());
        assert!(exact_pair(
            scope(),
            NativeOutputTopology {
                active: vec![route(1), route(2)]
            },
            vec![timing(1), timing(1)]
        )
        .is_none());
    }
}
