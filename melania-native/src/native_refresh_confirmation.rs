//! Settings' decisions for one verified refresh preview. An accepted
//! request queues renderer work; it does not persist or restore a mode.
use std::{num::NonZeroU64, time::{Duration, Instant}};
use melania_control::display_mode::{ModeCommand, ModeReply};
use crate::{native_mode_preview::{ModePreviewEpoch, MODE_CONFIRMATION_WINDOW},
    native_output_dispatch::MultiOutputScanoutEpoch,
    native_selected_refresh_event::{SelectedRefreshEventScope, SelectedRefreshLeg}};

pub(crate) const MAX_PUBLICATION_DELAY: Duration = Duration::from_secs(8);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RefreshDecision { Keep, Restore, Reprobe }

/// Construct only with a completion from the active presenter. The UI
/// cannot start the timer; it can only read it or queue a decision.
pub(crate) struct RefreshConfirmation {
    scope: SelectedRefreshEventScope,
    cookie: NonZeroU64,
    verified: Instant,
    deadline: Option<Instant>,
    decision: Option<RefreshDecision>,
    submitted: bool,
    restore_publication: Option<(NonZeroU64, Instant, Instant)>,
}

impl RefreshConfirmation {
    pub(crate) fn new(scope: SelectedRefreshEventScope, cookie: NonZeroU64, verified: Instant) -> Option<Self> {
        (scope.leg == SelectedRefreshLeg::Apply && cookie.get() >> 63 == 1).then_some(Self {
            scope, cookie, verified, deadline: None, decision: None, submitted: false, restore_publication: None,
        })
    }

    pub(crate) fn scope(&self) -> SelectedRefreshEventScope {
        self.scope
    }

    /// A frame boundary can settle each decision only once. The caller
    /// still owns publication/recovery after a verified reverse write.
    pub(crate) fn reverse_verified(&mut self, cookie: NonZeroU64, verified: Instant) -> bool {
        if self.submitted || self.decision != Some(RefreshDecision::Restore)
            || cookie == self.cookie || cookie.get() >> 63 != 1 {
            return false;
        }
        let Some(deadline) = verified.checked_add(MAX_PUBLICATION_DELAY) else { return false; };
        self.restore_publication = Some((cookie, verified, deadline));
        self.submitted = true;
        true
    }

    pub(crate) fn can_publish_restore(
        &self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>,
        cookie: NonZeroU64, now: Instant,
    ) -> bool {
        self.current(active) && self.decision == Some(RefreshDecision::Restore) &&
            self.restore_publication.is_some_and(|(expected, verified, deadline)|
                expected == cookie && now < deadline && now >= verified)
    }

    pub(crate) fn restore_published(&mut self) {
        self.restore_publication = None;
    }

    pub(crate) fn keep_verified(&mut self) {
        debug_assert_eq!(self.decision, Some(RefreshDecision::Keep));
        self.submitted = true;
    }

    /// The renderer arms this deadline itself. Waiting for another UI
    /// request would leave an unattended expired preview on screen.
    pub(crate) fn next_wake(&self) -> Option<Instant> {
        if self.decision == Some(RefreshDecision::Reprobe) {
            return None;
        }
        if self.decision.is_some() {
            return self.restore_publication.map(|(_, _, deadline)| deadline);
        }
        self.deadline.or_else(|| self.verified.checked_add(MAX_PUBLICATION_DELAY))
    }

    fn current(&self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>) -> bool {
        active == Some((self.scope.preview, self.scope.scanout))
    }

    pub(crate) fn can_publish_apply(
        &self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>,
        cookie: NonZeroU64, now: Instant,
    ) -> bool {
        self.current(active) && self.cookie == cookie && self.deadline.is_none() &&
            self.decision.is_none() && now >= self.verified &&
            now.saturating_duration_since(self.verified) < MAX_PUBLICATION_DELAY
    }

    pub(crate) fn published(
        &mut self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>,
        cookie: NonZeroU64, now: Instant,
    ) -> bool {
        if !self.can_publish_apply(active, cookie, now) { return false; }
        self.deadline = now.checked_add(MODE_CONFIRMATION_WINDOW);
        self.deadline.is_some()
    }

    /// Drive from the compositor timer even if Settings has disconnected.
    /// A vanished seat/route never authorizes writing on the new epoch.
    pub(crate) fn advance(
        &mut self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>, now: Instant,
    ) -> Option<RefreshDecision> {
        if !self.current(active) ||
            self.restore_publication.is_some_and(|(_, _, deadline)| now >= deadline) {
            self.decision = Some(RefreshDecision::Reprobe);
        } else if self.decision.is_none() &&
            self.deadline.map_or_else(
                || now.saturating_duration_since(self.verified) >= MAX_PUBLICATION_DELAY,
                |deadline| now >= deadline,
            )
        {
            self.decision = Some(RefreshDecision::Restore);
        }
        self.decision.filter(|decision| !self.submitted || *decision == RefreshDecision::Reprobe)
    }

