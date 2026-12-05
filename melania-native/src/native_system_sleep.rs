//! Separate Linux system-sleep evidence from VT activity, and gate stale
//! session work through a fresh seat/DRM lease and protected presentation.
//! This is an admission model and read-only clock probe, not a sleep trigger,
//! logind inhibitor, real renderer recovery or authenticated lock implementation.

use crate::native_presentation_guard::{NativePresentationGuard,PresentationToken};
use std::collections::BTreeSet;

const MIN_PROVEN_SLEEP_NS:i128=50_000_000;
const MAX_BRACKET_NS:i128=100_000_000;

/// The boottime reading was made between two monotonic samples. Keeping
/// both bounds excludes preemption, slow calls, clock-read skew and plain
/// scheduling delays from a claimed sleep duration.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SleepClockSample {
    monotonic_start_ns:i128,
    monotonic_end_ns:i128,
    boottime_ns:i128,
}
impl SleepClockSample {
    pub fn from_bracket(start:i128,boot:i128,end:i128)->Option<Self> {
        (start>=0 && end>=start && boot>=start && end-start<=MAX_BRACKET_NS)
            .then_some(Self{monotonic_start_ns:start,monotonic_end_ns:end,boottime_ns:boot})
    }

    /// CLOCK_BOOTTIME includes kernel-suspended time; CLOCK_MONOTONIC
    /// does not. This does not read RTC/wall time (which NTP can change).
    pub fn read()->std::io::Result<Self> {
        fn now(clock:libc::clockid_t)->std::io::Result<i128> {
            let mut ts=libc::timespec{tv_sec:0,tv_nsec:0};
            // Ordinary read-only Linux clock_gettime call. A failed
            // syscall must not create fabricated resume evidence.
            if unsafe{libc::clock_gettime(clock,&mut ts)}!=0 {
                return Err(std::io::Error::last_os_error());
            }
            if ts.tv_sec<0 || !(0..1_000_000_000).contains(&ts.tv_nsec) {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidData,"invalid sleep clock"));
            }
            Ok(i128::from(ts.tv_sec)*1_000_000_000+i128::from(ts.tv_nsec))
        }
        let start=now(libc::CLOCK_MONOTONIC)?;
        let boot=now(libc::CLOCK_BOOTTIME)?;
        let end=now(libc::CLOCK_MONOTONIC)?;
        Self::from_bracket(start,boot,end).ok_or_else(||
            std::io::Error::new(std::io::ErrorKind::Interrupted,"sleep clock sampling bracket was too wide"))
    }

    /// Return the lower bound on confirmed suspended nanoseconds. An
    /// attempted sleep can still require a fresh session even with no gap.
    pub fn proven_gap_ns(self,after:Self)->Option<u64> {
        if after.monotonic_start_ns<self.monotonic_end_ns || after.boottime_ns<self.boottime_ns {
            return None;
        }
        let old_upper=self.boottime_ns-self.monotonic_start_ns;
        let new_lower=after.boottime_ns-after.monotonic_end_ns;
        let lower=new_lower.checked_sub(old_upper)?;
        (lower>=MIN_PROVEN_SLEEP_NS).then(||u64::try_from(lower).ok()).flatten()
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct SleepEpoch(u64);

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SleepGateError {
    WrongPhase,
    StaleEpoch,
    StaleLease,
    InvalidOutputs,
    UnexpectedOutput,
    GenerationExhausted,
}

#[derive(Debug)]
enum Phase {
    Awake,
    Preparing{old:PresentationToken,before:Option<SleepClockSample>},
    NeedLease{old:PresentationToken},
    NeedCoverage{lease:PresentationToken,pending:BTreeSet<u32>},
    Locked{lease:PresentationToken},
    Failed,
}

#[derive(Debug)]
pub struct SystemSleepGate {
    epoch:SleepEpoch,
    phase:Phase,
    last_gap_ns:Option<u64>,
}

impl Default for SystemSleepGate {
    fn default()->Self {Self{epoch:SleepEpoch(0),phase:Phase::Awake,last_gap_ns:None}}
}

impl SystemSleepGate {
    pub fn allows_ordinary_input(&self)->bool {matches!(self.phase,Phase::Awake)}
    pub fn last_gap_ns(&self)->Option<u64> {self.last_gap_ns}

    fn advance(&mut self)->Result<SleepEpoch,SleepGateError> {
        let Some(next)=self.epoch.0.checked_add(1) else {
            self.phase=Phase::Failed;
            return Err(SleepGateError::GenerationExhausted);
        };
        self.epoch=SleepEpoch(next);
        self.last_gap_ns=None;
        Ok(self.epoch)
    }

    /// Call on the authentic system sleep-preparation notice, before
    /// dropping the delay inhibitor. The presentation guard must separately
    /// revoke old worker jobs and the caller must quiesce application input.
    pub fn preparing(
        &mut self,old:PresentationToken,before:Option<SleepClockSample>,
    )->Result<SleepEpoch,SleepGateError> {
        match self.phase {
            Phase::Preparing{old:current,..} if old==current=>return Ok(self.epoch),
            Phase::Awake=>{},
            Phase::Locked{lease} if old==lease=>{},
            _=>return Err(SleepGateError::WrongPhase),
        }
        let epoch=self.advance()?;
        self.phase=Phase::Preparing{old,before};
        Ok(epoch)
    }

    /// The matching resume notification does not prove that the kernel
    /// slept and does not reopen the input or frame-callback path.
    pub fn resumed(
        &mut self,epoch:SleepEpoch,after:Option<SleepClockSample>,
    )->Result<Option<u64>,SleepGateError> {
        if self.epoch!=epoch {return Err(SleepGateError::StaleEpoch);}
        let Phase::Preparing{old,before}=self.phase else {return Err(SleepGateError::WrongPhase);};
        self.last_gap_ns=before.zip(after).and_then(|(first,last)|first.proven_gap_ns(last));
        self.phase=Phase::NeedLease{old};
        Ok(self.last_gap_ns)
    }

    /// A missed preparation notice can be detected after the fact. Revoke
    /// anyway if there is measured kernel sleep, never from time-of-day or
    /// an ordinary VT switch. An unproven gap leaves the existing state alone.
    pub fn observe_unannounced_gap(
        &mut self,old:PresentationToken,before:SleepClockSample,after:SleepClockSample,
    )->Result<Option<SleepEpoch>,SleepGateError> {
        let Some(gap)=before.proven_gap_ns(after) else {return Ok(None);};
        let epoch=self.preparing(old,Some(before))?;
        self.phase=Phase::NeedLease{old};
        self.last_gap_ns=Some(gap);
        Ok(Some(epoch))
    }

    /// The caller must take a *new* libseat lease and re-enumerate active
    /// connector routing. A KMS frame from an old lease is not admissible.
    pub fn fresh_lease(
        &mut self,epoch:SleepEpoch,guard:&NativePresentationGuard,seat_active:bool,outputs:&[u32],
    )->Result<(),SleepGateError> {
        if self.epoch!=epoch {return Err(SleepGateError::StaleEpoch);}
        let Phase::NeedLease{old}=self.phase else {return Err(SleepGateError::WrongPhase);};
        let lease=guard.ticket(seat_active).filter(|token|token.is_newer_than(old))
            .ok_or(SleepGateError::StaleLease)?;
        if outputs.is_empty() || outputs.len()>crate::output_layout::MAX_LAYOUT_OUTPUTS {
            return Err(SleepGateError::InvalidOutputs);
        }
        let pending=outputs.iter().copied().collect::<BTreeSet<_>>();
        if pending.len()!=outputs.len() || pending.contains(&0) {
            return Err(SleepGateError::InvalidOutputs);
        }
        self.phase=Phase::NeedCoverage{lease,pending};
        Ok(())
    }

    /// One-shot QEMU wake probe. The caller receives a token for the sleep
    /// gate only, never a presentation guard for normal Wayland admission.
    pub fn qemu_fresh_protected_lease(
        &mut self,epoch:SleepEpoch,revoked:&NativePresentationGuard,seat_active:bool,output:u32,
    )->Result<PresentationToken,SleepGateError> {
        let local=revoked.qemu_protected_successor(seat_active)
            .map_err(|_|SleepGateError::StaleLease)?;
        self.fresh_lease(epoch,&local,seat_active,&[output])?;
        local.ticket(seat_active).ok_or(SleepGateError::StaleLease)
    }

    /// Accept only a trusted, protected KMS receipt on the fresh route.
    /// Each currently active output must be independently covered. This
    /// does not accept a generic page-flip signal or a client buffer ACK.
    pub fn confirmed_protected_output(
        &mut self,epoch:SleepEpoch,lease:PresentationToken,connector:u32,
    )->Result<bool,SleepGateError> {
        if self.epoch!=epoch {return Err(SleepGateError::StaleEpoch);}
        let Phase::NeedCoverage{lease:expected,pending}=&mut self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        if *expected!=lease {return Err(SleepGateError::StaleLease);}
        if !pending.remove(&connector) {return Err(SleepGateError::UnexpectedOutput);}
        if pending.is_empty() {
            self.phase=Phase::Locked{lease};
            return Ok(true);
        }
        Ok(false)
    }

    // There is intentionally no Locked -> Awake transition. Lease and
    // coverage establish presentation provenance, not authentication.
    // Once a trusted local authenticator exists, retain this barrier until
    // synchronized replay has been verified on every freshly active output.

    /// Lose authority on ambiguous subscription, connector or lease
    /// changes. A new complete native startup is required; no stale locks
    /// or frames can restore this instance.
    pub fn fail_closed(&mut self){
        self.phase=Phase::Failed;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(start:u64,gap:u64,width:u64)->SleepClockSample {
        SleepClockSample::from_bracket(start.into(),i128::from(start)+i128::from(gap),
            i128::from(start)+i128::from(width)).unwrap()
    }
    fn leased()->(NativePresentationGuard,PresentationToken) {
        let mut guard=NativePresentationGuard::default();
        guard.arm_initial(true).unwrap();
        let lease=guard.ticket(true).unwrap();
        (guard,lease)
    }

    #[test]
    fn clock_read_is_real_and_elapsed_runnable_time_is_not_system_sleep() {
        let first=SleepClockSample::read().unwrap();
        let next=SleepClockSample::read().unwrap();
        assert_eq!(first.proven_gap_ns(next),None);
        let before=sample(1_000_000_000,20_000_000,500_000);
        let after=sample(5_000_000_000,20_000_000,1_000_000);
        assert_eq!(before.proven_gap_ns(after),None);
        let after=sample(5_000_000_000,2_020_000_000,1_000_000);
        assert_eq!(before.proven_gap_ns(after),Some(1_999_000_000));
        assert_eq!(after.proven_gap_ns(before),None);
        assert!(SleepClockSample::from_bracket(0,0,100_000_001).is_none());
    }

    #[test]
    fn old_graphics_receipts_are_rejected_after_wake_and_all_heads_require_lock() {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let before=sample(1_000_000_000,10_000_000,0);
        let after=sample(2_000_000_000,7_010_000_000,0);
        let epoch=gate.preparing(old,Some(before)).unwrap();
        assert_eq!(gate.preparing(old,Some(before)),Ok(epoch));
        assert!(!gate.allows_ordinary_input());
        owner.revoke();
        assert_eq!(gate.resumed(epoch,Some(after)),Ok(Some(7_000_000_000)));
        assert_eq!(gate.fresh_lease(epoch,&owner,true,&[19,45]),Err(SleepGateError::StaleLease));
        owner.arm_fresh_lease(true).unwrap();
        let fresh=owner.ticket(true).unwrap();
        assert_eq!(gate.fresh_lease(epoch,&owner,true,&[19,19]),Err(SleepGateError::InvalidOutputs));
        assert_eq!(gate.fresh_lease(epoch,&owner,false,&[19,45]),Err(SleepGateError::StaleLease));
        gate.fresh_lease(epoch,&owner,true,&[19,45]).unwrap();
        assert_eq!(gate.confirmed_protected_output(epoch,old,19),Err(SleepGateError::StaleLease));
        assert_eq!(gate.confirmed_protected_output(epoch,fresh,19),Ok(false));
        assert_eq!(gate.confirmed_protected_output(epoch,fresh,19),Err(SleepGateError::UnexpectedOutput));
        assert!(!gate.allows_ordinary_input());
        assert_eq!(gate.confirmed_protected_output(epoch,fresh,45),Ok(true));
        assert!(!gate.allows_ordinary_input());
        assert_eq!(gate.confirmed_protected_output(epoch,fresh,45),Err(SleepGateError::WrongPhase));
        assert_eq!(gate.resumed(epoch,None),Err(SleepGateError::WrongPhase));
        assert!(!gate.allows_ordinary_input());
    }

    #[test]
    fn sleeping_again_while_locked_cannot_reuse_protected_scanout() {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let first=gate.preparing(old,None).unwrap();
        gate.resumed(first,None).unwrap();
        owner.revoke();
        owner.arm_fresh_lease(true).unwrap();
        let first_wake=owner.ticket(true).unwrap();
        gate.fresh_lease(first,&owner,true,&[19]).unwrap();
        assert_eq!(gate.confirmed_protected_output(first,first_wake,19),Ok(true));

        let second=gate.preparing(first_wake,None).unwrap();
        assert_ne!(first,second);
        gate.resumed(second,None).unwrap();
        owner.revoke();
        owner.arm_fresh_lease(true).unwrap();
        let second_wake=owner.ticket(true).unwrap();
        gate.fresh_lease(second,&owner,true,&[19,45]).unwrap();
        assert_eq!(gate.confirmed_protected_output(first,first_wake,19),
            Err(SleepGateError::StaleEpoch));
        assert_eq!(gate.confirmed_protected_output(second,first_wake,19),
            Err(SleepGateError::StaleLease));
        assert_eq!(gate.confirmed_protected_output(second,second_wake,19),Ok(false));
        assert_eq!(gate.confirmed_protected_output(second,second_wake,45),Ok(true));
        assert!(!gate.allows_ordinary_input());
    }

    #[test]
    fn protected_probe_cannot_rearm_the_live_wayland_guard() {
        let (mut owner,old)=leased();
        assert!(owner.qemu_protected_successor(true).is_err());
        owner.revoke();
        assert!(owner.qemu_protected_successor(false).is_err());
        let separate=owner.qemu_protected_successor(true).unwrap();
        assert!(separate.ticket(true).unwrap().is_newer_than(old));
        assert!(owner.permanently_revoked());
        assert!(!owner.accepts(old,true));
        assert!(owner.ticket(true).is_none());
    }

    #[test]
    fn missing_clock_sample_never_prevents_quiescence_or_grants_resume() {
        let (_,lease)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(lease,None).unwrap();
        assert!(!gate.allows_ordinary_input());
        assert_eq!(gate.resumed(epoch,None),Ok(None));
        assert!(!gate.allows_ordinary_input());
    }

    #[test]
    fn attempted_sleep_still_requires_fresh_lease_but_does_not_count_as_real_suspend() {
        let (owner,lease)=leased();
        let mut gate=SystemSleepGate::default();
        let before=sample(100_000_000,10_000_000,0);
        let later=sample(200_000_000,10_000_000,0);
        assert_eq!(gate.observe_unannounced_gap(lease,before,later),Ok(None));
        let epoch=gate.preparing(lease,Some(before)).unwrap();
        assert_eq!(gate.resumed(epoch,Some(later)),Ok(None));
        assert!(!gate.allows_ordinary_input());
        gate.fail_closed();
        assert_eq!(gate.fresh_lease(epoch,&owner,true,&[19]),Err(SleepGateError::WrongPhase));
    }
}
