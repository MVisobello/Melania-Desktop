//! Kernel DRM page-flip event routing for Melania's native outputs.
//!
//! A shared DRM card can report completion for DIFFERENT CRTCs in the same
//! receive_events() batch. Dropping the others is unsafe for a later
//! multi-monitor renderer. This bounded router drains the entire batch,
//! preserves events for other CRTCs, and rejects duplicate/misrouted events.
//!
//! KMS event delivery only proves that a flip completed on a CRTC. Callers
//! MUST additionally validate their per-output flip ledger and the live
//! framebuffer + connector -> encoder -> CRTC route before releasing any
//! Wayland frame callback or buffer.

use drm::control::{self, crtc, Device as ControlDevice};
use rustix::event::{poll, PollFd, PollFlags};
use std::{collections::VecDeque, os::fd::AsFd, time::{Duration, Instant}};

/// Each CRTC should have one outstanding KMS flip. A bounded queue protects
/// the display event loop against stale notifications and unbounded growth.
/// GPU hotplug, libseat pause or error requires a FRESH router/device epoch.
const MAX_PENDING_CRTC_EVENTS: usize = 16;

#[derive(Debug, Default)]
pub struct DrmFlipEventRouter {
    events: VecDeque<(crtc::Handle, u32, Option<u64>)>,
    capture_monotonic_timestamps: bool,
    // Bound to the real active kernel CRTC topology for this libseat epoch.
    owned_crtcs: Option<Vec<crtc::Handle>>,
    // Flip ioctls that actually succeeded but have not yet been acknowledged.
    // Only an armed CRTC may generate an acceptable kernel completion.
    armed_crtcs: Vec<crtc::Handle>,
    poisoned: bool,
}

impl DrmFlipEventRouter {
    pub fn queued(&self) -> usize { self.events.len() }
    // Only the explicit physical measurement path asks for this capability.
    // DRM_CAP_TIMESTAMP_MONOTONIC is checked on this exact owned card;
    // duration from drm_event_vblank is a timestamp, not an interval.
    // A missing capability never changes frame routing or grants authority.
    pub(crate) fn enable_monotonic_timestamps(&mut self,card:&impl ControlDevice)->bool {
        if self.poisoned || !self.events.is_empty() || !self.armed_crtcs.is_empty() {
            return false;
        }
        self.capture_monotonic_timestamps=
            drm::Device::get_driver_capability(card,drm::DriverCapability::MonotonicTimestamp).ok()==Some(1);
        self.capture_monotonic_timestamps
    }
    /// A malformed wait must not leave an outstanding completion usable in
    /// this DRM acquisition epoch. Validate before consuming queued events.
    fn wait_deadline(&mut self, timeout: Duration) -> Result<Instant, String> {
        if self.poisoned {
            return Err("DRM event router revoked".into());
        }
        if timeout.is_zero() {
            self.revoke();
            return Err("DRM page flip timeout must be positive".into());
        }
        match Instant::now().checked_add(timeout) {
            Some(deadline) => Ok(deadline),
            None => {
                self.revoke();
                Err("DRM page flip timeout overflow".into())
            }
        }
    }
    pub fn poisoned(&self) -> bool { self.poisoned }

    /// Bind this event router exactly once to the currently owned DRM CRTCs.
    /// A duplicate, changed, missing or over-capacity route fails closed.
    pub fn bind_active_crtcs(&mut self, crtcs: &[crtc::Handle]) -> Result<(), String> {
        if self.poisoned || self.owned_crtcs.is_some() || !self.events.is_empty() ||
           !self.armed_crtcs.is_empty() ||
           crtcs.is_empty() || crtcs.len()>crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS ||
           crtcs.iter().enumerate().any(|(i,crtc)|crtcs[..i].contains(crtc)) {
            self.revoke();
            return Err("DRM page-flip router cannot bind invalid or stale CRTC routes".into());
        }
        self.owned_crtcs=Some(crtcs.to_vec());
        Ok(())
    }

    fn check_owned_crtc(&mut self, crtc: crtc::Handle) -> Result<(), String> {
        if !self.owned_crtcs.as_ref().is_some_and(|owned|owned.contains(&crtc)) {
            self.revoke();
            return Err("DRM page-flip event targets an unowned CRTC".into());
        }
        Ok(())
    }

