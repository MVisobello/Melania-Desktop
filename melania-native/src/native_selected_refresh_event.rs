//! One selected modeset completion is independent of ordinary frame ACKs.
//! The caller owns the exclusive event FD and an independent full scanout
//! readback. None of these types can grant DRM lease or publish an output.

use crate::{
    native_drm_flip::SelectedModeEvent, native_mode_preview::ModePreviewEpoch,
    native_output_dispatch::MultiOutputScanoutEpoch, native_presentation_guard::fresh_generation,
};
use drm::control::crtc;
use std::{
    num::NonZeroU64,
    sync::atomic::AtomicU64,
    time::{Duration, Instant},
};

static NEXT_SELECTED_COOKIE: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SelectedRefreshLeg {
    Apply,
    Restore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectedRefreshEventScope {
    pub preview: ModePreviewEpoch,
    pub scanout: MultiOutputScanoutEpoch,
    pub operation: NonZeroU64,
    pub leg: SelectedRefreshLeg,
}

/// A single submission attempt. Construct after empty-queue, live guard,
/// exact plan and TEST_ONLY checks, immediately before the atomic ioctl.
/// Errors after this point must be treated as uncertain scanout.
#[derive(Debug)]
pub(crate) struct ArmedSelectedRefreshEvent {
    scope: SelectedRefreshEventScope,
    crtc: crtc::Handle,
    cookie: NonZeroU64,
    attempted: Instant,
    deadline: Instant,
}

/// Matches the actual selected event in one attempt. Not proof that the
/// mode, the FB or all other heads are still correct; the owner must read
/// the complete DRM state back before accepting this or publishing a mode.
#[derive(Debug)]
pub(crate) struct MatchedSelectedRefreshEvent {
    scope: SelectedRefreshEventScope,
    crtc: crtc::Handle,
    sequence: u32,
    observed: Instant,
    deadline: Instant,
}

impl ArmedSelectedRefreshEvent {
    pub(crate) fn new(
        scope: SelectedRefreshEventScope,
        crtc: crtc::Handle,
        attempted: Instant,
        timeout: Duration,
    ) -> Result<Self, &'static str> {
        if scope.preview.routing_revision == 0
            || scope.preview.presentation.normal_generation().is_none()
            || timeout.is_zero()
        {
            return Err("unavailable selected refresh event scope");
        }
        let deadline = attempted
            .checked_add(timeout)
            .ok_or("selected refresh deadline overflow")?;
        // Reserve a separate namespace from ordinary DRM flips carrying a
        // small object id. Never wrap or reuse a cookie within this process.
        const SELECTED_COOKIE_BIT: u64 = 1 << 63;
        let serial = fresh_generation(&NEXT_SELECTED_COOKIE)
            .filter(|n| n.get() < SELECTED_COOKIE_BIT)
            .ok_or("selected refresh cookie exhausted")?;
        let cookie = NonZeroU64::new(SELECTED_COOKIE_BIT | serial.get()).unwrap();
        Ok(Self {
            scope,
            crtc,
            cookie,
            attempted,
            deadline,
        })
    }

    pub(crate) fn cookie(&self) -> NonZeroU64 {
        self.cookie
    }

    /// The caller reads once from the same exclusive queue; there must be
    /// no trailing unread event. A false match never allows a second try
    /// because the request identity is consumed regardless of the result.
    pub(crate) fn match_event(
        self,
        active: Option<SelectedRefreshEventScope>,
        now: Instant,
        kernel_bytes: &[u8],
    ) -> Result<MatchedSelectedRefreshEvent, &'static str> {
        if active != Some(self.scope) || now < self.attempted || now >= self.deadline {
            return Err("selected refresh event outside current attempt");
        }
        let sequence = SelectedModeEvent::new(self.crtc, self.cookie).verify(kernel_bytes)?;
        Ok(MatchedSelectedRefreshEvent {
            scope: self.scope,
            crtc: self.crtc,
            sequence,
            observed: now,
            deadline: self.deadline,
        })
    }
}

