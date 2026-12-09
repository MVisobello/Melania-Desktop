//! Launch-facing facts, not launch authorization. Test target only.
//! No framebuffer or input ownership, PAM, runtime-dir, entry or release changes.
use super::{bounded, credentials, snapshot, system_connection, Result, SessionPin, LIMIT};
use smithay::backend::session::{libseat::LibSeatSession, Session};
use std::{
    collections::BTreeSet,
    num::NonZeroU64,
    sync::{
        atomic::{AtomicU64, Ordering},
        Mutex,
    },
    time::Instant,
};
use zbus::Connection;

static SEATS: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

struct Claim {
    seat: String,
    generation: NonZeroU64,
}

impl Claim {
    fn acquire(seat: String) -> Result<Self> {
        if seat.is_empty() {
            return Err("empty libseat identity".into());
        }
        let mut seats = SEATS.lock().map_err(|_| "launch claim registry poisoned")?;
        if seats.contains(&seat) {
            return Err("this seat already has a local launch observer".into());
        }
        let n = NEXT.load(Ordering::Relaxed);
        let generation = NonZeroU64::new(n).ok_or("admission generation invalid")?;
        NEXT.store(
            n.checked_add(1).ok_or("admission generation exhausted")?,
            Ordering::Relaxed,
        );
        seats.insert(seat.clone());
        Ok(Self { seat, generation })
    }
}

impl Drop for Claim {
    fn drop(&mut self) {
        // A poison stays fail closed; do not clear it or retry with a new owner.
        if let Ok(mut active) = SEATS.lock() {
            active.remove(&self.seat);
        }
    }
}

pub(super) struct Admission<'a> {
    pin: SessionPin,
    claim: &'a Claim,
    sampled: Instant,
    by: Instant,
    bus: Option<&'a Connection>,
}

impl Admission<'_> {
    pub(super) fn identity(&self) -> &SessionPin {
        &self.pin
    }
    pub(super) fn fresh_at(&self, now: Instant) -> bool {
        self.sampled <= now && now < self.by
    }
    pub(super) async fn peer_session(
        &self,
        pid: std::num::NonZeroU32,
        uid: std::num::NonZeroU32,
    ) -> Result<SessionPin> {
        let now = Instant::now();
        if !self.fresh_at(now) || self.pin.uid != uid {
            return Err("invalid launch scope for peer observation".into());
        }
        let bus = self
            .bus
            .ok_or("no authoritative pinned logind connection")?;
        let owner = snapshot(bus, pid.get(), uid, &self.pin.seat);
        bounded(owner, self.by.saturating_duration_since(now)).await
    }
    pub(super) fn generation(&self) -> NonZeroU64 {
        self.claim.generation
    }
}

// Mutable ownership forces snapshots from this observer to be serialized, and
// a live Admission borrows the active generation. No Copy/Clone, no wire form.
pub(super) struct LaunchObserver<'a> {
    seat: &'a mut LibSeatSession,
    state: PinState,
    bus: Connection,
}

struct PinState {
    claim: Claim,
    pin: Option<SessionPin>,
    revoked: bool,
}

impl PinState {
    fn accepts(
        &self,
        observed: &SessionPin,
        active_name: Option<&str>,
        now: Instant,
        deadline: Instant,
    ) -> bool {
        !self.revoked
            && now < deadline
            && active_name == Some(self.claim.seat.as_str())
            && observed.seat == self.claim.seat
            && observed.kind == "wayland"
            && observed.vt != 0
            && self.pin.as_ref().is_none_or(|old| old == observed)
    }

    fn seal(
        &mut self,
        observed: SessionPin,
        active_name: Option<&str>,
        now: Instant,
        deadline: Instant,
    ) -> Result<Admission<'_>> {
        if !self.accepts(&observed, active_name, now, deadline) {
            self.revoke();
            return Err("launch identity revoked, changed or incomplete".into());
        }
        self.pin = Some(observed.clone());
        Ok(Admission {
            pin: observed,
            claim: &self.claim,
            sampled: now,
            by: deadline,
            bus: None,
        })
    }

    fn revoke(&mut self) {
        self.revoked = true;
        self.pin = None;
    }
}

impl<'a> LaunchObserver<'a> {
    pub(super) async fn bind(seat: &'a mut LibSeatSession) -> Result<Self> {
        if !seat.is_active() {
            return Err("inactive libseat".into());
        }
        let end = probe_deadline()?;
        let claim = Claim::acquire(seat.seat())?;
        let bus = bounded(
            system_connection(),
            end.saturating_duration_since(Instant::now()),
        )
        .await?;
        let mut observer = Self {
            seat,
            state: PinState {
                claim,
                pin: None,
                revoked: false,
            },
            bus,
        };
        observer.sample_by(end).await?;
        Ok(observer)
    }

