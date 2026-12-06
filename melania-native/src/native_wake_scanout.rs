//! One authenticated first-frame submission on an already-owned DRM lease.
//! This is an integration boundary, not a login path. The current black-only
//! QEMU wake probe cannot call it: that probe has no authenticated scene.

use crate::{
    native_drm_flip::{wait_for_kms_page_flip_routed, DrmFlipEventRouter},
    native_drm_master::verify_drm_master,
    native_flip_ledger::NativeFlipLedger,
    native_kms_scanout::verify_original_encoder_frame_at_baseline,
    native_output_topology::{ActiveOutputRoute, ActiveOutputTiming},
    native_presentation_guard::{fresh_generation, NativePresentationGuard},
    native_system_sleep::SystemSleepGate,
    native_wake_auth::replay::{Presentation, ReplayTicket, Route},
};
use drm::control::{self, framebuffer, Device as ControlDevice, PageFlipFlags};
use rustix::event::{poll, PollFd, PollFlags};
use std::{
    error::Error, num::{NonZeroU32, NonZeroU64}, os::fd::AsFd,
    sync::atomic::AtomicU64, time::Duration,
};

static NEXT_REPLAY_SUBMISSION: AtomicU64 = AtomicU64::new(1);

/// One-shot result, private fields. The borrowed backend cannot submit
/// another frame via this path while the gate is consuming the receipt.
pub(crate) struct WakeScanoutReceipt<'backend> {
    ticket: ReplayTicket,
    readback: Presentation,
    _backend: &'backend mut DrmFlipEventRouter,
}

impl WakeScanoutReceipt<'_> {
    pub(crate) fn into_verified_parts(self) -> (ReplayTicket, Presentation) {
        (self.ticket, self.readback)
    }
}

fn matches_submission(
    route: Route, protected: ActiveOutputRoute, timing_crtc: control::crtc::Handle,
    timing_size: (u16, u16), target: framebuffer::Handle,
) -> bool {
    route.connector.get() == u32::from(protected.connector)
        && route.crtc.get() == u32::from(protected.crtc)
        && timing_crtc == protected.crtc
        && timing_size == (protected.width, protected.height)
        && target != protected.original_fb
}

