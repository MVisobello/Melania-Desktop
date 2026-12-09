//! Unwired disposable diagnostic leaf. Linux v6.8 UAPI drm.h and drm_mode.h:
//! DRM_IOCTL_MODE_ATOMIC / drm_mode_atomic. No open, master, event reader,
//! seat change, auth or retry. A caller must separately prove exclusive
//! live lease/event ownership and keep both buffer cohorts pinned on error.

use crate::atomic_property_rows::{AtomicPropertyRows, RowKey};
use std::{num::NonZeroU64, os::fd::BorrowedFd};

// _IOWR('d', 0xbc, struct drm_mode_atomic) on Linux x86_64 LP64 only.
const IOCTL_X86_64: u64 = 0xc038_64bc;
const PAGE_FLIP_EVENT: u32 = 0x01;
const TEST_ONLY: u32 = 0x0100;
const NONBLOCK: u32 = 0x0200;

#[repr(C)]
struct AtomicAbi {
    flags: u32,
    count_objs: u32,
    objs_ptr: u64,
    count_props_ptr: u64,
    props_ptr: u64,
    prop_values_ptr: u64,
    reserved: u64,
    user_data: u64,
}

#[cfg(all(
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
const _: () = {
    use std::mem::{align_of, offset_of, size_of};
    assert!(size_of::<AtomicAbi>() == 56 && align_of::<AtomicAbi>() == 8);
    assert!(offset_of!(AtomicAbi, flags) == 0 && offset_of!(AtomicAbi, count_objs) == 4);
    assert!(offset_of!(AtomicAbi, objs_ptr) == 8 && offset_of!(AtomicAbi, count_props_ptr) == 16);
    assert!(offset_of!(AtomicAbi, props_ptr) == 24 && offset_of!(AtomicAbi, prop_values_ptr) == 32);
    assert!(offset_of!(AtomicAbi, reserved) == 40 && offset_of!(AtomicAbi, user_data) == 48);
};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum SubmitError {
    BadRows,
    UnsupportedAbi,
    KernelErrno(i32),
    UnexpectedResult,
}

pub(crate) enum SubmitKind {
    TestOnly,
    Present(NonZeroU64),
}

/// Two FB_ID rows only. Construction compares the full checked property
/// baseline first. The caller must attest key names belonged to the
/// two real primary planes and the candidate values are black owned BOs.
pub(crate) struct CheckedBlackRows {
    objects: [u32; 2],
    counts: [u32; 2],
    properties: [u32; 2],
    values: [u64; 2],
}

impl CheckedBlackRows {
    pub(crate) fn prepare(
        before: &AtomicPropertyRows,
        candidate: &AtomicPropertyRows,
        mut pair: [RowKey; 2],
    ) -> Result<Self, SubmitError> {
        before
            .verify_fb_only_pair(candidate, pair)
            .map_err(|_| SubmitError::BadRows)?;
        pair.sort_unstable();
        let subset = candidate
            .selected_pair_values(pair)
            .ok_or(SubmitError::BadRows)?;
        Ok(Self {
            objects: pair.map(|k| k.0.get()),
            counts: [1, 1],
            properties: pair.map(|k| k.1.get()),
            values: subset,
        })
    }

    /// The borrow and all four initialized arrays live through the synchronous
    /// syscall boundary. The leaf never retries and cannot return ACK evidence.
    fn apply_with(
        &self,
        fd: BorrowedFd<'_>,
        kind: SubmitKind,
        invoke: impl FnOnce(BorrowedFd<'_>, u64, &mut AtomicAbi, &Self) -> Result<(), SubmitError>,
    ) -> Result<(), SubmitError> {
        if !cfg!(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_pointer_width = "64"
        )) {
            return Err(SubmitError::UnsupportedAbi);
        }
        let (flags, user_data) = match kind {
            SubmitKind::TestOnly => (TEST_ONLY, 0),
            SubmitKind::Present(cookie) => (PAGE_FLIP_EVENT | NONBLOCK, cookie.get()),
        };
        let mut arg = AtomicAbi {
            flags,
            count_objs: 2,
            objs_ptr: self.objects.as_ptr() as usize as u64,
            count_props_ptr: self.counts.as_ptr() as usize as u64,
            props_ptr: self.properties.as_ptr() as usize as u64,
            prop_values_ptr: self.values.as_ptr() as usize as u64,
            reserved: 0,
            user_data,
        };
        invoke(fd, IOCTL_X86_64, &mut arg, self)
    }

