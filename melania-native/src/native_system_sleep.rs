//! Separate Linux system-sleep evidence from VT activity, and gate stale
//! session work through a fresh seat/DRM lease and protected presentation.
//! This is an admission model and read-only clock probe, not a sleep trigger,
//! logind inhibitor, real renderer recovery or authenticated lock implementation.

use crate::native_presentation_guard::{NativePresentationGuard,PresentationToken,fresh_generation};
use crate::native_wake_auth::{Receipt,WakeAuthSupervisor,WakeScope};
use crate::native_wake_auth::replay::{Presentation,ReplayError,ReplayGate,ReplayTicket,Route};
use crate::retained_gpu_layout::{ConfirmedShmRecovery,ConfirmedShmReplay,RetainedGpuLayout};
use std::{collections::BTreeSet,num::NonZeroU64,sync::atomic::AtomicU64};

static NEXT_WAKE_LOCK:AtomicU64=AtomicU64::new(1);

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

/// A single target supplied to the isolated, protected-only QEMU presenter.
/// Neither a raw connector nor an old lease can stand in for it.
pub struct QemuProtectedWakeTarget {
    epoch: SleepEpoch,
    lease: PresentationToken,
    output: u32,
    replay_crtc: Option<u32>,
}

impl QemuProtectedWakeTarget {
    pub(crate) fn connector(&self)->u32 {self.output}

    /// Only the KMS-side verified receipt may consume this. Never use as
    /// a way to issue an authentication-capable or normal presentation token.
    pub(crate) fn complete_verified(
        self,gate:&mut SystemSleepGate,observed_connector:u32,observed_crtc:u32,
    )->Result<bool,SleepGateError> {
        if self.output!=observed_connector {return Err(SleepGateError::UnexpectedOutput);}
        if gate.epoch!=self.epoch {return Err(SleepGateError::StaleEpoch);}
        match (&gate.phase,self.replay_crtc,self.lease.normal_generation()) {
            (Phase::NeedCoverage{layout:None,..},None,None)=>{},
            (Phase::NeedCoverage{layout:Some(layout),..},Some(crtc),Some(_))
                if crtc==observed_crtc && layout.routes.len()==1 &&
                    layout.routes[0].connector.get()==observed_connector &&
                    layout.routes[0].crtc.get()==observed_crtc=>{},
            _=>return Err(SleepGateError::WrongPhase),
        }
        gate.confirmed_protected_output(self.epoch,self.lease,observed_connector)
    }
}

/// Binds opaque wake route tokens to a full, independently read KMS
/// cohort. Construct only after proving the new DRM lease and the isolated
/// secondary activation. Unlike a resolution hash, this retains the exact
/// kernel mode, encoder, CRTC and FB-relative viewport for both heads.
pub(crate) struct QemuDualWakeKmsCohort<M> {
    baseline:crate::native_output_topology::NativeOutputTopology,
    timings:Vec<crate::native_output_topology::ActiveOutputTiming<M>>,
    topology:NonZeroU64,
    routes:[Route;2],
}

impl<M:PartialEq> QemuDualWakeKmsCohort<M> {
    pub(crate) fn pin(
        baseline:crate::native_output_topology::NativeOutputTopology,
        timings:Vec<crate::native_output_topology::ActiveOutputTiming<M>>,
    )->Result<Self,SleepGateError> {
        use crate::native_output_topology::verify_unchanged_scanout_epoch;
        static NEXT_KMS_COHORT_TOKEN:AtomicU64=AtomicU64::new(1);
        let [first,second]=baseline.active.as_slice() else {return Err(SleepGateError::InvalidOutputs);};
        verify_unchanged_scanout_epoch(&baseline,&timings,&baseline,&timings)
            .map_err(|_|SleepGateError::InvalidOutputs)?;
        let token=||fresh_generation(&NEXT_KMS_COHORT_TOKEN).ok_or(SleepGateError::GenerationExhausted);
        let route=|r:&crate::native_output_topology::ActiveOutputRoute|->Result<Route,SleepGateError>{
            Ok(Route{
                connector:std::num::NonZeroU32::new(r.connector.into()).ok_or(SleepGateError::InvalidOutputs)?,
                crtc:std::num::NonZeroU32::new(r.crtc.into()).ok_or(SleepGateError::InvalidOutputs)?,
                mode:token()?,
            })
        };
        let routes=[route(first)?,route(second)?];
        Ok(Self{baseline,timings,topology:token()?,routes})
    }

    pub(crate) fn admission(&self)->(NonZeroU64,[Route;2]) {(self.topology,self.routes)}

