//! Same-thread retention barrier for the disposable terminal worker.
//! No constructor or phase transition is available to a runtime caller yet.
//! Do not enable a tagged submit until a separately verified lifecycle owns
//! all resources and can certify both nested restore phases.
use std::{cell::Cell, ops::{Deref,DerefMut}};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    BeforeTagged,
    Uncertain,
}

/// Deliberately not Sync: both nested cleanup paths and their local
/// destructors run on the same renderer worker. Seat revocation is separate.
pub(crate) struct TerminalTeardownHold(Cell<Phase>);

impl TerminalTeardownHold {
    #[cfg(test)]
    fn before_tagged()->Self { Self(Cell::new(Phase::BeforeTagged)) }

    #[cfg(test)]
    fn contain_before_possible_submit(&self) { self.0.set(Phase::Uncertain); }

    pub(crate) fn require_cleanup_allowed(hold:Option<&Self>)->Result<(), &'static str> {
        if hold.is_some_and(|hold|hold.0.get()==Phase::Uncertain) {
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
