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

/// Installed full-scene refresh shares exactly one confirmation object
/// between Wayland's authenticated Settings endpoint and the renderer.
/// The bridge never blocks on a kernel modeset and never reports Idle
/// until the actual renderer has verified Keep or published Restore.
pub struct InstalledRefreshControl {
    inner:std::sync::Mutex<RefreshConfirmation>,
    settled:std::sync::atomic::AtomicBool,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum InstalledRefreshDecision { Keep, Restore, Reprobe }

impl InstalledRefreshControl {
    pub(crate) fn new(confirmation:RefreshConfirmation)->Self {
        Self{inner:std::sync::Mutex::new(confirmation),
            settled:std::sync::atomic::AtomicBool::new(false)}
    }
    /// Only the exact original presentation and routing identity can
    /// queue a decision. A command never waits for the renderer to finish
    /// an ioctl; Pending remains visible until settlement.
    pub fn request(&self,active:Option<ModePreviewEpoch>,command:ModeCommand,now:Instant)->ModeReply {
        use std::sync::atomic::Ordering;
        let pending=if command==ModeCommand::Status {ModeReply::Pending}else{ModeReply::Rejected};
        if self.settled.load(Ordering::Acquire) {
            return if command==ModeCommand::Status {ModeReply::Idle}else{ModeReply::Rejected};
        }
        let Ok(mut confirmation)=self.inner.try_lock() else {return pending;};
        let scanout=confirmation.scope().scanout;
        let active=active.map(|epoch|(epoch,scanout));
        match confirmation.request(active,command,now) {
            ModeReply::Idle=>pending,
            reply=>reply,
        }
    }

    /// The bridge's event loop can fence ordinary submissions when the
    /// exact decision is ready, including expiry without any UI polling.
    pub fn decision(&self,active:Option<ModePreviewEpoch>,now:Instant)->Option<InstalledRefreshDecision> {
        use std::sync::atomic::Ordering;
        if self.settled.load(Ordering::Acquire) {return None;}
        let Ok(mut confirmation)=self.inner.try_lock() else {return None;};
        let scanout=confirmation.scope().scanout;
        confirmation.advance(active.map(|epoch|(epoch,scanout)),now).map(|decision|match decision {
            RefreshDecision::Keep=>InstalledRefreshDecision::Keep,
            RefreshDecision::Restore=>InstalledRefreshDecision::Restore,
            RefreshDecision::Reprobe=>InstalledRefreshDecision::Reprobe,
        })
    }

    /// A renderer-only guard. Do not retain it while waiting for the
    /// bridge to publish a selected-mode receipt or for an ordinary client.
    pub(crate) fn renderer_confirmation(&self)->Result<std::sync::MutexGuard<'_,RefreshConfirmation>,String> {
        self.inner.lock().map_err(|_|"installed refresh confirmation was poisoned".into())
    }

    /// Only after the owning selected-refresh dispatcher verified an
    /// actual Keep or the exact reverse publication. No caller can mark
    /// a merely queued decision as settled.
    pub(crate) fn renderer_settled(&self)->Result<(),String> {
        use std::sync::atomic::Ordering;
        let confirmation=self.renderer_confirmation()?;
        if !confirmation.submitted ||
            !matches!(confirmation.decision,Some(RefreshDecision::Keep|RefreshDecision::Restore)) ||
            confirmation.restore_publication.is_some() {
            return Err("installed refresh decision has not completed actual publication".into());
        }
        self.settled.store(true,Ordering::Release);
        Ok(())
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
    fn installed_scale_plan_refresh_control_pending_until_renderer_verified_settlement() {
        let (confirmation,live,now)=fixture();
        let control=InstalledRefreshControl::new(confirmation);
        assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),ModeReply::Pending);
        assert!(control.renderer_settled().is_err());
        {
            let mut confirmation=control.renderer_confirmation().unwrap();
            let cookie=confirmation.cookie;
            assert!(confirmation.published(Some(live),cookie,now));
            // Never wait on a renderer-held lock in the Wayland event loop.
            assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),ModeReply::Pending);
        }
        assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),
            ModeReply::Preview{generation:9,remaining_ms:50000});
        assert_eq!(control.request(Some(live.0),ModeCommand::Revert(8),now),ModeReply::Rejected);
        assert_eq!(control.request(Some(live.0),ModeCommand::Revert(9),now),ModeReply::Accepted);
        assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),ModeReply::Pending);
        assert_eq!(control.decision(Some(live.0),now),Some(InstalledRefreshDecision::Restore));
        assert!(control.renderer_settled().is_err());
        {
            let mut confirmation=control.renderer_confirmation().unwrap();
            assert!(confirmation.reverse_verified(NonZeroU64::new((1<<63)|3).unwrap(),now));
        }
        assert!(control.renderer_settled().is_err());
        assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),ModeReply::Pending);
        control.renderer_confirmation().unwrap().restore_published();
        assert!(control.renderer_settled().is_ok());
        assert_eq!(control.request(Some(live.0),ModeCommand::Status,now),ModeReply::Idle);
        assert_eq!(control.request(Some(live.0),ModeCommand::Keep(9),now),ModeReply::Rejected);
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