    /// Compare a new stable DRM read after both flips. The only approved
    /// differences from the pinned cohort are two exactly identified, new
    /// framebuffer IDs; a substituted head, timing or viewport fails closed.
    pub(crate) fn verify_fronts(
        &self,
        observed:&crate::native_output_topology::NativeOutputTopology,
        timings:&[crate::native_output_topology::ActiveOutputTiming<M>],
        receipts:[crate::native_output_dispatch::MultiOutputFlipReceipt;2],
        frame:NonZeroU64,
    )->Result<[Route;2],SleepGateError> {
        use crate::native_output_topology::verify_unchanged_scanout_epoch;
        let mut expected=self.baseline.clone();
        if receipts[0].connector==receipts[1].connector ||
            receipts[0].framebuffer==receipts[1].framebuffer {
            return Err(SleepGateError::UnexpectedOutput);
        }
        for receipt in receipts {
            if receipt.generation!=frame.get() ||
                self.baseline.active.iter().any(|r|r.original_fb==receipt.framebuffer) {
                return Err(SleepGateError::UnexpectedOutput);
            }
            let route=expected.active.iter_mut().find(|r|r.connector==receipt.connector && r.crtc==receipt.crtc)
                .ok_or(SleepGateError::UnexpectedOutput)?;
            route.original_fb=receipt.framebuffer;
        }
        verify_unchanged_scanout_epoch(&expected,&self.timings,observed,timings)
            .map_err(|_|SleepGateError::UnexpectedOutput)?;
        Ok(self.routes)
    }
}

/// One-shot admission for a future two-output QEMU protected presenter.
/// Both entries must come from verified KMS black scanouts, not Wayland
/// releases or a framebuffer on loan from the previous lease.
pub(crate) struct QemuDualProtectedWakeTarget {
    epoch: SleepEpoch,
    lease: PresentationToken,
    topology: NonZeroU64,
    routes: [Route;2],
}

/// Handoff from the isolated renderer to the wake gate. Unlike the
/// boot proof, it owns a one-shot target scoped to a fresh sleep lease.
/// An error poisons the whole attempt, even if later frames look valid.
pub(crate) struct QemuDualWakeCoverage {
    target:QemuDualProtectedWakeTarget,
    proofs:crate::native_protected_scanout::ProtectedScanoutSet,
    failed:bool,
}

impl QemuDualWakeCoverage {
    /// After opaque-black pixel verification on the same live lease. The
    /// caller derives the observed route from its verified KMS topology.
    pub(crate) fn stage(&mut self,route:Route,framebuffer:u32)->Result<(),SleepGateError> {
        if self.failed || !self.target.routes.contains(&route) ||
            self.proofs.stage(route.connector.get(),route.crtc.get(),framebuffer).is_err() {
            self.failed=true;
            return Err(SleepGateError::UnexpectedOutput);
        }
        Ok(())
    }

    /// Accept only the renderer's live KMS readback, not a Wayland ACK.
    pub(crate) fn record(&mut self,receipt:crate::native_output_dispatch::MultiOutputFlipReceipt)
        ->Result<(),SleepGateError>
    {
        if self.failed || self.proofs.record(receipt).is_err() {
            self.failed=true;
            return Err(SleepGateError::UnexpectedOutput);
        }
        Ok(())
    }

    pub(crate) fn confirm(
        self,gate:&mut SystemSleepGate,guard:&NativePresentationGuard,seat_active:bool,
        live_topology:NonZeroU64,live_routes:[Route;2],
    )->Result<(),SleepGateError> {
        if self.failed || self.proofs.finish().is_err() {
            return Err(SleepGateError::UnexpectedOutput);
        }
        self.target.complete_verified(gate,guard,seat_active,live_topology,live_routes)
    }
}

impl QemuDualProtectedWakeTarget {
    pub(crate) fn begin_black_coverage(self,frame:NonZeroU64)
        ->Result<QemuDualWakeCoverage,SleepGateError>
    {
        let routes=self.routes.map(|route|(route.connector.get(),route.crtc.get()));
        let proofs=crate::native_protected_scanout::ProtectedScanoutSet::new(frame.get(),routes)
            .map_err(|_|SleepGateError::UnexpectedOutput)?;
        Ok(QemuDualWakeCoverage{target:self,proofs,failed:false})
    }

