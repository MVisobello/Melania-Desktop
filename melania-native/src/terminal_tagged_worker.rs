//! Real Linux transaction backend, deliberately not yet reachable from any
//! fixture profile. The existing read-only worker cannot construct the
//! externally audited start + sole-reader scope below.
#![allow(dead_code)]
use std::{num::NonZeroU64,os::fd::{AsRawFd},time::Instant};
use drm::control::Device;
use crate::{
    native_atomic_output_test::TerminalFbOnlyBaseline,
    tagged_atomic_uapi::SubmitKind,
    tagged_drm_pair::{OwnedFlipRoute,PairBackend,PairError,PinnedPair,TaggedPairReceipt},
    tagged_drm_reader::LinuxReader,
    terminal_teardown_hold::TerminalTeardownHold,
    terminal_tagged_root_records::{TagReturn,TaggedRecords},
};

/// The renderer's actual ordinary event ledger is escrowed for the entire
/// forward / held / return lifetime. Cleanup does not get this authority.
struct ExclusiveRootStartedQueue<'ledger,'card,'guard,C:Device> {
    escrow:crate::native_output_dispatch::TerminalDrmQueueEscrow<'ledger,'card,C>,
    guard:&'guard mut dyn FnMut()->Result<(),String>,
    reader:NonZeroU64,
}

struct TerminalBackend<'a,'ledger,'card,'guard,C:Device> {
    card:&'card C,
    baseline:&'a TerminalFbOnlyBaseline,
    hold:&'a TerminalTeardownHold,
    queue:ExclusiveRootStartedQueue<'ledger,'card,'guard,C>,
    deadline:Instant,
    expected:[OwnedFlipRoute;2],
    returning:bool,
}

impl<C:Device> TerminalBackend<'_,'_,'_,'_,C> {
    fn live(&mut self)->Option<NonZeroU64> {
        use rustix::fs::{fcntl_getfl,OFlags};
        let fd=self.card.as_fd();
        (Instant::now()<self.deadline &&
          std::ptr::eq(self.queue.escrow.same_card(),self.card) &&
          fcntl_getfl(fd).ok()?.contains(OFlags::NONBLOCK) &&
          (self.queue.guard)().is_ok() &&
          crate::native_drm_master::verify_drm_master(fd).is_ok())
            .then_some(self.queue.reader)
    }
}

fn contain_then_submit<T>(hold:&TerminalTeardownHold,op:impl FnOnce()->T)->T {
    hold.contain_before_possible_submit();
    op()
}

impl<C:Device> PairBackend for TerminalBackend<'_,'_,'_,'_,C> {
    fn exclusive_generation(&mut self)->Option<NonZeroU64> {self.live()}
    fn now(&mut self)->Instant {Instant::now()}
    fn submit(&mut self,cookie:NonZeroU64,routes:[OwnedFlipRoute;2])->Result<(),()> {
        if routes!=self.expected || self.live().is_none() ||
            !matches!(self.baseline.matches_terminal_phase(self.card,self.returning),Ok(true)) {
            return Err(());
        }
        let fd=self.card.as_fd();
        let rows=if self.returning {&self.baseline.alternate_to_boot} else {&self.baseline.boot_to_alternate};
        rows.submit_linux(fd,SubmitKind::TestOnly).map_err(|_|())?;
        if self.live().is_none() ||
            !matches!(self.baseline.matches_terminal_phase(self.card,self.returning),Ok(true)) ||
            self.quiet()!=Ok(true) || self.live().is_none() {return Err(());}
        // Any actual submit outcome is terminal until a separately
        // authorized and verified paired return exists. Even success keeps
        // both layers closed.
        contain_then_submit(self.hold,||
            rows.submit_linux(fd,SubmitKind::Present(cookie)).map_err(|_|()))
    }