impl MatchedSelectedRefreshEvent {
    /// Revalidate the identity after the full independent kernel readback.
    /// No ordinary frame, another phase or another epoch can retire this.
    pub(crate) fn finish(
        self,
        active: Option<SelectedRefreshEventScope>,
        expected: crtc::Handle,
        now: Instant,
    ) -> Result<u32, &'static str> {
        if active != Some(self.scope)
            || expected != self.crtc
            || now < self.observed
            || now >= self.deadline
        {
            return Err("matched modeset event no longer owns the selected output");
        }
        Ok(self.sequence)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_presentation_guard::NativePresentationGuard;
    use drm::control::from_u32;

    fn scope(leg: SelectedRefreshLeg) -> SelectedRefreshEventScope {
        let mut guard = NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        SelectedRefreshEventScope {
            preview: ModePreviewEpoch {
                presentation: guard.ticket(true).unwrap(),
                routing_revision: 3,
            },
            scanout: MultiOutputScanoutEpoch::allocate().unwrap(),
            operation: 9.try_into().unwrap(),
            leg,
        }
    }

    fn exact_record(crtc: u32, cookie: NonZeroU64) -> [u8; 32] {
        let mut event = [0; 32];
        event[..4].copy_from_slice(&2u32.to_ne_bytes());
        event[4..8].copy_from_slice(&32u32.to_ne_bytes());
        event[8..16].copy_from_slice(&cookie.get().to_ne_bytes());
        event[24..28].copy_from_slice(&317u32.to_ne_bytes());
        event[28..32].copy_from_slice(&crtc.to_ne_bytes());
        event
    }

    #[test]
    fn exact_event_needs_live_scope_and_original_crtc_at_completion() {
        let start = Instant::now();
        let wanted = scope(SelectedRefreshLeg::Apply);
        let crtc = from_u32(17).unwrap();
        let attempt =
            || ArmedSelectedRefreshEvent::new(wanted, crtc, start, Duration::from_secs(2)).unwrap();
        let first = attempt();
        let record = exact_record(17, first.cookie());
        let matched = first.match_event(Some(wanted), start, &record).unwrap();
        assert_eq!(matched.finish(Some(wanted), crtc, start), Ok(317));
        let next = attempt();
        let record = exact_record(17, next.cookie());
        let matched = next.match_event(Some(wanted), start, &record).unwrap();
        assert!(matched
            .finish(Some(wanted), from_u32(21).unwrap(), start)
            .is_err());
    }

    #[test]
    fn stale_lease_phase_cookie_and_exact_expiry_cannot_retire_a_mode_change() {
        let start = Instant::now();
        let apply = scope(SelectedRefreshLeg::Apply);
        let restore = SelectedRefreshEventScope {
            leg: SelectedRefreshLeg::Restore,
            ..apply
        };
        let crtc = from_u32(17).unwrap();
        let timeout = Duration::from_secs(2);
        let new = |scope| ArmedSelectedRefreshEvent::new(scope, crtc, start, timeout).unwrap();
        let forward = new(apply);
        let old_cookie = forward.cookie();
        let undo = new(restore);
        assert_ne!(old_cookie, undo.cookie());
        assert!(undo
            .match_event(Some(restore), start, &exact_record(17, old_cookie))
            .is_err());

        for foreign in [
            None,
            Some(apply),
            Some(scope(SelectedRefreshLeg::Restore)),
            Some(SelectedRefreshEventScope {
                scanout: MultiOutputScanoutEpoch::allocate().unwrap(),
                ..restore
            }),
            Some(SelectedRefreshEventScope {
                preview: ModePreviewEpoch {
                    routing_revision: 4,
                    ..restore.preview
                },
                ..restore
            }),
            Some(SelectedRefreshEventScope {
                operation: 10.try_into().unwrap(),
                ..restore
            }),
        ] {
            let undo = new(restore);
            let record = exact_record(17, undo.cookie());
            assert!(undo.match_event(foreign, start, &record).is_err());
        }
        let undo = new(restore);
        let record = exact_record(17, undo.cookie());
        assert!(undo
            .match_event(Some(restore), start + timeout, &record)
            .is_err());
        let undo = new(restore);
        let record = exact_record(17, undo.cookie());
        let matched = undo.match_event(Some(restore), start, &record).unwrap();
        assert!(matched
            .finish(Some(restore), crtc, start + timeout)
            .is_err());
    }
}
