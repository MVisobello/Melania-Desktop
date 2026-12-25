//! Stage 94: one coordinated, fail-closed output dispatch ledger.
//!
//! This owns NO DRM card, GBM surface, framebuffer, libseat session or VT.
//! A future production backend must feed actual libseat/udev transitions and
//! kernel-confirmed CRTC scanout into this coordinator. Passing a boolean
//! here does NOT establish hardware ownership or authorize native login.
//!
//! Unlike the finite QEMU receiver, this ledger has no frame-count budget.
//! At most one frame may be in flight. A lost VT, output change, bad flip
//! or missed deadline invalidates all outstanding permission to release
//! Wayland buffers or send client frame callbacks.

use drm::control::{connector, crtc, encoder, framebuffer, Device as ControlDevice};

use crate::{
    continuous_redraw::{ContinuousRedraw, PlannedSceneFrame},
    kms_watchdog::{KmsFrameWatchdog, WatchdogError},
    native_resource_recovery::{
        NativeResourceRecovery, RecoveryEpoch, RecoveryError, RecoveryPhase,
        ResourceMilestone, ScanoutPermit,
    },
};

/// A painted cohort is distinct from a list of dirty outputs. Returning
/// an error while drawing a later head must not submit an earlier one.
struct PreparedOutputBatch<T>(Vec<T>);

fn prepare_output_batch<T,E>(
    dirty:Vec<T>,mut paint:impl FnMut(&T)->Result<(),E>,
)->Result<PreparedOutputBatch<T>,E> {
    for output in &dirty {paint(output)?;}
    Ok(PreparedOutputBatch(dirty))
}

#[cfg(test)]
mod prepared_batch_tests {
    use super::*;
    #[test]
    fn paint_failure_on_second_head_never_submits_the_first() {
        let mut paint=Vec::new();
        let mut submit=Vec::new();
        let batch=prepare_output_batch(vec![(36,50),(43,53)],|&(id,fb)|{
            paint.push((id,fb));
            if id==43 {Err("lost EGL context")} else {Ok(())}
        });
        if let Ok(PreparedOutputBatch(ready))=batch {submit.extend(ready);}
        assert_eq!(paint,[(36,50),(43,53)]);
        assert!(submit.is_empty());
    }
    #[test]
    fn unchanged_prepared_cohort_retains_framebuffer_order() {
        let mut order=Vec::new();
        let PreparedOutputBatch(ready)=prepare_output_batch(vec![(36,51),(43,54)],|&output|{
            order.push(output);
            Ok::<_,()>(())
        }).unwrap();
        assert_eq!(ready,order);
        assert!(prepare_output_batch(Vec::<u32>::new(),|_|->Result<(),()>{
            panic!("clean batch must not call GLES")
        }).unwrap().0.is_empty());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutputSubmission {
    pub scene: PlannedSceneFrame,
    pub resource: ScanoutPermit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputDispatchError {
    PolicyUnavailable,
    Watchdog(WatchdogError),
}

#[derive(Debug, Default)]
pub struct NativeOutputDispatch {
    resources: NativeResourceRecovery,
    redraw: ContinuousRedraw,
    watchdog: KmsFrameWatchdog,
    inflight: Option<OutputSubmission>,
}

impl NativeOutputDispatch {
    pub fn phase(&self) -> RecoveryPhase { self.resources.phase() }
    pub fn inflight(&self) -> Option<OutputSubmission> { self.inflight }
    pub fn pending_generation(&self) -> Option<u64> {
        self.redraw.pending().map(|f| f.generation)
    }
    pub fn presented_generation(&self) -> Option<u64> {
        self.redraw.presented_generation()
    }
    pub fn scene_generation(&self) -> Option<u64> {
        self.redraw.observed_generation()
    }

    pub fn begin_acquire(&mut self) -> Result<RecoveryEpoch, RecoveryError> {
        self.resources.begin_acquire()
    }

    pub fn confirm(
        &mut self, epoch: RecoveryEpoch, step: ResourceMilestone,
    ) -> Result<(), RecoveryError> {
        self.resources.confirm(epoch, step)
    }

    /// Activation requires ALL eight real resource proofs from the caller.
    /// The coordinator cannot independently assert that those proofs are real.
    pub fn activate(&mut self, epoch: RecoveryEpoch) -> Result<(), RecoveryError> {
        self.resources.activate(epoch)?;
        self.inflight = None;
        self.watchdog.reset(0);
        self.redraw.set_seat_active(true);
        Ok(())
    }

    /// Record the latest retained scene generation even during VT pause,
    /// device reacquisition or first startup. Such notifications are NOT
    /// permission to submit a frame: the inactive scheduler will reject
    /// damage, while remembering the newest generation for the mandatory
    /// full repaint after fresh resource proofs and activation.
    ///
    /// Without this, a client commit while the seat was suspended would be
    /// silently discarded by the dispatch ledger; on resume the old scene
    /// could be replayed until another client happened to redraw.
    pub fn scene_changed(&mut self, generation: u64) -> bool {
        let queued = self.redraw.scene_changed(generation);
        self.resources.phase() == RecoveryPhase::Active && queued
    }

    /// No blocking DRM calls take place here. The caller must composite and
    /// submit the scene only after a Some() grant, then report the REAL
    /// kernel CRTC result before any Wayland frame or release callbacks.
    pub fn dispatch(
        &mut self, now_ms: u64, timeout_ms: u64,
    ) -> Result<Option<OutputSubmission>, OutputDispatchError> {
        if self.resources.phase() != RecoveryPhase::Active {
            return Ok(None);
        }
        let Some(scene) = self.redraw.next_frame() else {
            return Ok(None);
        };
        let Some(resource) = self.resources.next_frame() else {
            self.fail_closed();
            return Err(OutputDispatchError::PolicyUnavailable);
        };
        if self.watchdog.epoch() != scene.ticket.epoch {
            self.watchdog.reset(scene.ticket.epoch);
        }
        if let Err(error) = self.watchdog.arm(scene.ticket, now_ms, timeout_ms) {
            self.fail_closed();
            return Err(OutputDispatchError::Watchdog(error));
        }
        let submission = OutputSubmission { scene, resource };
        self.inflight = Some(submission);
        Ok(Some(submission))
    }

    /// Confirm a frame only while the original connector encoder remains
    /// assigned to this CRTC, at the acquired full DRM mode, CRTC origin and framebuffer.
    /// Checking only an encoder -> CRTC route is insufficient: another encoder
    /// may take ownership of the same CRTC between Wayland client commits.
    ///
    /// This calls real drm-rs CRTC/connector/encoder kernel ioctls through
    /// verify_original_encoder_frame_at_baseline, as the CPU and GPU KMS presenters do.
    /// A mismatched original encoder, mode, CRTC position or FB_ID revokes
    /// the generation; no frame callback or wl_buffer release is authorized.
    ///
    /// Caller must hold an active libseat/DRM resource generation and must
    /// not call after a VT pause or GPU hotplug. This is not an atomic kernel
    /// snapshot or proof of native login readiness.
    ///
    /// A physical backend must supply the *saved acquisition baseline* for
    /// mode and position, not read a new baseline from the potentially stolen
    /// CRTC at ACK time. Equal width/height alone cannot prove ownership.
    /// Stale submissions are discarded without probing the kernel or
    /// cancelling another generation's current in-flight frame.
    pub fn verify_and_present(
        &mut self,
        card: &impl ControlDevice,
        connector: connector::Handle,
        crtc: crtc::Handle,
        original_encoder: encoder::Handle,
        expected_fb: framebuffer::Handle,
        expected_size: (u16, u16),
        expected_mode: drm::control::Mode,
        expected_position: (u32, u32),
        submission: OutputSubmission,
        now_ms: u64,
    ) -> Result<bool, String> {
        if self.resources.phase() != RecoveryPhase::Active ||
            self.inflight != Some(submission) {
            return Ok(false);
        }
        // A generic scanout check can accept an external encoder routed to
        // the same CRTC; require the exact original encoder before ACK.
        let verified = crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
            card, crtc, connector, original_encoder, expected_fb, expected_size,
            expected_mode, expected_position,
        );
        match verified {
            Ok(kernel_presented) => Ok(self.presented(
                submission, now_ms, kernel_presented,
            )),
            Err(error) => {
                self.fail_closed();
                Err(error)
            }
        }
    }

    /// Internal-only commit path. External backends cannot claim a
    /// successful presentation from an unverified boolean.
    fn presented(
        &mut self, submission: OutputSubmission,
        now_ms: u64, kernel_presented: bool,
    ) -> bool {
        if self.inflight != Some(submission) ||
            self.resources.phase() != RecoveryPhase::Active {
            return false;
        }
        if !kernel_presented ||
            !self.watchdog.acknowledged(submission.scene.ticket, now_ms) ||
            !self.resources.acknowledge_frame(submission.resource) ||
            !self.redraw.presented(submission.scene) {
            self.fail_closed();
            return false;
        }
        self.inflight = None;
        true
    }

    /// A stale failure must never cancel a newer epoch's presentation.
    /// A matching failed flip poisons this resource generation; no retry is
    /// safe until devices have been released and freshly reacquired.
    pub fn rejected(&mut self, submission: OutputSubmission) -> bool {
        if self.inflight != Some(submission) { return false; }
        self.fail_closed();
        true
    }

    /// Call from the real monotonic timer source in the future DRM loop.
    pub fn expired(&mut self, now_ms: u64) -> bool {
        let Some(submission) = self.inflight else { return false; };
        if self.watchdog.expired(now_ms) != Some(submission.scene.ticket) {
            return false;
        }
        self.fail_closed();
        true
    }

    /// Revoke tickets BEFORE the outer backend pauses libinput, DRM or VT.
    pub fn pause(&mut self) -> Result<(), RecoveryError> {
        self.resources.pause()?;
        self.inflight = None;
        self.watchdog.reset(0);
        self.redraw.set_seat_active(false);
        Ok(())
    }

    pub fn begin_restore(&mut self) -> Result<RecoveryEpoch, RecoveryError> {
        self.resources.begin_restore()
    }

    /// GPU unplug, modeset uncertainty, fatal I/O, or incomplete rollback.
    pub fn fail_closed(&mut self) {
        self.resources.fail();
        self.inflight = None;
        self.watchdog.reset(0);
        self.redraw.set_seat_active(false);
    }

    pub fn native_login_authorized(&self) -> bool { false }
}

#[cfg(test)]
mod tests {
    use super::*;

    const PROOFS: [ResourceMilestone; 8] = [
        ResourceMilestone::ActiveSeat,
        ResourceMilestone::OwnedDrmMaster,
        ResourceMilestone::GbmRenderer,
        ResourceMilestone::OwnedOriginalScanout,
        ResourceMilestone::ConfiguredOutput,
        ResourceMilestone::RestorableVt,
        ResourceMilestone::EnumeratedInput,
        ResourceMilestone::VerifiedRollback,
    ];

    fn prove_all(loop_state: &mut NativeOutputDispatch, epoch: RecoveryEpoch) {
        for step in PROOFS { loop_state.confirm(epoch, step).unwrap(); }
        loop_state.activate(epoch).unwrap();
    }

    fn active() -> NativeOutputDispatch {
        let mut s = NativeOutputDispatch::default();
        let e = s.begin_acquire().unwrap();
        prove_all(&mut s, e);
        s
    }

    #[test]
    fn no_scanout_until_all_eight_resources_revalidated() {
        let mut s = NativeOutputDispatch::default();
        assert!(!s.scene_changed(1));
        assert_eq!(s.dispatch(100, 250), Ok(None));
        let epoch = s.begin_acquire().unwrap();
        s.confirm(epoch, ResourceMilestone::ActiveSeat).unwrap();
        assert_eq!(s.activate(epoch), Err(RecoveryError::IncompleteResources));
        assert_eq!(s.dispatch(100, 250), Ok(None));
        assert!(!s.native_login_authorized());
    }

    #[test]
    fn hundreds_of_confirmed_generations_without_qemu_frame_limit() {
        let mut s = active();
        for generation in 1..=256 {
            assert!(s.scene_changed(generation));
            let frame = s.dispatch(generation * 20, 250).unwrap().unwrap();
            assert_eq!(frame.scene.generation, generation);
            assert_eq!(s.dispatch(generation * 20, 250), Ok(None));
            assert!(s.presented(frame, generation * 20 + 1, true));
            assert!(!s.presented(frame, generation * 20 + 2, true));
        }
        assert_eq!(s.presented_generation(), Some(256));
        assert_eq!(s.dispatch(9000, 250), Ok(None));
    }

    #[test]
    fn three_updates_during_flip_become_one_successor() {
        let mut s = active();
        s.scene_changed(1);
        let first = s.dispatch(10, 100).unwrap().unwrap();
        for n in 2..=9 { s.scene_changed(n); }
        assert_eq!(s.dispatch(11, 100), Ok(None));
        assert!(s.presented(first, 12, true));
        let next = s.dispatch(13, 100).unwrap().unwrap();
        assert_eq!(next.scene.generation, 9);
        assert_ne!(first.resource, next.resource);
        assert!(s.presented(next, 14, true));
    }

    #[test]
    fn pause_invalidates_queued_ack_and_resume_requires_full_proof() {
        let mut s = active();
        s.scene_changed(4);
        let old = s.dispatch(100, 200).unwrap().unwrap();
        s.pause().unwrap();
        assert!(!s.presented(old, 101, true));
        assert_eq!(s.dispatch(102, 200), Ok(None));
        let epoch = s.begin_restore().unwrap();
        assert_eq!(s.activate(epoch), Err(RecoveryError::IncompleteResources));
        prove_all(&mut s, epoch);
        assert!(!s.presented(old, 103, true));
        s.scene_changed(5);
        let new = s.dispatch(104, 200).unwrap().unwrap();
        assert_ne!(new.resource.epoch, old.resource.epoch);
        assert!(!s.presented(old, 105, true));
        assert!(s.presented(new, 106, true));
    }

    #[test]
    fn vt_paused_scene_updates_replay_newest_only_after_reacquisition() {
        let mut s = active();
        assert!(s.scene_changed(40));
        let old = s.dispatch(10, 100).unwrap().unwrap();
        s.pause().unwrap();
        // A client may commit twice while the VT is away. These changes
        // are retained but are NEVER legal scanout or client callbacks.
        assert!(!s.scene_changed(41));
        assert!(!s.scene_changed(42));
        assert_eq!(s.scene_generation(), Some(42));
        assert_eq!(s.dispatch(20, 100), Ok(None));
        assert_eq!(s.presented_generation(), None);
        let epoch = s.begin_restore().unwrap();
        assert_eq!(s.activate(epoch), Err(RecoveryError::IncompleteResources));
        assert_eq!(s.dispatch(21, 100), Ok(None));
        prove_all(&mut s, epoch);
        let fresh = s.dispatch(30, 100).unwrap().unwrap();
        assert_eq!(fresh.scene.generation, 42);
        assert_ne!(fresh.scene.ticket, old.scene.ticket);
        assert_ne!(fresh.resource.epoch, old.resource.epoch);
        assert!(!s.presented(old, 31, true));
        assert_eq!(s.inflight(), Some(fresh));
        assert!(s.presented(fresh, 32, true));
        assert_eq!(s.presented_generation(), Some(42));
        assert_eq!(s.dispatch(33, 100), Ok(None));
    }

    #[test]
    fn first_startup_carries_preexisting_scene_to_first_verified_frame() {
        let mut s = NativeOutputDispatch::default();
        assert!(!s.scene_changed(7));
        assert!(!s.scene_changed(8));
        assert_eq!(s.scene_generation(), Some(8));
        assert_eq!(s.dispatch(1, 100), Ok(None));
        let epoch = s.begin_acquire().unwrap();
        assert!(!s.scene_changed(9));
        assert_eq!(s.dispatch(2, 100), Ok(None));
        prove_all(&mut s, epoch);
        let first = s.dispatch(3, 100).unwrap().unwrap();
        assert_eq!(first.scene.generation, 9);
        assert!(s.presented(first, 4, true));
        assert_eq!(s.dispatch(5, 100), Ok(None));
    }

    #[test]
    fn stale_undeliverable_commits_do_not_rearm_failed_resources() {
        let mut s = active();
        assert!(s.scene_changed(1));
        let frame = s.dispatch(1, 50).unwrap().unwrap();
        assert!(s.rejected(frame));
        assert!(!s.scene_changed(2));
        assert_eq!(s.scene_generation(), Some(2));
        assert_eq!(s.dispatch(10, 50), Ok(None));
        assert_eq!(s.phase(), RecoveryPhase::Failed);
        assert!(!s.native_login_authorized());
    }

    #[test]
    fn stale_ack_does_not_cancel_new_pending_frame() {
        let mut s = active();
        s.scene_changed(1);
        let first = s.dispatch(1, 100).unwrap().unwrap();
        assert!(s.presented(first, 2, true));
        s.scene_changed(2);
        let second = s.dispatch(3, 100).unwrap().unwrap();
        assert!(!s.presented(first, 4, true));
        assert_eq!(s.inflight(), Some(second));
        assert!(s.presented(second, 5, true));
    }

    #[test]
    fn timeouts_and_unverified_ack_poison_generation() {
        let mut s = active();
        s.scene_changed(2);
        let frame = s.dispatch(100, 50).unwrap().unwrap();
        assert!(!s.expired(149));
        assert!(!s.presented(frame, 150, true));
        assert_eq!(s.phase(), RecoveryPhase::Failed);
        assert_eq!(s.dispatch(151, 250), Ok(None));

        let mut s = active();
        s.scene_changed(3);
        let frame = s.dispatch(100, 50).unwrap().unwrap();
        assert!(!s.presented(frame, 101, false));
        assert_eq!(s.phase(), RecoveryPhase::Failed);
    }

    #[test]
    fn watchdog_error_and_hotplug_fail_closed() {
        let mut s = active();
        s.scene_changed(1);
        assert_eq!(
            s.dispatch(2, 0),
            Err(OutputDispatchError::Watchdog(WatchdogError::InvalidTimeout))
        );
        assert_eq!(s.phase(), RecoveryPhase::Failed);
        assert!(!s.native_login_authorized());

        let mut s = active();
        s.scene_changed(1);
        let stale = s.dispatch(3, 100).unwrap().unwrap();
        s.fail_closed();
        assert!(!s.presented(stale, 4, true));
        assert!(!s.rejected(stale));
        assert_eq!(s.phase(), RecoveryPhase::Failed);
    }

    #[test]
    fn explicit_rejection_halts_stream_without_frame_callback() {
        let mut s = active();
        s.scene_changed(4);
        let frame = s.dispatch(100, 200).unwrap().unwrap();
        assert!(s.rejected(frame));
        assert!(!s.presented(frame, 101, true));
        assert_eq!(s.presented_generation(), None);
        assert_eq!(s.phase(), RecoveryPhase::Failed);
    }
}


/// A submitted framebuffer remains borrowed until its own CRTC's event and
/// kernel readback complete. The outer renderer owns all FBs/BOs and performs
/// rollback on failure; this coordinator must be revoked before VT pause,
/// hotplug, or relinquishing DRM master. It is not a session/login permit.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MultiOutputFlipReceipt {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub framebuffer: framebuffer::Handle,
    pub generation: u64,
    pub vblank: u32,
}

#[derive(Clone,Copy,Debug)]
struct PendingOutputFlip {
    fb: framebuffer::Handle,
    generation: u64,
    deadline: std::time::Instant,
}
#[derive(Debug)]
struct BoundOutput {
    route: crate::native_output_topology::ActiveOutputRoute,
    timing: crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>,
    buffers: [framebuffer::Handle;2],
    front: framebuffer::Handle,
    pending: Option<PendingOutputFlip>,
    ledger: crate::native_flip_ledger::NativeFlipLedger,
}

/// Process-unique identity of a live multi-CRTC acquisition, distinct
/// even if a connector, CRTC or framebuffer number is recycled.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct MultiOutputScanoutEpoch(u64);
impl MultiOutputScanoutEpoch {
    pub(crate) fn generation(self)->std::num::NonZeroU64 {
        std::num::NonZeroU64::new(self.0).expect("allocated scanout epoch is nonzero")
    }
    pub(crate) fn allocate()->Result<Self,String> {
        use std::sync::atomic::{AtomicU64,Ordering};
        static NEXT:AtomicU64=AtomicU64::new(1);
        NEXT.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|id|id.checked_add(1))
            .map(Self).map_err(|_|"multi-output acquisition identity exhausted".into())
    }
}