    /// The wake presenter needs an exclusively idle, bound router before
    /// attempting the ioctl, not just at the later event-arm step.
    pub(crate) fn ready_for_first_wake_flip(&self, crtc: crtc::Handle) -> bool {
        !self.poisoned && self.events.is_empty() && self.armed_crtcs.is_empty()
            && self.owned_crtcs.as_ref().is_some_and(|owned| owned.contains(&crtc))
    }

    /// Mark a successful page_flip(EVENT) ioctl on this owned CRTC. Call this
    /// immediately after the ioctl succeeds and BEFORE reading any DRM events.
    /// A second submission before consuming the first event is unsafe.
    pub fn arm_flip(&mut self, crtc: crtc::Handle) -> Result<(), String> {
        if self.poisoned {
            return Err("DRM event router revoked".into());
        }
        self.check_owned_crtc(crtc)?;
        if self.armed_crtcs.contains(&crtc) ||
           self.events.iter().any(|(pending, _, _)| *pending == crtc) {
            self.revoke();
            return Err("DRM CRTC already has an unacknowledged page flip".into());
        }
        self.armed_crtcs.push(crtc);
        Ok(())
    }

    /// Return all currently armed CRTCs in submission order without consuming
    /// any event. The event loop can dispatch each output independently.
    pub fn armed_outputs(&self) -> &[crtc::Handle] {
        &self.armed_crtcs
    }

    /// Drain one already-readable kernel event batch without waiting for any
    /// particular output. The outer event loop must poll the SAME owned FD
    /// and call this only on readability; this does not acknowledge scanout.
    /// On a malformed batch the whole device epoch is revoked.
    pub fn receive_ready(&mut self, card: &impl ControlDevice) -> Result<(), String> {
        if self.poisoned || self.owned_crtcs.is_none() {
            self.revoke();
            return Err("DRM event router has no active device epoch".into());
        }
        let events=card.receive_events().map_err(|error| {
            self.revoke();
            format!("DRM receive_events failed: {error}")
        })?;
        for event in events {
            if let control::Event::PageFlip(done)=event {
                let timestamp=if self.capture_monotonic_timestamps {
                    u64::try_from(done.duration.as_nanos()).ok().filter(|ns|*ns>0)
                }else{None};
                self.enqueue_with_timestamp(done.crtc,done.frame,timestamp)?;
            }
        }
        Ok(())
    }

    /// Permanently discard this device-epoch routing state. Reuse after VT
    /// pause, device replacement, or an ambiguous batch is forbidden.
    pub fn revoke(&mut self) {
        self.events.clear();
        self.armed_crtcs.clear();
        self.poisoned = true;
    }

    /// Route one real kernel PageFlip event. Never silently drop a different
    /// CRTC's completion simply because another output is being serviced.
    /// More than one queued event for the same CRTC is ambiguous when
    /// page_flip has no per-request token exposed by drm-rs 0.14.
    pub fn enqueue(&mut self, crtc: crtc::Handle, frame: u32) -> Result<(), String> {
        self.enqueue_with_timestamp(crtc,frame,None)
    }

    fn enqueue_with_timestamp(&mut self,crtc:crtc::Handle,frame:u32,timestamp:Option<u64>)->Result<(),String> {
        if self.poisoned {
            return Err("DRM event router revoked".into());
        }
        self.check_owned_crtc(crtc)?;
        // A page flip event without a successful request in this acquisition
        // epoch is stale or foreign: it must never satisfy the next frame.
        if !self.armed_crtcs.contains(&crtc) {
            self.revoke();
            return Err("DRM unsolicited page-flip completion".into());
        }
        // DRM PageFlip events do not promise an incrementing vblank counter:
        // VirtIO and some virtual devices reuse sequence numbers. The router
        // validates the actual armed ioctl, CRTC and bounded event batch.
        // The per-output NativeFlipLedger performs strict monotonic validation
        // on physical DRM, with a separately QEMU-gated compatibility path.
        if self.events.len() >= MAX_PENDING_CRTC_EVENTS ||
           self.events.iter().any(|(pending, _, _)| *pending == crtc) {
            self.revoke();
            return Err("DRM event router ambiguous or at capacity".into());
        }
        self.events.push_back((crtc,frame,timestamp));
        Ok(())
    }

    /// Consume only the expected output's completion; preserve every other
    /// output's pending event until its caller takes it.
    pub fn take(&mut self, expected: crtc::Handle) -> Result<Option<u32>, String> {
        Ok(self.take_with_timestamp(expected)?.map(|(frame,_)|frame))
    }

