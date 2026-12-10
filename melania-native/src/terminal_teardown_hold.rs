//! Same-thread retention barrier for the disposable terminal worker.
//! No constructor or phase transition is available to a runtime caller yet.
//! Do not enable a tagged submit until a separately verified lifecycle owns
//! all resources and can certify both nested restore phases.
use std::{cell::Cell, ops::{Deref,DerefMut},time::Instant};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    BeforeTagged,
    Uncertain,
    VerifiedInner,
    OuterInFlight,
    VerifiedOuter,
}

/// Deliberately not Sync: both nested cleanup paths and their local
/// destructors run on the same renderer worker. Seat revocation is separate.
pub(crate) struct TerminalTeardownHold(
    Cell<Phase>,Cell<Option<Instant>>,
    #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
    Cell<Option<std::num::NonZeroU64>>,
    #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
    std::cell::RefCell<Option<TerminalHistoricalRestore>>,
);

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
#[allow(dead_code)]
pub struct TerminalHistoricalRestore {
    generation:std::num::NonZeroU64,
    deadline:Instant,
    original:crate::native_output_topology::NativeOutputTopology,
    timings:Vec<crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
}

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
impl TerminalHistoricalRestore {
    pub fn historical_match(&self,generation:std::num::NonZeroU64,
        current:&crate::native_output_topology::NativeOutputTopology,
        timings:&[crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>])->bool{
        generation==self.generation && Instant::now()<self.deadline &&
            crate::native_output_topology::verify_unchanged_scanout_epoch(
                &self.original,&self.timings,current,timings).is_ok()
    }
}

impl TerminalTeardownHold {
    #[cfg(any(test,all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64")))]
    pub(crate) fn before_tagged()->Self { Self(Cell::new(Phase::BeforeTagged),Cell::new(None),
        #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
        Cell::new(None),
        #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
        std::cell::RefCell::new(None),
        ) }

    #[allow(dead_code)]
    pub(crate) fn contain_before_possible_submit(&self) { self.0.set(Phase::Uncertain); }

    fn checked_advance(&self,from:Phase,to:Phase)->Result<(),&'static str>{
        if self.0.get()!=from {return Err("terminal console phase missing or already consumed");}
        self.0.set(to);
        Ok(())
    }
    #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
    pub(crate) fn note_verified_inner(&self,inner:crate::terminal_tagged_worker::RestoredTerminalInner)
        ->Result<(),&'static str>{
        let deadline=inner.absolute_deadline();
        if Instant::now()>=deadline {return Err("verified inner evidence expired");}
        self.checked_advance(Phase::Uncertain,Phase::VerifiedInner)?;
        self.1.set(Some(deadline));
        self.2.set(Some(inner.generation()));
        Ok(())
    }
    pub(crate) fn verified_inner_ready(&self)->bool { self.0.get()==Phase::VerifiedInner }
    pub(crate) fn check_outer_deadline(&self)->Result<(),&'static str>{
        if self.1.get().is_some_and(|deadline| Instant::now()<deadline) {Ok(())}
        else {Err("terminal outer restore exceeds root retirement deadline")}
    }
    pub(crate) fn enter_outer_restore(hold:Option<&Self>)->Result<bool,&'static str>{
        match hold {
            None=>Ok(false),
            Some(h) if h.0.get()==Phase::BeforeTagged=>Ok(false),
            Some(h)=>{h.check_outer_deadline()?;h.checked_advance(Phase::VerifiedInner,Phase::OuterInFlight)?;Ok(true)},
        }
    }
    pub(crate) fn verify_outer_restore(&self)->Result<(),&'static str>{
        self.check_outer_deadline()?;
        self.checked_advance(Phase::OuterInFlight,Phase::VerifiedOuter)
    }


    #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
    pub(crate) fn record_verified_outer_history(&self,original:crate::native_output_topology::NativeOutputTopology,
        timings:Vec<crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>>)
        ->Result<(),&'static str>{
        let generation=self.2.get().ok_or("missing actual terminal reader generation")?;
        let deadline=self.1.get().ok_or("missing actual terminal checkout deadline")?;
        if original.active.len()!=1 || timings.len()!=1 {
            return Err("terminal outer receipt requires the true original single console");
        }
        self.verify_outer_restore()?;
        self.3.replace(Some(TerminalHistoricalRestore{generation,deadline,original,timings}));
        Ok(())
    }

    #[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
    #[allow(dead_code)]
    pub(crate) fn take_verified_outer_history(&self)->Result<TerminalHistoricalRestore,&'static str>{
        self.check_outer_deadline()?;
        if self.0.get()!=Phase::VerifiedOuter {return Err("no verified outer terminal phase");}
        self.3.take().ok_or("verified outer receipt already taken")
    }

    pub(crate) fn require_cleanup_allowed(hold:Option<&Self>)->Result<(), &'static str> {
        if hold.is_some_and(|hold|!matches!(hold.0.get(),Phase::BeforeTagged|Phase::VerifiedOuter)) {
            Err("terminal tagged scanout is uncertain; both cleanup layers are contained")
        } else {
            Ok(())
        }
    }
}

