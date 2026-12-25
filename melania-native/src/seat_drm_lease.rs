//! Own one libseat-issued DRM primary descriptor. Presenter/renderer clones
//! must be destroyed before release; a VT recovery must acquire a new lease.
use melania_native::native_drm_node_identity::{
    verify_libseat_drm_primary_card, DrmNodeIdentity,
};
use smithay::{
    backend::session::{libseat::LibSeatSession, Session},
    reexports::rustix::fs::OFlags,
};
use std::{
    os::fd::OwnedFd,
    path::{Path, PathBuf},
};

pub(crate) struct OwnedSeatCard {
    session: LibSeatSession,
    fd: Option<OwnedFd>,
    path: PathBuf,
    identity: DrmNodeIdentity,
}

impl OwnedSeatCard {
    pub(crate) fn acquire(
        session: &mut LibSeatSession,
        path: &Path,
        expected: Option<DrmNodeIdentity>,
    ) -> Result<Self, String> {
        if !session.is_active() {
            return Err("cannot open DRM from an inactive libseat session".into());
        }
        let fd = session
            .open(path, OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK)
            .map_err(|error| format!("libseat failed to open DRM card: {error}"))?;
        let identity = match verify_libseat_drm_primary_card(path, &fd, expected) {
            Ok(identity) if session.is_active() => identity,
            result => {
                let reason = match result {
                    Ok(_) => "libseat became inactive while opening the DRM card".to_owned(),
                    Err(error) => format!("libseat DRM primary node identity refused: {error}"),
                };
                return match session.close(fd) {
                    Ok(()) => Err(reason),
                    Err(error) => Err(format!("{reason}; DRM release also failed: {error}")),
                };
            }
        };
        Ok(Self {
            session: session.clone(),
            fd: Some(fd),
            path: path.to_path_buf(),
            identity,
        })
    }

    /// Seat observed from the actual libseat session, not a caller label.
    #[cfg(feature="installed-session-preview")]
    #[allow(dead_code)]
    pub(crate) fn acquired_seat(&self) -> String {
        self.session.seat()
    }

    pub(crate) fn identity(&self) -> DrmNodeIdentity {
        self.identity
    }

    pub(crate) fn verify_identity(&self) -> Result<(), String> {
        let fd = self.fd.as_ref().ok_or("libseat DRM descriptor already released")?;
        verify_libseat_drm_primary_card(&self.path, fd, Some(self.identity))
            .map(|_| ())
            .map_err(|error| format!("libseat DRM primary node identity invalidated: {error}"))
    }

    pub(crate) fn live_fd(&self) -> Result<&OwnedFd, String> {
        if !self.session.is_active() {
            return Err("libseat DRM lease is inactive".into());
        }
        self.verify_identity()?;
        self.fd.as_ref().ok_or_else(|| "libseat DRM descriptor already released".into())
    }

    pub(crate) fn duplicate_live_fd(&self) -> Result<OwnedFd, String> {
        self.live_fd()?
            .try_clone()
            .map_err(|error| format!("failed to duplicate the live libseat DRM descriptor: {error}"))
    }

    pub(crate) fn release(&mut self) -> Result<(), String> {
        if let Some(fd) = self.fd.take() {
            self.session.close(fd)
                .map_err(|error| format!("libseat failed to release DRM card: {error}"))
        } else {
            Ok(())
        }
    }
}

impl Drop for OwnedSeatCard {
    fn drop(&mut self) {
        if let Err(error) = self.release() {
            eprintln!("MELANIA_NATIVE_LIBSEAT_DRM_RELEASE_ERROR={error}");
        }
    }
}
