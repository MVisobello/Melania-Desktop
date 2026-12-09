//! Unwired result binding for an ordinary, already active user session.
//! No passwords, helper spawn, IPC endpoint, Wayland messages or input routing.
#[path = "ordinary_lock_wayland_peer.rs"]
mod locker_peer;

use super::{launch_snapshot::Admission, SessionPin};
use crate::ordinary_lock_lifecycle::{AuthAttempt, Cohort, Gate, Generation, Live, Owner};
use melania_native::native_wake_auth::{ScopedAuthSupervisor, ScopedReceipt};
use std::{
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::{Duration, Instant},
};

const LIMIT: Duration = Duration::from_secs(8);

// Future producer must pin the compositor-spawned process (e.g. owned pidfd)
// and authenticate the immutable transport peer+connection, not trust a PID
// sent over Wayland/the environment or an arbitrary same-UID peer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Peer {
    pid: NonZeroU32,
    uid: NonZeroU32,
    birth: NonZeroU64,
    connection: NonZeroU64,
}
struct OwnedSpawn(Peer);
struct PrivatePeer {
    peer: Peer,
    observed: Instant,
    session: SessionPin,
}
impl PrivatePeer {
    fn current(&self, expected: Peer, launch: &SessionPin, now: Instant) -> bool {
        self.peer == expected
            && self.session.pid == expected.pid.get()
            && self.session.uid == expected.uid
            && launch.uid == expected.uid
            && self.session.service == launch.service
            && self.session.path == launch.path
            && self.session.id == launch.id
            && self.session.seat == launch.seat
            && self.session.seat_path == launch.seat_path
            && self.session.kind == launch.kind
            && self.session.vt == launch.vt
            && now
                .checked_duration_since(self.observed)
                .is_some_and(|age| age < Duration::from_millis(100))
    }
}

// No production constructor for either source type exists in this slice.
// A capability from this single instance is distinct from a recreated object
// even if all numerical identifiers match. Store it only while peer is live.
struct TrustedLocker(Arc<Peer>);
impl TrustedLocker {
    fn confirm(
        expected: OwnedSpawn,
        witnessed: &PrivatePeer,
        launch: &Admission<'_>,
        now: Instant,
    ) -> Option<Self> {
        (witnessed.current(expected.0, launch.identity(), now) && launch.fresh_at(now))
            .then(|| Self(Arc::new(witnessed.peer)))
    }
}

/// Opaque, copyable scope of the existing private supervisor. Construction
/// requires one accepted lock-policy attempt and a genuinely owned locker.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Scope {
    launch: NonZeroU64,
    owner_pid: u32,
    lock: Generation,
    lease: NonZeroU64,
    topology: NonZeroU64,
    peer: Peer,
}

struct Reservation {
    // The Gate issues this after an exact all-head black cohort. Keep one use
    // by moving it from the pending reservation into Gate::auth_result.
    attempt: AuthAttempt,
    pin: SessionPin,
    scope: Scope,
    locker: Arc<Peer>,
    started: Instant,
    until: Instant,
}
type Result<T> = std::result::Result<T, &'static str>;

impl Reservation {
    fn begin(
        gate: &mut Gate,
        lock: Generation,
        live: &Live,
        launch: &Admission<'_>,
        locker: &TrustedLocker,
        observed: &PrivatePeer,
        now: Instant,
        black: &Cohort,
    ) -> Result<Self> {
        let p = launch.identity();
        // Use the compositor's unique launch generation as its local policy
        // session key, never logind's textual ID parsed into a guessed integer.
        let owner = Owner {
            session: launch.generation(),
            uid: p.uid,
        };
        if live.owner != owner
            || live.locker != locker.0.connection
            || p.uid != locker.0.uid
            || !launch.fresh_at(now)
            || !observed.current(*locker.0, launch.identity(), now)
        {
            gate.invalidate();
            return Err("launch, locker or ordinary policy scope mismatch");
        }
        let Some(until) = now.checked_add(LIMIT) else {
            gate.invalidate();
            return Err("auth result deadline overflow");
        };
        let attempt = gate
            .start_auth(lock, live, now, LIMIT, black)
            .map_err(|_| "ordinary auth requires current verified black")?;
        let scope = Scope {
            launch: launch.generation(),
            owner_pid: p.pid,
            lock,
            lease: live.lease,
            topology: live.topology,
            peer: *locker.0,
        };
        Ok(Self {
            attempt,
            pin: p.clone(),
            scope,
            locker: locker.0.clone(),
            started: now,
            until,
        })
    }