/// Retain potentially referenced resources even during unwinding, before
/// either the legacy Restore destructor or GEM/FB/blob destructors run.
/// This intentionally leaks only the bounded diagnostic owner set; it is
/// not a replacement for the outer disposable supervisor's quarantine.
pub(crate) struct TerminalOwner<'a,T> {
    value:Option<T>,
    hold:Option<&'a TerminalTeardownHold>,
}
impl<'a,T> TerminalOwner<'a,T> {
    pub(crate) fn new(value:T,hold:Option<&'a TerminalTeardownHold>)->Self {
        Self{value:Some(value),hold}
    }
}
impl<T> Deref for TerminalOwner<'_,T> {
    type Target=T;
    fn deref(&self)->&T {self.value.as_ref().expect("live terminal owner")}
}
impl<T> DerefMut for TerminalOwner<'_,T> {
    fn deref_mut(&mut self)->&mut T {self.value.as_mut().expect("live terminal owner")}
}
impl<T> Drop for TerminalOwner<'_,T> {
    fn drop(&mut self) {
        if TerminalTeardownHold::require_cleanup_allowed(self.hold).is_err() {
            if let Some(value)=self.value.take() {std::mem::forget(value);}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    struct Track<'a>(&'a Cell<usize>);
    impl Drop for Track<'_> {fn drop(&mut self) {self.0.set(self.0.get()+1);}}

    fn nested(hold:Option<&TerminalTeardownHold>, drops:&Cell<usize>, cleanups:&Cell<usize>,
        step:impl FnOnce())->Result<(),&'static str> {
        let _outer=(TerminalOwner::new(Track(drops),hold),TerminalOwner::new(Track(drops),hold));
        {
            let _inner=(TerminalOwner::new(Track(drops),hold),TerminalOwner::new(Track(drops),hold));
            step();
            TerminalTeardownHold::require_cleanup_allowed(hold)?;
            cleanups.set(cleanups.get()+1);
        }
        TerminalTeardownHold::require_cleanup_allowed(hold)?;
        cleanups.set(cleanups.get()+1);
        Ok(())
    }
    #[test]
    fn absent_and_before_tagged_keep_nested_cleanup_and_all_destructors() {
        let before=TerminalTeardownHold::before_tagged();
        for hold in [None,Some(&before)] {
            let (drops,cleanups)=(Cell::new(0),Cell::new(0));
            assert_eq!(nested(hold,&drops,&cleanups,||{}),Ok(()));
            assert_eq!((drops.get(),cleanups.get()),(4,2));
        }
    }
    #[test]
    fn uncertainty_retains_both_layers_before_any_cleanup_on_error_or_unwind() {
        for unwind in [false,true] {
            let hold=TerminalTeardownHold::before_tagged();
            let (drops,cleanups)=(Cell::new(0),Cell::new(0));
            let result=std::panic::catch_unwind(std::panic::AssertUnwindSafe(||{
                nested(Some(&hold),&drops,&cleanups,||{
                    hold.contain_before_possible_submit();
                    assert!(!unwind,"injected post-boundary panic");
                })
            }));
            assert_eq!(result.is_err(),unwind);
            if let Ok(nested_result)=result {assert!(nested_result.is_err());}
            assert_eq!((drops.get(),cleanups.get()),(0,0));
            assert!(TerminalTeardownHold::require_cleanup_allowed(Some(&hold)).is_err());
        }
    }
}

#[cfg(test)]
#[test]
fn terminal_outer_permission_is_separate_one_shot_and_does_not_release_in_flight() {
    let h=TerminalTeardownHold::before_tagged();
    h.contain_before_possible_submit();
    assert!(TerminalTeardownHold::enter_outer_restore(Some(&h)).is_err());
    assert!(h.verify_outer_restore().is_err());
    h.checked_advance(Phase::Uncertain,Phase::VerifiedInner).unwrap();
    assert!(TerminalTeardownHold::enter_outer_restore(Some(&h)).is_err());
    h.1.set(Some(Instant::now()));
    assert!(TerminalTeardownHold::enter_outer_restore(Some(&h)).is_err());
    h.1.set(Some(Instant::now()+std::time::Duration::from_secs(2)));
    assert_eq!(TerminalTeardownHold::enter_outer_restore(Some(&h)),Ok(true));
    assert!(TerminalTeardownHold::enter_outer_restore(Some(&h)).is_err());
    assert!(TerminalTeardownHold::require_cleanup_allowed(Some(&h)).is_err());
    h.verify_outer_restore().unwrap();
    assert_eq!(TerminalTeardownHold::require_cleanup_allowed(Some(&h)),Ok(()));
}