    fn read_batch(&mut self,deadline:Instant,storage:&mut [u8;64])->Result<usize,()> {
        let card=self.card;
        let fd=card.as_fd();
        let raw=fd.as_raw_fd();
        let generation=self.queue.reader;
        if deadline!=self.deadline {return Err(());}
        let mut reader=LinuxReader::new(|observed:std::os::fd::BorrowedFd<'_>|{
            if observed.as_raw_fd()!=raw {return None;}
            self.live()
        });
        reader.read_batch(fd,generation,deadline,storage).map_err(|_|())
    }
    fn quiet(&mut self)->Result<bool,()> {
        let card=self.card;
        let fd=card.as_fd();
        let raw=fd.as_raw_fd();
        let generation=self.queue.reader;
        let deadline=self.deadline;
        let mut reader=LinuxReader::new(|observed:std::os::fd::BorrowedFd<'_>|{
            if observed.as_raw_fd()!=raw {return None;}
            self.live()
        });
        reader.quiet(fd,generation,deadline).map_err(|_|())
    }
    fn verify_readback(&mut self,routes:[OwnedFlipRoute;2])->Result<bool,()> {
        if routes!=self.expected || self.live().is_none() {return Err(());}
        let exact=self.baseline.matches_terminal_phase(self.card,!self.returning).map_err(|_|())?;
        Ok(exact && self.live().is_some())
    }
}

/// Only emitted by a complete genuine forward. Owns the sole-reader permit
/// while the bridge continues pumping the same seat; neither token nor buffer
/// cohort can be substituted by a later unrelated fixture/connector.
struct HeldExactAlternate<'a,'ledger,'card,'guard,C:Device> {
    backend:TerminalBackend<'a,'ledger,'card,'guard,C>,
    observed:TaggedPairReceipt,
    absolute_deadline:Instant,
    submitted_after:Instant,
}

/// Sealed fresh hardware-held lock frame. Activation requires taking it
/// from the original held worker in the future private fixture path; the
/// stock tagged terminal path never uses it to authorize a session lock.
#[allow(dead_code)]
pub(crate) struct InstalledHeldBlack {
    request:Instant,
    deadline:Instant,
    reader:NonZeroU64,
    cookie:NonZeroU64,
}
impl InstalledHeldBlack {
    pub(crate) fn request(&self)->Instant{self.request}
    pub(crate) fn deadline(&self)->Instant{self.deadline}
    pub(crate) fn scope(&self)->(NonZeroU64,NonZeroU64){(self.reader,self.cookie)}
}
impl<C:Device> HeldExactAlternate<'_,'_,'_,'_,C> {
    #[allow(dead_code)]
    fn prove_installed_opaque_lock(&mut self,request:Instant)
        ->Result<InstalledHeldBlack,PairError>{
        let now=Instant::now();
        let deadline=request.checked_add(std::time::Duration::from_secs(8))
            .ok_or(PairError::Deadline)?.min(self.absolute_deadline);
        if request>self.submitted_after || self.submitted_after>=now || now>=deadline ||
            self.backend.live()!=Some(self.observed.reader_generation) {
            return Err(PairError::Deadline);
        }
        if !matches!(self.backend.baseline.matches_terminal_phase(self.backend.card,true),Ok(true)) ||
            self.backend.live()!=Some(self.observed.reader_generation) || Instant::now()>=deadline {
            return Err(PairError::Readback);
        }
        Ok(InstalledHeldBlack{request,deadline,reader:self.observed.reader_generation,cookie:self.observed.submission})
    }
}