    /// Actual consumer only accepts the supervisor's existing non-cloneable
    /// receipt, made after its trusted helper's successful bounded exit.
    /// No production caller and no child-PID proxy (supervisor does not expose
    /// it). A future adapter owns helper process identity and source pinning.
    fn finish(
        self,
        gate: &mut Gate,
        live: &Live,
        launch: &Admission<'_>,
        locker: &TrustedLocker,
        observed: &PrivatePeer,
        lock: Generation,
        now: Instant,
        black: &Cohort,
        supervisor: &mut ScopedAuthSupervisor<Scope>,
        receipt: ScopedReceipt<Scope>,
    ) -> Result<()> {
        let result = self.finish_using(
            gate,
            live,
            launch,
            locker,
            observed,
            lock,
            now,
            black,
            |scope| supervisor.consume(receipt, scope),
        );
        if result.is_err() {
            supervisor.revoke();
        }
        result
    }

    // Test function injection is private; normal adapter accepts only the
    // actual scoped supervisor path above, never a supplied yes/no result.
    fn finish_using(
        self,
        gate: &mut Gate,
        live: &Live,
        launch: &Admission<'_>,
        locker: &TrustedLocker,
        observed: &PrivatePeer,
        lock: Generation,
        now: Instant,
        black: &Cohort,
        consume: impl FnOnce(Scope) -> bool,
    ) -> Result<()> {
        let exact = now >= self.started
            && now < self.until
            && launch.fresh_at(now)
            && observed.current(*self.locker, launch.identity(), now)
            && &self.pin == launch.identity()
            && self.scope.launch == launch.generation()
            && self.scope.lock == lock
            && live.owner
                == (Owner {
                    session: self.scope.launch,
                    uid: self.pin.uid,
                })
            && live.locker == self.scope.peer.connection
            && live.lease == self.scope.lease
            && live.topology == self.scope.topology
            && Arc::ptr_eq(&self.locker, &locker.0);
        if !exact || !consume(self.scope) {
            gate.invalidate();
            return Err("stale, foreign, revoked or denied ordinary verifier result");
        }
        gate.auth_result(lock, live, now, self.attempt, true, black)
            .map_err(|_| "ordinary verifier result no longer matches verified black")
    }

    fn revoke(self, gate: &mut Gate, supervisor: &mut ScopedAuthSupervisor<Scope>) {
        supervisor.revoke();
        gate.invalidate();
    }
}

#[cfg(test)]
mod tests {
    use super::super::launch_snapshot::LaunchFixture;
    use super::*;
    use crate::ordinary_lock_lifecycle::{FrameUse, Front, Route};
    use std::{cell::Cell, collections::BTreeSet};
    fn n32(x: u32) -> NonZeroU32 {
        NonZeroU32::new(x).unwrap()
    }
    fn n64(x: u64) -> NonZeroU64 {
        NonZeroU64::new(x).unwrap()
    }
    fn pin(seat: &str) -> SessionPin {
        SessionPin {
            service: ":1.5".try_into().unwrap(),
            path: "/org/freedesktop/login1/session/_7".try_into().unwrap(),
            id: "7".into(),
            pid: 314,
            uid: n32(1000),
            seat: seat.into(),
            seat_path: "/org/freedesktop/login1/seat/mock".try_into().unwrap(),
            kind: "wayland".into(),
            vt: 7,
        }
    }
    fn peer() -> Peer {
        Peer {
            pid: n32(100),
            uid: n32(1000),
            birth: n64(10),
            connection: n64(20),
        }
    }
    fn peer_at(p: Peer, t: Instant, seat: &str) -> PrivatePeer {
        let session = SessionPin {
            pid: p.pid.get(),
            uid: p.uid,
            ..pin(seat)
        };
        PrivatePeer {
            peer: p,
            observed: t,
            session,
        }
    }
    fn begin(launch: &Admission<'_>, now: Instant) -> (Gate, Generation, Live, Cohort) {
        let owner = Owner {
            session: launch.generation(),
            uid: launch.identity().uid,
        };
        let outputs = (1..=2)
            .map(|i| Route {
                device: n64(226 * 256),
                connector: n32(i),
                crtc: n32(i + 30),
            })
            .collect::<BTreeSet<_>>();
        let black = outputs
            .iter()
            .map(|r| {
                (
                    *r,
                    Front {
                        framebuffer: n32(80 + r.crtc.get()),
                        present: n64(4),
                        purpose: FrameUse::Black,
                    },
                )
            })
            .collect::<Cohort>();
        let live = Live {
            owner,
            lease: n64(1),
            topology: n64(2),
            locker: peer().connection,
            outputs,
        };
        let mut gate = Gate::new(owner);
        let lock = gate.begin(&live, now).unwrap();
        gate.prove_black(lock, &live, now, &black, black.clone())
            .unwrap();
        (gate, lock, live, black)
    }