    pub(crate) fn take_with_timestamp(&mut self,expected:crtc::Handle)
        ->Result<Option<(u32,Option<u64>)>,String> {
        if self.poisoned {
            return Err("DRM event router revoked".into());
        }
        self.check_owned_crtc(expected)?;
        if !self.armed_crtcs.contains(&expected) {
            self.revoke();
            return Err("DRM page-flip wait without a submitted request".into());
        }
        let Some(index) = self.events.iter().position(|(crtc,_,_)| *crtc == expected) else {
            return Ok(None);
        };
        // Consumption retires the specific CRTC's in-flight ioctl. Another
        // monitor's armed event remains available until separately consumed.
        self.armed_crtcs.retain(|crtc| *crtc != expected);
        Ok(self.events.remove(index).map(|(_,frame,timestamp)| (frame,timestamp)))
    }
}

/// Correlate a selected atomic modeset on an *exclusive* DRM event queue.
/// Regular rendering keeps using the routed page-flip API above. Never use
/// this for a shared reader: any unrelated event is an ambiguous outcome.
/// This verifies event identity, not current connector/mode/FB readback.
#[derive(Debug)]
pub(crate) struct SelectedModeEvent {
    crtc: crtc::Handle,
    cookie: std::num::NonZeroU64,
}

impl SelectedModeEvent {
    pub(crate) fn new(crtc: crtc::Handle, cookie: std::num::NonZeroU64) -> Self {
        Self { crtc, cookie }
    }

    /// Consume the expectation even on failure. The presenter must revoke
    /// the device epoch on ambiguity, not wait for a later matching event.
    pub(crate) fn verify(self, bytes: &[u8]) -> Result<u32, &'static str> {
        // Linux UAPI drm_event_vblank: native endian, 8-byte event header,
        // full 64-bit user_data, timeval (32-bit components), seq, CRTC ID.
        // DRM_EVENT_FLIP_COMPLETE is 2. A complete unrelated record in this
        // read is rejected rather than silently discarded.
        let bytes: &[u8; 32] = bytes.try_into().map_err(|_| "unexpected DRM event batch length")?;
        let word = |offset| u32::from_ne_bytes(bytes[offset..offset+4].try_into().unwrap());
        let cookie = u64::from_ne_bytes(bytes[8..16].try_into().unwrap());
        if word(0) != 2 || word(4) != 32 || word(20) >= 1_000_000 {
            return Err("malformed DRM page-flip completion");
        }
        if cookie != self.cookie.get() || word(28) != u32::from(self.crtc) {
            return Err("DRM completion does not match the selected modeset");
        }
        Ok(word(24))
    }
}

/// A bounded poll interval is not the full deadline for a long wait.
/// This helper also keeps the decision deterministic in regression tests.
fn deadline_expired(now: Instant, deadline: Instant) -> bool {
    now >= deadline
}

/// Wait on an owned DRM FD, routing *all* events in each read batch so a
/// future multi-CRTC caller does not discard another display's vblank event.
/// The router must be owned alongside the same DRM device+libseat epoch and
/// not shared across paused, unplugged or reopened devices.
pub fn wait_for_kms_page_flip_routed(
    card: &(impl ControlDevice + AsFd),
    expected_crtc: crtc::Handle,
    timeout: Duration,
    router: &mut DrmFlipEventRouter,
) -> Result<u32, String> {
    let deadline=router.wait_deadline(timeout)?;
    if let Some(frame) = router.take(expected_crtc)? {
        return Ok(frame);
    }
    loop {
        let remaining=deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            router.revoke();
            return Err("DRM page flip vblank event timed out".into());
        }
        // rustix 0.38 takes a millisecond i32 deadline rather than Timespec.
        let timeout_ms=remaining.as_millis().clamp(1,i32::MAX as u128) as i32;
        let mut fds=[PollFd::new(card, PollFlags::IN)];
        let ready=match poll(&mut fds,timeout_ms) {
            Ok(ready)=>ready,
            Err(rustix::io::Errno::INTR)=>continue,
            Err(error)=>{
                router.revoke();
                return Err(format!("DRM event poll failed: {error}"));
            }
        };
        if ready==0 {
            // poll() is bounded to i32::MAX milliseconds, whereas the
            // caller's deadline may be much farther away. A completed
            // poll interval is not necessarily the end of the wait.
            // Recheck the monotonic deadline before revoking this epoch.
            if !deadline_expired(Instant::now(), deadline) {
                continue;
            }
            router.revoke();
            return Err("DRM page flip vblank event timed out".into());
        }
        let revents=fds[0].revents();
        if revents.intersects(PollFlags::ERR | PollFlags::HUP | PollFlags::NVAL) {
            router.revoke();
            return Err("DRM event FD lost, hung up or became invalid".into());
        }
        if !revents.contains(PollFlags::IN) { continue; }
        // Fully drain the read before returning. Returning early would lose
        // other CRTCs' events because the drm-rs iterator owns this batch.
        router.receive_ready(card)?;
        if deadline_expired(Instant::now(), deadline) {
            router.revoke();
            return Err("DRM page flip vblank event exceeded deadline".into());
        }
        if let Some(frame)=router.take(expected_crtc)? {
            return Ok(frame);
        }
    }
}