    /// Validate the complete output set before updating coverage: a partial,
    /// duplicate or substituted readback may not advance authentication.
    fn complete_verified(
        self,gate:&mut SystemSleepGate,guard:&NativePresentationGuard,seat_active:bool,
        topology:NonZeroU64,observed:[Route;2],
    )->Result<(),SleepGateError> {
        if gate.epoch!=self.epoch {return Err(SleepGateError::StaleEpoch);}
        if self.topology!=topology || !guard.accepts(self.lease,seat_active) {
            return Err(SleepGateError::StaleLease);
        }
        let Phase::NeedCoverage{lease,pending,layout:Some(layout)}=&gate.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        if *lease!=self.lease || layout.generation!=topology {
            return Err(SleepGateError::StaleLease);
        }
        if layout.routes.as_slice()!=self.routes.as_slice() || pending.len()!=2 ||
            !self.routes.iter().all(|route|pending.contains(&route.connector.get())) {
            return Err(SleepGateError::WrongPhase);
        }
        if !self.routes.iter().all(|route|observed.contains(route)) {
            return Err(SleepGateError::UnexpectedOutput);
        }
        // The entire set was checked above, so no failure can leave one of
        // these outputs counted while the other one is missing.
        gate.phase=Phase::Locked{lease:self.lease,layout:Some(WakeLayout{
            generation:layout.generation,lock:layout.lock,routes:layout.routes.clone(),
        })};
        Ok(())
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum SleepGateError {
    WrongPhase,
    StaleEpoch,
    StaleLease,
    InvalidOutputs,
    UnexpectedOutput,
    GenerationExhausted,
    StaleRetainedScene,
    SceneNotDispatched,
    Replay(ReplayError),
}

#[derive(Debug)]
struct WakeLayout {
    generation:NonZeroU64,
    lock:NonZeroU64,
    routes:Vec<Route>,
}

#[derive(Debug)]
enum Phase {
    Awake,
    Preparing{old:PresentationToken,before:Option<SleepClockSample>},
    NeedLease{old:PresentationToken},
    NeedCoverage{lease:PresentationToken,pending:BTreeSet<u32>,layout:Option<WakeLayout>},
    Locked{lease:PresentationToken,layout:Option<WakeLayout>},
    Replaying{lease:PresentationToken,scope:WakeScope,replay:ReplayGate,
        retained:Option<ConfirmedShmReplay>},
    Replayed{lease:PresentationToken,topology:NonZeroU64},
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
            Phase::Locked{lease,..}|Phase::Replaying{lease,..}|Phase::Replayed{lease,..} if old==lease=>{},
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
        self.phase=Phase::NeedCoverage{lease,pending,layout:None};
        Ok(())
    }

    /// Bind an authentication-capable wake to one backend topology.
    /// The black-only QEMU probe intentionally calls the other admission
    /// path and cannot later be upgraded to a normal-scene lease.
    pub fn fresh_replay_lease(
        &mut self,epoch:SleepEpoch,guard:&NativePresentationGuard,seat_active:bool,
        topology:NonZeroU64,routes:&[Route],
    )->Result<(),SleepGateError> {
        if routes.is_empty() || routes.len()>crate::output_layout::MAX_LAYOUT_OUTPUTS ||
            routes.iter().map(|r|r.crtc).collect::<BTreeSet<_>>().len()!=routes.len() {
            return Err(SleepGateError::InvalidOutputs);
        }
        let lease=guard.ticket(seat_active)
            .filter(|t|t.normal_generation().is_some()).ok_or(SleepGateError::StaleLease)?;
        let lock=fresh_generation(&NEXT_WAKE_LOCK).ok_or(SleepGateError::GenerationExhausted)?;
        let connectors=routes.iter().map(|r|r.connector.get()).collect::<Vec<_>>();
        self.fresh_lease(epoch,guard,seat_active,&connectors)?;
        let Phase::NeedCoverage{lease:expected,layout,..}=&mut self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        if *expected!=lease {return Err(SleepGateError::StaleLease);}
        *layout=Some(WakeLayout{generation:topology,lock,routes:routes.to_vec()});
        Ok(())
    }

    /// One-shot QEMU wake probe. This target can be handed to the protected
    /// presenter only; it cannot re-arm normal Wayland admission.
    pub fn qemu_fresh_protected_lease(
        &mut self,epoch:SleepEpoch,revoked:&NativePresentationGuard,seat_active:bool,output:u32,
    )->Result<QemuProtectedWakeTarget,SleepGateError> {
        let local=revoked.qemu_protected_successor(seat_active)
            .map_err(|_|SleepGateError::StaleLease)?;
        self.fresh_lease(epoch,&local,seat_active,&[output])?;
        let lease=local.ticket(seat_active).ok_or(SleepGateError::StaleLease)?;
        Ok(QemuProtectedWakeTarget{epoch,lease,output,replay_crtc:None})
    }

    /// A separate experiment may request normal-scene replay, but the
    /// new local lease still starts in NeedCoverage, never authenticated.
    pub(crate) fn qemu_fresh_authenticated_wake(
        &mut self,epoch:SleepEpoch,revoked:&NativePresentationGuard,seat_active:bool,
        topology:NonZeroU64,route:Route,
    )->Result<(NativePresentationGuard,QemuProtectedWakeTarget),SleepGateError> {
        let local=revoked.qemu_replay_successor(seat_active)
            .map_err(|_|SleepGateError::StaleLease)?;
        self.fresh_replay_lease(epoch,&local,seat_active,topology,&[route])?;
        let lease=local.ticket(seat_active).ok_or(SleepGateError::StaleLease)?;
        Ok((local,QemuProtectedWakeTarget{epoch,lease,output:route.connector.get(),
            replay_crtc:Some(route.crtc.get())}))
    }

    /// Stage a new isolated wake with two exact, distinct routes. This only
    /// creates a proof target; it neither touches KMS nor exposes input.
    pub(crate) fn qemu_fresh_authenticated_dual_wake(
        &mut self,epoch:SleepEpoch,revoked:&NativePresentationGuard,seat_active:bool,
        topology:NonZeroU64,routes:[Route;2],
    )->Result<(NativePresentationGuard,QemuDualProtectedWakeTarget),SleepGateError> {
        let local=revoked.qemu_replay_successor(seat_active)
            .map_err(|_|SleepGateError::StaleLease)?;
        self.fresh_replay_lease(epoch,&local,seat_active,topology,&routes)?;
        let lease=local.ticket(seat_active).ok_or(SleepGateError::StaleLease)?;
        Ok((local,QemuDualProtectedWakeTarget{epoch,lease,topology,routes}))
    }

    /// Accept only a trusted, protected KMS receipt on the fresh route.
    /// Each currently active output must be independently covered. This
    /// does not accept a generic page-flip signal or a client buffer ACK.
    fn confirmed_protected_output(
        &mut self,epoch:SleepEpoch,lease:PresentationToken,connector:u32,
    )->Result<bool,SleepGateError> {
        if self.epoch!=epoch {return Err(SleepGateError::StaleEpoch);}
        let Phase::NeedCoverage{lease:expected,pending,layout}=&mut self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        if *expected!=lease {return Err(SleepGateError::StaleLease);}
        if !pending.remove(&connector) {return Err(SleepGateError::UnexpectedOutput);}
        if pending.is_empty() {
            self.phase=Phase::Locked{lease,layout:layout.take()};
            return Ok(true);
        }
        Ok(false)
    }

    /// Only after all protected outputs are confirmed. The compositor must
    /// own the supervisor and pass its independently observed topology epoch.
    pub fn wake_auth_scope(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
    )->Result<WakeScope,SleepGateError> {
        let Phase::Locked{lease,layout:Some(layout)}=&self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        if !guard.accepts(*lease,seat_active) || layout.generation!=topology {
            self.fail_closed();
            return Err(SleepGateError::StaleLease);
        }
        Ok(WakeScope {
            sleep:NonZeroU64::new(self.epoch.0).ok_or(SleepGateError::StaleEpoch)?,
            lock:layout.lock,
            lease:lease.normal_generation().ok_or(SleepGateError::StaleLease)?,
            topology,
        })
    }

    /// Admit a specific pre-sleep SHM scene only after all heads are
    /// protected and the isolated supervisor has authenticated this wake.
    /// The caller still owns live Wayland role and topology verification.
    pub fn begin_confirmed_scene_replay(
        &mut self,supervisor:&mut WakeAuthSupervisor,receipt:Receipt,
        guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
        cache:&ConfirmedShmRecovery,live:&RetainedGpuLayout,scene:ConfirmedShmReplay,
    )->Result<(),SleepGateError> {
        let scope=self.wake_auth_scope(guard,seat_active,topology)?;
        if cache.validate_live_renderer_replay(live,&scene).is_err() {
            supervisor.revoke();
            self.fail_closed();
            return Err(SleepGateError::StaleRetainedScene);
        }
        self.authorize_replay(supervisor,receipt,scope,Some(scene))
    }

    fn authorize_replay(
        &mut self,supervisor:&mut WakeAuthSupervisor,receipt:Receipt,scope:WakeScope,
        retained:Option<ConfirmedShmReplay>,
    )->Result<(),SleepGateError> {
        let Phase::Locked{lease,layout:Some(layout)}=&self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        let replay=ReplayGate::begin(supervisor,receipt,scope,&layout.routes)
            .map_err(SleepGateError::Replay)?;
        self.phase=Phase::Replaying{lease:*lease,scope,replay,retained};
        Ok(())
    }

    #[cfg(test)]
    fn begin_authenticated_replay(
        &mut self,supervisor:&mut WakeAuthSupervisor,receipt:Receipt,
        guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
    )->Result<(),SleepGateError> {
        let scope=self.wake_auth_scope(guard,seat_active,topology)?;
        self.authorize_replay(supervisor,receipt,scope,None)
    }

    /// Relinquish this same immutable snapshot at most once. A pending
    /// protected wake or revoked/expired lease may not hand the renderer
    /// application pixels. Taking pixels is not an output or input ACK.
    pub fn take_confirmed_scene_for_renderer(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
        cache:&ConfirmedShmRecovery,live:&RetainedGpuLayout,
    )->Result<ConfirmedShmReplay,SleepGateError> {
        let (_,scope)=self.replay_current(guard,seat_active,topology)?;
        let Phase::Replaying{replay,retained,..}=&mut self.phase else {
            return Err(SleepGateError::WrongPhase);
        };
        replay.check_handoff_window(scope).map_err(SleepGateError::Replay)?;
        let scene=retained.take().ok_or(SleepGateError::WrongPhase)?;
        if cache.validate_live_renderer_replay(live,&scene).is_err() {
            self.fail_closed();
            return Err(SleepGateError::StaleRetainedScene);
        }
        Ok(scene)
    }

    fn replay_current(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
    )->Result<(PresentationToken,WakeScope),SleepGateError> {
        let Phase::Replaying{lease,scope,..}=&self.phase else {return Err(SleepGateError::WrongPhase);};
        if !guard.accepts(*lease,seat_active) || scope.topology!=topology {
            self.fail_closed();
            return Err(SleepGateError::StaleLease);
        }
        Ok((*lease,*scope))
    }

    /// Backend-only admission before submitting real normal-scene scanout.
    pub(crate) fn queue_replay_frame(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
        frame:Presentation,
    )->Result<ReplayTicket,SleepGateError> {
        let (_,scope)=self.replay_current(guard,seat_active,topology)?;
        let Phase::Replaying{replay,retained,..}=&mut self.phase else {return Err(SleepGateError::WrongPhase);};
        if retained.is_some() {return Err(SleepGateError::SceneNotDispatched);}
        replay.queue(scope,frame).map_err(SleepGateError::Replay)
    }

    /// Only a live DRM presenter can deliver evidence for normal input.
    pub(crate) fn confirm_replay_frame(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
        receipt:crate::native_wake_scanout::WakeScanoutReceipt<'_>,
    )->Result<bool,SleepGateError> {
        let (ticket,readback)=receipt.into_verified_parts();
        self.complete_verified_replay(guard,seat_active,topology,ticket,readback)
    }

    fn complete_verified_replay(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
        ticket:ReplayTicket,readback:Presentation,
    )->Result<bool,SleepGateError> {
        let (lease,scope)=self.replay_current(guard,seat_active,topology)?;
        let Phase::Replaying{replay,..}=&mut self.phase else {return Err(SleepGateError::WrongPhase);};
        let done=replay.confirm(scope,ticket,readback).map_err(SleepGateError::Replay)?;
        if done { self.phase=Phase::Replayed{lease,topology}; }
        Ok(done)
    }

    /// The separate Wayland admission path can use this only while the same
    /// active seat and backend topology are still current.
    pub fn permits_replayed_input(
        &mut self,guard:&NativePresentationGuard,seat_active:bool,topology:NonZeroU64,
    )->bool {
        let Phase::Replayed{lease,topology:expected}=&self.phase else {return false;};
        let permitted=guard.accepts(*lease,seat_active) && *expected==topology;
        if !permitted {self.fail_closed();}
        permitted
    }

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

    fn outputs()->[Route;2] {
        let route=|connector,crtc|Route{
            connector:std::num::NonZeroU32::new(connector).unwrap(),
            crtc:std::num::NonZeroU32::new(crtc).unwrap(),
            mode:NonZeroU64::MIN,
        };
        [route(19,81),route(45,82)]
    }

    fn presented(route:Route,fb:u32)->Presentation {
        Presentation{route,front:std::num::NonZeroU32::new(fb).unwrap(),flip:NonZeroU64::MIN}
    }

    fn protected_replay_fixture()->(SystemSleepGate,NativePresentationGuard,WakeScope) {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(old,None).unwrap();
        gate.resumed(epoch,None).unwrap();
        owner.revoke();
        owner.arm_fresh_lease(true).unwrap();
        let lease=owner.ticket(true).unwrap();
        let generation=NonZeroU64::MIN;
        gate.fresh_replay_lease(epoch,&owner,true,generation,&outputs()).unwrap();
        assert_eq!(gate.wake_auth_scope(&owner,true,generation),Err(SleepGateError::WrongPhase));
        assert_eq!(gate.confirmed_protected_output(epoch,lease,19),Ok(false));
        assert_eq!(gate.wake_auth_scope(&owner,true,generation),Err(SleepGateError::WrongPhase));
        assert_eq!(gate.confirmed_protected_output(epoch,lease,45),Ok(true));
        let scope=gate.wake_auth_scope(&owner,true,generation).unwrap();
        (gate,owner,scope)
    }

    fn backed_scene()->(ConfirmedShmRecovery,RetainedGpuLayout,ConfirmedShmReplay) {
        use smithay::{reexports::wayland_server::protocol::wl_shm,wayland::shm::BufferData};
        let mut layout=RetainedGpuLayout::default();
        let mut cache=ConfirmedShmRecovery::default();
        for id in [1u64,2] {
            layout.update_buffer(id,2,2).unwrap();
            let bytes=[id as u8;16];
            let source=crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap();
            cache.confirm_shm(id,&layout,source).unwrap();
        }
        let scene=cache.prepare_renderer_replay(&layout).unwrap();
        (cache,layout,scene)
    }

    #[test]
    fn exact_scene_can_be_handed_off_once_only_after_authentication() {
        let (mut gate,owner,scope)=protected_replay_fixture();
        let mut auth=WakeAuthSupervisor::default();
        let (cache,layout,scene)=backed_scene();
        assert!(matches!(gate.take_confirmed_scene_for_renderer(&owner,true,scope.topology,&cache,&layout),
            Err(SleepGateError::WrongPhase)));
        let receipt=crate::native_wake_auth::isolated_receipt_for_sleep_tests(&mut auth,scope);
        gate.begin_confirmed_scene_replay(&mut auth,receipt,&owner,true,scope.topology,&cache,&layout,scene).unwrap();
        let frame=presented(outputs()[0],90);
        assert!(matches!(gate.queue_replay_frame(&owner,true,scope.topology,frame),
            Err(SleepGateError::SceneNotDispatched)));
        let plan=gate.take_confirmed_scene_for_renderer(&owner,true,scope.topology,&cache,&layout).unwrap();
        cache.validate_live_renderer_replay(&layout,&plan).unwrap();
        assert!(matches!(gate.take_confirmed_scene_for_renderer(&owner,true,scope.topology,&cache,&layout),
            Err(SleepGateError::WrongPhase)));
        assert!(gate.queue_replay_frame(&owner,true,scope.topology,frame).is_ok());
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
    }

    #[test]
    fn changed_scene_after_authentication_never_reaches_renderer() {
        let (mut gate,owner,scope)=protected_replay_fixture();
        let mut auth=WakeAuthSupervisor::default();
        let (cache,mut layout,scene)=backed_scene();
        let receipt=crate::native_wake_auth::isolated_receipt_for_sleep_tests(&mut auth,scope);
        gate.begin_confirmed_scene_replay(&mut auth,receipt,&owner,true,scope.topology,&cache,&layout,scene).unwrap();
        layout.move_to(1,604,440).unwrap();
        assert!(matches!(gate.take_confirmed_scene_for_renderer(&owner,true,scope.topology,&cache,&layout),
            Err(SleepGateError::StaleRetainedScene)));
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
        assert!(matches!(gate.queue_replay_frame(&owner,true,scope.topology,presented(outputs()[0],90)),
            Err(SleepGateError::WrongPhase)));
    }

    #[test]
    fn protected_coverage_and_authentication_still_require_every_first_frame() {
        let (mut gate,mut owner,scope)=protected_replay_fixture();
        let mut auth=WakeAuthSupervisor::default();
        let receipt=crate::native_wake_auth::isolated_receipt_for_sleep_tests(&mut auth,scope);
        gate.begin_authenticated_replay(&mut auth,receipt,&owner,true,scope.topology).unwrap();
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
        let [a,b]=outputs();
        let frame=presented(a,90);
        let receipt=gate.queue_replay_frame(&owner,true,scope.topology,frame).unwrap();
        assert!(!gate.complete_verified_replay(&owner,true,scope.topology,receipt,frame).unwrap());
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
        let frame=presented(b,91);
        let receipt=gate.queue_replay_frame(&owner,true,scope.topology,frame).unwrap();
        assert!(gate.complete_verified_replay(&owner,true,scope.topology,receipt,frame).unwrap());
        assert!(!gate.allows_ordinary_input());
        assert!(gate.permits_replayed_input(&owner,true,scope.topology));
        owner.revoke();
        assert!(!gate.permits_replayed_input(&owner,false,scope.topology));
        owner.arm_fresh_lease(true).unwrap();
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
    }

    #[test]
    fn foreign_lease_and_changed_topology_cannot_start_authenticated_replay() {
        let (mut gate,owner,scope)=protected_replay_fixture();
        let (mut other,_)=leased();
        other.revoke();
        other.arm_fresh_lease(true).unwrap(); // same ordinal, different owner
        assert_eq!(gate.wake_auth_scope(&other,true,scope.topology),Err(SleepGateError::StaleLease));
        assert_eq!(gate.wake_auth_scope(&owner,true,scope.topology),Err(SleepGateError::WrongPhase));
        let (mut gate,owner,scope)=protected_replay_fixture();
        let mut auth=WakeAuthSupervisor::default();
        let receipt=crate::native_wake_auth::isolated_receipt_for_sleep_tests(&mut auth,scope);
        assert_eq!(gate.begin_authenticated_replay(&mut auth,receipt,&owner,true,NonZeroU64::new(2).unwrap()),
            Err(SleepGateError::StaleLease));
        assert!(!gate.permits_replayed_input(&owner,true,scope.topology));
    }

    #[test]
    fn black_only_probe_cannot_be_upgraded_to_authenticated_replay() {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(old,None).unwrap();
        gate.resumed(epoch,None).unwrap();
        owner.revoke();
        let protected=owner.qemu_protected_successor(true).unwrap();
        assert_eq!(gate.fresh_replay_lease(epoch,&protected,true,NonZeroU64::MIN,&outputs()),
            Err(SleepGateError::StaleLease));
        let target=gate.qemu_fresh_protected_lease(epoch,&owner,true,19).unwrap();
        assert_eq!(target.complete_verified(&mut gate,19,40),Ok(true));
        assert_eq!(gate.wake_auth_scope(&protected,true,NonZeroU64::MIN),Err(SleepGateError::WrongPhase));
        assert!(!gate.permits_replayed_input(&protected,true,NonZeroU64::MIN));
    }

    #[test]
    fn protected_target_rejects_foreign_connectors_and_other_wakes() {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(old,None).unwrap();
        gate.resumed(epoch,None).unwrap();
        owner.revoke();
        let target=gate.qemu_fresh_protected_lease(epoch,&owner,true,19).unwrap();
        assert_eq!(target.complete_verified(&mut gate,45,40),Err(SleepGateError::UnexpectedOutput));
        assert!(!gate.allows_ordinary_input());

        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(old,None).unwrap();
        gate.resumed(epoch,None).unwrap();
        owner.revoke();
        let target=gate.qemu_fresh_protected_lease(epoch,&owner,true,19).unwrap();
        let (mut other,other_old)=leased();
        let mut foreign=SystemSleepGate::default();
        let foreign_epoch=foreign.preparing(other_old,None).unwrap();
        foreign.resumed(foreign_epoch,None).unwrap();
        other.revoke();
        let real=foreign.qemu_fresh_protected_lease(foreign_epoch,&other,true,19).unwrap();
        assert_eq!(target.complete_verified(&mut foreign,19,40),Err(SleepGateError::StaleLease));
        assert_eq!(real.complete_verified(&mut foreign,19,40),Ok(true));
        assert!(!foreign.allows_ordinary_input());
    }

    #[test]
    fn normal_replay_scope_needs_bound_protected_crtc_and_keeps_old_guard_revoked() {
        let start=|| {
            let (mut owner,old)=leased();
            let mut gate=SystemSleepGate::default();
            let epoch=gate.preparing(old,None).unwrap();
            gate.resumed(epoch,None).unwrap();
            owner.revoke();
            (gate,owner,epoch)
        };
        let topology=NonZeroU64::MIN;
        let route=outputs()[0];
        let (mut gate,owner,epoch)=start();
        let (isolated,target)=gate.qemu_fresh_authenticated_wake(epoch,&owner,true,topology,route).unwrap();
        assert_eq!(target.complete_verified(&mut gate,19,82),Err(SleepGateError::WrongPhase));
        assert_eq!(gate.wake_auth_scope(&isolated,true,topology),Err(SleepGateError::WrongPhase));

        let (mut gate,owner,epoch)=start();
        let (isolated,target)=gate.qemu_fresh_authenticated_wake(epoch,&owner,true,topology,route).unwrap();
        assert_eq!(target.complete_verified(&mut gate,19,81),Ok(true));
        assert!(gate.wake_auth_scope(&isolated,true,topology).is_ok());
        assert!(!gate.permits_replayed_input(&isolated,true,topology));
        assert!(owner.permanently_revoked());
        assert!(owner.ticket(true).is_none());
    }

    fn dual_wake_setup()->(SystemSleepGate,NativePresentationGuard,SleepEpoch) {
        let (mut owner,old)=leased();
        let mut gate=SystemSleepGate::default();
        let epoch=gate.preparing(old,None).unwrap();
        gate.resumed(epoch,None).unwrap();
        owner.revoke();
        (gate,owner,epoch)
    }

    #[test]
    fn dual_wake_requires_complete_exact_black_route_set_before_authentication() {
        let (mut gate,owner,epoch)=dual_wake_setup();
        let topology=NonZeroU64::MIN;
        let [first,second]=outputs();
        let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
            epoch,&owner,true,topology,[first,second]).unwrap();
        assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
        assert_eq!(target.complete_verified(&mut gate,&fresh,true,topology,[second,first]),Ok(()));
        assert!(gate.wake_auth_scope(&fresh,true,topology).is_ok());
        assert!(!gate.permits_replayed_input(&fresh,true,topology));
        assert!(!gate.allows_ordinary_input());
        assert!(owner.permanently_revoked());
    }