    #[test]
    fn matching_private_process_and_receipt_stage_only_never_release() {
        let seat = "verify-positive";
        let mut fixture = LaunchFixture::claim(seat);
        let t = Instant::now();
        let launch = fixture.seal(pin(seat), t);
        let observation = peer_at(peer(), t, seat);
        let locker = TrustedLocker::confirm(OwnedSpawn(peer()), &observation, &launch, t).unwrap();
        let (mut gate, g, live, black) = begin(&launch, t);
        let a = Reservation::begin(
            &mut gate,
            g,
            &live,
            &launch,
            &locker,
            &observation,
            t,
            &black,
        )
        .unwrap();
        let expected = a.scope;
        assert_eq!(expected.owner_pid, pin(seat).pid);
        a.finish_using(
            &mut gate,
            &live,
            &launch,
            &locker,
            &observation,
            g,
            t,
            &black,
            |scope| scope == expected,
        )
        .unwrap();
        assert!(!gate.ordinary_input(g, &live, t));
        let desktop = black
            .iter()
            .map(|(route, old)| {
                (
                    *route,
                    Front {
                        framebuffer: n32(old.framebuffer.get() + 20),
                        present: n64(5),
                        purpose: FrameUse::Desktop,
                    },
                )
            })
            .collect();
        assert!(gate.stage_restore(g, &live, t, &black, desktop).is_ok());
        assert!(!gate.ordinary_input(g, &live, t));
    }

    #[test]
    fn same_uid_spoofed_pid_birth_or_connection_and_aged_process_are_refused() {
        let seat = "verify-foreign";
        let mut fixture = LaunchFixture::claim(seat);
        let t = Instant::now();
        let launch = fixture.seal(pin(seat), t);
        let p = peer();
        for bad in [
            Peer { pid: n32(101), ..p },
            Peer { uid: n32(999), ..p },
            Peer {
                birth: n64(11),
                ..p
            },
            Peer {
                connection: n64(21),
                ..p
            },
        ] {
            assert!(
                TrustedLocker::confirm(OwnedSpawn(p), &peer_at(bad, t, seat), &launch, t).is_none()
            );
        }
        assert!(TrustedLocker::confirm(
            OwnedSpawn(p),
            &peer_at(p, t, seat),
            &launch,
            t + Duration::from_millis(100)
        )
        .is_none());
    }

    #[test]
    fn exact_same_uid_and_process_from_a_different_logind_session_is_refused() {
        let seat = "verify-peer-session";
        let t = Instant::now();
        let mut fixture = LaunchFixture::claim(seat);
        let launch = fixture.seal(pin(seat), t);
        let observation = peer_at(peer(), t, seat);
        let mut foreign = peer_at(peer(), t, seat);
        foreign.session.id = "other-user-session".into();
        assert!(TrustedLocker::confirm(OwnedSpawn(peer()), &foreign, &launch, t).is_none());
        let locker = TrustedLocker::confirm(OwnedSpawn(peer()), &observation, &launch, t).unwrap();
        let (mut gate, g, live, black) = begin(&launch, t);
        let pending = Reservation::begin(
            &mut gate,
            g,
            &live,
            &launch,
            &locker,
            &observation,
            t,
            &black,
        )
        .unwrap();
        assert!(pending
            .finish_using(
                &mut gate,
                &live,
                &launch,
                &locker,
                &foreign,
                g,
                t,
                &black,
                |_| panic!("foreign session cannot consume the verifier result")
            )
            .is_err());
        assert!(!gate.ordinary_input(g, &live, t));
    }