/// Frozen refresh plan from the currently idle presenter. This does not
/// authorize a DRM commit and cannot be carried across an acquisition.
pub struct PreparedSelectedRefresh {
    epoch:MultiOutputScanoutEpoch,
    operation:Option<crate::native_selected_refresh_event::SelectedRefreshEventScope>,
    scanout:crate::native_output_topology::SelectedRefreshPlan<drm::control::Mode>,
}

/// Frame-boundary handoff to the Wayland event loop. It is not a DRM
/// lease: the original renderer retains that ownership while awaiting
/// publication of this exact selected connector.
pub struct SelectedRefreshPublication {
    pub(crate) scope: crate::native_selected_refresh_event::SelectedRefreshEventScope,
    pub(crate) cookie: std::num::NonZeroU64,
    pub(crate) confirmed: std::time::Instant,
    pub(crate) selected: u32,
    pub(crate) old: crate::outputs::ExactModeKey,
    pub(crate) next: crate::outputs::ExactModeKey,
    pub(crate) spectators: Vec<(u32, crate::outputs::ExactModeKey)>,
}

impl SelectedRefreshPublication {
    /// Installed bridge independently pins its actual original catalog
    /// and exact selected change. Do not acknowledge a different event,
    /// mode key, connector, leg, lease or transaction generation.
    pub fn matches_installed_refresh(&self,prepared:&crate::PreparedInstalledRefresh,
        epoch:crate::native_mode_preview::ModePreviewEpoch,candidate_generation:u64,restored:bool)->bool {
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        self.scope.preview==epoch && self.scope.scanout.generation().get()==epoch.routing_revision &&
            self.scope.operation.get()==candidate_generation && self.selected==prepared.connector &&
            self.scope.leg==(if restored {SelectedRefreshLeg::Restore}else{SelectedRefreshLeg::Apply}) &&
            (self.old,self.next)==(if restored {(prepared.candidate,prepared.original)}else{(prepared.original,prepared.candidate)})
    }
}

pub struct SelectedRefreshPublished {
    pub(crate) scope: crate::native_selected_refresh_event::SelectedRefreshEventScope,
    pub(crate) cookie: std::num::NonZeroU64,
}

/// The same renderer keeps submitting ordinary frames between Apply
/// and a decision. A restore receipt still needs shell publication before
/// the outer transaction relinquishes its recovery responsibility.
#[allow(dead_code)]
pub(crate) enum SelectedRefreshSettlement {
    Pending,
    Kept,
    Restored(crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh),
    Reprobe,
}

/// Independent real DRM page flips, one per output, on one borrowed card.
/// Read-only candidate, taken from the frozen original idle dispatch
/// cohort before its normal topology gate can revoke it. This is NOT a
/// detach receipt, a KMS write permit or a new presentation epoch.
#[allow(dead_code)]
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct InstalledIdleWithdrawal {
    pub(crate) epoch:MultiOutputScanoutEpoch,
    pub(crate) previous:crate::native_output_topology::NativeOutputTopology,
    pub(crate) timings:Vec<crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
    pub(crate) pairs:Vec<(connector::Handle,[framebuffer::Handle;2])>,
    pub(crate) removed:connector::Handle,
    pub(crate) survivor:connector::Handle,
}

/// Optional physical candidate measurement trace. Kernel timestamps
/// are admitted only from complete verified real page-flip receipts and
/// a card advertising DRM_CAP_TIMESTAMP_MONOTONIC. Store them bounded
/// in memory; emit chunks after retirement instead of printing each frame
/// inside the timed workload. A missing/nonmonotonic/capped sample is
/// explicit and invalidates the interval for exact comparative pacing.
struct PhysicalKmsTrace {
    epoch:MultiOutputScanoutEpoch,
    points:std::collections::BTreeMap<(u32,u32),Vec<u64>>,
    total:usize,
    lost:u64,
}
impl PhysicalKmsTrace {
    const CAP:usize=65_536;
    fn new(epoch:MultiOutputScanoutEpoch)->Self {
        println!("MELANIA_NATIVE_PHYSICAL_KMS_TRACE_BEGIN pid={} epoch={}",
            std::process::id(),epoch.generation());
        Self{epoch,points:Default::default(),total:0,lost:0}
    }
    fn record(&mut self,connector:u32,crtc:u32,ns:Option<u64>) {
        let Some(ns)=ns.filter(|ns|*ns>0)else{self.lost=self.lost.saturating_add(1);return;};
        if connector==0 || crtc==0 || self.total>=Self::CAP ||
            self.points.get(&(connector,crtc)).and_then(|v|v.last()).is_some_and(|last|ns<=*last) {
            self.lost=self.lost.saturating_add(1);
            return;
        }
        self.points.entry((connector,crtc)).or_default().push(ns);
        self.total+=1;
    }
}
impl Drop for PhysicalKmsTrace {
    fn drop(&mut self) {
        use std::fmt::Write as _;
        use std::io::Write as _;
        let mut output=std::io::stdout().lock();
        for (&(connector,crtc),points) in &self.points {
            for chunk in points.chunks(128) {
                let mut values=String::new();
                for (i,ns) in chunk.iter().enumerate() {
                    if i!=0{values.push(',');}
                    let _=write!(values,"{ns}");
                }
                let _=writeln!(output,"MELANIA_NATIVE_PHYSICAL_KMS_TIMESTAMPS pid={} epoch={} connector={connector} crtc={crtc} ns={values}",
                    std::process::id(),self.epoch.generation());
            }
        }
        let _=writeln!(output,"MELANIA_NATIVE_PHYSICAL_KMS_TRACE_END pid={} epoch={} samples={} lost={}",
            std::process::id(),self.epoch.generation(),self.total,self.lost);
    }
}

