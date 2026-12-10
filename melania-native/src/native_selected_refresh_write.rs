//! Selected-only native modeset transport (not a session or publication API).
//! The outer presenter must park all DRM event readers, retain terminal
//! recovery ownership and supply current seat/routing evidence on each poll.
//! No application or restoration is considered complete from an ioctl alone.

use super::{get_property, TrialModeBlobs};
use crate::{
    native_output_topology::{inspect_stable_active_outputs_with_timings, SelectedRefreshPlan},
    native_selected_refresh_event::{
        ArmedSelectedRefreshEvent, SelectedRefreshEventScope, SelectedRefreshLeg,
    },
};
use drm::control::{atomic::AtomicModeReq, property, AtomicCommitFlags, Device as _, Mode};
use rustix::event::{poll, PollFd, PollFlags};
use smithay::backend::drm::DrmDeviceFd;
use std::{
    error::Error,
    io,
    os::fd::{AsFd, AsRawFd},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

const WATCHDOG: Duration = Duration::from_secs(2);
const ATOMIC: libc::c_ulong = 0xc038_64bc;
const _: () = {
    assert!(std::mem::size_of::<drm_ffi::drm_mode_atomic>() == 56);
    assert!(std::mem::offset_of!(drm_ffi::drm_mode_atomic, user_data) == 48);
};

fn queue_status(card: &DrmDeviceFd, timeout_ms: i32) -> io::Result<PollFlags> {
    let mut fds = [PollFd::new(card, PollFlags::IN)];
    poll(&mut fds, timeout_ms).map_err(io::Error::from)?;
    Ok(fds[0].revents())
}

fn mark_attempt(attempted: &AtomicBool) -> Result<(), &'static str> {
    attempted
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .map(|_| ())
        .map_err(|_| "another selected modeset attempt is still uncertain")
}

/// A mode event plus the post-write kernel state. GTK publication must
/// still validate the original compositor-facing transaction and client.
pub(crate) struct WrittenSelectedRefresh {
    pub(crate) scope: SelectedRefreshEventScope,
    pub crtc: drm::control::crtc::Handle,
    pub cookie: std::num::NonZeroU64,
    pub submitted: Instant,
    pub verified: Instant,
    pub mode_blob: u64,
    pub sequence: u32,
}