/// Legacy single-output compatibility, used only by isolated one-CRTC
/// probes. Multi-output DRM owners MUST retain one DrmFlipEventRouter across
/// all their output handlers and call wait_for_kms_page_flip_routed instead.
pub fn wait_for_kms_page_flip(
    card: &(impl ControlDevice + AsFd),
    expected_crtc: crtc::Handle,
    timeout: Duration,
) -> Result<u32, String> {
    let mut router=DrmFlipEventRouter::default();
    router.bind_active_crtcs(&[expected_crtc])?;
    // Legacy caller already submitted its single EVENT ioctl.
    router.arm_flip(expected_crtc)?;
    wait_for_kms_page_flip_routed(card, expected_crtc, timeout, &mut router)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn crtc(id:u32)->crtc::Handle {
        control::from_u32(id).expect("nonzero typed DRM CRTC handle")
    }

    #[test]
    fn installed_fresh_output_cohort_keeps_timestamps_paired_with_exact_crtc() {
        let a=crtc(1);let b=crtc(2);let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[a,b]).unwrap();
        router.arm_flip(a).unwrap();router.arm_flip(b).unwrap();
        router.enqueue_with_timestamp(b,9,Some(9123)).unwrap();
        router.enqueue_with_timestamp(a,4,Some(4567)).unwrap();
        assert_eq!(router.take_with_timestamp(a),Ok(Some((4,Some(4567)))));
        assert_eq!(router.take_with_timestamp(b),Ok(Some((9,Some(9123)))));
        router.arm_flip(a).unwrap();router.enqueue(a,5).unwrap();
        assert_eq!(router.take_with_timestamp(a),Ok(Some((5,None))));
    }
    #[test]
    fn armed_outputs_track_independent_crtc_consumption_and_revocation() {
        let a=crtc(1);
        let b=crtc(2);
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[a,b]).unwrap();
        router.arm_flip(a).unwrap();
        router.arm_flip(b).unwrap();
        assert_eq!(router.armed_outputs(), &[a,b]);
        router.enqueue(b,10).unwrap();
        assert_eq!(router.take(b),Ok(Some(10)));
        assert_eq!(router.armed_outputs(), &[a]);
        assert_eq!(router.take(a),Ok(None));
        router.revoke();
        assert!(router.armed_outputs().is_empty());
    }

    #[test]
    fn bounded_poll_interval_does_not_end_longer_deadline() {
        let start=Instant::now();
        let deadline=start.checked_add(Duration::from_secs(60 * 60 * 24 * 30)).unwrap();
        let first_interval=start.checked_add(Duration::from_millis(i32::MAX as u64)).unwrap();
        assert!(!deadline_expired(first_interval, deadline));
        assert!(deadline_expired(deadline, deadline));
        assert!(deadline_expired(deadline + Duration::from_millis(1), deadline));
    }

    #[test]
    fn invalid_wait_cannot_release_stale_crtc_completion() {
        let monitor=crtc(77);
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[monitor]).unwrap();
        router.arm_flip(monitor).unwrap();
        router.enqueue(monitor,123).unwrap();
        assert!(router.wait_deadline(Duration::ZERO).is_err());
        assert!(router.poisoned());
        assert_eq!(router.queued(),0);
        assert!(router.take(monitor).is_err());
        assert!(router.wait_deadline(Duration::from_millis(1)).is_err());
    }

    #[test]
    fn valid_wait_does_not_discard_other_crtc_events() {
        let a=crtc(78); let b=crtc(79);
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[a,b]).unwrap();
        router.arm_flip(a).unwrap();
        router.arm_flip(b).unwrap();
        router.enqueue(b,5).unwrap();
        assert!(router.wait_deadline(Duration::from_millis(50)).is_ok());
        assert_eq!(router.take(a).unwrap(),None);
        assert_eq!(router.take(b).unwrap(),Some(5));
    }

    #[test]
    fn unbound_router_revokes_on_kernel_event_or_wait() {
        let mut incoming=DrmFlipEventRouter::default();
        assert!(incoming.enqueue(crtc(17), 1).is_err());
        assert!(incoming.poisoned());
        let mut waiting=DrmFlipEventRouter::default();
        assert!(waiting.take(crtc(17)).is_err());
        assert!(waiting.poisoned());
    }

    #[test]
    fn preserves_interleaved_kernel_events_from_other_monitors() {
        let mut events=DrmFlipEventRouter::default();
        let first=crtc(41);
        let second=crtc(42);
        let third=crtc(43);
        events.bind_active_crtcs(&[first,second,third]).unwrap();
        for crtc in [first,second,third] { events.arm_flip(crtc).unwrap(); }
        events.enqueue(second,100).unwrap();
        events.enqueue(first,101).unwrap();
        events.enqueue(third,102).unwrap();
        assert_eq!(events.queued(),3);
        assert_eq!(events.take(first).unwrap(),Some(101));
        assert_eq!(events.take(second).unwrap(),Some(100));
        assert_eq!(events.take(third).unwrap(),Some(102));
        // A retired request cannot accept a replay or release a second ACK.
        assert!(events.take(first).is_err());
        assert!(events.poisoned());
    }

    #[test]
    fn duplicate_same_crtc_event_revokes_device_epoch() {
        let mut events=DrmFlipEventRouter::default();
        let monitor=crtc(51);
        events.bind_active_crtcs(&[monitor]).unwrap();
        events.arm_flip(monitor).unwrap();
        events.enqueue(monitor,1).unwrap();
        assert!(events.enqueue(monitor,2).is_err());
        assert!(events.poisoned());
        assert_eq!(events.queued(),0);
        assert!(events.take(monitor).is_err());
        assert!(events.enqueue(monitor,3).is_err());
    }


    #[test]
    fn bound_router_preserves_two_owned_outputs_but_rejects_foreign_crtc() {
        let a=crtc(21); let b=crtc(22); let foreign=crtc(23);
        let mut routed=DrmFlipEventRouter::default();
        routed.bind_active_crtcs(&[a,b]).unwrap();
        routed.arm_flip(a).unwrap();
        routed.arm_flip(b).unwrap();
        routed.enqueue(b,101).unwrap();
        routed.enqueue(a,102).unwrap();
        assert_eq!(routed.take(a).unwrap(),Some(102));
        assert_eq!(routed.take(b).unwrap(),Some(101));
        routed.arm_flip(a).unwrap();
        routed.enqueue(a,103).unwrap();
        // A foreign/old-session CRTC can never release a Wayland ACK.
        assert!(routed.enqueue(foreign,104).is_err());
        assert!(routed.poisoned());
        assert_eq!(routed.queued(),0);
        assert!(routed.take(a).is_err());
    }

    #[test]
    fn bound_router_rejects_invalid_routes_and_foreign_waits() {
        let a=crtc(30); let other=crtc(31);
        let mut empty=DrmFlipEventRouter::default();
        assert!(empty.bind_active_crtcs(&[]).is_err());
        assert!(empty.poisoned());
        let mut duplicate=DrmFlipEventRouter::default();
        assert!(duplicate.bind_active_crtcs(&[a,a]).is_err());
        assert!(duplicate.poisoned());
        let mut bound=DrmFlipEventRouter::default();
        bound.bind_active_crtcs(&[a]).unwrap();
        assert!(bound.bind_active_crtcs(&[a]).is_err());
        assert!(bound.poisoned());
        let mut expected=DrmFlipEventRouter::default();
        expected.bind_active_crtcs(&[a]).unwrap();
        assert!(expected.take(other).is_err());
        assert!(expected.poisoned());
    }

    #[test]
    fn unsolicited_completion_revokes_all_armed_outputs() {
        let a=crtc(70); let b=crtc(71);
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[a,b]).unwrap();
        router.arm_flip(a).unwrap();
        // B has no successful page_flip ioctl in this device epoch.
        assert!(router.enqueue(b,200).is_err());
        assert!(router.poisoned());
        assert_eq!(router.queued(),0);
        assert!(router.take(a).is_err());
    }

    #[test]
    fn duplicate_submission_and_replayed_completion_cannot_ack_new_frame() {
        let a=crtc(80);
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[a]).unwrap();
        router.arm_flip(a).unwrap();
        assert!(router.arm_flip(a).is_err());
        assert!(router.poisoned());

        let mut fresh=DrmFlipEventRouter::default();
        fresh.bind_active_crtcs(&[a]).unwrap();
        fresh.arm_flip(a).unwrap();
        fresh.enqueue(a,1).unwrap();
        assert_eq!(fresh.take(a).unwrap(),Some(1));
        assert!(fresh.enqueue(a,1).is_err());
        assert!(fresh.poisoned());
    }

    #[test]
    fn qemu_unreliable_vblank_counter_does_not_poison_real_event_routing() {
        use crate::native_flip_ledger::NativeFlipLedger;
        let output=crtc(90);
        let mut router=DrmFlipEventRouter::default();
        let mut vm_ledger=NativeFlipLedger::default();
        router.bind_active_crtcs(&[output]).unwrap();
        // Two distinct successful kernel flip ioctls may report the SAME
        // vblank frame under QEMU VirtIO. Each must have its own real event.
        for frame in [42,42,41,41] {
            vm_ledger.begin_flip().unwrap();
            router.arm_flip(output).unwrap();
            router.enqueue(output,frame).unwrap();
            let receipt=router.take(output).unwrap().unwrap();
            vm_ledger.complete_vm_flip(receipt).unwrap();
        }
        assert_eq!(vm_ledger.completed_count(),4);
        assert!(vm_ledger.unreliable_vm_counter());
        assert!(!router.poisoned());
        // An unsolicited extra event remains fatal, even on virtual GPU.
        assert!(router.enqueue(output,41).is_err());
        assert!(router.poisoned());
    }

    #[test]
    fn physical_kernel_vblank_replay_remains_rejected_by_strict_ledger() {
        use crate::native_flip_ledger::{FlipLedgerError,NativeFlipLedger};
        let output=crtc(91);
        let mut router=DrmFlipEventRouter::default();
        let mut strict=NativeFlipLedger::default();
        router.bind_active_crtcs(&[output]).unwrap();
        for (index,frame) in [100,100].into_iter().enumerate() {
            strict.begin_flip().unwrap();
            router.arm_flip(output).unwrap();
            router.enqueue(output,frame).unwrap();
            let receipt=router.take(output).unwrap().unwrap();
            let result=strict.complete_flip(receipt);
            if index==0 {
                assert!(result.is_ok());
            } else {
                assert_eq!(result,Err(FlipLedgerError::StaleOrDuplicateVblank));
            }
        }
        assert!(strict.revoked());
    }

    #[test]
    fn independent_crtcs_handle_vm_wrapping_without_losing_events() {
        use crate::native_flip_ledger::NativeFlipLedger;
        let a=crtc(92); let b=crtc(93);
        let mut router=DrmFlipEventRouter::default();
        let mut ledgers=[NativeFlipLedger::default(),NativeFlipLedger::default()];
        router.bind_active_crtcs(&[a,b]).unwrap();
        for frame in [u32::MAX,0,0] {
            for (index,output) in [a,b].into_iter().enumerate() {
                ledgers[index].begin_flip().unwrap();
                router.arm_flip(output).unwrap();
            }
            router.enqueue(b,frame).unwrap();
            router.enqueue(a,frame).unwrap();
            for (index,output) in [a,b].into_iter().enumerate() {
                let receipt=router.take(output).unwrap().unwrap();
                ledgers[index].complete_vm_flip(receipt).unwrap();
            }
        }
        assert_eq!(ledgers[0].completed_count(),3);
        assert_eq!(ledgers[1].completed_count(),3);
        assert!(!router.poisoned());
    }

    #[test]
    fn bounded_pending_outputs_and_independent_new_epoch() {
        let mut events=DrmFlipEventRouter::default();
        let active: Vec<_>=(1..=crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS as u32).map(crtc).collect();
        events.bind_active_crtcs(&active).unwrap();
        for (index, output) in active.iter().enumerate() {
            events.arm_flip(*output).unwrap();
            events.enqueue(*output,index as u32 + 1).unwrap();
        }
        assert_eq!(events.queued(),active.len());
        assert!(events.enqueue(active[0],99).is_err());
        assert!(events.poisoned());
        let mut replacement=DrmFlipEventRouter::default();
        replacement.bind_active_crtcs(&[crtc(99)]).unwrap();
        replacement.arm_flip(crtc(99)).unwrap();
        replacement.enqueue(crtc(99),1).unwrap();
        assert_eq!(replacement.take(crtc(99)).unwrap(),Some(1));
    }
}