    #[cfg(feature = "diagnostic-tagged-drm")]
    pub(crate) fn submit_linux(
        &self,
        fd: BorrowedFd<'_>,
        kind: SubmitKind,
    ) -> Result<(), SubmitError> {
        #[cfg(not(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_pointer_width = "64"
        )))]
        {
            let _ = (fd, kind);
            Err(SubmitError::UnsupportedAbi)
        }
        #[cfg(all(
            target_os = "linux",
            target_arch = "x86_64",
            target_pointer_width = "64"
        ))]
        self.apply_with(fd, kind, |fd, request, arg, _keep_alive| {
            use std::os::fd::AsRawFd;
            // SAFETY: exactly drm_mode_atomic (compile-time size/offsets);
            // borrowed fd and initialized input arrays live through the
            // call, reserved is zero and kernel writes only to arg. All
            // array accesses on the kernel side are bounded by 2 objects
            // and 1 property each. No pointers escape to another thread.
            let rc = unsafe { libc::ioctl(fd.as_raw_fd(), request as _, arg as *mut AtomicAbi) };
            match rc {
                0 => Ok(()),
                -1 => Err(std::io::Error::last_os_error()
                    .raw_os_error()
                    .map_or(SubmitError::UnexpectedResult, SubmitError::KernelErrno)),
                _ => Err(SubmitError::UnexpectedResult),
            }
        })
    }
}

#[cfg(all(
    test,
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
mod tests {
    use super::*;
    use std::os::fd::{AsFd, AsRawFd};
    fn key(o: u32, p: u32) -> RowKey {
        (o.try_into().unwrap(), p.try_into().unwrap())
    }
    fn rows(fbs: [u64; 2], geometry: u64) -> AtomicPropertyRows {
        let mut rows = AtomicPropertyRows::default();
        for (k, v) in [
            (key(2, 7), fbs[0]),
            (key(45, 99), fbs[1]),
            (key(45, 9), geometry),
        ] {
            rows.insert_once(k, v).unwrap();
        }
        rows
    }

    #[test]
    fn exact_two_fb_only_rows_native_layout_flags_and_full_cookie() {
        let cohort = [key(45, 99), key(2, 7)];
        let before = rows([4, 8], 800);
        let fresh = rows([6, 9], 800);
        let args = CheckedBlackRows::prepare(&before, &fresh, cohort).unwrap();
        // Entire boundary stays synthetic; Unix pipe/socket FD remains living,
        // never passed to ioctl, opened as a DRM device, or closed by the leaf.
        let (socket, _) = std::os::unix::net::UnixStream::pair().unwrap();
        let cookie = NonZeroU64::new(0xfedc_ba98_7654_3210).unwrap();
        for (kind, flags, expected_cookie) in [
            (SubmitKind::TestOnly, 0x100, 0),
            (SubmitKind::Present(cookie), 0x201, cookie.get()),
        ] {
            args.apply_with(socket.as_fd(), kind, |fd, op, wire, keeper| {
                assert_eq!(fd.as_raw_fd(), socket.as_raw_fd());
                assert_eq!(op, 0xc03864bc);
                assert_eq!(
                    (wire.count_objs, wire.flags, wire.reserved, wire.user_data),
                    (2, flags, 0, expected_cookie)
                );
                assert_eq!(
                    (
                        keeper.objects,
                        keeper.counts,
                        keeper.properties,
                        keeper.values
                    ),
                    ([2, 45], [1, 1], [7, 99], [6, 9])
                );
                assert_eq!(wire.objs_ptr, keeper.objects.as_ptr() as u64);
                assert_eq!(wire.count_props_ptr, keeper.counts.as_ptr() as u64);
                assert_eq!(wire.props_ptr, keeper.properties.as_ptr() as u64);
                assert_eq!(wire.prop_values_ptr, keeper.values.as_ptr() as u64);
                Ok(())
            })
            .unwrap();
        }
        socket.local_addr().unwrap();
    }

    #[test]
    fn wrong_plane_pair_or_fb_alias_or_geometry_denied_and_exact_errno_preserved() {
        let cohort = [key(45, 99), key(2, 7)];
        let before = rows([4, 8], 800);
        for fresh in [rows([6, 9], 801), rows([8, 4], 800), rows([6, 6], 800)] {
            assert!(matches!(
                CheckedBlackRows::prepare(&before, &fresh, cohort),
                Err(SubmitError::BadRows)
            ));
        }
        let fresh = rows([6, 9], 800);
        assert!(matches!(
            CheckedBlackRows::prepare(&before, &fresh, [cohort[0], cohort[0]]),
            Err(SubmitError::BadRows)
        ));
        let args = CheckedBlackRows::prepare(&before, &fresh, cohort).unwrap();
        let (socket, _) = std::os::unix::net::UnixStream::pair().unwrap();
        for errno in [libc::EINTR, libc::ENOTTY, libc::EACCES, libc::EBUSY] {
            let count = std::cell::Cell::new(0);
            let result = args.apply_with(socket.as_fd(), SubmitKind::TestOnly, |_, _, _, _| {
                count.set(count.get() + 1);
                Err(SubmitError::KernelErrno(errno))
            });
            assert_eq!(result, Err(SubmitError::KernelErrno(errno)));
            assert_eq!(count.get(), 1);
        }
    }
}