/// Check the entire before/after cohort and touch only the selected CRTC
/// property. The caller must guarantee exclusive ownership of the same
/// nonblocking event descriptor and provide an immediately current scope
/// on each check (including seat/udev dispatch). An error with `attempted`
/// set requires supervisor recovery, not another ioctl on the old lease.
/// This only returns a leg completion; ordinary flips and UI confirmations
/// still need the renderer and preview state machines respectively.
pub(crate) fn write_selected_refresh_leg(
    card: &DrmDeviceFd,
    plan: &SelectedRefreshPlan<Mode>,
    expected: SelectedRefreshEventScope,
    attempted: &AtomicBool,
    owner_uncertainty: &AtomicBool,
    mut current: impl FnMut() -> Result<Option<SelectedRefreshEventScope>, String>,
) -> Result<WrittenSelectedRefresh, Box<dyn Error>> {
    let mut guard = || -> Result<(), Box<dyn Error>> {
        if current()? != Some(expected) {
            return Err("selected modeset lease or scope ended".into());
        }
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(())
    };
    guard()?;
    let fd = card.as_fd();
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFL) };
    if flags < 0 || flags & libc::O_NONBLOCK == 0 || attempted.load(Ordering::Acquire) {
        return Err("selected modeset requires a nonblocking, settled event descriptor".into());
    }
    let restoring = expected.leg == SelectedRefreshLeg::Restore;
    let target = if restoring {
        plan.original()
    } else {
        plan.candidate()
    };
    let crtc = target.crtc;
    let verify_state = |candidate: bool| -> Result<_, Box<dyn Error>> {
        let (routes, timings) = inspect_stable_active_outputs_with_timings(card)?;
        if candidate {
            plan.verify(&routes, &timings)?;
        } else {
            plan.verify_baseline(&routes, &timings)?;
        }
        Ok(routes)
    };
    let routes = verify_state(restoring)?;
    let read_orientations = || -> Result<Vec<_>, Box<dyn Error>> {
        routes
            .active
            .iter()
            .map(|route| super::read_orientation(card, *route))
            .collect()
    };
    let orientations = read_orientations()?;
    let verify_orientations = || -> Result<(), Box<dyn Error>> {
        if read_orientations()? != orientations {
            return Err("selected modeset unexpectedly changed a plane orientation".into());
        }
        Ok(())
    };
    let route = routes
        .active
        .iter()
        .find(|r| r.crtc == crtc)
        .ok_or("selected modeset no longer has its original output")?;
    let connector = card.get_connector(route.connector, false)?;
    let label =
        crate::outputs::exact_mode_key(&target.mode).ok_or("selected mode lacks exact timing")?;
    let mut offered = connector
        .modes()
        .iter()
        .filter(|mode| crate::outputs::exact_mode_key(mode) == Some(label));
    if connector.state() != drm::control::connector::State::Connected
        || offered.next() != Some(&target.mode)
        || offered.next().is_some()
    {
        return Err("selected modeset is not uniquely offered by its original output".into());
    }

    let (key, previous_blob) = get_property(card, crtc, b"MODE_ID")?;
    let property = card.get_property(key)?;
    if previous_blob == 0
        || !property.mutable()
        || property.value_type() != property::ValueType::Blob
        || get_property(card, crtc, b"ACTIVE")?.1 != 1
    {
        return Err("selected modeset does not own an active mode property".into());
    }

    let mut blobs = TrialModeBlobs {
        card,
        ids: Vec::new(),
    };
    let mode_blob = blobs.create(&target.mode)?;
    if mode_blob == previous_blob {
        return Err("selected modeset candidate aliases the incumbent blob".into());
    }
    let result = (|| -> Result<WrittenSelectedRefresh, Box<dyn Error>> {
        let mut trial = AtomicModeReq::new();
        trial.add_raw_property(crtc.into(), key, mode_blob);
        guard()?;
        let tested = card.atomic_commit(
            AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET,
            trial,
        );
        verify_state(restoring)?;
        verify_orientations()?;
        if get_property(card, crtc, b"MODE_ID")? != (key, previous_blob)
            || !queue_status(card, 0)?.is_empty()
        {
            return Err("selected modeset source or exclusive event queue changed".into());
        }
        tested?;
        guard()?;
        let object = [u32::from(crtc)];
        let properties = [u32::from(key)];
        let counts = [1u32];
        let values = [mode_blob];
        let started = Instant::now();
        let ticket = ArmedSelectedRefreshEvent::new(expected, crtc, started, WATCHDOG)?;
        let deadline = started
            .checked_add(WATCHDOG)
            .ok_or("selected modeset deadline overflow")?;
        let mut raw = drm_ffi::drm_mode_atomic {
            flags: (AtomicCommitFlags::NONBLOCK
                | AtomicCommitFlags::PAGE_FLIP_EVENT
                | AtomicCommitFlags::ALLOW_MODESET)
                .bits(),
            count_objs: 1,
            objs_ptr: object.as_ptr() as usize as u64,
            count_props_ptr: counts.as_ptr() as usize as u64,
            props_ptr: properties.as_ptr() as usize as u64,
            prop_values_ptr: values.as_ptr() as usize as u64,
            reserved: 0,
            user_data: ticket.cookie().get(),
        };
        // The fixed arrays outlive the one ioctl, which copies them before
        // returning. Flag even an ioctl error as uncertain until recovery.
        mark_attempt(attempted)?;
        // The leg can settle without retiring the outer transaction. The
        // supervisor keeps console/producer ownership until Keep or reverse.
        owner_uncertainty.store(true, Ordering::Release);
        let cookie = ticket.cookie();
        if unsafe { libc::ioctl(fd.as_raw_fd(), ATOMIC, &mut raw) } != 0 {
            return Err(io::Error::last_os_error().into());
        }
        loop {
            guard()?;
            if Instant::now() >= deadline {
                return Err("selected modeset timed out before its own kernel completion".into());
            }
            let ready = queue_status(card, 5)?;
            if ready.is_empty() {
                continue;
            }
            if ready != PollFlags::IN {
                return Err("selected modeset event descriptor lost its valid readiness".into());
            }
            let mut raw_event = [0u8; 64];
            let used = unsafe {
                libc::read(
                    fd.as_raw_fd(),
                    raw_event.as_mut_ptr().cast(),
                    raw_event.len(),
                )
            };
            if used < 0 {
                return Err(io::Error::last_os_error().into());
            }
            if !queue_status(card, 0)?.is_empty() {
                return Err("selected modeset has trailing events on its exclusive queue".into());
            }
            guard()?;
            let matched =
                ticket.match_event(Some(expected), Instant::now(), &raw_event[..used as usize])?;
            verify_state(!restoring)?;
            verify_orientations()?;
            if get_property(card, crtc, b"MODE_ID")? != (key, mode_blob) {
                return Err("selected modeset did not activate its own mode blob".into());
            }
            guard()?;
            let sequence = matched.finish(Some(expected), crtc, Instant::now())?;
            blobs.close()?;
            verify_state(!restoring)?;
            verify_orientations()?;
            guard()?;
            let verified = Instant::now();
            if verified >= deadline || get_property(card, crtc, b"MODE_ID")? != (key, mode_blob) {
                return Err(
                    "selected modeset did not retain the verified property after cleanup".into(),
                );
            }
            guard()?;
            attempted.store(false, Ordering::Release);
            return Ok(WrittenSelectedRefresh {
                scope: expected,
                crtc,
                cookie,
                submitted: started,
                verified,
                mode_blob,
                sequence,
            });
        }
    })();
    // Do not run normal blob cleanup after an unresolved commit. The
    // supervisor retains the lease/FD and takes its terminal recovery path.
    if result.is_err() && attempted.load(Ordering::Acquire) {
        blobs.ids.clear();
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_leg_cannot_overwrite_an_unsettled_attempt() {
        let attempted = AtomicBool::new(false);
        assert!(mark_attempt(&attempted).is_ok());
        assert!(mark_attempt(&attempted).is_err());
        assert!(attempted.load(Ordering::Acquire));
    }
}
