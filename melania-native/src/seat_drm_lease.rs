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

// Separate type for a possible future disposable tagged recipe. The normal
// OwnedSeatCard API and its Drop are unchanged. In production this type
// cannot yet be constructed: the new manifest and independent retirement
// authority are deliberately absent while tagged account/lifecycle is unwired.
#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
#[allow(dead_code)]
pub(crate) mod terminal_quarantine {
    use super::OwnedSeatCard;
    use std::{num::NonZeroU64,ops::ControlFlow};

    pub(crate) type TerminalSeatOwner=Quarantined<OwnedSeatCard>;
    /// Monotonic classification; absence of verified closure is unresolved,
    /// including missing receipt, panic and interrupted join.
    pub(crate) struct Quarantined<T> {
        owner:Option<T>,
        origin:Option<NonZeroU64>,
    }
    pub(crate) struct FullRetirement {
        origin:NonZeroU64,
        // A constructor must eventually consume an actual joined worker,
        // typed exact reverse/console/resource audit, and independent
        // live elected-seat/outer historical console readback.
        #[cfg(not(test))]
        _not_yet_constructible:std::convert::Infallible,
    }
    pub(crate) struct DisposableUnknown {
        // Merely a report. It may never turn into fallback eligibility.
        _private:(),
    }

    impl<T> Quarantined<T> {
        #[cfg(test)]
        fn new(owner:T,origin:NonZeroU64)->Self {Self{owner:Some(owner),origin:Some(origin)}}

        pub(crate) fn held(&self)->Option<&T> {self.owner.as_ref()}

        /// Consume the wrapper exactly once. Err, wrong epoch, panic or
        /// missing outer proof means the original owner stays quarantined.
        pub(crate) fn classify(mut self,proof:Option<FullRetirement>)
            ->ControlFlow<DisposableUnknown,T> {
            if proof.is_some_and(|p|Some(p.origin)==self.origin) {
                if let Some(owner)=self.owner.take() {return ControlFlow::Continue(owner);}
            }
            ControlFlow::Break(DisposableUnknown{_private:()})
        }
    }

    impl<T> Drop for Quarantined<T> {
        fn drop(&mut self) {
            if let Some(owner)=self.owner.take() {
                // In the eventual diagnostic actor, the only way out of
                // this branch is a root-controlled *disposable* termination.
                // Keep the genuine FD and cloned LibSeatSession together:
                // the ordinary OwnedSeatCard::Drop would otherwise close.
                std::mem::forget(owner);
            }
        }
    }

    pub(super) fn completed_worker<T>(worker:std::thread::JoinHandle<Result<T,String>>)->Option<T>{
        if !worker.is_finished() {return None;}
        worker.join().ok()?.ok()
    }

    /// The consumer of exact full verified retirement takes the existing
    /// close route; any unresolved proof is only a quarantine notice.
    impl TerminalSeatOwner {
        pub(crate) fn hold_before_auth(owner:OwnedSeatCard)->Self{Self{owner:Some(owner),origin:None}}

        pub(crate) fn bind_root_generation(&mut self,new:NonZeroU64)->Result<(),String> {
            if self.origin.is_some_and(|old|old!=new) {return Err("terminal root generation changed".into());}
            self.origin=Some(new);
            Ok(())
        }

        /// Real process-side close. Receipt is only created by verified
        /// outer rollback. Independently re-read the historical state on
        /// this original live owner before applying its exact close path.
        /// This cannot authorize a new login; root must still observe
        /// actual process/scope/socket disappearance and the console.
        pub(crate) fn close_after_verified_history(self,
            worker:std::thread::JoinHandle<Result<melania_native::native_gbm_scanout::TerminalHistoricalRestore,String>>,
        )->ControlFlow<DisposableUnknown,Result<(),String>>{
            let exact=(||->Option<()> {
                use std::os::fd::AsFd;
                use smithay::backend::drm::DrmDeviceFd;
                use smithay::utils::DeviceFd;
                let history=completed_worker(worker)?;
                let owner=self.held()?;
                let same=DrmDeviceFd::new(DeviceFd::from(owner.duplicate_live_fd().ok()?));
                for _ in 0..2 {
                    owner.live_fd().ok()?;
                    melania_native::native_drm_master::verify_drm_master(same.as_fd()).ok()?;
                    let (active,timings)=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&same).ok()?;
                    if !history.historical_match(self.origin?,&active,&timings) {return None;}
                    owner.live_fd().ok()?;
                }
                Some(())
            })();
            if exact.is_none() {return ControlFlow::Break(DisposableUnknown{_private:()});}
            // Verified outside the worker too. Use its actual libseat close,
            // not a synthesized fallback success (release itself may fail).
            let mut this=self;
            match this.owner.take() {
                Some(mut owner)=>ControlFlow::Continue(owner.release()),
                None=>ControlFlow::Break(DisposableUnknown{_private:()}),
            }
        }

        pub(crate) fn close_after_retirement(self,proof:Option<FullRetirement>)
            ->ControlFlow<DisposableUnknown,Result<(),String>> {
            match self.classify(proof) {
                ControlFlow::Break(unknown)=>ControlFlow::Break(unknown),
                ControlFlow::Continue(mut owner)=>ControlFlow::Continue(owner.release()),
            }
        }
    }

    #[cfg(test)]
    #[test]
    fn original_owner_is_released_only_after_exact_retirement_even_on_unwind() {
        use std::{cell::Cell,panic::{catch_unwind,AssertUnwindSafe}};
        struct Fake<'a>(&'a Cell<u8>);
        impl Drop for Fake<'_> {fn drop(&mut self){self.0.set(self.0.get()+1);}}
        let id=NonZeroU64::new(1).unwrap();
        let other=NonZeroU64::new(2).unwrap();
        let closes=Cell::new(0);
        for proof in [None,Some(FullRetirement{origin:other})] {
            let outer=Quarantined::new(Fake(&closes),id);
            assert!(matches!(outer.classify(proof),ControlFlow::Break(_)));
        }
        assert!(catch_unwind(AssertUnwindSafe(||{
            let _held=Quarantined::new(Fake(&closes),id);
            panic!("simulated unresolved outer actor unwind");
        })).is_err());
        assert_eq!(closes.get(),0);
        let outer=Quarantined::new(Fake(&closes),id);
        assert!(outer.held().is_some());
        if let ControlFlow::Continue(owner)=outer.classify(Some(FullRetirement{origin:id})) {
            drop(owner);
        } else {panic!("matching exact closure proof required");}
        assert_eq!(closes.get(),1);
    }
}

#[cfg(all(test,feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
#[test]
fn terminal_quarantine_actual_close_requires_successful_finished_worker() {
    use terminal_quarantine::completed_worker;
    let (release,hold)=std::sync::mpsc::sync_channel(0);
    let waiting=std::thread::spawn(move ||Ok(hold.recv().unwrap()));
    assert_eq!(completed_worker(waiting),None);
    release.send(3u32).unwrap();
    let failed=std::thread::spawn(||->Result<u32,String>{panic!("injected worker unwind")});
    while !failed.is_finished(){std::thread::yield_now();}
    assert_eq!(completed_worker(failed),None);
    let good=std::thread::spawn(||Ok(5u32));
    while !good.is_finished(){std::thread::yield_now();}
    assert_eq!(completed_worker(good),Some(5));
}