#[cfg(test)]
#[test]
fn installed_fresh_output_cohort_physical_trace_rejects_missing_or_nonmonotonic_samples() {
    let mut trace=PhysicalKmsTrace::new(MultiOutputScanoutEpoch::allocate().unwrap());
    trace.record(36,35,Some(100));
    trace.record(43,42,Some(95)); // independent CRTC timelines
    trace.record(36,35,Some(110));
    trace.record(36,35,Some(110));
    trace.record(43,42,None);
    trace.record(0,42,Some(120));
    assert_eq!(trace.points.get(&(36,35)).unwrap(),&vec![100,110]);
    assert_eq!(trace.points.get(&(43,42)).unwrap(),&vec![95]);
    assert_eq!(trace.total,3);
    assert_eq!(trace.lost,3);
}

/// No modesets, allocation or Wayland releases occur here. Construct ONLY
/// after the outer libseat owner has acquired the device and allocated
/// output-sized, distinct scanout FBs. The same FD must be the exclusive
/// event reader for this acquisition epoch.
pub struct NativeMultiOutputFlips<'card,C:ControlDevice> {
    card: &'card C,
    epoch:MultiOutputScanoutEpoch,
    outputs: Vec<BoundOutput>,
    router: crate::native_drm_flip::DrmFlipEventRouter,
    damage: crate::damage_regions::MultiOutputDamage,
    scaled_layout: crate::output_scale::ScaledDesktopLayout,
    pending_damage: std::collections::BTreeMap<u32,crate::damage_regions::OutputDamageFrame>,
    qemu_counter: bool,
    revoked: bool,
    physical_trace:Option<PhysicalKmsTrace>,
}

impl<'card,C:ControlDevice> NativeMultiOutputFlips<'card,C> {
    /// Capture the live mode, encoder and original framebuffer once,
    /// not a new baseline each time a frame is acknowledged.
    pub fn capture(
        card:&'card C,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    )->Result<Self,String> {
        Self::capture_at_fronts(card,swapchains,None)
    }