    pub(crate) fn request(
        &mut self, active: Option<(ModePreviewEpoch, MultiOutputScanoutEpoch)>,
        request: ModeCommand, now: Instant,
    ) -> ModeReply {
        self.advance(active, now);
        if self.decision.is_some() {
            return match request { ModeCommand::Status => ModeReply::Idle, _ => ModeReply::Rejected };
        }
        let Some(deadline) = self.deadline else {
            return match request { ModeCommand::Status => ModeReply::Pending, _ => ModeReply::Rejected };
        };
        let generation = self.scope.operation.get();
        let decision = match request {
            ModeCommand::Status => {
                let ms = deadline.saturating_duration_since(now).as_nanos().div_ceil(1_000_000);
                return ModeReply::Preview { generation, remaining_ms: ms.min(50_000) as u64 };
            }
            ModeCommand::Keep(id) if id == generation => RefreshDecision::Keep,
            ModeCommand::Revert(id) if id == generation => RefreshDecision::Restore,
            _ => return ModeReply::Rejected,
        };
        self.decision = Some(decision);
        ModeReply::Accepted
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_presentation_guard::NativePresentationGuard;

    fn fixture() -> (RefreshConfirmation, (ModePreviewEpoch, MultiOutputScanoutEpoch), Instant) {
        let mut guard = NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let epoch = ModePreviewEpoch { presentation: guard.ticket(true).unwrap(), routing_revision: 1 };
        let scanout = MultiOutputScanoutEpoch::allocate().unwrap();
        let scope = SelectedRefreshEventScope {
            preview: epoch, scanout, operation: NonZeroU64::new(9).unwrap(), leg: SelectedRefreshLeg::Apply,
        };
        let now = Instant::now();
        (RefreshConfirmation::new(scope, NonZeroU64::new((1 << 63) | 2).unwrap(), now).unwrap(),
         (epoch, scanout), now)
    }

    #[test]
    fn exact_publication_starts_one_timer_that_no_status_poll_can_reset() {
        let (mut owner, live, now) = fixture();
        let active = Some(live);
        assert_eq!(owner.request(active, ModeCommand::Status, now), ModeReply::Pending);
        assert_eq!(owner.next_wake(), Some(now + MAX_PUBLICATION_DELAY));
        assert_eq!(owner.request(active, ModeCommand::Keep(9), now), ModeReply::Rejected);
        assert!(!owner.published(active, NonZeroU64::new(1).unwrap(), now));
        assert!(owner.published(active, owner.cookie, now));
        assert_eq!(owner.next_wake(), Some(now + MODE_CONFIRMATION_WINDOW));
        assert!(!owner.published(active, owner.cookie, now + Duration::from_secs(10)));
        assert_eq!(owner.request(active, ModeCommand::Status, now + Duration::from_secs(49)),
            ModeReply::Preview { generation: 9, remaining_ms: 1000 });
        assert_eq!(owner.request(active, ModeCommand::Keep(9), now + MODE_CONFIRMATION_WINDOW),
            ModeReply::Rejected);
        assert_eq!(owner.advance(active, now + MODE_CONFIRMATION_WINDOW), Some(RefreshDecision::Restore));
        assert_eq!(owner.next_wake(), None);
    }

    #[test]
    fn an_exact_decision_is_consumed_once_and_topology_loss_requires_reprobe() {
        let (mut owner, live, now) = fixture();
        assert!(owner.published(Some(live), owner.cookie, now));
        assert_eq!(owner.request(Some(live), ModeCommand::Keep(8), now), ModeReply::Rejected);
        assert_eq!(owner.request(Some(live), ModeCommand::Keep(9), now), ModeReply::Accepted);
        assert_eq!(owner.request(Some(live), ModeCommand::Revert(9), now), ModeReply::Rejected);
        assert_eq!(owner.advance(Some(live), now), Some(RefreshDecision::Keep));
        let replacement = MultiOutputScanoutEpoch::allocate().unwrap();
        assert_eq!(owner.advance(Some((live.0, replacement)), now), Some(RefreshDecision::Reprobe));
    }

    #[test]
    fn unpublished_candidate_still_reverts_and_a_manual_revert_never_reopens() {
        let (mut missed, live, now) = fixture();
        assert_eq!(missed.advance(Some(live), now + MAX_PUBLICATION_DELAY), Some(RefreshDecision::Restore));
        assert!(!missed.published(Some(live), missed.cookie, now + MAX_PUBLICATION_DELAY));
        let (mut owner, live, now) = fixture();
        assert!(owner.published(Some(live), owner.cookie, now));
        assert_eq!(owner.request(Some(live), ModeCommand::Revert(9), now), ModeReply::Accepted);
        assert_eq!(owner.advance(Some(live), now), Some(RefreshDecision::Restore));
        assert_eq!(owner.request(Some(live), ModeCommand::Keep(9), now), ModeReply::Rejected);
        let restore = NonZeroU64::new((1 << 63) | 3).unwrap();
        assert!(!owner.reverse_verified(owner.cookie, now));
        assert!(owner.reverse_verified(restore, now));
        assert!(!owner.reverse_verified(restore, now));
        assert_eq!(owner.advance(Some(live), now), None);
        assert!(owner.can_publish_restore(Some(live), restore, now));
        assert!(!owner.can_publish_restore(Some(live), owner.cookie, now));
        assert!(!owner.can_publish_restore(None, restore, now));
        assert_eq!(owner.request(Some(live), ModeCommand::Status, now), ModeReply::Idle);
        assert_eq!(owner.next_wake(), Some(now + MAX_PUBLICATION_DELAY));
        assert_eq!(owner.advance(Some(live), now + MAX_PUBLICATION_DELAY), Some(RefreshDecision::Reprobe));
        assert!(!owner.can_publish_restore(Some(live), restore, now + MAX_PUBLICATION_DELAY));
    }
}