    #[test]
    fn scope_change_new_locker_even_with_same_values_or_reused_pid_never_consume() {
        let seat = "verify-mismatch";
        let t = Instant::now();
        for mismatch in 0..5 {
            let mut f = LaunchFixture::claim(seat);
            let launch = f.seal(pin(seat), t);
            let mut sample = peer_at(peer(), t, seat);
            let locker = TrustedLocker::confirm(OwnedSpawn(peer()), &sample, &launch, t).unwrap();
            let second = TrustedLocker::confirm(OwnedSpawn(peer()), &sample, &launch, t).unwrap();
            let (mut gate, g, mut live, black) = begin(&launch, t);
            let a = Reservation::begin(&mut gate, g, &live, &launch, &locker, &sample, t, &black)
                .unwrap();
            let mut live_locker = &locker;
            let mut lock = g;
            match mismatch {
                0 => live.lease = n64(90),
                1 => live.topology = n64(91),
                2 => live_locker = &second,
                3 => sample.peer.birth = n64(99),
                _ => lock = gate.begin(&live, t).unwrap(),
            }
            let count = Cell::new(0);
            assert!(a
                .finish_using(
                    &mut gate,
                    &live,
                    &launch,
                    live_locker,
                    &sample,
                    lock,
                    t,
                    &black,
                    |_| {
                        count.set(count.get() + 1);
                        true
                    }
                )
                .is_err());
            assert_eq!(count.get(), 0);
            assert!(!gate.ordinary_input(lock, &live, t));
        }
    }

    #[test]
    fn different_launch_generation_with_same_pid_uid_and_session_is_foreign() {
        let seat = "verify-replaced-launch";
        let t = Instant::now();
        let sample = peer_at(peer(), t, seat);
        let (mut gate, g, live, black, locker, pending) = {
            let mut first = LaunchFixture::claim(seat);
            let launch = first.seal(pin(seat), t);
            let locker = TrustedLocker::confirm(OwnedSpawn(peer()), &sample, &launch, t).unwrap();
            let (mut gate, g, live, black) = begin(&launch, t);
            let a = Reservation::begin(&mut gate, g, &live, &launch, &locker, &sample, t, &black)
                .unwrap();
            (gate, g, live, black, locker, a)
        };
        let mut next = LaunchFixture::claim(seat);
        let active = next.seal(pin(seat), t);
        assert!(pending
            .finish_using(
                &mut gate,
                &live,
                &active,
                &locker,
                &sample,
                g,
                t,
                &black,
                |_| panic!("foreign launch was allowed to consume")
            )
            .is_err());
    }

    #[test]
    fn deadline_revocation_and_supervisor_denial_stay_closed() {
        let seat = "verify-deadline-deny";
        for failure in 0..4 {
            let mut f = LaunchFixture::claim(seat);
            let t = Instant::now();
            let launch = f.seal(pin(seat), t);
            let s = peer_at(peer(), t, seat);
            let locker = TrustedLocker::confirm(OwnedSpawn(peer()), &s, &launch, t).unwrap();
            let (mut gate, g, live, black) = begin(&launch, t);
            let a =
                Reservation::begin(&mut gate, g, &live, &launch, &locker, &s, t, &black).unwrap();
            match failure {
                0 => {
                    let late = t + LIMIT;
                    let launch = f.seal(pin(seat), late);
                    let s = peer_at(peer(), late, seat);
                    assert!(a
                        .finish_using(
                            &mut gate,
                            &live,
                            &launch,
                            &locker,
                            &s,
                            g,
                            late,
                            &black,
                            |_| panic!("expired reservation tried to consume")
                        )
                        .is_err());
                }
                1 => {
                    let late = t + Duration::from_millis(501);
                    let s = peer_at(peer(), late, seat);
                    assert!(a
                        .finish_using(
                            &mut gate,
                            &live,
                            &launch,
                            &locker,
                            &s,
                            g,
                            late,
                            &black,
                            |_| panic!("stale launch tried to consume")
                        )
                        .is_err());
                }
                2 => {
                    let mut supervisor = ScopedAuthSupervisor::<Scope>::default();
                    a.revoke(&mut gate, &mut supervisor);
                }
                _ => assert!(a
                    .finish_using(&mut gate, &live, &launch, &locker, &s, g, t, &black, |_| {
                        false
                    })
                    .is_err()),
            };
            assert!(!gate.ordinary_input(g, &live, t));
            assert!(gate
                .start_auth(g, &live, t, Duration::from_secs(1), &black)
                .is_err());
        }
    }
}