    fn capture_at_fronts(
        card:&'card C,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
        owned_fronts:Option<&[(connector::Handle,framebuffer::Handle)]>,
    )->Result<Self,String> {
        use crate::native_output_topology::{
            inspect_stable_active_outputs_with_timings,validate_crtc_framebuffer_viewport,
        };
        let (topology,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if swapchains.len()!=topology.active.len() ||
            owned_fronts.is_some_and(|fronts|fronts.len()!=topology.active.len()) {
            return Err("multi-output swapchain inventory does not cover every active CRTC".into());
        }
        let damage=crate::native_output_probe_plan::plan_extended_output_damage(&topology)?;
        let mut scaled_layout=crate::output_scale::ScaledDesktopLayout::default();
        let scale=crate::output_scale::OutputScale120::new(120).expect("valid 1x scale");
        scaled_layout.reconfigure(damage.layout().outputs().iter().map(|rect|
            crate::output_scale::ScaledOutput{id:rect.id,logical_x:rect.x,logical_y:rect.y,
                physical_width:rect.width,physical_height:rect.height,scale}).collect())
            .map_err(|error|format!("initial logical output layout: {error:?}"))?;
        let mut outputs:Vec<BoundOutput>=Vec::new();
        for route in topology.active {
            let timing=*timings.iter().find(|t|t.crtc==route.crtc)
                .ok_or("missing bound CRTC timing")?;
            let mut matching=swapchains.iter().filter(|(id,_)|*id==route.connector);
            let (_,buffers)=matching.next().ok_or("missing connector swapchain")?;
            if matching.next().is_some() || buffers[0]==buffers[1] ||
                buffers.iter().any(|fb|outputs.iter().any(|output|output.buffers.contains(fb) || output.front==*fb)) {
                return Err("duplicate or borrowed scanout framebuffer in swapchains".into());
            }
            if let Some(fronts)=owned_fronts {
                let mut expected=fronts.iter().filter(|(id,_)|*id==route.connector);
                if expected.next().map(|(_,front)|*front)!=Some(route.original_fb) ||
                    expected.next().is_some() || !buffers.contains(&route.original_fb) {
                    return Err("owned front adoption disagrees with the verified live CRTC".into());
                }
            } else if buffers.contains(&route.original_fb) {
                return Err("borrowed scanout framebuffer in initial swapchain".into());
            }
            // Validate actual kernel FB dimensions and the saved viewport,
            // not the desktop-global location or a client-supplied size.
            for fb in buffers {
                let info=card.get_framebuffer(*fb).map_err(|e|format!("scanout FB query: {e}"))?;
                validate_crtc_framebuffer_viewport(timing.mode.size(),timing.position,info.size())?;
            }
            outputs.push(BoundOutput{route,timing,buffers:*buffers,front:route.original_fb,
                pending:None,ledger:Default::default()});
        }
        // Also reject an owned swapchain that aliases another connector's
        // original framebuffer, independent of connector enumeration order.
        if outputs.iter().any(|a|outputs.iter().any(|b|
            a.route.connector!=b.route.connector && a.buffers.contains(&b.route.original_fb))) {
            return Err("swapchain aliases an original scanout framebuffer".into());
        }
        let crtcs=outputs.iter().map(|o|o.route.crtc).collect::<Vec<_>>();
        let mut router=crate::native_drm_flip::DrmFlipEventRouter::default();
        router.bind_active_crtcs(&crtcs)?;
        Ok(Self{card,epoch:MultiOutputScanoutEpoch::allocate()?,outputs,router,damage,scaled_layout,pending_damage:Default::default(),
            qemu_counter:false,revoked:false,physical_trace:None})
    }

    /// The caller is the explicit disposable-QEMU CLI, not a login path.
    /// VirtIO may repeat a sequence number for distinct real flip events.
    /// Still require an armed per-CRTC event and exact new kernel scanout.
    pub(crate) fn capture_qemu(
        card:&'card C,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    )->Result<Self,String> {
        let mut dispatcher=Self::capture(card,swapchains)?;
        dispatcher.qemu_counter=true;
        Ok(dispatcher)
    }

    /// Bind newly allocated swapchains to the exact earlier observation
    /// used to retain the original console state. TEST_ONLY does not
    /// authorize adopting a different mode, framebuffer or encoder.
    pub(crate) fn require_startup_epoch(
        &self,
        expected:&crate::native_output_topology::NativeOutputTopology,
        expected_timings:&[crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>],
    )->Result<(),String> {
        use crate::native_output_topology::{NativeOutputTopology,verify_unchanged_scanout_epoch};
        // capture_at_fronts iterates the already sorted kernel route order.
        // Match timings by CRTC because CRTCs need not be numbered in the
        // same order as connectors.
        let captured=NativeOutputTopology{active:self.outputs.iter().map(|o|o.route).collect()};
        let timings=expected_timings.iter().map(|expected|
            self.outputs.iter().find(|o|o.route.crtc==expected.crtc).map(|o|o.timing)
                .ok_or("captured startup cohort no longer owns the expected CRTC"))
            .collect::<Result<Vec<_>,_>>()?;
        verify_unchanged_scanout_epoch(expected,expected_timings,&captured,&timings)
    }

    /// Rebind only already-owned preview scanouts. The fixture caller
    /// provides the independently verified active front of every CRTC.
    /// No ioctl writes and no framebuffer lifetime change occur here.
    pub(crate) fn capture_qemu_owned_fronts(
        card:&'card C,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
        fronts:&[(connector::Handle,framebuffer::Handle)],
    )->Result<Self,String> {
        let mut dispatcher=Self::capture_at_fronts(card,swapchains,Some(fronts))?;
        dispatcher.qemu_counter=true;
        Ok(dispatcher)
    }

    /// Capture kernel fronts and then reinstall the independently staged
    /// logical desktop. KMS does not store fractional Wayland scales.
    /// Both a temporary preview frame and a kept preview must use this
    /// same guarded path before rendering any new image.
    pub(crate) fn capture_qemu_preview_layout(
        card:&'card C,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
        fronts:Option<&[(connector::Handle,framebuffer::Handle)]>,
        desktop:&crate::output_scale::ScaledDesktopLayout,
    )->Result<Self,String> {
        let mut dispatcher=match fronts {
            Some(fronts)=>Self::capture_qemu_owned_fronts(card,swapchains,fronts)?,
            None=>Self::capture_qemu(card,swapchains)?,
        };
        // This verifies the quiescent route, full raw extent and connector
        // inventory before changing layout and marks both heads dirty.
        // No mode, framebuffer or CRTC is programmed here.
        dispatcher.reconfigure_projected_layout(desktop.projections().to_vec())?;
        if dispatcher.scaled_layout().projections()!=desktop.projections() {
            return Err("recaptured mode layout does not match the staged logical desktop".into());
        }
        Ok(dispatcher)
    }

    /// The physical candidate's independently authorized renderer is
    /// the only caller. VM and stock packages never request this trace.
    pub(crate) fn enable_physical_measurement_trace(&mut self) {
        if cfg!(feature="physical-session-candidate") && self.physical_trace.is_none() && !self.revoked &&
            !self.qemu_counter {
            let supported=self.router.enable_monotonic_timestamps(self.card);
            println!("MELANIA_NATIVE_PHYSICAL_KMS_TRACE_SUPPORTED={supported}");
            if supported {self.physical_trace=Some(PhysicalKmsTrace::new(self.epoch));}
        }
    }

    fn transfer_physical_trace(&mut self,next:&mut Self) {
        if let Some(mut trace)=self.physical_trace.take() {
            if !next.router.enable_monotonic_timestamps(next.card) {
                trace.lost=trace.lost.saturating_add(1);
            }
            next.physical_trace=Some(trace);
        }
    }

    pub fn revoked(&self)->bool { self.revoked }
    pub fn presentation_epoch(&self)->Option<MultiOutputScanoutEpoch> {
        (!self.revoked).then_some(self.epoch)
    }

    /// Re-read the complete kernel topology only when no owned flip is
    /// outstanding. A double snapshot during an asynchronous flip could
    /// legitimately observe two different FB_IDs. The caller still pumps
    /// libseat/udev while frames are pending; this is an additional guard
    /// against a missed connector change or an external modeset on an idle
    /// output which is not the next output being rendered.
    pub fn verify_quiescent_topology(&mut self)->Result<bool,String> {
        if self.revoked {return Err("multi-output DRM epoch revoked".into());}
        if self.outputs.iter().any(|o|o.pending.is_some()) {return Ok(false);}
        let result=(||->Result<(),String>{
            use crate::native_output_topology::{
                inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch,
                NativeOutputTopology,
            };
            let mut active=self.outputs.iter().map(|output|{
                let mut route=output.route;
                route.original_fb=output.front;
                route
            }).collect::<Vec<_>>();
            let mut timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
            let (mut current,mut current_timings)=inspect_stable_active_outputs_with_timings(self.card)?;
            active.sort_unstable_by_key(|r|u32::from(r.connector));
            current.active.sort_unstable_by_key(|r|u32::from(r.connector));
            timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            current_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            verify_unchanged_scanout_epoch(
                &NativeOutputTopology{active},&timings,&current,&current_timings)
        })();
        match result {
            Ok(())=>Ok(true),
            Err(error)=>{
                self.revoke();
                Err(format!("multi-output topology changed: {error}"))
            },
        }
    }

    /// Force a bounded read of the original owned connectors only after
    /// a same-card kernel Changed reaches the Wayland bridge. A cached
    /// active route can otherwise lag the actual connector notification.
    pub(crate) fn probe_installed_original_connectors(&self)->Result<(),String> {
        use std::os::fd::AsFd;
        if self.revoked || self.outputs.len()!=2 || self.outputs.iter().any(|o|o.pending.is_some()) {
            return Err("forced connector read requires idle original owned cohort".into());
        }
        crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|e|e.to_string())?;
        for output in &self.outputs {
            let descriptor=self.card.get_connector(output.route.connector,true).map_err(|e|e.to_string())?;
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_CONNECTOR_PROBE connector={} state={:?}",u32::from(output.route.connector),descriptor.state());
        }
        crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|e|e.to_string())
    }

    /// A read-only installed two-head boundary check. An original live
    /// cohort returns None; a genuinely disconnected original connector
    /// with exactly unchanged surviving raw route returns a candidate.
    /// Any ambiguous topology or non-idle state still fails closed.
    /// Do not use this instead of strict ordinary-frame verification.
    #[allow(dead_code)]
    pub(crate) fn installed_idle_withdrawal(&mut self)
        ->Result<Option<InstalledIdleWithdrawal>,String> {
        use std::os::fd::AsFd;
        use crate::native_output_topology::{
            NativeOutputTopology,inspect_stable_active_outputs_with_timings,
            verify_unchanged_scanout_epoch,verify_single_preview_survivor,
        };
        let result=(||->Result<Option<InstalledIdleWithdrawal>,String>{
            if self.revoked || self.outputs.iter().any(|o|o.pending.is_some()) {
                return Err("installed withdrawal cannot inspect a foreign or busy dispatch".into());
            }
            crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|e|e.to_string())?;
            let mut active=self.outputs.iter().map(|output|{
                let mut route=output.route;route.original_fb=output.front;route
            }).collect::<Vec<_>>();
            let mut timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
            active.sort_unstable_by_key(|r|u32::from(r.connector));
            timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            let original=NativeOutputTopology{active};
            let (mut current,mut current_timings)=inspect_stable_active_outputs_with_timings(self.card)?;
            current.active.sort_unstable_by_key(|r|u32::from(r.connector));
            current_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            if verify_unchanged_scanout_epoch(&original,&timings,&current,&current_timings).is_ok() {
                return Ok(None);
            }
            if original.active.len()!=2 || !self.ready_for_selected_refresh() {
                return Err("changed installed topology is not an idle original two-head cohort".into());
            }
            let survivor=current.single_active()?;
            let removed=original.active.iter().find(|r|r.connector!=survivor.connector)
                .ok_or("lost named original connector")?.connector;
            verify_single_preview_survivor(&original,&timings,removed,&current,&current_timings)?;
            // Read the connector state twice around another complete
            // stable KMS route/timing inspection. A disabled connected
            // output, unknown connector or changed surviving mode is not
            // eligible, even if the active inventory has become one.
            let check_connectors=||->Result<(),String>{
                let resources=self.card.resource_handles().map_err(|e|e.to_string())?;
                if !resources.connectors().contains(&removed) || !resources.connectors().contains(&survivor.connector) {
                    return Err("withdrawal connector identity disappeared".into());
                }
                for &id in resources.connectors() {
                    let descriptor=self.card.get_connector(id,false).map_err(|e|e.to_string())?;
                    if id==survivor.connector {
                        if descriptor.state()!=connector::State::Connected {
                            return Err("surviving connector has no stable connection".into());
                        }
                    } else if descriptor.state()!=connector::State::Disconnected {
                        return Err("unexpected connected or unknown connector during withdrawal".into());
                    }
                }
                Ok(())
            };
            check_connectors()?;
            let (mut again,mut again_timings)=inspect_stable_active_outputs_with_timings(self.card)?;
            again.active.sort_unstable_by_key(|r|u32::from(r.connector));
            again_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            verify_unchanged_scanout_epoch(&current,&current_timings,&again,&again_timings)?;
            check_connectors()?;
            crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|e|e.to_string())?;
            Ok(Some(InstalledIdleWithdrawal{epoch:self.epoch,previous:original,timings,
                pairs:self.outputs.iter().map(|output|(output.route.connector,output.buffers)).collect(),
                removed,survivor:survivor.connector}))
        })();
        // This is a read-only boundary observation. The caller must park
        // on uncertainty (never read a frame or submit a KMS change), then
        // either obtain a stable candidate or abandon the entire lease.
        result
    }

    /// Return fronts only from a settled, re-read kernel topology. This
    /// does not grant input admission or wait for an outstanding flip.
    pub(crate) fn checked_current_fronts(
        &mut self,
    ) -> Result<(MultiOutputScanoutEpoch, Vec<(u32, u32, u32)>), String> {
        if !self.verify_quiescent_topology()? {
            return Err("protected presentation still has pending flips".into());
        }
        let epoch = self.presentation_epoch().ok_or("presentation lease revoked")?;
        let fronts = self.outputs.iter().map(|output| {
            (output.route.connector.into(), output.route.crtc.into(), output.front.into())
        }).collect();
        Ok((epoch, fronts))
    }

    /// Capture every settled kernel route, then reserve a complete repaint.
    /// This queues no flip and cannot acknowledge coverage on its own. The
    /// caller must supply a protected painter, not a desktop scene painter.
    pub(crate) fn prepare_protected_repaint(
        &mut self,
    ) -> Result<(MultiOutputScanoutEpoch, Vec<(u32, u32)>), String> {
        let (epoch, fronts) = self.checked_current_fronts()?;
        if fronts.is_empty() {
            return Err("protected repaint requires active displays".into());
        }
        let routes = fronts.into_iter().map(|(connector, crtc, _)| (connector, crtc))
            .collect::<Vec<_>>();
        for &(output, _) in &routes {
            if !self.damage.invalidate_output(output) {
                self.revoke();
                return Err("protected repaint has no matching output damage route".into());
            }
        }
        Ok((epoch, routes))
    }

    fn ready_for_selected_refresh(&self)->bool {
        !self.revoked && self.pending_damage.is_empty() && self.dirty_outputs().is_empty() &&
            !self.outputs.is_empty() && self.outputs.iter().all(|o|
                o.pending.is_none() && o.buffers.contains(&o.front) &&
                self.router.ready_for_first_wake_flip(o.route.crtc))
    }

    /// Prepare a same-extent mode change while every existing route, front
    /// and flip ledger is still owned and idle; no KMS writes or allocations
    /// of new scanout buffers. The caller retains lease/event ownership.
    pub fn prepare_selected_refresh(
        &mut self,connector:connector::Handle,candidate:drm::control::Mode,
    )->Result<PreparedSelectedRefresh,String> {
        use crate::native_output_topology::{NativeOutputTopology,SelectedRefreshPlan};
        if !self.ready_for_selected_refresh() {
            return Err("cannot prepare refresh on a busy or foreign scanout".into());
        }
        if !self.verify_quiescent_topology()? {
            return Err("refresh plan lost its idle scanout".into());
        }
        let routes=NativeOutputTopology{active:self.outputs.iter().map(|output|{
            let mut route=output.route;
            route.original_fb=output.front;
            route
        }).collect()};
        let timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
        let scanout=SelectedRefreshPlan::from_observation(
            &routes,&timings,connector,candidate,|mode|crate::outputs::exact_mode_key(&mode))?;
        Ok(PreparedSelectedRefresh{epoch:self.epoch,operation:None,scanout})
    }

    /// Recover the frozen observation only for this presenter's live epoch.
    /// This does not re-check the seat/DRM lease or any operating-system event.
    pub fn selected_refresh_observation<'plan>(
        &self,prepared:&'plan PreparedSelectedRefresh,
    )->Result<&'plan crate::native_output_topology::SelectedRefreshPlan<drm::control::Mode>,String>{
        if self.presentation_epoch()!=Some(prepared.epoch) {
            return Err("prepared refresh belongs to an expired scanout acquisition".into());
        }
        Ok(&prepared.scanout)
    }

    /// The output IDs requiring a new render, including newer damage on
    /// an output still busy scanning a previous scene generation.
    pub fn dirty_outputs(&self)->Vec<u32> {
        self.damage.layout().outputs().iter().filter_map(|rect|
            self.damage.pending(rect.id).map(|_|rect.id)).collect()
    }

    /// Snapshot the outstanding generations. No client callback may use
    /// the absence of an entry as proof of presentation after revocation.
    pub fn pending_generations(&self)->Vec<(u32,u64)> {
        self.outputs.iter().filter_map(|output|
            output.pending.map(|pending|(u32::from(output.route.connector),pending.generation)))
            .collect()
    }

    pub fn layout(&self)->&crate::output_layout::OutputLayout { self.damage.layout() }
    pub fn scaled_layout(&self)->&crate::output_scale::ScaledDesktopLayout { &self.scaled_layout }

    // Only the protected wake owner may transfer the monotonic catalog
    // revision onto the newly verified physical route. For an explicitly
    // pinned kept-software seed, re-stage the same logical projection;
    // no kernel modeset or authentication is implied by this handoff.
    pub(crate) fn adopt_verified_display_resume(
        &mut self,seed:&crate::output_scale::InstalledDisplayResumeSeed,
    )->Result<(),String> {
        if self.revoked || !self.verify_quiescent_topology()? {
            return Err("display resume revision requires a live quiescent fresh route".into());
        }
        let next=seed.reconcile_verified_raw_acquisition(&self.scaled_layout)
            .ok_or("display resume projection differs from its settled original raw cohort")?;
        // A kept software projection may differ from the newly acquired
        // normal 100% raw layout. Install it through the ordinary verified
        // projection path while the fresh protected epoch is still fenced.
        // No raw mode writes, client pixels or input authority are granted.
        if self.scaled_layout.projections()!=next.projections() &&
            !self.reconfigure_projected_layout(next.projections().to_vec())? {
            return Err("display resume could not stage its exact kept projection".into());
        }
        if self.scaled_layout.projections()!=next.projections() ||
            self.scaled_layout.logical().outputs()!=next.logical().outputs() {
            return Err("display resume staged a foreign projection".into());
        }
        self.scaled_layout=next;
        Ok(())
    }

    /// Compute Wayland labels from this dispatcher's acquired CRTC
    /// timings. The same timing objects are checked at flip completion.
    pub fn active_output_modes(&self)->Result<crate::outputs::ActiveOutputModes,&'static str> {
        if self.revoked {return Err("cannot publish modes from a revoked scanout epoch");}
        let routes=crate::native_output_topology::NativeOutputTopology {
            active:self.outputs.iter().map(|output|output.route).collect(),
        };
        let timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
        crate::outputs::ActiveOutputModes::from_routes(&routes,&timings)
    }

    /// Apply compositor-local placement/scale only, never a DRM modeset.
    /// A physical mode or connector change requires a new acquisition.
    /// All changed logical mappings require full repaint; old in-flight
    /// snapshots cannot acknowledge that damage.
    pub fn reconfigure_scaled_layout(&mut self,outputs:Vec<crate::output_scale::ScaledOutput>)
        ->Result<bool,String> {
        use crate::{native_mode_preview::OutputOrientation::Normal,output_scale::ScanoutProjection};
        if self.scaled_layout.projections().iter().any(|mapping|mapping.orientation()!=Normal) {
            return Err("unoriented reconfiguration would discard an acquired output projection".into());
        }
        let projections=outputs.into_iter().map(|head|
            ScanoutProjection::new(head,Normal).ok_or("invalid unoriented output projection"))
            .collect::<Result<Vec<_>,_>>()?;
        self.reconfigure_projected_layout(projections)
    }

    /// The caller must stage the renderer and Wayland transform together.
    /// This checks the raw connector geometry and changes scheduling only.
    pub(crate) fn reconfigure_projected_layout(&mut self,projections:Vec<crate::output_scale::ScanoutProjection>)
        ->Result<bool,String> {
        if self.revoked {return Err("multi-output DRM epoch revoked".into());}
        // A logical layout change must never let a receipt from an old
        // placement satisfy a scene barrier created for the new placement.
        // Apply only at a quiescent boundary; callers may queue the desired
        // settings and retry after all old flips and callbacks are retired.
        if self.outputs.iter().any(|o|o.pending.is_some()) {
            return Err("logical layout change requires a quiescent output set".into());
        }
        self.verify_quiescent_topology()?;
        if projections.len()!=self.outputs.len() ||
            projections.iter().map(|mapping|mapping.native_head()).any(|head|
                !self.damage.layout().get(head.id).is_some_and(|rect|
                    (rect.width,rect.height)==(head.physical_width,head.physical_height))) {
            return Err("logical layout does not match acquired physical connector modes".into());
        }
        let changed=self.scaled_layout.reconfigure_projected(projections)
            .map_err(|error|format!("invalid projected output layout: {error:?}"))?;
        if changed {
            for output in &self.outputs {
                self.damage.invalidate_output(u32::from(output.route.connector));
            }
        }
        Ok(changed)
    }

    /// Translate logical damage to output-local physical pixels. Translate
    /// again into the internal physical damage atlas only; never confuse
    /// logical desktop placement with GETCRTC framebuffer offsets.
    pub fn invalidate_logical(&mut self,x:i32,y:i32,width:u32,height:u32) {
        for (id,region) in self.scaled_layout.damage(x,y,width,height) {
            if let Some(rect)=self.damage.layout().get(id) {
                self.damage.invalidate(rect.x+region.x as i32,rect.y+region.y as i32,
                    region.width as usize,region.height as usize);
            }
        }
    }

    /// Invalidation is desktop-global; each output receives its clipped
    /// local damage, including windows crossing a monitor boundary.
    pub fn invalidate(&mut self,x:i32,y:i32,width:usize,height:usize) {
        self.damage.invalidate(x,y,width,height);
    }

    pub fn invalidate_output(&mut self,connector:connector::Handle)->bool {
        self.damage.invalidate_output(u32::from(connector))
    }

    /// Render eligible dirty outputs independently. The renderer must
    /// repaint the WHOLE chosen back buffer and finish its GPU fence before
    /// returning Ok. Partial damage is scheduling information, not a proof
    /// that an alternating BO contains the previous frame. No busy or clean
    /// output is rendered. A render failure invalidates the device epoch.
    /// The callback owns actual GPU rendering; this function only selects
    /// the safe FB and submits real DRM EVENT flips.
    pub fn render_dirty_outputs(
        &mut self,generation:u64,timeout:std::time::Duration,
        mut render:impl FnMut(crate::output_scale::ScaledOutput,framebuffer::Handle,
            &crate::damage_regions::OutputDamageFrame)->Result<(),String>,
    )->Result<usize,String> {
        use crate::native_mode_preview::OutputOrientation::Normal;
        if self.scaled_layout.projections().iter().any(|mapping|mapping.orientation()!=Normal) {
            return Err("unoriented renderer cannot schedule a projected output".into());
        }
        self.render_projected_dirty_outputs(generation,timeout,|mapping,fb,damage|
            render(mapping.native_head(),fb,damage))
    }

    /// The mapping carries raw BO dimensions and the upright desktop extent
    /// separately. The renderer must use the same transform as raw damage.
    pub(crate) fn render_projected_dirty_outputs(
        &mut self,generation:u64,timeout:std::time::Duration,
        mut render:impl FnMut(crate::output_scale::ScanoutProjection,framebuffer::Handle,
            &crate::damage_regions::OutputDamageFrame)->Result<(),String>,
    )->Result<usize,String> {
        self.check_deadlines(std::time::Instant::now())?;
        // Check ALL outputs before starting a fresh render batch, even
        // those which have no pending damage and would otherwise be skipped.
        let was_quiescent=self.verify_quiescent_topology()?;
        let ready=self.outputs.iter().filter_map(|output|{
            if output.pending.is_some() {return None;}
            let id=u32::from(output.route.connector);
            let damage=self.damage.pending(id)?;
            let projection=*self.scaled_layout.projections().iter().find(|p|p.native_head().id==id)?;
            let fb=output.buffers.iter().copied().find(|fb|*fb!=output.front)?;
            Some((output.route.connector,fb,projection,damage))
        }).collect::<Vec<_>>();
        let PreparedOutputBatch(ready)=match prepare_output_batch(ready,|(_,fb,rect,damage)|
            render(*rect,*fb,damage)) {
            Ok(prepared)=>prepared,
            Err(error)=>{
                // Keep the installed scanouts: an individual failed draw
                // has not yet issued a single flip from this cohort.
                self.revoke();
                return Err(error);
            },
        };
        let count=ready.len();
        if count==0 {return Ok(0);}
        self.check_deadlines(std::time::Instant::now())?;
        if count>1 && was_quiescent && !self.verify_quiescent_topology()? {
            self.revoke();
            return Err("display cohort changed while rendering its back buffers".into());
        }
        for (connector,fb,_,damage) in ready {
            self.queue(connector,fb,generation,timeout)?;
            self.pending_damage.insert(u32::from(connector),damage);
        }
        Ok(count)
    }

    /// The caller must retain all front and pending buffers until rollback
    /// has finished. Revoking event authority is not a framebuffer release.
    pub fn revoke(&mut self) {
        self.revoked=true;
        self.router.revoke();
        for output in &mut self.outputs {output.ledger.revoke();}
    }

    pub fn check_deadlines(&mut self, now:std::time::Instant)->Result<(),String> {
        if self.revoked {return Err("multi-output DRM epoch revoked".into());}
        if self.outputs.iter().any(|o|o.pending.is_some_and(|p|now>=p.deadline)) {
            self.revoke();
            return Err("multi-output DRM flip deadline expired".into());
        }
        Ok(())
    }

    /// Submit a real EVENT flip for one output. Other independent outputs
    /// can be submitted before this output completes. No fake ACK on ioctl.
    /// Only call while the acquired libseat generation is still active.
    pub fn queue(
        &mut self,connector:connector::Handle,fb:framebuffer::Handle,
        generation:u64,timeout:std::time::Duration,
    )->Result<(),String> {
        let result=self.queue_inner(connector,fb,generation,timeout);
        if result.is_err() {self.revoke();}
        result
    }

    fn queue_inner(
        &mut self,connector:connector::Handle,fb:framebuffer::Handle,
        generation:u64,timeout:std::time::Duration,
    )->Result<(),String> {
        use drm::control::PageFlipFlags;
        let now=std::time::Instant::now();
        self.check_deadlines(now)?;
        if timeout.is_zero() {return Err("zero multi-output flip timeout".into());}
        let deadline=now.checked_add(timeout).ok_or("multi-output flip deadline overflow")?;
        let output=self.outputs.iter_mut().find(|o|o.route.connector==connector)
            .ok_or("unknown multi-output connector")?;
        if output.pending.is_some() || !output.buffers.contains(&fb) || output.front==fb {
            return Err("invalid or busy multi-output back buffer".into());
        }
        let route=output.route;
        let timing=output.timing;
        if !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
            self.card,route.crtc,route.connector,route.original_encoder,output.front,
            (route.width,route.height),timing.mode,timing.position,
        )? {
            return Err("multi-output DRM route changed before page flip".into());
        }
        output.ledger.begin_flip().map_err(|e|format!("output flip ledger: {e:?}"))?;
        self.card.page_flip(route.crtc,fb,PageFlipFlags::EVENT,None)
            .map_err(|e|format!("multi-output page flip: {e}"))?;
        self.router.arm_flip(route.crtc)?;
        output.pending=Some(PendingOutputFlip{fb,generation,deadline});
        Ok(())
    }

    /// Call exclusively on readability of the same captured DRM FD.
    /// A failed receipt revokes the whole acquisition epoch and returns
    /// no partial success batch. Unchanged outputs do not block a completed
    /// output, and events from a different CRTC cannot retire its buffer.
    pub fn receive_ready(&mut self)->Result<Vec<MultiOutputFlipReceipt>,String> {
        let result=self.receive_inner();
        match result {
            Ok(receipts)=>{
                // Commit only after the ENTIRE received batch was checked.
                // New damage while a flip was pending survives the ACK.
                for receipt in &receipts {
                    if let Some(frame)=self.pending_damage.remove(&u32::from(receipt.connector)) {
                        self.damage.confirm_presented(&frame);
                    }
                }
                Ok(receipts)
            },
            Err(error)=>{
                self.revoke();
                Err(error)
            },
        }
    }

    fn receive_inner(&mut self)->Result<Vec<MultiOutputFlipReceipt>,String> {
        self.check_deadlines(std::time::Instant::now())?;
        self.router.receive_ready(self.card)?;
        self.check_deadlines(std::time::Instant::now())?;
        let mut receipts=Vec::new();
        let mut measured=Vec::new();
        let trace_enabled=self.physical_trace.is_some();
        for output in &mut self.outputs {
            let Some(pending)=output.pending else {continue;};
            let route=output.route;
            let timing=output.timing;
            let Some((vblank,timestamp))=self.router.take_with_timestamp(route.crtc)? else {continue;};
            if std::time::Instant::now()>=pending.deadline ||
                !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    self.card,route.crtc,route.connector,route.original_encoder,pending.fb,
                    (route.width,route.height),timing.mode,timing.position,
                )? || std::time::Instant::now()>=pending.deadline {
                return Err("multi-output KMS completion did not match owned framebuffer or deadline".into());
            }
            let was_unreliable=output.ledger.unreliable_vm_counter();
            let completion=if self.qemu_counter {
                output.ledger.complete_vm_flip(vblank)
            } else {
                output.ledger.complete_flip(vblank)
            };
            completion.map_err(|e|format!("output vblank: {e:?}"))?;
            if !was_unreliable && output.ledger.unreliable_vm_counter() {
                println!("MELANIA_NATIVE_QEMU_MULTI_OUTPUT_COUNTER_REPEATED crtc={} raw={vblank}",
                    u32::from(route.crtc));
            }
            output.front=pending.fb;
            output.pending=None;
            receipts.push(MultiOutputFlipReceipt{connector:route.connector,crtc:route.crtc,
                framebuffer:pending.fb,generation:pending.generation,vblank});
            if trace_enabled {measured.push((u32::from(route.connector),u32::from(route.crtc),timestamp));}
        }
        self.check_deadlines(std::time::Instant::now())?;
        // Before exposing the final receipts, verify every now-idle CRTC,
        // including monitors untouched by this scene generation.
        self.verify_quiescent_topology()?;
        // Never publish timestamps from a partially failed receipt batch.
        if let Some(trace)=self.physical_trace.as_mut() {
            for (connector,crtc,ns) in measured {trace.record(connector,crtc,ns);}
        }
        Ok(receipts)
    }
}