    #[test]
    fn dual_wake_rejects_duplicate_wrong_crtc_and_wrong_mode_without_counting_a_head() {
        let topology=NonZeroU64::MIN;
        let [first,second]=outputs();
        for bad in [first,Route{crtc:first.crtc,..second},
            Route{mode:NonZeroU64::new(2).unwrap(),..second}] {
            let (mut gate,owner,epoch)=dual_wake_setup();
            let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
                epoch,&owner,true,topology,[first,second]).unwrap();
            assert_eq!(target.complete_verified(&mut gate,&fresh,true,topology,[first,bad]),
                Err(SleepGateError::UnexpectedOutput));
            assert!(matches!(&gate.phase,Phase::NeedCoverage{pending,..} if pending.len()==2));
            assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
            assert!(!gate.allows_ordinary_input());
        }
    }

    #[test]
    fn dual_wake_rejects_duplicate_inventory_changed_topology_and_inactive_seat() {
        let topology=NonZeroU64::MIN;
        let routes=outputs();
        let (mut gate,owner,epoch)=dual_wake_setup();
        assert!(matches!(gate.qemu_fresh_authenticated_dual_wake(
            epoch,&owner,true,topology,[routes[0],routes[0]]),Err(SleepGateError::InvalidOutputs)));
        for (seat,current) in [(false,topology),(true,NonZeroU64::new(2).unwrap())] {
            let (mut gate,owner,epoch)=dual_wake_setup();
            let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
                epoch,&owner,true,topology,routes).unwrap();
            assert_eq!(target.complete_verified(&mut gate,&fresh,seat,current,routes),
                Err(SleepGateError::StaleLease));
            assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
            assert!(!gate.allows_ordinary_input());
        }
    }

    fn wake_flip(route:Route,fb:u32,generation:u64)->crate::native_output_dispatch::MultiOutputFlipReceipt {
        crate::native_output_dispatch::MultiOutputFlipReceipt{
            connector:drm::control::from_u32(route.connector.get()).unwrap(),
            crtc:drm::control::from_u32(route.crtc.get()).unwrap(),
            framebuffer:drm::control::from_u32(fb).unwrap(),generation,vblank:1,
        }
    }

    #[test]
    fn dual_wake_black_cohort_confirms_both_rendered_fronts_but_not_ordinary_input() {
        let routes=outputs();
        let topology=NonZeroU64::MIN;
        let (mut gate,owner,epoch)=dual_wake_setup();
        let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
            epoch,&owner,true,topology,routes).unwrap();
        let mut coverage=target.begin_black_coverage(NonZeroU64::new(7).unwrap()).unwrap();
        coverage.stage(routes[0],110).unwrap();
        coverage.stage(routes[1],120).unwrap();
        coverage.record(wake_flip(routes[1],120,7)).unwrap();
        assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
        coverage.record(wake_flip(routes[0],110,7)).unwrap();
        assert_eq!(coverage.confirm(&mut gate,&fresh,true,topology,[routes[1],routes[0]]),Ok(()));
        assert!(gate.wake_auth_scope(&fresh,true,topology).is_ok());
        assert!(!gate.permits_replayed_input(&fresh,true,topology));
        assert!(owner.permanently_revoked());
    }

    #[test]
    fn dual_wake_black_cohort_refuses_partial_or_poisoned_receipts() {
        let routes=outputs();
        let topology=NonZeroU64::MIN;
        for bad in [None,Some(wake_flip(routes[1],120,8)),Some(wake_flip(routes[1],110,7))] {
            let (mut gate,owner,epoch)=dual_wake_setup();
            let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
                epoch,&owner,true,topology,routes).unwrap();
            let mut coverage=target.begin_black_coverage(NonZeroU64::new(7).unwrap()).unwrap();
            coverage.stage(routes[0],110).unwrap();
            coverage.stage(routes[1],120).unwrap();
            coverage.record(wake_flip(routes[0],110,7)).unwrap();
            if let Some(bad)=bad {
                assert!(coverage.record(bad).is_err());
                assert!(coverage.record(wake_flip(routes[1],120,7)).is_err());
            }
            assert_eq!(coverage.confirm(&mut gate,&fresh,true,topology,routes),Err(SleepGateError::UnexpectedOutput));
            assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
            assert!(!gate.allows_ordinary_input());
        }
    }

    #[test]
    fn dual_wake_black_cohort_requires_same_timing_at_staging_and_after_scanout() {
        let routes=outputs();
        let changed=Route{mode:NonZeroU64::new(99).unwrap(),..routes[1]};
        let topology=NonZeroU64::MIN;
        for change_at_stage in [true,false] {
            let (mut gate,owner,epoch)=dual_wake_setup();
            let (fresh,target)=gate.qemu_fresh_authenticated_dual_wake(
                epoch,&owner,true,topology,routes).unwrap();
            let mut coverage=target.begin_black_coverage(NonZeroU64::new(7).unwrap()).unwrap();
            coverage.stage(routes[0],110).unwrap();
            if change_at_stage {
                assert_eq!(coverage.stage(changed,120),Err(SleepGateError::UnexpectedOutput));
            } else {
                coverage.stage(routes[1],120).unwrap();
                coverage.record(wake_flip(routes[0],110,7)).unwrap();
                coverage.record(wake_flip(routes[1],120,7)).unwrap();
            }
            assert_eq!(coverage.confirm(&mut gate,&fresh,true,topology,[routes[0],changed]),
                Err(SleepGateError::UnexpectedOutput));
            assert_eq!(gate.wake_auth_scope(&fresh,true,topology),Err(SleepGateError::WrongPhase));
        }
    }

    #[test]
    fn dual_wake_black_cohort_pins_full_kms_timings_and_approved_live_fronts() {
        use crate::native_output_topology::{ActiveOutputRoute,ActiveOutputTiming,NativeOutputTopology};
        use drm::control::from_u32;
        let routes:Vec<_>=(0..2).map(|i|ActiveOutputRoute{
            connector:from_u32(21+i).unwrap(),crtc:from_u32(31+i).unwrap(),
            original_encoder:from_u32(41+i).unwrap(),original_fb:from_u32(51+i).unwrap(),
            width:1024,height:768,
        }).collect();
        // Keep dimensions fixed while changing a clock or the viewport.
        let timings:Vec<_>=routes.iter().map(|r|ActiveOutputTiming{
            crtc:r.crtc,mode:(1024,768,65000),position:(0,0),
        }).collect();
        let initial=NativeOutputTopology{active:routes};
        assert!(QemuDualWakeKmsCohort::pin(initial.clone(),vec![timings[0];2]).is_err());
        let pinned=QemuDualWakeKmsCohort::pin(initial.clone(),timings.clone()).unwrap();
        let next=QemuDualWakeKmsCohort::pin(initial.clone(),timings.clone()).unwrap();
        let (topology,[a,b])=pinned.admission();
        assert_ne!(a.mode,b.mode);
        assert_ne!(topology,next.admission().0);
        let frame=NonZeroU64::new(7).unwrap();
        let receipts=[wake_flip(a,61,7),wake_flip(b,62,7)];
        let mut live=initial.clone();
        live.active[0].original_fb=receipts[0].framebuffer;
        live.active[1].original_fb=receipts[1].framebuffer;
        assert_eq!(pinned.verify_fronts(&live,&timings,[receipts[1],receipts[0]],frame),Ok([a,b]));
        for i in [0,1] {
            let mut observed=timings.clone();
            observed[i].mode.2+=1;
            assert!(pinned.verify_fronts(&live,&observed,receipts,frame).is_err());
            observed[i]=timings[i];
            observed[i].position.0+=1;
            assert!(pinned.verify_fronts(&live,&observed,receipts,frame).is_err());
        }
        for bad in [wake_flip(a,62,7),wake_flip(b,61,7),wake_flip(b,62,8),
                    wake_flip(Route{crtc:a.crtc,..b},62,7),wake_flip(b,51,7)] {
            assert!(pinned.verify_fronts(&live,&timings,[receipts[0],bad],frame).is_err());
        }
        live.active[1].original_encoder=from_u32(99).unwrap();
        assert!(pinned.verify_fronts(&live,&timings,receipts,frame).is_err());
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