/// Caller owns the current DRM descriptor and both framebuffers; the
/// target must already contain the authenticated renderer snapshot and be
/// fenced. Its lifetime and deterministic protected rollback remain with
/// the presenter. Use only its exclusive event router while no flips are
/// in flight. Any error revokes this attempt; retain output protection and
/// do not resume ordinary input or reuse the affected presentation state.
pub(crate) fn present_first_wake_frame(
    card: &(impl ControlDevice + AsFd),
    events: &mut DrmFlipEventRouter,
    gate: &mut SystemSleepGate,
    lease: &NativePresentationGuard,
    topology: NonZeroU64,
    eligible: impl Fn() -> bool,
    route: Route,
    protected: ActiveOutputRoute,
    timing: ActiveOutputTiming<control::Mode>,
    target: framebuffer::Handle,
) -> Result<bool, Box<dyn Error>> {
    let result = (|| -> Result<bool, Box<dyn Error>> {
        if !matches_submission(route, protected, timing.crtc, timing.mode.size(), target)
            || !eligible()
            || !events.ready_for_first_wake_flip(protected.crtc)
        {
            return Err("wake submission has stale route, front or lease".into());
        }
        let verify = |front| -> Result<bool, Box<dyn Error>> {
            verify_drm_master(card.as_fd())?;
            let active = verify_original_encoder_frame_at_baseline(
                card, protected.crtc, protected.connector, protected.original_encoder,
                front, timing.mode.size(), timing.mode, timing.position,
            )?;
            verify_drm_master(card.as_fd())?;
            Ok(active && eligible())
        };
        if !verify(protected.original_fb)? {
            return Err("wake submission lost the protected front".into());
        }
        // Reject queued kernel events before this path arms an ioctl. A
        // previous event for this same CRTC must not match the new ticket.
        let mut fds = [PollFd::new(card, PollFlags::IN)];
        if poll(&mut fds, 0)? != 0 {
            return Err("wake submission requires a quiet DRM event queue".into());
        }
        let flip = fresh_generation(&NEXT_REPLAY_SUBMISSION).ok_or("wake submission counter exhausted")?;
        let front = NonZeroU32::new(u32::from(target)).ok_or("wake framebuffer is invalid")?;
        let ticket = gate.queue_replay_frame(lease, eligible(), topology, Presentation { route, front, flip })
            .map_err(|error| format!("wake KMS admission: {error:?}"))?;

        let mut ledger = NativeFlipLedger::default();
        ledger.begin_flip().map_err(|e| format!("wake flip reservation: {e:?}"))?;
        verify_drm_master(card.as_fd())?;
        if !eligible() {
            return Err("wake lease revoked before DRM submission".into());
        }
        card.page_flip(protected.crtc, target, PageFlipFlags::EVENT, None)?;
        events.arm_flip(protected.crtc)?;
        let vblank = wait_for_kms_page_flip_routed(card, protected.crtc, Duration::from_secs(1), events)?;
        ledger.complete_flip(vblank).map_err(|e| format!("wake flip completion: {e:?}"))?;

        // Read the new front from the kernel, then verify the entire route
        // and timing under DRM master. The replay ID is our submission
        // cookie, not a prediction of the kernel's vblank sequence.
        verify_drm_master(card.as_fd())?;
        let readback = card.get_crtc(protected.crtc)?.framebuffer().ok_or("wake CRTC lost its front")?;
        if readback != target || !verify(readback)? {
            return Err("wake flip completion does not match the live route and front".into());
        }
        let readback = Presentation {
            route,
            front: NonZeroU32::new(u32::from(readback)).ok_or("wake readback framebuffer is invalid")?,
            flip,
        };
        gate.confirm_replay_frame(lease, eligible(), topology, WakeScanoutReceipt {
            ticket, readback, _backend: events,
        }).map_err(|error| format!("wake KMS receipt: {error:?}").into())
    })();
    if result.is_err() {
        events.revoke();
        gate.fail_closed();
    }
    result
}


#[cfg(test)]
mod tests {
    use super::*;
    use drm::control::from_u32;

    #[test]
    fn first_frame_requires_the_same_route_and_a_distinct_front() {
        let route = Route {
            connector: NonZeroU32::new(41).unwrap(),
            crtc: NonZeroU32::new(40).unwrap(),
            mode: NonZeroU64::MIN,
        };
        let protected = ActiveOutputRoute {
            connector: from_u32(41).unwrap(), crtc: from_u32(40).unwrap(),
            original_encoder: from_u32(39).unwrap(), original_fb: from_u32(44).unwrap(),
            width: 1280, height: 800,
        };
        let size = (1280, 800);
        let target = from_u32(45).unwrap();
        assert!(matches_submission(route, protected, protected.crtc, size, target));
        assert!(!matches_submission(route, protected, protected.crtc, size, protected.original_fb));
        assert!(!matches_submission(route, protected, from_u32(42).unwrap(), size, target));
        assert!(!matches_submission(route, protected, protected.crtc, (1024, 768), target));
        let foreign = Route { connector: NonZeroU32::new(42).unwrap(), ..route };
        assert!(!matches_submission(foreign, protected, protected.crtc, size, target));
    }

    #[test]
    fn wake_ioctl_requires_an_idle_bound_event_route() {
        let crtc = from_u32(40).unwrap();
        let other = from_u32(41).unwrap();
        let mut router = DrmFlipEventRouter::default();
        assert!(!router.ready_for_first_wake_flip(crtc));
        router.bind_active_crtcs(&[crtc, other]).unwrap();
        assert!(router.ready_for_first_wake_flip(crtc));
        router.arm_flip(other).unwrap();
        assert!(!router.ready_for_first_wake_flip(crtc));
        router.enqueue(other, 123).unwrap();
        assert!(!router.ready_for_first_wake_flip(crtc));
        assert_eq!(router.take(other).unwrap(), Some(123));
        assert!(router.ready_for_first_wake_flip(crtc));
        router.revoke();
        assert!(!router.ready_for_first_wake_flip(crtc));
    }

}