/// No constructor outside the exact held scanout method below. This is
/// scoped optical keyboard geometry/authority, not PAM or release.
pub(crate) struct CurrentKeyboardWitness {
    reader:NonZeroU64,
    cookie:NonZeroU64,
    not_after:Instant,
}
impl CurrentKeyboardWitness {
    pub(crate) fn scope(self)->(NonZeroU64,NonZeroU64,Instant){
        (self.reader,self.cookie,self.not_after)
    }
}
impl<C:Device> HeldExactAlternate<'_,'_,'_,'_,C> {
    fn bind_protected_keyboard_once(&mut self,root:&TaggedRecords,request:Instant,
        consumed_nonce:&str,wire:&mut crate::terminal_installed_lock_protocol::ProcessLocalWire,
        spent:&mut bool)->Result<CurrentKeyboardWitness,Box<dyn std::error::Error>>{
        if std::mem::replace(spent,true) {
            return Err("protected keyboard source witness is single-use".into());
        }
        root.check_protected_keyboard_denial()?;
        let proof=self.prove_installed_opaque_lock(request)
            .map_err(|e|format!("protected keyboard lost fresh held black: {e:?}"))?;
        let (reader,cookie)=proof.scope();
        if root.read_current_optical_witness(reader,cookie)?.as_deref()!=Some(consumed_nonce){
            return Err("protected keyboard lost exact consumed root optical witness".into());
        }
        wire.verify_still_locked()?;
        if Instant::now()>=proof.deadline() {
            return Err("protected keyboard witness expired at transfer".into());
        }
        Ok(CurrentKeyboardWitness{reader,cookie,not_after:proof.deadline()})
    }
}

/// A later trusted root audit must bind startup's immutable scope and the
/// actual observed forward cookie. No runtime constructor in this patch.

struct ExactReturnToWorkerBoot<'a,'ledger,'card,'guard,C:Device> {
    backend:TerminalBackend<'a,'ledger,'card,'guard,C>,
    forward:TaggedPairReceipt,
    returned:TaggedPairReceipt,
    // These are receipts about the *worker's* old black pair only. A
    // separate owner must prove inner and outer console teardown. No latch
    // is cleared and no implicit restoration or fresh login is permitted.
}

