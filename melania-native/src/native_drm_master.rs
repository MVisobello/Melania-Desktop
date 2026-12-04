//! Kernel DRM master fence used by the persistent CPU and GBM presenters.
use std::{
    error::Error,
    fmt,
    io,
    os::fd::{AsRawFd, BorrowedFd},
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DrmMasterError {
    Revoked,
    QueryFailed(libc::c_int),
}

impl fmt::Display for DrmMasterError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Revoked => f.write_str("native KMS DRM master no longer held"),
            Self::QueryFailed(status) => write!(f, "native KMS DRM master query failed: {status}"),
        }
    }
}

impl Error for DrmMasterError {}

fn classify(status: libc::c_int) -> Result<(), DrmMasterError> {
    match status {
        x if x == -libc::EINVAL => Ok(()),
        x if x == -libc::EACCES => Err(DrmMasterError::Revoked),
        status => Err(DrmMasterError::QueryFailed(status)),
    }
}

/// AuthMagic is gated by DRM_MASTER and kernel magic zero is reserved. The
/// EINVAL answer after the check proves master without authenticating anyone.
/// In particular, ENODEV, EIO and closed FDs cannot prove master.
pub fn verify_drm_master(fd: BorrowedFd<'_>) -> Result<(), DrmMasterError> {
    #[link(name = "drm")]
    unsafe extern "C" {
        fn drmAuthMagic(fd: libc::c_int, magic: libc::c_uint) -> libc::c_int;
    }
    // SAFETY: the BorrowedFd is live for the complete call.
    classify(unsafe { drmAuthMagic(fd.as_raw_fd(), 0) })
}

/// Keep the typed kernel verdict through the io::Error used by the Unix socket
/// readers. Check both sides of the route read: the switch can occur between a
/// successful master check and GETCRTC seeing the restored console image.
/// Neither a bad route nor a bad fd alone proves VT-related master revocation.
pub fn guard_drm_route(
    master: Option<BorrowedFd<'_>>,
    read_route: impl FnOnce() -> bool,
    route_error: &'static str,
) -> io::Result<()> {
    guard_route(
        || master.map_or(Ok(()), verify_drm_master),
        read_route,
        route_error,
    )
}

fn guard_route(
    mut query_master: impl FnMut() -> Result<(), DrmMasterError>,
    read_route: impl FnOnce() -> bool,
    route_error: &'static str,
) -> io::Result<()> {
    let checked = |result: Result<(), DrmMasterError>| result.map_err(io::Error::other);
    checked(query_master())?;
    let route_matches = read_route();
    checked(query_master())?;
    if !route_matches {
        return Err(io::Error::new(io::ErrorKind::PermissionDenied, route_error));
    }
    Ok(())
}

pub fn drm_master_revoked(error: &(dyn Error + 'static)) -> bool {
    let verdict = error.downcast_ref::<DrmMasterError>().or_else(|| {
        error
            .downcast_ref::<io::Error>()?
            .get_ref()?
            .downcast_ref::<DrmMasterError>()
    });
    verdict == Some(&DrmMasterError::Revoked)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn only_a_reserved_token_rejection_proves_master() {
        assert_eq!(classify(-libc::EINVAL), Ok(()));
        assert_eq!(classify(-libc::EACCES), Err(DrmMasterError::Revoked));
        for failure in [-libc::ENODEV, -libc::ENOTTY, -libc::EIO, -libc::EBADF, 0] {
            assert_eq!(classify(failure), Err(DrmMasterError::QueryFailed(failure)));
        }
    }

    #[test]
    fn switch_during_route_query_preserves_only_typed_revocation() {
        let switched = Cell::new(false);
        for route in [false, true] {
            switched.set(false);
            let result = guard_route(
                || if switched.get() { Err(DrmMasterError::Revoked) } else { Ok(()) },
                || { switched.set(true); route },
                "old route not found",
            );
            assert!(drm_master_revoked(&result.unwrap_err()));
        }
        let wrong_route = guard_route(|| Ok(()), || false, "foreign route").unwrap_err();
        assert_eq!(wrong_route.kind(), io::ErrorKind::PermissionDenied);
        assert!(!drm_master_revoked(&wrong_route));
        assert!(!drm_master_revoked(&io::Error::from_raw_os_error(libc::EACCES)));
        let broken = guard_route(
            || classify(-libc::ENODEV), || panic!("must not read a route without master"), "bad route",
        ).unwrap_err();
        assert!(!drm_master_revoked(&broken));
    }
}