impl NativeMultiOutputFlips<'_,smithay::backend::drm::DrmDeviceFd> {
    /// A true full mode-change receipt may replace the raw swapchains
    /// inside the SAME physical route acquisition. The old dispatcher
    /// must have been idle before the atomic write; never recapture an
    /// arbitrary kernel mode after a topology/seat error. Re-anchor
    /// every flip ledger to its actual routed modeset event. The caller
    /// still owns all BOs and must verify the scene/Wayland publication,
    /// then issue the ordinary full-damage repaint before taking new work.
    /// Separate protected-only raw wake adoption. Consume the actual
    /// atomic receipt without recapturing an unrelated device or inventing
    /// an ordinary authorization. Keep the same protected old acquisition
    /// identity; a complete newly rendered black repaint is still required
    /// before the password editor can be bound or the uncertainty cleared.
    #[allow(dead_code)]
    pub(crate) fn adopt_installed_protected_raw_wake(
        &mut self,receipt:&crate::native_atomic_output_test::InstalledProtectedRawWakeReceipt,
        lease:crate::native_presentation_guard::PresentationToken,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
        seed:&crate::output_scale::InstalledDisplayResumeSeed,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),String> {
        use crate::native_output_topology::{NativeOutputTopology,verify_unchanged_scanout_epoch};
        let result=(||->Result<(),String>{
            if !self.ready_for_selected_refresh() || receipt.epoch!=self.epoch ||
                receipt.lease!=lease || lease.protected_generation().is_none() {
                return Err("protected raw wake handoff lost original idle protected acquisition".into());
            }
            let before=NativeOutputTopology{active:self.outputs.iter().map(|output|{
                let mut route=output.route;route.original_fb=output.front;route
            }).collect()};
            let timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
            verify_unchanged_scanout_epoch(&before,&timings,&receipt.before,&receipt.before_timings)?;
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            let fronts=receipt.after.active.iter().map(|route|(route.connector,route.original_fb)).collect::<Vec<_>>();
            let mut next=Self::capture_at_fronts(self.card,swapchains,Some(&fronts))?;
            next.require_startup_epoch(&receipt.after,&receipt.after_timings)?;
            next.epoch=self.epoch;
            next.qemu_counter=self.qemu_counter;
            // The new physically acquired raw mode is now the kept raw
            // extent. Transfer only the previously pinned software layout
            // and next revision, not old frame or input authority.
            for output in &mut next.outputs {
                let mut events=receipt.events.iter().filter(|(crtc,_)|*crtc==output.route.crtc);
                let (_,sequence)=events.next().ok_or("missing actual protected modeset CRTC event")?;
                if events.next().is_some(){return Err("duplicate actual protected modeset CRTC event".into());}
                output.ledger.anchor_verified_modeset(*sequence)
                    .map_err(|error|format!("protected raw wake ledger anchor: {error:?}"))?;
            }
            next.adopt_verified_display_resume(seed)?;
            let (_,routes)=next.prepare_protected_repaint()?;
            if !next.verify_quiescent_topology()? ||
                routes.len()!=next.outputs.len() || next.dirty_outputs().len()!=next.outputs.len() {
                return Err("protected raw wake lost complete fresh repaint obligation".into());
            }
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            self.transfer_physical_trace(&mut next);
            *self=next;
            Ok(())
        })();
        if result.is_err(){self.revoke();}
        result
    }

    pub(crate) fn adopt_installed_resolution(
        &mut self,receipt:&crate::native_atomic_output_test::InstalledResolutionReceipt,
        swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
        staged:&crate::output_scale::ScaledDesktopLayout,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),String> {
        use crate::native_output_topology::{NativeOutputTopology,verify_unchanged_scanout_epoch};
        let result=(||->Result<(),String>{
            if !self.ready_for_selected_refresh() || receipt.scope.routing_revision!=self.epoch.generation().get() ||
                receipt.scope.presentation.normal_generation().is_none() || receipt.generation==0 {
                return Err("installed resolution handoff lost original idle scanout".into());
            }
            // Do not call verify_quiescent_topology on the predecessor:
            // the verified atomic modeset already changed the kernel mode.
            // Compare its frozen actual before witness to retained fronts.
            let before=NativeOutputTopology{active:self.outputs.iter().map(|output|{
                let mut route=output.route;route.original_fb=output.front;route
            }).collect()};
            let timings=self.outputs.iter().map(|output|output.timing).collect::<Vec<_>>();
            verify_unchanged_scanout_epoch(&before,&timings,&receipt.before,&receipt.before_timings)?;
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            let fronts=receipt.after.active.iter().map(|route|(route.connector,route.original_fb)).collect::<Vec<_>>();
            let mut next=Self::capture_at_fronts(self.card,swapchains,Some(&fronts))?;
            next.require_startup_epoch(&receipt.after,&receipt.after_timings)?;
            // This is a qualified same-seat/route handoff, not permission
            // to reuse a withdrawn/revoked route or another acquisition.
            next.epoch=self.epoch;
            next.qemu_counter=self.qemu_counter;
            next.scaled_layout=self.scaled_layout.clone();
            if !next.reconfigure_projected_layout(staged.projections().to_vec())? ||
                next.scaled_layout.projections()!=staged.projections() {
                return Err("installed resolution dispatcher did not adopt the staged raw layout".into());
            }
            for output in &mut next.outputs {
                let mut events=receipt.events.iter().filter(|(crtc,_)|*crtc==output.route.crtc);
                let (_,sequence)=events.next().ok_or("missing actual modeset event for installed CRTC")?;
                if events.next().is_some() {return Err("duplicate actual modeset CRTC event".into());}
                output.ledger.anchor_verified_modeset(*sequence)
                    .map_err(|error|format!("installed modeset ledger anchor: {error:?}"))?;
            }
            if !next.verify_quiescent_topology()? ||
                next.dirty_outputs().len()!=next.outputs.len() {
                return Err("installed modeset adoption lost verified complete repaint obligation".into());
            }
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            self.transfer_physical_trace(&mut next);
            *self=next;
            println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_DISPATCH_ADOPTED generation={} restored={}",
                receipt.generation,receipt.restored);
            Ok(())
        })();
        if result.is_err() {self.revoke();}
        result
    }


    /// Adopt an actually reconnected old connector on a wholly new
    /// two-head routing epoch. The survivor keeps its true monotonic
    /// flip ledger. No returned receipt authorizes a client frame until
    /// both heads have been freshly rendered and independently confirmed.
    #[allow(dead_code)]
    pub(crate) fn adopt_installed_reconnect(
        &mut self,receipt:&crate::native_atomic_output_test::InstalledReconnectReceipt,
        staged:&crate::output_scale::ScaledDesktopLayout,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<MultiOutputScanoutEpoch,String> {
        let result=(||->Result<MultiOutputScanoutEpoch,String>{
            let plan=&receipt.plan;
            if !self.ready_for_selected_refresh() || self.outputs.len()!=1 ||
                self.epoch.generation().get()!=plan.scope.routing_revision ||
                plan.scope.presentation.normal_generation().is_none() {
                return Err("reconnect lost the original idle surviving dispatch epoch".into());
            }
            let old=&self.outputs[0];
            let mut expected=old.route;expected.original_fb=old.front;
            if expected!=plan.survivor || old.timing!=plan.survivor_timing ||
                old.buffers!=receipt.survivor_owned() ||
                receipt.new_pair.iter().any(|fb|old.buffers.contains(fb)) {
                return Err("reconnect receipt changed survivor owned scanout".into());
            }
            let [survivor]=self.scaled_layout.projections() else {return Err("reconnect lacks original survivor projection".into());};
            let survivor_id=u32::from(plan.survivor.connector);
            let returning_id=u32::from(plan.returning.connector);
            if staged.projections().len()!=2 || survivor.native_head().id!=survivor_id ||
                staged.projections().iter().find(|p|p.native_head().id==survivor_id)!=Some(survivor) {
                return Err("reconnect changed original surviving logical projection".into());
            }
            let returning=staged.projections().iter().find(|p|p.native_head().id==returning_id)
                .ok_or("reconnect lost returning logical projection")?.native_head();
            if (returning.physical_width,returning.physical_height)!=(u32::from(plan.returning.width),u32::from(plan.returning.height)) {
                return Err("reconnect returning projection does not fit exact raw mode".into());
            }
            let owned=[(plan.survivor.connector,old.buffers),(plan.returning.connector,receipt.new_pair)];
            let fronts=[(plan.survivor.connector,old.front),(plan.returning.connector,receipt.new_pair[0])];
            receipt.verify_repaint_fronts(self.card,&fronts,&mut guard).map_err(|error|error.to_string())?;
            let mut next=Self::capture_at_fronts(self.card,&owned,Some(&fronts))?;
            if next.epoch==self.epoch {return Err("reconnect did not retire the predecessor routing epoch".into());}
            next.require_startup_epoch(&receipt.routes,&receipt.timings)?;
            next.qemu_counter=self.qemu_counter;
            next.scaled_layout=self.scaled_layout.clone();
            let mut dirty=vec![survivor_id,returning_id];dirty.sort_unstable();
            let reflowed=next.reconfigure_projected_layout(staged.projections().to_vec())?;
            let mut observed_dirty=next.dirty_outputs();observed_dirty.sort_unstable();
            if !reflowed || next.scaled_layout.projections()!=staged.projections() ||
                observed_dirty!=dirty || !next.verify_quiescent_topology()? {
                return Err("reconnect did not stage a fresh full two-head repaint".into());
            }
            receipt.verify_repaint_fronts(self.card,&fronts,&mut guard).map_err(|error|error.to_string())?;
            let retained=next.outputs.iter_mut().find(|output|output.route.connector==plan.survivor.connector)
                .ok_or("reconnect lost surviving vblank ledger owner")?;
            retained.ledger=std::mem::take(&mut self.outputs[0].ledger);
            let epoch=next.epoch;
            self.revoke();
            self.transfer_physical_trace(&mut next);
            *self=next;
            println!("MELANIA_NATIVE_INSTALLED_RECONNECT_DISPATCH_ADOPTED routing_revision={} survivor={} returning={}",
                epoch.generation(),survivor_id,returning_id);
            Ok(epoch)
        })();
        if result.is_err() {self.revoke();}
        result
    }

    /// The other connector was actually detached; the selected survivor
    /// then genuinely restored its original raw timing on its retained
    /// owned pair. Bind both proofs to the old idle dispatcher and
    /// re-anchor only the actual modeset CRTC's vblank ledger, under a
    /// completely new one-head routing epoch.
    #[allow(dead_code)]
    pub(crate) fn adopt_installed_withdrawal_raw_restored(
        &mut self,receipt:&crate::native_atomic_output_test::InstalledWithdrawalRawRestore,
        staged:&crate::output_scale::ScaledDesktopLayout,
        original:crate::output_scale::ScanoutProjection,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<MultiOutputScanoutEpoch,String> {
        let result=(||->Result<MultiOutputScanoutEpoch,String>{
            let detached=&receipt.detached;
            let restored=&receipt.restored;
            if !self.ready_for_selected_refresh() || self.outputs.len()!=2 ||
                detached.scope.routing_revision!=self.epoch.generation().get() ||
                detached.scope!=restored.scope || detached.generation!=restored.generation ||
                detached.generation==0 || detached.scope.presentation.normal_generation().is_none() {
                return Err("raw withdrawal rollback lost original two-head dispatch epoch".into());
            }
            let old=self.outputs.iter().find(|output|output.route.connector==detached.survivor.connector)
                .ok_or("raw withdrawal rollback lost selected survivor")?;
            let gone=self.outputs.iter().find(|output|output.route.connector==detached.removed.connector)
                .ok_or("raw withdrawal rollback lost removed route")?;
            let mut expected=old.route;expected.original_fb=old.front;
            let mut expected_gone=gone.route;expected_gone.original_fb=gone.front;
            if expected!=detached.survivor || expected_gone!=detached.removed ||
                old.timing!=detached.survivor_timing || old.buffers!=detached.survivor_owned ||
                gone.buffers!=detached.removed_owned || detached.removed!=restored.removed ||
                receipt.retired_candidate!=old.buffers ||
                restored.survivor_owned.iter().any(|fb|old.buffers.contains(fb) || gone.buffers.contains(fb)) {
                return Err("raw withdrawal rollback receipt changed frozen predecessor route/pair".into());
            }
            let [projection]=staged.projections() else {return Err("raw withdrawal rollback missing sole original projection".into());};
            let live=self.scaled_layout.projections().iter().find(|mapping|mapping.native_head().id==u32::from(restored.survivor.connector))
                .ok_or("raw withdrawal rollback lost prior selected projection")?;
            let raw=projection.native_head();
            if !crate::output_scale::installed_withdrawal_survivor_raw_restore_matches(*live,*projection,original) ||
                raw.id!=u32::from(restored.survivor.connector) ||
                (raw.physical_width,raw.physical_height)!=(u32::from(restored.survivor.width),u32::from(restored.survivor.height)) {
                return Err("raw withdrawal rollback differs from exact original surviving projection".into());
            }
            let front=restored.survivor.original_fb;
            receipt.verify_survivor_front(self.card,front,&mut guard).map_err(|error|error.to_string())?;
            let mut next=Self::capture_at_fronts(self.card,&[(restored.survivor.connector,restored.survivor_owned)],
                Some(&[(restored.survivor.connector,front)]))?;
            if self.epoch==next.epoch {return Err("raw withdrawal rollback did not create a new routing epoch".into());}
            next.require_startup_epoch(&crate::native_output_topology::NativeOutputTopology{active:vec![restored.survivor]},
                std::slice::from_ref(&restored.survivor_timing))?;
            next.qemu_counter=self.qemu_counter;
            next.scaled_layout=self.scaled_layout.clone();
            if !next.reconfigure_projected_layout(staged.projections().to_vec())? ||
                next.scaled_layout.projections()!=staged.projections() ||
                next.dirty_outputs()!=vec![raw.id] || !next.verify_quiescent_topology()? {
                return Err("raw withdrawal rollback cannot stage fresh survivor repaint".into());
            }
            next.outputs[0].ledger.anchor_verified_modeset(receipt.actual_modeset_sequence)
                .map_err(|error|format!("raw withdrawal survivor modeset ledger anchor: {error:?}"))?;
            receipt.verify_survivor_front(self.card,front,&mut guard).map_err(|error|error.to_string())?;
            let epoch=next.epoch;
            self.revoke();
            self.transfer_physical_trace(&mut next);
            *self=next;
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_RAW_DISPATCH_ADOPTED generation={} routing_revision={} connector={}",
                restored.generation,epoch.generation(),raw.id);
            Ok(epoch)
        })();
        if result.is_err() {self.revoke();}
        result
    }

    /// Rebind the dispatcher after a genuinely verified one-head detach.
    /// Unlike a same-route timing change, a removed connector necessarily
    /// retires the previous routing epoch. Preserve the surviving CRTC's
    /// real monotonic flip ledger, but never let a receipt from the two-head
    /// epoch authorize publication in the new one-head cohort.
    #[allow(dead_code)]
    pub(crate) fn adopt_installed_withdrawal(
        &mut self,receipt:&crate::native_atomic_output_test::InstalledWithdrawalReceipt,
        staged:&crate::output_scale::ScaledDesktopLayout,
        restore:Option<crate::output_scale::ScanoutProjection>,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<MultiOutputScanoutEpoch,String> {
        let result=(||->Result<MultiOutputScanoutEpoch,String>{
            if !self.ready_for_selected_refresh() || self.outputs.len()!=2 ||
                receipt.scope.routing_revision!=self.epoch.generation().get() ||
                receipt.scope.presentation.normal_generation().is_none() || receipt.generation==0 {
                return Err("installed withdrawal lost the original idle two-head epoch".into());
            }
            // The orphan is already gone. Compare against frozen owned
            // dispatch routes; never revalidate the predecessor as live.
            let survivor=self.outputs.iter().position(|output|
                output.route.connector==receipt.survivor.connector).ok_or("withdrawal lost surviving original dispatch route")?;
            let removed=self.outputs.iter().position(|output|
                output.route.connector==receipt.removed.connector).ok_or("withdrawal lost removed original dispatch route")?;
            let old=&self.outputs[survivor];
            let gone=&self.outputs[removed];
            let mut expected=old.route;expected.original_fb=old.front;
            let mut expected_gone=gone.route;expected_gone.original_fb=gone.front;
            if survivor==removed || expected!=receipt.survivor || expected_gone!=receipt.removed ||
                old.timing!=receipt.survivor_timing || old.buffers!=receipt.survivor_owned || gone.buffers!=receipt.removed_owned {
                return Err("withdrawal receipt did not match the retained dispatcher ownership".into());
            }
            let [projection]=staged.projections() else {return Err("withdrawal has no sole surviving projection".into());};
            let previous=self.scaled_layout.projections().iter().find(|p|p.native_head().id==u32::from(receipt.survivor.connector))
                .ok_or("withdrawal lost original surviving projection")?;
            let raw=projection.native_head();
            if !crate::output_scale::installed_withdrawal_survivor_projection_matches(*previous,*projection,restore) {
                return Err("withdrawal did not preserve raw mode and independently qualified surviving projection".into());
            }
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            let pair=old.buffers;
            let front=old.front;
            let mut next=Self::capture_at_fronts(self.card,&[(receipt.survivor.connector,pair)],
                Some(&[(receipt.survivor.connector,front)]))?;
            if next.epoch==self.epoch {return Err("withdrawal did not allocate a new routing identity".into());}
            next.require_startup_epoch(&crate::native_output_topology::NativeOutputTopology{active:vec![receipt.survivor]},
                std::slice::from_ref(&receipt.survivor_timing))?;
            next.qemu_counter=self.qemu_counter;
            next.scaled_layout=self.scaled_layout.clone();
            if !next.reconfigure_projected_layout(staged.projections().to_vec())? ||
                next.scaled_layout.projections()!=staged.projections() ||
                next.dirty_outputs()!=vec![raw.id] || !next.verify_quiescent_topology()? {
                return Err("withdrawal did not stage a fresh survivor repaint in the new epoch".into());
            }
            receipt.verify_current(self.card,&mut guard).map_err(|error|error.to_string())?;
            // No modeset touched this survivor. Move its actual ledger,
            // not a fabricated vblank or old ordinary frame completion.
            next.outputs[0].ledger=std::mem::take(&mut self.outputs[survivor].ledger);
            let epoch=next.epoch;
            self.revoke();
            self.transfer_physical_trace(&mut next);
            *self=next;
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_DISPATCH_ADOPTED generation={} routing_revision={} connector={}",
                receipt.generation,epoch.generation(),raw.id);
            Ok(epoch)
        })();
        if result.is_err() {self.revoke();}
        result
    }

    /// Execute a selected leg on the original owned descriptor. The outer
    /// supervisor must park all other DRM readers and submitters and retain
    /// console recovery until the caller verifies the full UI transaction.
    /// This adopts only one scanout timing: it does not publish a Wayland
    /// output, retire a scene barrier, or accept confirmation.
    #[allow(dead_code)] // Integration requires an outer live-session owner.
    pub(crate) fn write_prepared_selected_refresh_leg(
        &mut self,
        prepared: &PreparedSelectedRefresh,
        expected: crate::native_selected_refresh_event::SelectedRefreshEventScope,
        attempted: &std::sync::atomic::AtomicBool,
        owner_uncertainty: &std::sync::atomic::AtomicBool,
        mut current: impl FnMut() -> Result<Option<crate::native_selected_refresh_event::SelectedRefreshEventScope>, String>,
    ) -> Result<crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh, String> {
        use crate::native_atomic_output_test::{get_property, native_selected_refresh_write::write_selected_refresh_leg};
        use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        use std::{os::fd::AsFd, sync::atomic::Ordering};

        let result = (|| {
            let restoring = expected.leg == SelectedRefreshLeg::Restore;
            if self.presentation_epoch() != Some(expected.scanout)
                || prepared.epoch != expected.scanout
                || attempted.load(Ordering::Acquire)
                || owner_uncertainty.load(Ordering::Acquire) != restoring
                || !self.ready_for_selected_refresh()
            {
                return Err("cannot write a selected refresh from a busy or foreign presenter".into());
            }
            if current()? != Some(expected) {
                return Err("selected refresh presenter lost its operation scope".into());
            }
            crate::native_drm_master::verify_drm_master(self.card.as_fd())
                .map_err(|error| error.to_string())?;
            if !self.verify_quiescent_topology()? {
                return Err("selected refresh presenter has a pending frame".into());
            }

            let (live, timings) = inspect_stable_active_outputs_with_timings(self.card)?;
            let refreshed;
            let plan = if restoring {
                let fronts = self.outputs.iter().map(|output| (output.route.connector, output.front))
                    .collect::<Vec<_>>();
                refreshed = prepared.scanout.rebase_candidate_fronts(&live, &timings, &fronts)?;
                &refreshed
            } else {
                prepared.scanout.verify_baseline(&live, &timings)?;
                &prepared.scanout
            };
            let (prior, target) = if restoring { (plan.candidate(), plan.original()) }
                                  else { (plan.original(), plan.candidate()) };
            let selected = self.outputs.iter().position(|o| o.timing == prior && o.route.crtc == target.crtc)
                .ok_or("selected refresh no longer matches an owned CRTC")?;

            let receipt = write_selected_refresh_leg(
                self.card, plan, expected, attempted, owner_uncertainty, &mut current,
            ).map_err(|error| error.to_string())?;
            let (live, timings) = inspect_stable_active_outputs_with_timings(self.card)?;
            if restoring { plan.verify_baseline(&live, &timings)?; }
            else { plan.verify(&live, &timings)?; }
            if current()? != Some(expected) || receipt.crtc != target.crtc
                || get_property(self.card, receipt.crtc, b"MODE_ID").map_err(|e| e.to_string())?.1 != receipt.mode_blob
            {
                return Err("verified modeset no longer owns the selected timing".into());
            }
            crate::native_drm_master::verify_drm_master(self.card.as_fd())
                .map_err(|error| error.to_string())?;

            let output = &mut self.outputs[selected];
            output.ledger.anchor_verified_modeset(receipt.sequence)
                .map_err(|error| format!("cannot re-anchor the selected frame ledger: {error:?}"))?;
            output.timing = target;
            if !self.verify_quiescent_topology()? || current()? != Some(expected) {
                return Err("selected refresh changed before the frame producer could rejoin".into());
            }
            Ok(receipt)
        })();
        if result.is_err() && (attempted.load(Ordering::Acquire)
            || owner_uncertainty.load(Ordering::Acquire))
        {
            // Terminal ownership stays armed for the supervisor. Do not send
            // an ordinary callback or attempt a second write on this epoch.
            self.revoke();
        }
        result
    }

    /// Admit and apply one Settings refresh selection while this presenter
    /// owns the event queue. Metadata publication, Keep/Restore and a
    /// failed leg's console recovery are still owned by the caller.
    #[allow(dead_code)]
    pub(crate) fn apply_catalog_selected_refresh(
        &mut self,
        catalog: &crate::native_display_catalog::NativeDisplayCatalog,
        choice: melania_control::display_catalog::DisplayChoice,
        scope: crate::native_selected_refresh_event::SelectedRefreshEventScope,
        attempted: &std::sync::atomic::AtomicBool,
        owner_uncertainty: &std::sync::atomic::AtomicBool,
        mut current: impl FnMut() -> Result<Option<crate::native_selected_refresh_event::SelectedRefreshEventScope>, String>,
    ) -> Result<(
        PreparedSelectedRefresh,
        crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh,
        crate::native_refresh_confirmation::RefreshConfirmation,
    ), String> {
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        if scope.leg != SelectedRefreshLeg::Apply ||
            self.presentation_epoch() != Some(scope.scanout) || current()? != Some(scope) {
            return Err("display selection has no current apply scope".into());
        }
        let mut prepared = self.prepare_catalog_selected_refresh(catalog, choice, scope.preview, || {
            Ok(current()?.filter(|live| *live == scope).map(|live| live.preview))
        })?;
        let receipt = self.write_prepared_selected_refresh_leg(
            &prepared, scope, attempted, owner_uncertainty, current,
        )?;
        let confirmation = crate::native_refresh_confirmation::RefreshConfirmation::new(
            scope, receipt.cookie, receipt.verified,
        ).ok_or("selected refresh completion was not eligible for publication")?;
        prepared.operation = Some(scope);
        Ok((prepared, receipt, confirmation))
    }

    /// Hand off data for the already-completed exact modeset. This must
    /// be called before resuming the frame producer; read back all current
    /// routes without opening another DRM event reader.
    #[allow(dead_code)]
    pub(crate) fn catalog_refresh_notice(
        &mut self,
        prepared: &PreparedSelectedRefresh,
        confirmation: &crate::native_refresh_confirmation::RefreshConfirmation,
        receipt: &crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh,
        mut current: impl FnMut() -> Result<Option<crate::native_mode_preview::ModePreviewEpoch>, String>,
    ) -> Result<SelectedRefreshPublication, String> {
        use crate::native_atomic_output_test::get_property;
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        use std::{os::fd::AsFd, time::Instant};
        let scope = confirmation.scope();
        let leg = receipt.scope.leg;
        let (old, next) = match leg {
            SelectedRefreshLeg::Apply => (prepared.scanout.original(), prepared.scanout.candidate()),
            SelectedRefreshLeg::Restore => (prepared.scanout.candidate(), prepared.scanout.original()),
        };
        let mut timely = || -> Result<bool, String> {
            let active = current()?.map(|preview| (preview, scope.scanout));
            let now = Instant::now();
            Ok(match leg {
                SelectedRefreshLeg::Apply => confirmation.can_publish_apply(active, receipt.cookie, now),
                SelectedRefreshLeg::Restore => confirmation.can_publish_restore(active, receipt.cookie, now),
            })
        };
        if receipt.scope != (crate::native_selected_refresh_event::SelectedRefreshEventScope { leg, ..scope }) ||
            prepared.operation != Some(scope) || self.presentation_epoch() != Some(scope.scanout) ||
            receipt.crtc != next.crtc || !self.ready_for_selected_refresh() || !timely()?
        {
            return Err("display publication lacks a current, settled modeset receipt".into());
        }
        crate::native_drm_master::verify_drm_master(self.card.as_fd())
            .map_err(|error| error.to_string())?;
        if !self.verify_quiescent_topology()? ||
            get_property(self.card, receipt.crtc, b"MODE_ID").map_err(|e| e.to_string())?.1 != receipt.mode_blob
        {
            return Err("display publication lost the verified kernel mode".into());
        }
        let selected = self.outputs.iter().find(|output| output.timing == next)
            .map(|output| u32::from(output.route.connector)).ok_or("lost selected connector")?;
        let key = |timing| crate::outputs::exact_mode_key(&timing)
            .ok_or("display publication requires exact millihertz");
        let spectators = self.outputs.iter().filter(|o| u32::from(o.route.connector) != selected)
            .map(|o| Ok((u32::from(o.route.connector), key(o.timing.mode)?)))
            .collect::<Result<Vec<_>, &str>>()?;
        if !timely()? {
            return Err("display publication expired during kernel readback".into());
        }
        Ok(SelectedRefreshPublication {
            scope: receipt.scope, cookie: receipt.cookie, confirmed: receipt.verified,
            selected, old: key(old.mode)?, next: key(next.mode)?, spectators,
        })
    }

    /// Start the 50-second confirmation only after the actual Wayland
    /// event loop has published the one selected global.
    #[allow(dead_code)]
    pub(crate) fn finish_catalog_refresh_apply(
        &mut self,
        prepared: &PreparedSelectedRefresh,
        confirmation: &mut crate::native_refresh_confirmation::RefreshConfirmation,
        receipt: &crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh,
        published: SelectedRefreshPublished,
        current: impl FnMut() -> Result<Option<crate::native_mode_preview::ModePreviewEpoch>, String>,
    ) -> Result<(), String> {
        if receipt.scope.leg != crate::native_selected_refresh_event::SelectedRefreshLeg::Apply ||
            published.scope != receipt.scope || published.cookie != receipt.cookie
        {
            return Err("display publication acknowledged a different operation".into());
        }
        let rechecked = self.catalog_refresh_notice(prepared, confirmation, receipt, current)?;
        if !confirmation.published(Some((rechecked.scope.preview, rechecked.scope.scanout)),
            rechecked.cookie, std::time::Instant::now())
        {
            return Err("display publication expired before confirmation could start".into());
        }
        Ok(())
    }

    /// Pump the compositor-owned decision at a frame boundary; neither a
    /// GTK button nor a timer can write on a stale seat. Dirty/in-flight
    /// output stays with the ordinary producer until its normal receipt.
    /// The caller must stop requesting new work once a decision is queued,
    /// drain the admitted frame and independently re-publish Restore.
    #[allow(dead_code)]
    pub(crate) fn settle_catalog_selected_refresh(
        &mut self,
        prepared: &PreparedSelectedRefresh,
        confirmation: &mut crate::native_refresh_confirmation::RefreshConfirmation,
        attempted: &std::sync::atomic::AtomicBool,
        owner_uncertainty: &std::sync::atomic::AtomicBool,
        now: std::time::Instant,
        mut current: impl FnMut() -> Result<Option<crate::native_mode_preview::ModePreviewEpoch>, String>,
    ) -> Result<SelectedRefreshSettlement, String> {
        use crate::native_refresh_confirmation::RefreshDecision;
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        use std::{os::fd::AsFd, sync::atomic::Ordering};
        let scope = confirmation.scope();
        let same_scanout = self.presentation_epoch() == Some(scope.scanout)
            && prepared.epoch == scope.scanout && prepared.operation == Some(scope);
        let active = current()?.filter(|_| same_scanout).map(|preview| (preview, scope.scanout));
        let Some(decision) = confirmation.advance(active, now) else {
            return Ok(SelectedRefreshSettlement::Pending);
        };
        if decision == RefreshDecision::Reprobe {
            // Never restore using a withdrawn connector or DRM master.
            self.revoke();
            return Ok(SelectedRefreshSettlement::Reprobe);
        }
        if attempted.load(Ordering::Acquire) || !owner_uncertainty.load(Ordering::Acquire) {
            return Err("display decision has no unsettled live transaction".into());
        }
        if !self.ready_for_selected_refresh() {
            return Ok(SelectedRefreshSettlement::Pending);
        }
        if decision == RefreshDecision::Restore {
            let reverse = crate::native_selected_refresh_event::SelectedRefreshEventScope {
                leg: SelectedRefreshLeg::Restore, ..scope
            };
            let receipt = self.write_prepared_selected_refresh_leg(
                prepared, reverse, attempted, owner_uncertainty, || {
                    Ok(current()?.filter(|epoch| *epoch == scope.preview).map(|_| reverse))
                },
            )?;
            if !confirmation.reverse_verified(receipt.cookie, receipt.verified) {
                self.revoke();
                return Err("restored refresh could not arm its exact publication witness".into());
            }
            return Ok(SelectedRefreshSettlement::Restored(receipt));
        }

        let verified: Result<(), String> = (|| {
            use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
            crate::native_drm_master::verify_drm_master(self.card.as_fd())
                .map_err(|error| error.to_string())?;
            if !self.verify_quiescent_topology()? {
                return Err("cannot keep a preview with a pending presentation".into());
            }
            let (live, timings) = inspect_stable_active_outputs_with_timings(self.card)?;
            let fronts = self.outputs.iter().map(|o| (o.route.connector, o.front)).collect::<Vec<_>>();
            prepared.scanout.rebase_candidate_fronts(&live, &timings, &fronts)?;
            if current()? != Some(scope.preview) {
                return Err("keep lost its selected refresh topology".into());
            }
            Ok(())
        })();
        if verified.is_err() {
            self.revoke();
        }
        verified?;
        owner_uncertainty.store(false, Ordering::Release);
        confirmation.keep_verified();
        Ok(SelectedRefreshSettlement::Kept)
    }

    /// Complete a reverse only after the shell verified publication of
    /// that very receipt. The mode and all current fronts must still be
    /// owned; delayed or foreign notices never clear console recovery.
    #[allow(dead_code)]
    pub(crate) fn finish_catalog_refresh_restore(
        &mut self,
        prepared: &PreparedSelectedRefresh,
        confirmation: &mut crate::native_refresh_confirmation::RefreshConfirmation,
        receipt: &crate::native_atomic_output_test::native_selected_refresh_write::WrittenSelectedRefresh,
        published: SelectedRefreshPublished,
        owner_uncertainty: &std::sync::atomic::AtomicBool,
        current: impl FnMut() -> Result<Option<crate::native_mode_preview::ModePreviewEpoch>, String>,
    ) -> Result<bool, String> {
        use std::sync::atomic::Ordering;
        if receipt.scope.leg != crate::native_selected_refresh_event::SelectedRefreshLeg::Restore ||
            published.scope != receipt.scope || published.cookie != receipt.cookie ||
            !owner_uncertainty.load(Ordering::Acquire)
        {
            return Err("restored display publication is not on the active transaction".into());
        }
        if !self.ready_for_selected_refresh() {
            return Ok(false);
        }
        if let Err(error) = self.catalog_refresh_notice(prepared, confirmation, receipt, current) {
            self.revoke();
            return Err(error);
        }
        confirmation.restore_published();
        owner_uncertainty.store(false, Ordering::Release);
        Ok(true)
    }

    /// Hand off a Settings choice directly to the live presenter. A
    /// catalog is readable while clients animate, but admission requires
    /// an owned frame boundary and a fresh exact connector observation.
    /// This never teaches the geometry/rotation path to accept a rate.
    #[allow(dead_code)] // Installed-session owner still has to call this.
    pub(crate) fn prepare_catalog_selected_refresh(
        &mut self,
        catalog: &crate::native_display_catalog::NativeDisplayCatalog,
        choice: melania_control::display_catalog::DisplayChoice,
        epoch: crate::native_mode_preview::ModePreviewEpoch,
        mut current: impl FnMut() -> Result<Option<crate::native_mode_preview::ModePreviewEpoch>, String>,
    ) -> Result<PreparedSelectedRefresh, String> {
        use crate::native_display_catalog::DisplayDelta;
        let mut check = || {
            if current()? == Some(epoch) {
                Ok(())
            } else {
                Err("display selection is no longer on the current session or topology".into())
            }
        };
        check()?;
        let selection = catalog.select_rendered(Some(epoch), choice)
            .filter(|target| target.delta == DisplayDelta::RefreshOnly)
            .ok_or("selection is not a current same-geometry refresh change")?;
        if !self.ready_for_selected_refresh() {
            return Err("display selection is waiting for a settled frame boundary".into());
        }
        let verified = catalog.revalidate_rendered_choice(self.card, Some(epoch), choice, &mut check)
            .map_err(|error| error.to_string())?;
        if selection != verified {
            return Err("display selection changed before requesting TEST_ONLY".into());
        }
        let prepared = self.prepare_selected_refresh(verified.connector, verified.timing)?;
        self.test_prepared_selected_refresh(&prepared, &mut check)?;
        check()?;
        Ok(prepared)
    }

    /// Installed full-scene owner can use the existing actual atomic
    /// selected-refresh TEST_ONLY and event path without widening the
    /// permitted catalog to arbitrary raw modes. Match its own verified
    /// projection cohort before handing off to the common KMS admission.
    #[allow(dead_code)]
    pub(crate) fn prepare_installed_catalog_selected_refresh(
        &mut self,
        catalog:&crate::InstalledOrientationCatalog,
        choice:melania_control::display_catalog::DisplayChoice,
        epoch:crate::native_mode_preview::ModePreviewEpoch,
        current:impl FnMut()->Result<Option<crate::native_mode_preview::ModePreviewEpoch>,String>,
    )->Result<PreparedSelectedRefresh,String> {
        let catalog=catalog.renderer_refresh_catalog(Some(epoch),self.scaled_layout(),choice)
            .ok_or("installed refresh lost original renderer projection or catalog")?;
        self.prepare_catalog_selected_refresh(catalog,choice,epoch,current)
    }

    /// Check the mode without applying it, on the very descriptor/fronts
    /// that own this presentation epoch. The owner still supplies the live
    /// libseat/udev guard. In particular there is no transferable pass token:
    /// applying would need a new current lease check and commit provenance.
    pub(crate) fn test_prepared_selected_refresh(
        &mut self,prepared:&PreparedSelectedRefresh,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),String>{
        if self.presentation_epoch()!=Some(prepared.epoch) || !self.ready_for_selected_refresh() {
            return Err("cannot test refresh with an expired or busy presenter".into());
        }
        use std::os::fd::AsFd;
        if let Err(error)=guard().and_then(|_|crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|error|error.to_string())) {
            self.revoke();
            return Err(error);
        }
        if !self.verify_quiescent_topology()? {
            return Err("refresh test lost its idle scanout".into());
        }
        // The helper compares the frozen plan to freshly read fronts. A
        // stale plan after a normal page flip is not itself a device failure.
        let tested=crate::native_atomic_output_test::test_selected_refresh(
            self.card,&prepared.scanout,&mut guard).map_err(|error|error.to_string());
        // A rejected TEST_ONLY with unchanged independent ownership and
        // scanout is safe. Loss or ambiguity revokes the existing presenter
        // before any frame from this epoch can release a Wayland callback.
        if let Err(error)=guard().and_then(|_|crate::native_drm_master::verify_drm_master(self.card.as_fd()).map_err(|error|error.to_string())) {
            self.revoke();
            return Err(error);
        }
        if !self.verify_quiescent_topology()? {
            self.revoke();
            return Err("refresh test could not revalidate the scanout".into());
        }
        tested
    }
}