    // An unset observation, error or external seat invalidation ends this
    // generation; caller must establish a genuinely new serialized owner.
    // A future compositor must call this from the authoritative event loop and
    // invalidate on libseat/logind/VT changes rather than polling across them.
    pub(super) async fn sample(&mut self) -> Result<Admission<'_>> {
        self.sample_by(probe_deadline()?).await
    }

    async fn sample_by(&mut self, end: Instant) -> Result<Admission<'_>> {
        if self.state.revoked || !self.seat.is_active() || self.seat.seat() != self.state.claim.seat
        {
            self.invalidate();
            return Err("launch observer's libseat is inactive or revoked".into());
        }
        let attempt = async {
            let (pid, uid) = credentials()?;
            snapshot(&self.bus, pid, uid, &self.state.claim.seat).await
        };
        let pin = match bounded(attempt, end.saturating_duration_since(Instant::now())).await {
            Ok(pin) => pin,
            Err(error) => {
                self.invalidate();
                return Err(error);
            }
        };
        let active = self.seat.is_active().then(|| self.seat.seat());
        let mut admission = self
            .state
            .seal(pin, active.as_deref(), Instant::now(), end)?;
        admission.bus = Some(&self.bus);
        Ok(admission)
    }

    pub(super) fn invalidate(&mut self) {
        self.state.revoke();
    }
}

fn probe_deadline() -> Result<Instant> {
    Instant::now()
        .checked_add(LIMIT)
        .ok_or_else(|| "launch deadline overflow".into())
}

#[cfg(test)]
pub(super) struct LaunchFixture(PinState);
#[cfg(test)]
impl LaunchFixture {
    pub(super) fn claim(seat: &str) -> Self {
        Self(PinState {
            claim: Claim::acquire(seat.into()).unwrap(),
            pin: None,
            revoked: false,
        })
    }
    pub(super) fn seal(&mut self, pin: SessionPin, now: Instant) -> Admission<'_> {
        let name = pin.seat.clone();
        self.0.seal(pin, Some(&name), now, now + LIMIT).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroU32, time::Duration};

    fn state(name: &str) -> PinState {
        PinState {
            claim: Claim::acquire(name.into()).unwrap(),
            pin: None,
            revoked: false,
        }
    }
    fn observed(name: &str) -> SessionPin {
        SessionPin {
            service: ":1.17".try_into().unwrap(),
            path: "/org/freedesktop/login1/session/_7".try_into().unwrap(),
            id: "7".into(),
            pid: 10023,
            uid: NonZeroU32::new(1000).unwrap(),
            seat: name.into(),
            seat_path: "/org/freedesktop/login1/seat/test".try_into().unwrap(),
            kind: "wayland".into(),
            vt: 4,
        }
    }
    #[test]
    fn verifies_active_wayland_identity_and_same_generation_only() {
        let seat = "launch-good";
        let mut state = state(seat);
        let t = Instant::now();
        let pin = observed(seat);
        let gen = state.claim.generation;
        for _ in 0..2 {
            let shot = state
                .seal(pin.clone(), Some(seat), t, t + Duration::from_millis(5))
                .unwrap();
            assert_eq!(shot.identity(), &pin);
            assert_eq!(shot.generation(), gen);
        }
    }
    #[test]
    fn exclusive_same_seat_and_fresh_after_release() {
        let seat = "launch-exclusive";
        let first = Claim::acquire(seat.into()).unwrap();
        let generation = first.generation;
        assert!(Claim::acquire(seat.into()).is_err());
        drop(first);
        assert!(Claim::acquire(seat.into()).unwrap().generation > generation);
    }
    #[test]
    fn lost_seat_vt_service_session_pid_uid_or_deadline_revokes_generation() {
        let seat = "launch-revoke";
        for failure in 0..9 {
            let mut state = state(seat);
            let t = Instant::now();
            let valid = observed(seat);
            let deadline = t + Duration::from_millis(5);
            state.seal(valid.clone(), Some(seat), t, deadline).unwrap();
            let mut invalid = valid.clone();
            let mut active = Some(seat);
            let mut now = t;
            match failure {
                0 => active = None,
                1 => invalid.seat = "wrong-seat".into(),
                2 => invalid.service = ":1.57".try_into().unwrap(),
                3 => invalid.pid += 1,
                4 => invalid.uid = NonZeroU32::new(999).unwrap(),
                5 => invalid.vt += 1,
                6 => invalid.kind = "x11".into(),
                7 => invalid.id = "8".into(),
                _ => now = deadline,
            }
            assert!(state.seal(invalid, active, now, deadline).is_err());
            assert!(state.seal(valid, Some(seat), t, deadline).is_err());
        }
    }
    #[test]
    fn root_or_differing_saved_uid_is_never_an_ordinary_owner() {
        use super::super::ordinary_uid;
        assert_eq!(ordinary_uid(1000, 1000, 1000).unwrap().get(), 1000);
        for (r, e, s) in [(0, 0, 0), (1000, 1000, 0), (1000, 0, 1000), (0, 1000, 1000)] {
            assert!(ordinary_uid(r, e, s).is_err());
        }
    }
    #[test]
    fn initial_non_wayland_no_vt_and_external_invalidation_cannot_seal() {
        let seat = "launch-initial";
        for kind in 0..3 {
            let mut state = state(seat);
            let mut pin = observed(seat);
            match kind {
                0 => pin.kind = "tty".into(),
                1 => pin.vt = 0,
                _ => state.revoke(),
            }
            let t = Instant::now();
            assert!(state
                .seal(pin, Some(seat), t, t + Duration::from_millis(5))
                .is_err());
        }
    }
}