fn attempt_forward<'a,'ledger,'card,'guard,C:Device>(
    ledger:&'ledger mut crate::native_output_dispatch::NativeMultiOutputFlips<'card,C>,
    baseline:&'a TerminalFbOnlyBaseline,hold:&'a TerminalTeardownHold,
    guard:&'guard mut dyn FnMut()->Result<(),String>,records:&TaggedRecords)
    ->Result<HeldExactAlternate<'a,'ledger,'card,'guard,C>,PairError> {
    let start=records.read_start().map_err(|_|PairError::Reader)?.ok_or(PairError::Reader)?;
    let expected=baseline.terminal_flip_routes().ok_or(PairError::Foreign)?;
    if Instant::now()>=start.deadline {return Err(PairError::Deadline);}
    let escrow=ledger.surrender_for_terminal_queue(&mut *guard).map_err(|_|PairError::Reader)?;
    let card=escrow.same_card();
    let queue=ExclusiveRootStartedQueue{escrow,guard,reader:start.reader};
    let mut backend=TerminalBackend{card,baseline,hold,queue,deadline:start.deadline,expected,returning:false};
    let submitted_after=Instant::now();
    let observed=PinnedPair::new(()).execute(&mut backend,start.reader,start.cookie,expected,start.deadline)?;
    Ok(HeldExactAlternate{backend,observed,absolute_deadline:start.deadline,submitted_after})
}

fn checked_reverse(authorization:&TagReturn,forward:&TaggedPairReceipt,now:Instant,
    absolute_deadline:Instant,routes:[OwnedFlipRoute;2])->Result<[OwnedFlipRoute;2],PairError> {
    if authorization.forward!=forward.submission ||
        authorization.reader!=forward.reader_generation ||
        authorization.cookie==forward.submission {
        return Err(PairError::Foreign);
    }
    if authorization.deadline>absolute_deadline || now>=authorization.deadline {
        return Err(PairError::Deadline);
    }
    Ok(routes.map(|route|OwnedFlipRoute{crtc:route.crtc,before:route.to,to:route.before}))
}

impl<'a,'ledger,'card,'guard,C:Device> HeldExactAlternate<'a,'ledger,'card,'guard,C> {
    fn attempt_return(mut self,records:&TaggedRecords)->Result<ExactReturnToWorkerBoot<'a,'ledger,'card,'guard,C>,PairError> {
        let authorization=records.read_return(self.observed.reader_generation,self.observed.submission)
            .map_err(|_|PairError::Reader)?.ok_or(PairError::Reader)?;
        let routes=checked_reverse(&authorization,&self.observed,Instant::now(),
            self.absolute_deadline,self.backend.expected)?;
        self.backend.returning=true;
        self.backend.expected=routes;
        self.backend.deadline=authorization.deadline;
        let returned=PinnedPair::new(()).execute(&mut self.backend,authorization.reader,
            authorization.cookie,routes,authorization.deadline)?;
        Ok(ExactReturnToWorkerBoot{backend:self.backend,forward:self.observed,returned})
    }
}

/// Sealed completion of *real* inner bootstrap rollback, not Labwc.
pub(crate) struct RestoredTerminalInner(Instant,NonZeroU64);
impl RestoredTerminalInner {
    pub(crate) fn absolute_deadline(&self)->Instant { self.0 }
    pub(crate) fn generation(&self)->NonZeroU64 { self.1 }
}

impl ExactReturnToWorkerBoot<'_,'_,'_,'_,smithay::backend::drm::DrmDeviceFd> {
    fn restore_inner_console(mut self,root:&TaggedRecords,
        inner:&crate::native_atomic_output_test::QemuPairedModeBaseline)
        ->Result<(),Box<dyn std::error::Error>> {
        let reader=self.returned.reader_generation;
        let forward=self.forward.submission;
        let returned=self.returned.submission;
        if !root.read_retirement(reader,forward,returned)? || self.backend.live()!=Some(reader) {
            return Err("terminal historical console restore requires separate live root retirement".into());
        }
        let card=self.backend.card;
        let baseline=self.backend.baseline;
        // Exact returned boot pair is rechecked in the real blocking
        // FB-only inner restore while the ordinary event ledger is escrowed.
        inner.restore_terminal_worker_boot(card,baseline,||{
            if self.backend.live()!=Some(reader) || !root.read_retirement(reader,forward,returned)? {
                return Err("terminal retirement lease or phase lost".into());
            }
            Ok(())
        })?;
        self.backend.hold.note_verified_inner(RestoredTerminalInner(self.backend.deadline,reader))?;
        Ok(())
    }
}

pub(crate) fn drive_parked_tagged(
    ledger:&mut crate::native_output_dispatch::NativeMultiOutputFlips<'_,smithay::backend::drm::DrmDeviceFd>,
    baseline:&TerminalFbOnlyBaseline,hold:&TerminalTeardownHold,
    guard:&mut dyn FnMut()->Result<(),String>,root:&TaggedRecords,
    keyboard:&mut crate::terminal_protected_keyboard::TerminalProtectedKms,
    console:&crate::native_atomic_output_test::QemuPairedModeBaseline,
)->Result<(),Box<dyn std::error::Error>> {
    use std::{io::Write,time::Duration};
    let (session,pid)=root.process_identity();
    let protected_denial=root.protected_keyboard_denial_selected()?;
    let mut wire=if root.private_wire_scope() {
        Some(crate::terminal_installed_lock_protocol::ProcessLocalWire::open(root)?)
    } else {None};
    // Root may prepare its start authority while the fixture gets its exact
    // real lock request. The hardware commit still comes strictly after it.
    let wire_request=wire.as_mut().map(|w|w.request(&mut *guard)).transpose()?;
    loop {
        guard()?;
        if root.read_start()?.is_some() {break;}
        if Instant::now()>=root.deadline() {return Err("tagged root start deadline".into());}
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut held=attempt_forward(ledger,baseline,hold,guard,root)
        .map_err(|e|format!("terminal actual forward refused: {e:?}"))?;
    let reader=held.observed.reader_generation;
    let forward=held.observed.submission;
    if let Some(mut wire)=wire {
        let request=wire_request.ok_or("private lock wire had no exact request")?;
        wire.ack(held.prove_installed_opaque_lock(request).map_err(|e|format!("no fresh real held-black proof: {e:?}"))?)?;
        println!("MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LOCKED={session} pid={pid} reader={reader:016x} cookie={forward:016x}");
        std::io::stdout().flush()?;
        // Negative/hold-only profile, not a successful ordinary login. Root
        // must never issue an operation return or permission to expose the
        // console. Disposable host termination is the only finish path.
        let wire_ack_at=Instant::now();
        let mut verified_hold=false;
        let mut consumed_optical=None;
        let mut keyboard_spent=false;
        let mut auth_started=false;
        let mut auth_rejected=false;
        while held.backend.live()==Some(reader) {
            root.check_wire_held()?;
            wire.verify_still_locked()?;
            if !matches!(held.backend.baseline.matches_terminal_phase(held.backend.card,true),Ok(true)) {
                return Err("private wire no longer has the actual original held-black pair".into());
            }
            if !verified_hold && wire_ack_at.elapsed()>=Duration::from_millis(750) {
                println!("MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_LIVE_BLACK_HELD=true");
                std::io::stdout().flush()?;
                verified_hold=true;
            }
            if root.waits_for_optical_witness() {
                let current=root.read_current_optical_witness(reader,forward)?;
                match (&consumed_optical,current) {
                    (None,Some(nonce)) if verified_hold => {
                        // This second actual current KMS proof is strictly
                        // after the exact authenticated root record read.
                        let proof=held.prove_installed_opaque_lock(request)
                            .map_err(|e|format!("optics witness lost held black: {e:?}"))?;
                        if proof.scope()!=(reader,forward) {
                            return Err("optics witness does not match actual held black".into());
                        }
                        wire.verify_still_locked()?;
                        if root.read_current_optical_witness(reader,forward)?.as_deref()!=Some(&nonce) ||
                            Instant::now()>=proof.deadline() {
                            return Err("optics witness changed or expired during current scanout verification".into());
                        }
                        println!("MELANIA_NATIVE_QEMU_GREETD_PRIVATE_WIRE_OPTICAL_WITNESS_CONSUMED={session} pid={pid} reader={reader:016x} cookie={forward:016x} nonce={nonce}");
                        std::io::stdout().flush()?;
                        if protected_denial {
                            let witness=held.bind_protected_keyboard_once(root,request,&nonce,&mut wire,&mut keyboard_spent)?;
                            keyboard.announce(witness)?;
                        }
                        consumed_optical=Some(nonce);
                    },
                    (None,Some(_))=>return Err("optics witness before independent held interval".into()),
                    (Some(expected),Some(ref actual)) if expected==actual=>{},
                    (None,None)=>{},
                    _=>return Err("private optical witness changed or disappeared after consumption".into()),
                }
            }
            if protected_denial && !auth_rejected && consumed_optical.is_some() {
                let proof=held.prove_installed_opaque_lock(request)
                    .map_err(|e|format!("protected negative auth lost actual held black: {e:?}"))?;
                if !auth_started {
                    if let Some(canary)=keyboard.take_scoped(&proof)? {
                        root.check_protected_keyboard_denial()?;
                        if !keyboard.source_still_live() {
                            return Err("protected keyboard source lost before scoped PAM".into());
                        }
                        wire.submit_protected_canary(&proof,canary)?;
                        auth_started=true;
                    }
                } else {
                    use crate::terminal_installed_lock_protocol::InstalledAuthOutcome;
                    if !keyboard.source_still_live() {
                        return Err("protected keyboard source revoked during PAM".into());
                    }
                    match wire.poll_protected_canary(proof) {
                        InstalledAuthOutcome::Waiting=>{},
                        InstalledAuthOutcome::WrongPassword if keyboard.source_still_live()=>{
                            auth_rejected=true;
                            println!("MELANIA_NATIVE_QEMU_GREETD_PROTECTED_PAM_WRONG_PASSWORD_HELD={session} pid={pid} reader={reader:016x} cookie={forward:016x}");
                            std::io::stdout().flush()?;
                        },
                        _=>return Err("protected denial fixture did not receive exact PAM_AUTH_ERR".into()),
                    }
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return Err("private wire lock held until disposable external termination".into());
    }
    println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_FORWARD_CRTCS={:x} {:x}",
        held.observed.events[0].crtc,held.observed.events[1].crtc);
    println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_FORWARD_HELD={session} pid={pid} reader={reader:016x} cookie={forward:016x}");
    std::io::stdout().flush()?;
    loop {
        if held.backend.live()!=Some(reader) {return Err("lost exact tagged alternate lease".into());}
        if root.read_return(reader,forward)?.is_some() {break;}
        std::thread::sleep(Duration::from_millis(5));
    }
    let mut boot=held.attempt_return(root).map_err(|e|format!("terminal actual return refused: {e:?}"))?;
    let returned=boot.returned.submission;
    println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURN_CRTCS={:x} {:x}",
        boot.returned.events[0].crtc,boot.returned.events[1].crtc);
    println!("MELANIA_NATIVE_QEMU_GREETD_TAGGED_RETURNED_BOOT={session} pid={pid} reader={reader:016x} forward={forward:016x} returned={returned:016x}");
    std::io::stdout().flush()?;
    loop {
        if boot.backend.live()!=Some(reader) {return Err("lost exact tagged returned-boot lease".into());}
        if root.read_retirement(reader,forward,returned)? {break;}
        std::thread::sleep(Duration::from_millis(5));
    }
    boot.restore_inner_console(root,console)
}

#[cfg(test)]
#[test]
fn actual_forward_boundary_contains_before_syscall_and_never_relaxes_on_either_result() {
    for syscall in [Ok(()),Err(())] {
        let hold=TerminalTeardownHold::before_tagged();
        assert_eq!(TerminalTeardownHold::require_cleanup_allowed(Some(&hold)),Ok(()));
        assert_eq!(contain_then_submit(&hold,||{
            assert!(TerminalTeardownHold::require_cleanup_allowed(Some(&hold)).is_err());
            syscall
        }),syscall);
        assert!(TerminalTeardownHold::require_cleanup_allowed(Some(&hold)).is_err());
    }
    let hold=TerminalTeardownHold::before_tagged();
    assert!(std::panic::catch_unwind(std::panic::AssertUnwindSafe(||{
        contain_then_submit(&hold,||panic!("mock submit unwind"));
    })).is_err());
    assert!(TerminalTeardownHold::require_cleanup_allowed(Some(&hold)).is_err());
}

#[cfg(test)]
#[test]
fn reverse_permit_refuses_wrong_scope_duplicate_cookie_and_time() {
    use crate::tagged_drm_pair::Flip;
    let id=|n|NonZeroU64::new(n).unwrap();
    let raw=|n|std::num::NonZeroU32::new(n).unwrap();
    let now=Instant::now();
    let deadline=now+std::time::Duration::from_secs(2);
    let forward=TaggedPairReceipt{submission:id(2),reader_generation:id(4),
        events:[Flip{crtc:raw(1),sequence:7},Flip{crtc:raw(2),sequence:9}]};
    let routes=[OwnedFlipRoute{crtc:raw(1),before:raw(10),to:raw(14)},
        OwnedFlipRoute{crtc:raw(2),before:raw(20),to:raw(24)}];
    let mut permit=TagReturn{forward:id(2),reader:id(4),cookie:id(8),deadline};
    assert_eq!(checked_reverse(&permit,&forward,now,deadline,routes).unwrap(),
        routes.map(|r|OwnedFlipRoute{crtc:r.crtc,before:r.to,to:r.before}));
    permit.cookie=forward.submission;
    assert_eq!(checked_reverse(&permit,&forward,now,deadline,routes),Err(PairError::Foreign));
    permit.cookie=id(8); permit.reader=id(5);
    assert_eq!(checked_reverse(&permit,&forward,now,deadline,routes),Err(PairError::Foreign));
    permit.reader=id(4);permit.forward=id(3);
    assert_eq!(checked_reverse(&permit,&forward,now,deadline,routes),Err(PairError::Foreign));
    permit.forward=forward.submission;
    assert_eq!(checked_reverse(&permit,&forward,deadline,deadline,routes),Err(PairError::Deadline));
    assert_eq!(checked_reverse(&permit,&forward,now,now,routes),Err(PairError::Deadline));
}