/// A scene receipt barrier for a retained client texture spanning multiple
/// outputs. Only the dispatcher which has checked the actual kernel scanout
/// may feed receipts. This model by itself does not release a Wayland buffer.
/// A newer generation on the same output subsumes an older complete scene;
/// an older receipt cannot satisfy a newer generation.
#[derive(Debug)]
pub struct MultiOutputSceneBarrier {
    generation:u64,
    remaining:std::collections::BTreeSet<u32>,
    revoked:bool,
}

impl MultiOutputSceneBarrier {
    pub fn new(generation:u64,outputs:impl IntoIterator<Item=u32>)->Result<Self,String> {
        let mut remaining=std::collections::BTreeSet::new();
        for output in outputs {
            if output==0 || !remaining.insert(output) ||
                remaining.len()>crate::output_layout::MAX_LAYOUT_OUTPUTS {
                return Err("invalid scene presentation output inventory".into());
            }
        }
        if generation==0 || remaining.is_empty() {
            return Err("scene barrier requires a generation and visible outputs".into());
        }
        Ok(Self{generation,remaining,revoked:false})
    }

    pub fn pending(&self)->usize { self.remaining.len() }
    pub fn ready(&self)->bool { !self.revoked && self.remaining.is_empty() }
    pub fn revoke(&mut self) { self.revoked=true; }

