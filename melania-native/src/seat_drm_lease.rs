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
    cell::Cell,
    os::fd::{AsFd,OwnedFd},
    path::{Path, PathBuf},
};

pub(crate) struct OwnedSeatCard {
    session: LibSeatSession,
    fd: Option<OwnedFd>,
    path: PathBuf,
    identity: DrmNodeIdentity,
    diagnostic_reader_lent: Cell<bool>,
    retained_terminal_owner:Option<melania_native::qemu_retained_terminal_owner::RetainedTerminalOwner>,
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
            diagnostic_reader_lent: Cell::new(false),
            retained_terminal_owner:None,
        })
    }

    pub(crate) fn identity(&self) -> DrmNodeIdentity {
        self.identity
    }

    pub(crate) fn verify_identity(&self) -> Result<(), String> {
        let fd = self.fd.as_ref().ok_or("libseat DRM descriptor already released")?;
        if self.diagnostic_reader_lent.get() {
            return melania_native::native_drm_node_identity::verify_borrowed_diagnostic_primary(
                &self.path,fd.as_fd(),self.identity);
        }
        verify_libseat_drm_primary_card(&self.path, fd, Some(self.identity))
            .map(|_| ())
            .map_err(|error| format!("libseat DRM primary node identity invalidated: {error}"))
    }

    pub(crate) fn live_fd(&self) -> Result<&OwnedFd, String> {
        if self.diagnostic_reader_lent.get() {
            return Err("scoped diagnostic owns DRM queue I/O".into());
        }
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

    /// Hand out one actual presenter descriptor and block subsequent owner-side
    /// queue access until this guard is dropped. The original stays in libseat
    /// for VT/close; no passive identity duplicate is needed.
    pub(crate) fn lend_diagnostic_reader(&self) -> Result<(OwnedFd, DiagnosticReaderLoan<'_>), String> {
        let presenter=self.duplicate_live_fd()?;
        let loan=DiagnosticReaderLoan::acquire(&self.diagnostic_reader_lent)?;
        Ok((presenter,loan))
    }

    pub(crate) fn install_retained_terminal_owner(&mut self,
        owner:melania_native::qemu_retained_terminal_owner::RetainedTerminalOwner)->Result<(),String>{
        if self.fd.is_none() || self.retained_terminal_owner.is_some() {
            return Err("retained terminal owner requires the one original live seat".into());
        }
        self.retained_terminal_owner=Some(owner);
        Ok(())
    }

    pub(crate) fn check_retained_terminal_owner(&self) {
        if let Some(cage)=self.retained_terminal_owner.as_ref(){cage.terminate_if_unsettled();}
    }

    pub(crate) fn begin_retained_failure(&self){
        if let Some(cage)=self.retained_terminal_owner.as_ref(){
            cage.revoke();
            cage.terminate_if_unsettled();
        }
    }

    pub(crate) fn release(&mut self) -> Result<(), String> {
        self.check_retained_terminal_owner();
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


pub(crate) struct DiagnosticReaderLoan<'a>(&'a Cell<bool>);
impl<'a> DiagnosticReaderLoan<'a> {
    fn acquire(held:&'a Cell<bool>)->Result<Self,String> {
        if held.replace(true) {Err("diagnostic DRM reader already lent".into())}
        else {Ok(Self(held))}
    }
}

impl Drop for DiagnosticReaderLoan<'_> {
    fn drop(&mut self) { self.0.set(false); }
}

#[cfg(test)]
#[test]
fn diagnostic_reader_loan_excludes_reentry_and_releases_without_minting_authority() {
    let held=Cell::new(false);
    let first=DiagnosticReaderLoan::acquire(&held).unwrap();
    assert!(held.get());
    assert!(DiagnosticReaderLoan::acquire(&held).is_err());
    assert!(held.get());
    drop(first);
    assert!(!held.get());
    assert!(DiagnosticReaderLoan::acquire(&held).is_ok());
}
