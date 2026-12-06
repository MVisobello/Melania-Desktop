//! Quarantined first-frame gate. The fixture has no link to live KMS or
//! Wayland input. A real presenter must be the sole producer of readbacks.
use super::{Receipt, WakeAuthSupervisor, WakeScope};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
    sync::Arc,
    time::{Duration, Instant},
};

const MAX_HEADS: usize = 8;
const WINDOW: Duration = Duration::from_secs(2);

pub type ReplayScope = WakeScope;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Route {
    pub connector: NonZeroU32,
    pub crtc: NonZeroU32,
    pub mode: NonZeroU64,
}

/// Expected values for one submitted normal-scene frame. This is not a
/// client-buffer identity and must not be derived from a Wayland request.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Presentation {
    pub route: Route,
    pub front: NonZeroU32,
    pub flip: NonZeroU64,
}

pub struct ReplayTicket {
    owner: Arc<()>,
    expected: Presentation,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReplayError {
    InvalidLayout,
    AuthenticationDenied,
    StaleOrExpired,
    UnknownOrChangedRoute,
    DuplicateSubmission,
    IncorrectAcknowledgement,
}

#[derive(Debug)]
enum HeadState {
    NeedsFrame,
    Queued(Presentation),
    Shown,
}

#[derive(Debug)]
struct Head {
    route: Route,
    state: HeadState,
}

#[derive(Debug)]
pub struct ReplayGate {
    owner: Arc<()>,
    scope: ReplayScope,
    heads: BTreeMap<NonZeroU32, Head>,
    deadline: Instant,
    failed: bool,
}

impl ReplayGate {
    pub fn begin(
        supervisor: &mut WakeAuthSupervisor,
        receipt: Receipt,
        scope: ReplayScope,
        routes: &[Route],
    ) -> Result<Self, ReplayError> {
        if routes.is_empty() || routes.len() > MAX_HEADS {
            return Err(ReplayError::InvalidLayout);
        }
        let mut heads = BTreeMap::new();
        let mut crtcs = BTreeSet::new();
        for route in routes {
            if !crtcs.insert(route.crtc) ||
                heads.insert(route.connector, Head { route: *route, state: HeadState::NeedsFrame }).is_some()
            {
                return Err(ReplayError::InvalidLayout);
            }
        }
        if !supervisor.consume(receipt, scope) {
            return Err(ReplayError::AuthenticationDenied);
        }
        Ok(Self {
            owner: Arc::new(()), scope, heads,
            deadline: Instant::now() + WINDOW, failed: false,
        })
    }

    /// The caller must revoke on VT loss, DRM errors and topology changes.
    /// No later frame can resurrect this replay, even after reactivation.
    pub fn invalidate(&mut self) { self.failed = true; }

    fn fail<T>(&mut self, reason: ReplayError) -> Result<T, ReplayError> {
        self.invalidate();
        Err(reason)
    }

    fn complete(&self) -> bool {
        self.heads.values().all(|head| matches!(head.state, HeadState::Shown))
    }

    fn check(&mut self, current: ReplayScope) -> Result<(), ReplayError> {
        if self.failed || current != self.scope || (!self.complete() && Instant::now() >= self.deadline) {
            return self.fail(ReplayError::StaleOrExpired);
        }
        Ok(())
    }

    /// Recheck expiry before handing any retained pixels to the renderer,
    /// not merely before recording its first queued frame.
    pub fn check_handoff_window(&mut self,current:ReplayScope)->Result<(),ReplayError> {
        self.check(current)
    }

    pub fn queue(
        &mut self, current: ReplayScope, next: Presentation,
    ) -> Result<ReplayTicket, ReplayError> {
        self.check(current)?;
        let Some(head) = self.heads.get_mut(&next.route.connector) else {
            return self.fail(ReplayError::UnknownOrChangedRoute);
        };
        if head.route != next.route {
            return self.fail(ReplayError::UnknownOrChangedRoute);
        }
        if !matches!(head.state, HeadState::NeedsFrame) {
            return self.fail(ReplayError::DuplicateSubmission);
        }
        head.state = HeadState::Queued(next);
        Ok(ReplayTicket { owner: self.owner.clone(), expected: next })
    }

    /// Call only after the backend observes a real page-flip completion
    /// and independently reads back the active route and front buffer.
    /// An old ACK, cursor-only commit or client callback cannot do this.
    pub fn confirm(
        &mut self, current: ReplayScope, ticket: ReplayTicket, readback: Presentation,
    ) -> Result<bool, ReplayError> {
        self.check(current)?;
        if !Arc::ptr_eq(&ticket.owner, &self.owner) || ticket.expected != readback {
            return self.fail(ReplayError::IncorrectAcknowledgement);
        }
        let Some(head) = self.heads.get_mut(&readback.route.connector) else {
            return self.fail(ReplayError::UnknownOrChangedRoute);
        };
        if !matches!(head.state, HeadState::Queued(expected) if expected == readback) {
            return self.fail(ReplayError::IncorrectAcknowledgement);
        }
        head.state = HeadState::Shown;
        Ok(self.complete())
    }

    pub fn input_ready(&mut self, current: ReplayScope) -> bool {
        self.check(current).is_ok() && self.complete()
    }
}