    /// The caller must pass only verified receipts from the same
    /// acquisition/layout epoch. Duplicate receipts are harmless.
    pub fn observe(&mut self,receipt:&MultiOutputFlipReceipt)->bool {
        if self.revoked || receipt.generation<self.generation {return false;}
        self.remaining.remove(&u32::from(receipt.connector))
    }
}

#[cfg(test)]
mod multi_output_scene_tests {
    use super::*;
    fn receipt(id:u32,generation:u64)->MultiOutputFlipReceipt {
        MultiOutputFlipReceipt{
            connector:drm::control::from_u32(id).unwrap(),
            crtc:drm::control::from_u32(id+100).unwrap(),
            framebuffer:drm::control::from_u32(id+200).unwrap(),
            generation,vblank:1,
        }
    }

    #[test]
    fn spanning_scene_waits_for_both_real_output_receipts() {
        let mut barrier=MultiOutputSceneBarrier::new(9,[1,2]).unwrap();
        assert!(!barrier.observe(&receipt(2,8)));
        assert!(!barrier.observe(&receipt(3,10)));
        assert!(barrier.observe(&receipt(2,9)));
        assert!(!barrier.ready());
        assert!(!barrier.observe(&receipt(2,9)));
        assert!(barrier.observe(&receipt(1,10)));
        assert!(barrier.ready());
    }

    #[test]
    fn loss_or_layout_change_prevents_late_release() {
        let mut barrier=MultiOutputSceneBarrier::new(2,[1,2]).unwrap();
        assert!(barrier.observe(&receipt(1,2)));
        barrier.revoke();
        assert!(!barrier.observe(&receipt(2,2)));
        assert!(!barrier.ready());
        assert!(MultiOutputSceneBarrier::new(1,[1,1]).is_err());
        assert!(MultiOutputSceneBarrier::new(1,[]).is_err());
    }
}
