//! Session lock sequencing: a state machine, not a secure lockscreen.
//! The UI must cover ALL outputs and input isolation must be confirmed
//! before a session may report Locked. No password handling occurs here.
use crate::native_wake_auth::{
    Password, ScopedAttemptStatus, SessionAuthReceipt, SessionAuthSupervisor, SessionReauthScope,
};
use crate::{
    native_output_dispatch::{MultiOutputFlipReceipt, MultiOutputScanoutEpoch, NativeMultiOutputFlips},
    native_presentation_guard::{NativePresentationGuard, PresentationToken},
    native_protected_scanout::{check_current_protected_fronts, ProtectedScanoutSet},
};
use std::{io, num::NonZeroU64};

/// Internal handoff from the session's input owner to its renderer. Capture
/// only after ordinary input has been isolated for this pending revision.
/// This is not a presentation receipt and cannot acknowledge the lock.
pub(crate) struct OrdinaryLockIntent {
    revision: u64,
    lease: PresentationToken,
}

impl OrdinaryLockIntent {
    pub(crate) fn capture(
        lock: &SessionLock, presentation: &NativePresentationGuard, seat_active: bool,
    ) -> Result<Self, &'static str> {
        if lock.phase() != LockPhase::LockRequested {
            return Err("ordinary lock frame requires a pending lock");
        }
        let lease = presentation.ticket(seat_active).ok_or("no current presentation lease")?;
        if lease.normal_generation().is_none() {
            return Err("ordinary lock frame requires a normal presentation lease");
        }
        Ok(Self { revision: lock.revision(), lease })
    }

    pub(crate) fn matches_worker_lease(&self, lease: PresentationToken) -> bool {
        self.lease == lease && lease.normal_generation().is_some()
    }

    fn is_current(
        &self, lock: &SessionLock, presentation: &NativePresentationGuard, seat_active: bool,
    ) -> bool {
        lock.phase() == LockPhase::LockRequested && lock.revision() == self.revision
            && presentation.accepts(self.lease, seat_active)
    }
}

/// Bridge-owned lock intent waiting for the last ordinary flip to retire.
/// This takes no credentials and never acknowledges or cancels isolation.
pub(crate) struct PendingInstalledProtection {
    keyboard: crate::native_lock_gesture::InstalledLockIntent,
    handoff: OrdinaryLockIntent,
    expires: std::time::Instant,
}

impl PendingInstalledProtection {
    /// Called only after blocking client input on the verified installed seat.
    pub(crate) fn capture(
        keyboard: crate::native_lock_gesture::InstalledLockIntent,
        lock: &SessionLock, presentation: &NativePresentationGuard,
        registry: &crate::input_registry::NativeInputRegistry,
        now: std::time::Instant,
    ) -> Result<Self, &'static str> {
        if !lock.input_blocked() || !keyboard.is_current(registry) {
            return Err("installed protection requires isolated input on its originating seat");
        }
        let handoff = OrdinaryLockIntent::capture(lock, presentation, registry.seat_active())?;
        let expires = now.checked_add(std::time::Duration::from_secs(8))
            .ok_or("installed protection deadline unavailable")?;
        Ok(Self { keyboard, handoff, expires })
    }

    /// Keep a valid request while ordinary flips drain. An invalid or expired
    /// request cannot turn input back on; the caller must keep isolation and
    /// handle failure without restoring ordinary pixels under this request.
    pub(crate) fn take_when_quiescent(
        pending: &mut Option<Self>, lock: &SessionLock, presentation: &NativePresentationGuard,
        registry: &crate::input_registry::NativeInputRegistry,
        now: std::time::Instant, renderer_quiescent: bool,
    ) -> Result<Option<OrdinaryLockIntent>, &'static str> {
        let Some(waiting) = pending.as_ref() else { return Ok(None); };
        if now >= waiting.expires || !waiting.keyboard.is_current(registry)
            || !waiting.handoff.is_current(lock, presentation, registry.seat_active())
        {
            pending.take();
            return Err("installed protection request expired or lost its live scope");
        }
        Ok(if renderer_quiescent { pending.take().map(|waiting| waiting.handoff) } else { None })
    }
}

/// A rendering transaction pins the handoff and the complete active kernel
/// topology. It does not report Locked or change input admission.
pub(crate) struct OrdinaryLockFrame {
    intent: OrdinaryLockIntent,
    topology: MultiOutputScanoutEpoch,
    scanouts: ProtectedScanoutSet,
    rejected: bool,
}

impl OrdinaryLockFrame {
    /// The caller is the compositor, not a Wayland client. The routes must
    /// be the complete observed kernel topology, not a list of lock surfaces.
    pub(crate) fn begin<C: drm::control::Device>(
        intent: OrdinaryLockIntent, frame: NonZeroU64,
        dispatcher: &mut NativeMultiOutputFlips<'_, C>,
    ) -> Result<Self, String> {
        let (topology, routes) = dispatcher.prepare_protected_repaint()?;
        Self::begin_on_routes(intent, topology, frame, &routes).map_err(str::to_owned)
    }

    fn begin_on_routes(
        intent: OrdinaryLockIntent, topology: MultiOutputScanoutEpoch, frame: NonZeroU64,
        routes: &[(u32, u32)],
    ) -> Result<Self, &'static str> {
        Ok(Self {
            intent, topology,
            scanouts: ProtectedScanoutSet::new(frame.get(), routes.iter().copied())?,
            rejected: false,
        })
    }

    /// The renderer calls this only after drawing the opaque protected frame
    /// without sampling any client pixels.
    pub(crate) fn stage(&mut self, connector: u32, crtc: u32, fb: u32) -> Result<(), &'static str> {
        if self.rejected || self.scanouts.stage(connector, crtc, fb).is_err() {
            self.rejected = true;
            return Err("ordinary lock frame staging failed");
        }
        Ok(())
    }

    pub(crate) fn record(&mut self, flip: MultiOutputFlipReceipt) -> Result<(), &'static str> {
        if self.rejected || self.scanouts.record(flip).is_err() {
            self.rejected = true;
            return Err("ordinary lock frame receipt failed");
        }
        Ok(())
    }

    /// Finish on the render thread against a fresh, complete kernel readback.
    /// The receipt is single-use, not a notification that the session locked.
    pub(crate) fn finish<C: drm::control::Device>(
        self, dispatcher: &mut NativeMultiOutputFlips<'_, C>,
    ) -> Result<OrdinaryLockPresentation, String> {
        let (topology, live_fronts) = dispatcher.checked_current_fronts()?;
        self.finish_against_fronts(topology, &live_fronts).map_err(str::to_owned)
    }

    fn finish_against_fronts(
        self, topology: MultiOutputScanoutEpoch, live_fronts: &[(u32, u32, u32)],
    ) -> Result<OrdinaryLockPresentation, &'static str> {
        if self.rejected || self.topology != topology {
            return Err("ordinary lock rendering context changed");
        }
        let receipts = self.scanouts.finish()?;
        check_current_protected_fronts(&receipts, live_fronts)?;
        Ok(OrdinaryLockPresentation { intent: self.intent, topology, receipts })
    }
}

/// Kernel-backed reply from the renderer. It can leave the render thread,
/// but consuming it still requires fresh evidence of the original request,
/// seat and output fronts. It supplies no authentication authority.
pub(crate) struct OrdinaryLockPresentation {
    intent: OrdinaryLockIntent,
    topology: MultiOutputScanoutEpoch,
    receipts: Vec<MultiOutputFlipReceipt>,
}

impl OrdinaryLockPresentation {
    pub(crate) fn verify_current<C: drm::control::Device>(
        self, lock: &SessionLock, presentation: &NativePresentationGuard, seat_active: bool,
        dispatcher: &mut NativeMultiOutputFlips<'_, C>,
    ) -> Result<(), String> {
        let (topology, live_fronts) = dispatcher.checked_current_fronts()?;
        self.verify_against_fronts(lock, presentation, seat_active, topology, &live_fronts)
            .map_err(str::to_owned)
    }

    fn verify_against_fronts(
        self, lock: &SessionLock, presentation: &NativePresentationGuard, seat_active: bool,
        topology: MultiOutputScanoutEpoch, live_fronts: &[(u32, u32, u32)],
    ) -> Result<(), &'static str> {
        if self.topology != topology || !self.intent.is_current(lock, presentation, seat_active) {
            return Err("ordinary lock presentation is no longer current");
        }
        check_current_protected_fronts(&self.receipts, live_fronts)
    }
}

/// A private, one-use diagnostic exchange. The bridge never supplies
/// a framebuffer or owns a DRM event. The renderer cannot approve its own
/// pending request revision on behalf of the bridge.
pub struct QemuLockReviewRequest {
    pub(crate) intent: OrdinaryLockIntent,
    pub(crate) proof: std::sync::mpsc::SyncSender<OrdinaryLockPresentation>,
    pub(crate) reviewed: std::sync::mpsc::Receiver<BridgeCheckedLock>,
    pub(crate) verified: std::sync::mpsc::SyncSender<VerifiedQemuLock>,
    pub(crate) restore: std::sync::mpsc::Receiver<QemuDesktopRestoreRequest>,
    pub(crate) graphical: std::sync::mpsc::Receiver<QemuPromptPermit>,
    pub(crate) prompt_presented: std::sync::mpsc::SyncSender<QemuPromptPresented>,
}

pub struct QemuLockReviewReply {
    proof: std::sync::mpsc::Receiver<OrdinaryLockPresentation>,
    reviewed: std::sync::mpsc::SyncSender<BridgeCheckedLock>,
    verified: std::sync::mpsc::Receiver<VerifiedQemuLock>,
    restore: std::sync::mpsc::SyncSender<QemuDesktopRestoreRequest>,
    graphical: std::sync::mpsc::SyncSender<QemuPromptPermit>,
    prompt_presented: std::sync::mpsc::Receiver<QemuPromptPresented>,
}

/// Internal publication permit, not a credential or restore receipt.
pub(crate) struct QemuPromptPermit {
    pub(crate) lease: PresentationToken,
    pub(crate) topology: NonZeroU64,
    pub(crate) rejected: bool,
}

/// Renderer-to-bridge evidence. This identifies a presented prompt;
/// it is deliberately not a receipt for password verification.
pub struct QemuPromptPresented {
    pub(crate) lease: PresentationToken,
    pub(crate) topology: MultiOutputScanoutEpoch,
    pub(crate) frame: NonZeroU64,
    pub(crate) rejected: bool,
    pub(crate) primary: u32,
    pub(crate) outputs: Vec<u32>,
}

impl QemuPromptPresented {
    pub fn frame(&self)->NonZeroU64 {self.frame}

    /// Consume the already reviewed, current renderer proof to arm the
    /// disposable graphical keyboard probe. This does not arm PAM.
    pub fn arm_hold_keyboard(
        self,locked:&QemuLockedSession,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,admitted_after_us:u64,
    )->Option<QemuPromptKeyboard>{
        use crate::{native_prompt_keyboard::ProtectedKeyboard,native_wake_auth::prompt_entry::EntryScope};
        if admitted_after_us==0 || !lock.current_auth_target(locked.scope,&locked.outputs) ||
            !presentation.accepts(self.lease,registry.seat_active()) ||
            self.lease!=locked.lease || self.topology.generation()!=locked.scope.topology {
            return None;
        }
        let (device,registration)=registry.unique_qemu_prompt_registration()?;
        let device=device.to_owned();
        let entry_scope=EntryScope{session:locked.scope,presented_frame:self.frame};
        let keyboard=ProtectedKeyboard::new(entry_scope,device.clone(),
            registry.generation(),admitted_after_us,"us")?;
        Some(QemuPromptKeyboard{entry_scope,receipt:self,device,registration,keyboard})
    }

}

/// Only used by the protected, hold-only graphical QEMU fixture.
pub struct QemuPromptKeyboard {
    entry_scope:crate::native_wake_auth::prompt_entry::EntryScope,
    receipt:QemuPromptPresented,
    device:String,
    registration:crate::input_registry::DeviceRegistration,
    keyboard:crate::native_prompt_keyboard::ProtectedKeyboard,
}

pub struct QemuPromptPhysicalKey<'a> {
    pub device:&'a str,
    pub time_us:u64,
    pub seat_key_count:u32,
    pub code:u32,
    pub pressed:bool,
}

impl QemuPromptKeyboard {
    pub fn reconcile(
        &mut self,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
    )->bool{
        let current=(lock.current_auth_target(self.entry_scope.session,&self.receipt.outputs) &&
            presentation.accepts(self.receipt.lease,registry.seat_active())).then_some(self.entry_scope);
        self.keyboard.reconcile(current,registry.generation(),registry.unique_qemu_prompt_registration()==Some((self.device.as_str(),self.registration)))
    }

    pub fn discard_hold_submission(
        &mut self,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,key:QemuPromptPhysicalKey<'_>,
    )->bool{
        // The hold fixture always drops the zeroizing credential.
        self.take_protected_submission(lock,presentation,registry,key).is_some()
    }

    /// The bridge may use this result only for the explicit graphical PAM
    /// fixture; this method grants no authority to authenticate or restore.
    pub fn take_protected_submission(
        &mut self,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,key:QemuPromptPhysicalKey<'_>,
    )->Option<Password>{
        if !self.reconcile(lock,presentation,registry) {return None;}
        self.keyboard.event(Some(self.entry_scope),crate::native_prompt_keyboard::PhysicalKey{
            device:key.device,registry_epoch:registry.generation(),time_us:key.time_us,
            seat_key_count:key.seat_key_count,code:key.code,pressed:key.pressed,
        })
    }

    pub fn retry_after_denial(
        &mut self,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
    )->bool{
        self.reconcile(lock,presentation,registry) &&
            self.keyboard.retry_after_denial(self.entry_scope)
    }
}

pub(crate) struct BridgeCheckedLock(OrdinaryLockPresentation);

/// A one-use receipt produced only after the render owner rechecks its
/// live fronts. It can publish the internal QEMU lock state, never unlock.
pub(crate) struct VerifiedQemuLock {
    intent:OrdinaryLockIntent,
    topology:MultiOutputScanoutEpoch,
    outputs:Vec<u32>,
}

/// Session-owned diagnostic authority. Only the exact live lock
/// publication can create it; neither a test signal nor a credential source
/// can choose a revision, seat or connector list.
pub struct QemuLockedSession {
    scope:SessionReauthScope,
    lease:PresentationToken,
    outputs:Vec<u32>,
    restore:Option<QemuDesktopRestoreReply>,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum QemuLockAuthentication {Idle,Verifying,Denied,Restoring,Restored}

impl QemuLockedSession {
    pub fn submit(
        &self,reauth:&mut SessionReauth,lock:&SessionLock,presentation:&NativePresentationGuard,
        seat_active:bool,credential:Password,
    )->io::Result<()>{
        if self.restore.is_some() || !presentation.accepts(self.lease,seat_active) {
            reauth.revoke();
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        reauth.submit(lock,self.scope,&self.outputs,credential)
    }

    pub fn poll(
        &mut self,review:&QemuLockReviewReply,reauth:&mut SessionReauth,lock:&mut SessionLock,
        presentation:&NativePresentationGuard,seat_active:bool,expect_success:bool,
    )->Result<QemuLockAuthentication,&'static str>{
        if !presentation.accepts(self.lease,seat_active) {
            reauth.invalidate_for_seat_loss(lock);
            return Err("diagnostic authentication lost its local presentation lease");
        }
        if let Some(restore)=self.restore.as_ref() {
            if restore.publish_if_ready(lock,presentation,seat_active)? {
                self.restore=None;
                return Ok(QemuLockAuthentication::Restored);
            }
            return Ok(QemuLockAuthentication::Restoring);
        }
        Ok(match reauth.poll(lock,self.scope,&self.outputs) {
            ReauthProgress::Idle=>QemuLockAuthentication::Idle,
            ReauthProgress::Verifying=>QemuLockAuthentication::Verifying,
            ReauthProgress::Denied=>QemuLockAuthentication::Denied,
            ReauthProgress::Restoring=>{
                if !expect_success {
                    lock.revoke_on_output_change();
                    return Err("diagnostic credential unexpectedly accepted");
                }
                self.restore=Some(review.request_authenticated_restore(lock,presentation,seat_active)?);
                QemuLockAuthentication::Restoring
            },
        })
    }
}

impl QemuLockReviewRequest {
    pub fn capture(
        lock: &SessionLock, presentation: &NativePresentationGuard, seat_active: bool,
    ) -> Result<(Self, QemuLockReviewReply), &'static str> {
        let intent=OrdinaryLockIntent::capture(lock,presentation,seat_active)?;
        let (proof,proof_rx)=std::sync::mpsc::sync_channel(1);
        let (reviewed,reviewed_rx)=std::sync::mpsc::sync_channel(1);
        let (verified,verified_rx)=std::sync::mpsc::sync_channel(1);
        let (restore,restore_rx)=std::sync::mpsc::sync_channel(1);
        let (graphical,graphical_rx)=std::sync::mpsc::sync_channel(1);
        let (prompt_presented,prompt_rx)=std::sync::mpsc::sync_channel(1);
        Ok((Self{intent,proof,reviewed:reviewed_rx,verified,restore:restore_rx,graphical:graphical_rx,prompt_presented},
            QemuLockReviewReply{proof:proof_rx,reviewed,verified:verified_rx,restore,graphical,prompt_presented:prompt_rx}))
    }
}

impl QemuLockReviewReply {
    /// The bridge can request a test repaint only from the actual
    /// published lock. This does not change seat, input, or auth state.
    pub fn request_qemu_prompt(&self, locked:&QemuLockedSession,rejected:bool)->Result<(),&'static str>{
        self.graphical.try_send(QemuPromptPermit{lease:locked.lease,topology:locked.scope.topology,rejected})
            .map_err(|_|"graphical diagnostic renderer abandoned the protected repaint")
    }

    /// Reconcile the renderer's private evidence with the bridge's still
    /// active local lock. No input or authentication authority is granted.
    pub fn poll_qemu_prompt(
        &self,locked:&QemuLockedSession,lock:&SessionLock,
        presentation:&NativePresentationGuard,seat_active:bool,rejected:bool,
    )->Result<Option<QemuPromptPresented>,&'static str>{
        use std::sync::mpsc::TryRecvError;
        let receipt=match self.prompt_presented.try_recv(){
            Ok(receipt)=>receipt,
            Err(TryRecvError::Empty)=>return Ok(None),
            Err(TryRecvError::Disconnected)=>return Err("protected prompt renderer lost before publication"),
        };
        if !presentation.accepts(locked.lease,seat_active) ||
            !lock.current_auth_target(locked.scope,&locked.outputs) ||
            receipt.lease!=locked.lease || receipt.topology.generation()!=locked.scope.topology ||
            receipt.rejected!=rejected || !receipt.outputs.contains(&receipt.primary) || receipt.outputs.len()!=locked.outputs.len() ||
            !locked.outputs.iter().all(|id|receipt.outputs.iter().filter(|other|*other==id).count()==1) {
            return Err("protected prompt receipt did not match the live lock scope");
        }
        Ok(Some(receipt))
    }

    /// Only the authenticated session coordinator may arm this path.
    /// The lock must already be waiting for an ordinary PAM-backed restore.
    pub(crate) fn request_authenticated_restore(
        &self,lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<QemuDesktopRestoreReply,&'static str>{
        let intent=DesktopRestoreIntent::capture(lock,presentation,seat_active)?;
        let (verified,proof)=std::sync::mpsc::sync_channel(1);
        let (published,publication)=std::sync::mpsc::sync_channel(1);
        self.restore.try_send(QemuDesktopRestoreRequest{intent,verified,publication})
            .map_err(|_|"desktop renderer did not accept the restore handoff")?;
        Ok(QemuDesktopRestoreReply{proof,published})
    }

    /// Only the bridge can compare against its current pending revision
    /// and seat. Return the original opaque proof, not a bare boolean.
    pub fn review_if_ready(
        &self, lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    ) -> Result<bool, &'static str> {
        use std::sync::mpsc::TryRecvError;
        let proof=match self.proof.try_recv() {
            Ok(proof)=>proof,
            Err(TryRecvError::Empty)=>return Ok(false),
            Err(TryRecvError::Disconnected)=>return Err("live lock renderer abandoned protection"),
        };
        if !lock.input_blocked() || !proof.intent.is_current(lock,presentation,seat_active) {
            return Err("live lock input, lease or pending revision changed");
        }
        self.reviewed.try_send(BridgeCheckedLock(proof))
            .map_err(|_|"live lock renderer abandoned bridge review")?;
        Ok(true)
    }

    /// The bridge rechecks its own authority at publication, not just
    /// when it originally reviewed the renderer's proof.
    pub fn publish_if_ready(
        &self, lock:&mut SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    ) -> Result<Option<QemuLockedSession>, &'static str> {
        use std::sync::mpsc::TryRecvError;
        let VerifiedQemuLock{intent,topology,outputs}=match self.verified.try_recv() {
            Ok(verified)=>verified,
            Err(TryRecvError::Empty)=>return Ok(None),
            Err(TryRecvError::Disconnected)=>return Err("live lock renderer abandoned publication"),
        };
        if !lock.input_blocked() || !intent.is_current(lock,presentation,seat_active) {
            return Err("live lock publication lost its pending request or seat");
        }
        let lease=intent.lease;
        let scope=SessionReauthScope{
            lock:NonZeroU64::new(lock.revision().checked_add(1)
                .ok_or("diagnostic lock revision exhausted")?).expect("next revision is nonzero"),
            seat:lease.owner_generation(),
            lease:lease.normal_generation().ok_or("diagnostic lock needs a normal lease")?,
            topology:topology.generation(),
        };
        lock.set(LockPhase::Locked);
        Ok(Some(QemuLockedSession{scope,lease,outputs,restore:None}))
    }
}

impl BridgeCheckedLock {
    /// Consume the returned proof on the original DRM owner after bridge
    /// review. A different frame's or lease's proof is never interchangeable.
    pub(crate) fn verify_live<C: drm::control::Device>(
        self, generation:NonZeroU64, lease:PresentationToken,
        dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    ) -> Result<VerifiedQemuLock, String> {
        let proof=self.0;
        if !proof.intent.matches_worker_lease(lease) ||
            proof.receipts.iter().any(|receipt|receipt.generation!=generation.get()) {
            return Err("reviewed lock proof belongs to a different frame or seat".into());
        }
        let (epoch,fronts)=dispatcher.checked_current_fronts()?;
        if epoch!=proof.topology {
            return Err("reviewed lock proof has a different display epoch".into());
        }
        check_current_protected_fronts(&proof.receipts,&fronts).map_err(str::to_owned)?;
        Ok(VerifiedQemuLock{intent:proof.intent,topology:epoch,
            outputs:fronts.iter().map(|(output,_,_)|*output).collect()})
    }
}

/// Bounded, process-private installed protection review. This exchange
/// deliberately has no credential, prompt or restore channel.
pub(crate) struct InstalledProtectionRequest {
    pub(crate) intent: OrdinaryLockIntent,
    pub(crate) proof: std::sync::mpsc::SyncSender<OrdinaryLockPresentation>,
    pub(crate) reviewed: std::sync::mpsc::Receiver<InstalledCheckedProtection>,
    pub(crate) verified: std::sync::mpsc::SyncSender<VerifiedInstalledProtection>,
}

pub(crate) struct InstalledProtectionReply {
    proof: std::sync::mpsc::Receiver<OrdinaryLockPresentation>,
    reviewed: std::sync::mpsc::SyncSender<InstalledCheckedProtection>,
    verified: std::sync::mpsc::Receiver<VerifiedInstalledProtection>,
}

pub(crate) struct InstalledCheckedProtection(OrdinaryLockPresentation);

/// Renderer evidence is not permission to accept a password. Activation
/// needs fresh bridge scope and a separately validated protected editor.
pub(crate) struct VerifiedInstalledProtection {
    intent: OrdinaryLockIntent,
    topology: MultiOutputScanoutEpoch,
    frame: NonZeroU64,
    outputs: Vec<u32>,
}

impl InstalledProtectionRequest {
    pub(crate) fn exchange(intent:OrdinaryLockIntent)->(Self,InstalledProtectionReply) {
        let (proof,proof_rx)=std::sync::mpsc::sync_channel(1);
        let (reviewed,reviewed_rx)=std::sync::mpsc::sync_channel(1);
        let (verified,verified_rx)=std::sync::mpsc::sync_channel(1);
        (Self{intent,proof,reviewed:reviewed_rx,verified},
         InstalledProtectionReply{proof:proof_rx,reviewed,verified:verified_rx})
    }
}

/// Opaque in-process renderer endpoint. No client can create or submit
/// protected commands through the desktop or Wayland protocol.
#[doc(hidden)]
pub struct InstalledRendererLockEndpoint(pub(crate) std::sync::mpsc::Receiver<InstalledRendererRequest>);

pub(crate) enum InstalledRendererRequest {
    Lock(InstalledRenderLock),
    RetireAwake {
        lease: PresentationToken,
        primary: u32,
        snapshot: std::sync::mpsc::SyncSender<crate::retained_gpu_layout::ConfirmedShmRecovery>,
    },
}

type InstalledCommands=std::sync::mpsc::SyncSender<InstalledProtectedCommand>;

enum InstalledBridgePhase {
    Idle,
    Draining(Option<PendingInstalledProtection>),
    Covering(InstalledProtectionReply,std::sync::mpsc::Receiver<InstalledPromptCoverage>,
        InstalledCommands,bool,bool),
    Editing(InstalledPromptEditor,InstalledCommands),
    Rejected(InstalledPromptEditor,InstalledCommands,std::sync::mpsc::Receiver<InstalledRetryProof>),
    Restoring(InstalledDesktopRestoreReply,InstalledCommands),
    Failed,
}

/// Controller called by the installed Wayland bridge on its owning thread.
/// It never dispatches input to an app, injects a key or receives a password
/// from the renderer. The caller must enforce SessionLock on all input.
#[doc(hidden)]
pub struct InstalledSessionLockController {
    sender: std::sync::mpsc::SyncSender<InstalledRendererRequest>,
    phase: InstalledBridgePhase,
    device: String,
    layout: String,
    primary: u32,
}

impl InstalledSessionLockController {
    pub fn policy_ready()->bool {
        crate::native_wake_auth::installed_session_policy_ready()
    }

    pub fn pair()->(Self,InstalledRendererLockEndpoint){
        let (sender,receiver)=std::sync::mpsc::sync_channel(1);
        (Self{sender,phase:InstalledBridgePhase::Idle,device:String::new(),
            layout:String::new(),primary:0},InstalledRendererLockEndpoint(receiver))
    }

    /// The bridge has already isolated ordinary input and requested this
    /// lock revision. Only the registered keyboard that requested it can
    /// open an editor; unsupported layouts cannot start this controller.
    pub fn begin(&mut self,keyboard:crate::native_lock_gesture::InstalledLockIntent,
        lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,device:&str,
        trusted_layout:&str,primary:u32,now:std::time::Instant,
    )->Result<(),&'static str>{
        if !matches!(self.phase,InstalledBridgePhase::Idle) || primary==0 ||
            !matches!(trusted_layout,"it"|"us") || !keyboard.matches_device(registry,device) {
            return Err("unsupported installed lock request");
        }
        let pending=PendingInstalledProtection::capture(keyboard,lock,presentation,registry,now)?;
        self.device=device.to_owned();
        self.layout=trusted_layout.to_owned();
        self.primary=primary;
        self.phase=InstalledBridgePhase::Draining(Some(pending));
        Ok(())
    }

    /// Poll without blocking the bridge. Only true means the checked
    /// renderer restore was published and application focus may return.
    pub fn poll(&mut self,reauth:&mut SessionReauth,lock:&mut SessionLock,
        presentation:&NativePresentationGuard,registry:&crate::input_registry::NativeInputRegistry,
        now:std::time::Instant,monotonic_us:u64,renderer_quiescent:bool,
    )->Result<bool,&'static str>{
        use InstalledBridgePhase::*;
        let active=registry.seat_active();
        let phase=std::mem::replace(&mut self.phase,Failed);
        let mut unlocked=false;
        self.phase=match phase {
            Idle=>Idle,
            Failed=>return Err("installed lock controller is no longer live"),
            Draining(mut pending)=>{
                if let Some(intent)=PendingInstalledProtection::take_when_quiescent(
                    &mut pending,lock,presentation,registry,now,renderer_quiescent)? {
                    let (protection,review)=InstalledProtectionRequest::exchange(intent);
                    let (prompt,prompt_rx)=std::sync::mpsc::sync_channel(1);
                    let (commands,commands_rx)=std::sync::mpsc::sync_channel(1);
                    use crate::native_lock_prompt::PromptLanguage;
                    let language=if self.layout=="it" {PromptLanguage::Italian} else {PromptLanguage::English};
                    self.sender.try_send(InstalledRendererRequest::Lock(InstalledRenderLock{
                        protection,primary:self.primary,language,prompt,commands:commands_rx,
                    }))
                        .map_err(|_|"installed renderer is unavailable")?;
                    Covering(review,prompt_rx,commands,false,false)
                } else {Draining(pending)}
            },
            Covering(review,prompt,commands,mut reviewed,mut verified)=>{
                if !reviewed {reviewed=review.review_if_ready(lock,presentation,active)?;}
                if reviewed && !verified {
                    verified=review.take_verified_scope(lock,presentation,active)?.is_some();
                }
                if verified {
                    if let Some(coverage)=poll_installed_protection(&prompt)? {
                        let editor=coverage.arm_editor(lock,presentation,registry,&self.device,
                            monotonic_us,&self.layout).ok_or("installed lock editor lost its scope")?;
                        println!("MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true");
                        self.phase=Editing(editor,commands);
                        return Ok(false);
                    }
                }
                Covering(review,prompt,commands,reviewed,verified)
            },
            Editing(mut editor,commands)=>match editor.poll_authentication(reauth,lock,presentation,registry)? {
                InstalledAuthProgress::Idle|InstalledAuthProgress::Verifying=>Editing(editor,commands),
                InstalledAuthProgress::Denied(permit)=>{
                    let (reply,receiver)=std::sync::mpsc::sync_channel(1);
                    commands.try_send(InstalledProtectedCommand::Retry(permit,reply))
                        .map_err(|_|"installed renderer did not accept the rejected prompt")?;
                    Rejected(editor,commands,receiver)
                },
                InstalledAuthProgress::Restoring(request,reply)=>{
                    commands.try_send(InstalledProtectedCommand::Restore(request))
                        .map_err(|_|"installed renderer did not accept authenticated restore")?;
                    Restoring(reply,commands)
                },
            },
            Rejected(editor,commands,receiver)=>{
                if let Some(proof)=poll_installed_protection(&receiver)? {
                    let editor=editor.rearm_after_denial(proof,lock,presentation,registry,
                        monotonic_us,&self.layout).ok_or("installed retry editor lost its scope")?;
                    println!("MELANIA_NATIVE_INSTALLED_LOCK_REJECTED_REARMED=true");
                    Editing(editor,commands)
                } else {Rejected(editor,commands,receiver)}
            },
            Restoring(reply,commands)=>{
                unlocked=reply.publish_if_ready(lock,presentation,active)?;
                if unlocked {Idle} else {Restoring(reply,commands)}
            },
        };
        Ok(unlocked)
    }

    /// Accept an ordinary session's sleep transition only after ordinary
    /// input is isolated and the bridge drains the current frame. The
    /// private worker still checks the exact lease and live scanouts.
    pub fn retire_awake_for_sleep(
        &mut self,lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,primary:u32,
    )->Result<std::sync::mpsc::Receiver<crate::retained_gpu_layout::ConfirmedShmRecovery>,&'static str>{
        if !matches!(self.phase,InstalledBridgePhase::Idle) ||
            lock.phase()!=LockPhase::LockRequested || primary==0 {
            return Err("awake sleep retirement requires a fresh protected request");
        }
        let lease=presentation.ticket(seat_active)
            .filter(|lease|lease.normal_generation().is_some())
            .ok_or("awake sleep retirement lacks a normal lease")?;
        let (snapshot,receive)=std::sync::mpsc::sync_channel(1);
        self.sender.try_send(InstalledRendererRequest::RetireAwake{lease,primary,snapshot})
            .map_err(|_|"installed renderer did not accept awake sleep retirement")?;
        self.phase=InstalledBridgePhase::Failed;
        Ok(receive)
    }

    /// Consume the protected editor without granting a restore. Only the
    /// steady protected phase can prove a clean regulated stop.
    pub fn retire_protected_for_sleep(&mut self)
        ->Result<std::sync::mpsc::Receiver<crate::retained_gpu_layout::ConfirmedShmRecovery>,&'static str>{
        let (snapshot,receive)=std::sync::mpsc::sync_channel(1);
        let phase=std::mem::replace(&mut self.phase,InstalledBridgePhase::Failed);
        match phase {
            InstalledBridgePhase::Editing(_,commands)=>commands
                .try_send(InstalledProtectedCommand::RetireForSleep(snapshot))
                .map_err(|_|"installed renderer did not accept sleep retirement")
                .map(|()|receive),
            _=>Err("sleep interrupted an unsettled installed lock phase"),
        }
    }

    pub fn key(&mut self,reauth:&mut SessionReauth,lock:&SessionLock,
        presentation:&NativePresentationGuard,registry:&crate::input_registry::NativeInputRegistry,
        device:&str,time_us:u64,seat_key_count:u32,code:u32,pressed:bool,
    )->io::Result<bool>{
        let InstalledBridgePhase::Editing(editor,_)=&mut self.phase else {return Ok(false);};
        editor.handle_key(reauth,lock,presentation,registry,
            crate::native_prompt_keyboard::PhysicalKey{device,registry_epoch:registry.generation(),
                time_us,seat_key_count,code,pressed})
    }
}

/// One installed presentation request. Its private channels do not
/// accept password bytes, fixture commands or unverified unlock signals.
pub(crate) struct InstalledRenderLock {
    pub(crate) protection: InstalledProtectionRequest,
    pub(crate) primary: u32,
    pub(crate) language: crate::native_lock_prompt::PromptLanguage,
    pub(crate) prompt: std::sync::mpsc::SyncSender<InstalledPromptCoverage>,
    pub(crate) commands: std::sync::mpsc::Receiver<InstalledProtectedCommand>,
}

pub(crate) enum InstalledProtectedCommand {
    Retry(InstalledRetryPermit,std::sync::mpsc::SyncSender<InstalledRetryProof>),
    Restore(InstalledDesktopRestoreRequest),
    RetireForSleep(std::sync::mpsc::SyncSender<crate::retained_gpu_layout::ConfirmedShmRecovery>),
}

/// Renderer-owned continuation of the opaque hold after the live bridge
/// reviewed the pending lock. It has no password or publication authority.
pub(crate) struct InstalledRendererHold {
    hold: VerifiedInstalledProtection,
    fronts: Vec<(u32,u32,u32)>,
}

impl InstalledRendererHold {
    pub(crate) fn topology(&self)->MultiOutputScanoutEpoch {self.hold.topology}

    pub(crate) fn fronts(&self)->&[(u32,u32,u32)] {&self.fronts}

    pub(crate) fn confirm_prompt<C:drm::control::Device>(
        self,frame:NonZeroU64,primary:u32,receipts:&[MultiOutputFlipReceipt],
        dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<(InstalledPromptCoverage,InstalledPromptFronts),String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        if fronts.iter().any(|front|self.fronts.contains(front)) {
            return Err("installed prompt reused an opaque framebuffer".into());
        }
        let coverage=self.hold.check_prompt_fronts(frame,primary,receipts,topology,&fronts)
            .map_err(str::to_owned)?;
        let renderer=coverage.renderer_fronts();
        Ok((coverage,renderer))
    }
}

/// Complete the renderer side only after the actual protected frame has
/// been presented. Recheck the device while waiting: no bridge reply,
/// an expired deadline, or a replaced owner can never produce verification.
pub(crate) fn review_installed_protection<C:drm::control::Device>(
    frame:OrdinaryLockPresentation,generation:NonZeroU64,lease:PresentationToken,
    proof:std::sync::mpsc::SyncSender<OrdinaryLockPresentation>,
    reviewed:std::sync::mpsc::Receiver<InstalledCheckedProtection>,
    verified:std::sync::mpsc::SyncSender<VerifiedInstalledProtection>,
    dispatcher:&mut NativeMultiOutputFlips<'_,C>,mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledRendererHold,String>{
    use std::{sync::mpsc::RecvTimeoutError,time::{Duration,Instant}};
    guard()?;
    proof.try_send(frame).map_err(|_|"installed bridge abandoned protected proof".to_owned())?;
    let deadline=Instant::now()+Duration::from_secs(3);
    let response=loop {
        guard()?;
        let remaining=deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {return Err("installed protection review expired".into());}
        match reviewed.recv_timeout(remaining.min(Duration::from_millis(100))) {
            Ok(response)=>break response,
            Err(RecvTimeoutError::Timeout)=>{},
            Err(RecvTimeoutError::Disconnected)=>return Err("installed protection review was revoked".into()),
        }
    };
    guard()?;
    if Instant::now()>=deadline {return Err("installed protection review arrived late".into());}
    let receipts=response.0.receipts.clone();
    let receipt=response.verify_live(generation,lease,dispatcher)?;
    let (topology,fronts)=dispatcher.checked_current_fronts()?;
    if topology!=receipt.topology {
        return Err("installed opaque hold lost its original topology".into());
    }
    check_current_protected_fronts(&receipts,&fronts).map_err(str::to_owned)?;
    guard()?;
    let hold=VerifiedInstalledProtection{
        intent:OrdinaryLockIntent{revision:receipt.intent.revision,lease:receipt.intent.lease},
        topology:receipt.topology,frame:receipt.frame,outputs:receipt.outputs.clone(),
    };
    verified.try_send(receipt)
        .map_err(|_|"installed bridge abandoned protection verification".to_owned())?;
    Ok(InstalledRendererHold{hold,fronts})
}

impl InstalledProtectionReply {
    pub(crate) fn review_if_ready(
        &self,lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<bool,&'static str>{
        let Some(proof)=poll_installed_protection(&self.proof)? else {return Ok(false);};
        if !lock.input_blocked() || !proof.intent.is_current(lock,presentation,seat_active) {
            return Err("installed protection lost its pending session scope");
        }
        self.reviewed.try_send(InstalledCheckedProtection(proof))
            .map_err(|_|"installed renderer abandoned protection review")?;
        Ok(true)
    }

    pub(crate) fn take_verified_scope(
        &self,lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<Option<VerifiedInstalledProtection>,&'static str>{
        let Some(result)=poll_installed_protection(&self.verified)? else {return Ok(None);};
        if !lock.input_blocked() || !result.intent.is_current(lock,presentation,seat_active) {
            return Err("installed protection lost its session before publication");
        }
        // Keep the lock pending; this does not change phase or reopen input.
        Ok(Some(result))
    }
}

fn poll_installed_protection<T>(
    channel:&std::sync::mpsc::Receiver<T>,
)->Result<Option<T>,&'static str>{
    use std::sync::mpsc::TryRecvError;
    match channel.try_recv() {
        Ok(value)=>Ok(Some(value)),
        Err(TryRecvError::Empty)=>Ok(None),
        Err(TryRecvError::Disconnected)=>Err("installed renderer disconnected during protection"),
    }
}

impl InstalledCheckedProtection {
    pub(crate) fn verify_live<C:drm::control::Device>(
        self,generation:NonZeroU64,lease:PresentationToken,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<VerifiedInstalledProtection,String>{
        let proof=self.0;
        if !proof.intent.matches_worker_lease(lease) || proof.receipts.is_empty()
            || proof.receipts.iter().any(|receipt|receipt.generation!=generation.get()) {
            return Err("installed protection belongs to a different frame or seat".into());
        }
        let (epoch,fronts)=dispatcher.checked_current_fronts()?;
        if epoch!=proof.topology {
            return Err("installed protection lost its display epoch".into());
        }
        check_current_protected_fronts(&proof.receipts,&fronts).map_err(str::to_owned)?;
        Ok(VerifiedInstalledProtection{intent:proof.intent,topology:epoch,frame:generation,
            outputs:fronts.into_iter().map(|(output,_,_)|output).collect()})
    }
}

/// Renderer-owned receipt for the first protected frame on the new wake
/// lease. It deliberately cannot be used as an ordinary lock or restore
/// receipt. The protected worker must keep this frame current.
/// A consumed, read-only notification from the protected renderer.
/// It cannot arm an editor, submit credentials, or publish a restore.
pub struct InstalledWakeCoverage {
    lease: PresentationToken,
    primary: u32,
    outputs: usize,
    frame: NonZeroU64,
    topology: NonZeroU64,
}

/// A scoped candidate for the next editor; no authentication is started.
pub struct InstalledWakeEntryCandidate {
    scope: crate::native_wake_auth::prompt_entry::EntryScope,
    lease: PresentationToken,
}

/// A decoder pinned to a new keyboard registration. It is not yet a
/// password editor: no characters are admitted while the lock is pending.
pub struct InstalledWakeKeyboard {
    candidate: InstalledWakeEntryCandidate,
    device: String,
    registration: crate::input_registry::DeviceRegistration,
    decoder: crate::native_prompt_keyboard::ProtectedKeyboard,
}

impl InstalledWakeEntryCandidate {
    pub fn bind_keyboard(
        self,lock:&SessionLock,protected:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
        device:String,first_press_us:u64,layout:&str,
    )->Option<InstalledWakeKeyboard>{
        if first_press_us==0 || lock.phase()!=LockPhase::LockRequested ||
            lock.revision().checked_add(1)!=Some(self.scope.session.lock.get()) ||
            !protected.accepts(self.lease,registry.seat_active()) {
            return None;
        }
        let registration=registry.keyboard_registration(&device)?;
        let decoder=crate::native_prompt_keyboard::ProtectedKeyboard::new(
            self.scope,device.clone(),registry.generation(),first_press_us,layout)?;
        Some(InstalledWakeKeyboard{candidate:self,device,registration,decoder})
    }
}

impl InstalledWakeKeyboard {
    pub fn still_bound(
        &mut self,lock:&SessionLock,protected:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
    )->bool{
        let live=lock.phase()==LockPhase::LockRequested &&
            lock.revision().checked_add(1)==Some(self.candidate.scope.session.lock.get()) &&
            protected.accepts(self.candidate.lease,registry.seat_active());
        let present=registry.keyboard_registration(&self.device)==Some(self.registration);
        self.decoder.reconcile(live.then_some(self.candidate.scope),registry.generation(),present)
    }
}

/// A distinct, newly presented Ready frame. Unlike the informational
/// wake receipt, this can arm an editor, but never restore desktop pixels.
pub struct InstalledWakeReady {
    lease: PresentationToken,
    topology: NonZeroU64,
    frame: NonZeroU64,
    outputs: Vec<u32>,
}

pub struct InstalledWakeAuth {
    editor: InstalledPromptEditor,
    authorized_restore: Option<InstalledWakeRestorePermit>,
}

/// A consumed, post-PAM handoff. This permits staging an authenticated
/// replay, but is not a rendered receipt and must never reopen input.
pub struct InstalledWakeRestorePermit {
    intent: DesktopRestoreIntent,
    topology: NonZeroU64,
    protected_frame: NonZeroU64,
}

impl InstalledWakeRestorePermit {
    fn capture(
        editor: &InstalledPromptEditor, lock: &SessionLock,
        protected: &NativePresentationGuard, registry: &crate::input_registry::NativeInputRegistry,
    ) -> Option<Self> {
        let session = editor.scope.session;
        if lock.phase() != LockPhase::UnlockRequested
            || session.lock.get().checked_add(1) != Some(lock.revision())
            || Some(session.lease) != editor.lease.protected_generation()
            || session.seat != editor.lease.owner_generation()
            || !protected.accepts(editor.lease, registry.seat_active())
            || registry.keyboard_registration(&editor.device) != Some(editor.registration)
            || editor.outputs.len() != lock.restore.len()
            || editor.outputs.is_empty()
        {
            return None;
        }
        let tickets = editor.outputs.iter()
            .map(|&output| lock.pending_restore_ticket(output))
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            intent: DesktopRestoreIntent { revision: lock.revision(), lease: editor.lease, tickets },
            topology: session.topology,
            protected_frame: editor.scope.presented_frame,
        })
    }

    pub(crate) fn begin<C: drm::control::Device>(
        self, wake: &InstalledWakeProtection, lease: PresentationToken,
        frame: NonZeroU64, dispatcher: &mut NativeMultiOutputFlips<'_, C>,
    ) -> Result<AuthenticatedDesktopRestore, String> {
        if self.topology != wake.topology.generation() || self.protected_frame != wake.frame
            || frame <= self.protected_frame || lease.normal_generation().is_some()
        {
            return Err("authenticated replay lost its protected Ready frame".into());
        }
        wake.verify_live(lease, dispatcher)?;
        AuthenticatedDesktopRestore::begin(
            self.intent, lease, wake.topology, &wake.fronts, frame, dispatcher,
        )
    }
}

pub enum InstalledWakePromptCommand {
    Review(std::sync::mpsc::SyncSender<InstalledWakeCoverage>),
    Ready(bool,std::sync::mpsc::SyncSender<InstalledWakeReady>),
    Rejected(bool,std::sync::mpsc::SyncSender<()>),
    Retry(bool,std::sync::mpsc::SyncSender<InstalledWakeReady>),
    Replay(InstalledWakeRestorePermit,crate::retained_gpu_layout::RecoverableLogicalScene,
        std::sync::mpsc::SyncSender<InstalledWakeReplayReceipt>),
    StageNormal(InstalledWakeNormalOffer,std::sync::mpsc::SyncSender<InstalledWakeNormalReady>),
    PublishNormal(InstalledWakeNormalPublication,std::sync::mpsc::SyncSender<()>),
}

/// Verified pixels only, never permission to route input.
pub struct InstalledWakeReplayReceipt(VerifiedDesktopRestore);

/// The replay receipt and candidate epoch travel together until the worker
/// confirms the same fronts for an ordinary presenter. Merely staging a
/// candidate never clears the live session's lock or swaps its guard.
pub struct StagedInstalledWakePromotion {
    replay: InstalledWakeReplayReceipt,
    normal: NativePresentationGuard,
}

/// One proposed normal epoch bound to the exact protected replay.
pub struct InstalledWakeNormalOffer { protected:PresentationToken,normal:PresentationToken }

/// Confirmation from the owner of the actual DRM fronts. It does not
/// publish the bridge's guard or unlock its input.
pub struct InstalledWakeNormalReady(InstalledWakeNormalOffer);

/// The authenticated bridge has released the exact protected lock. Only the
/// staged render owner may consume this publication to resume frame I/O.
pub struct InstalledWakeNormalPublication(InstalledWakeNormalOffer);

impl InstalledWakeNormalPublication {
    pub(crate) fn matches(self,protected:PresentationToken,normal:PresentationToken)->bool {
        self.0.protected==protected && self.0.normal==normal
    }
}

impl InstalledWakeNormalReady {
    pub(crate) fn normal_ticket(&self)->PresentationToken {self.0.normal}
}

impl InstalledWakeNormalOffer {
    pub(crate) fn confirm(self,protected:PresentationToken)->Result<InstalledWakeNormalReady,&'static str>{
        if self.protected!=protected || !self.normal.is_newer_than(protected) ||
            self.normal.normal_generation().is_none() {
            return Err("installed normal handoff does not follow the protected lease");
        }
        Ok(InstalledWakeNormalReady(self))
    }
}

impl StagedInstalledWakePromotion {
    pub fn offer(&self)->Option<InstalledWakeNormalOffer>{
        Some(InstalledWakeNormalOffer{protected:(self.replay.0).0.lease,normal:self.normal.ticket(true)?})
    }

    pub fn confirm_render_owner(
        &self,ready:&InstalledWakeNormalReady,lock:&SessionLock,
        protected:&NativePresentationGuard,seat_active:bool,
    )->bool {
        ready.0.protected==(self.replay.0).0.lease &&
            Some(ready.0.normal)==self.normal.ticket(seat_active) &&
            self.matches_pending(lock,protected,seat_active)
    }

    pub fn publish(
        self,ready:InstalledWakeNormalReady,lock:&mut SessionLock,
        protected:&NativePresentationGuard,seat_active:bool,
    )->Result<(NativePresentationGuard,InstalledWakeNormalPublication),&'static str>{
        if !self.confirm_render_owner(&ready,lock,protected,seat_active) {
            return Err("installed normal publication no longer matches authentication and renderer");
        }
        self.replay.0.publish(lock,protected,seat_active)?;
        Ok((self.normal,InstalledWakeNormalPublication(ready.0)))
    }

    pub fn proposed_normal_ticket(&self)->Option<PresentationToken> {
        self.normal.ticket(true)
    }

    pub fn matches_pending(
        &self,lock:&SessionLock,protected:&NativePresentationGuard,seat_active:bool,
    )->bool {
        self.replay.matches_pending(lock,protected,seat_active)
    }
}


impl InstalledWakeReplayReceipt {
    pub(crate) fn from_verified(proof:VerifiedDesktopRestore)->Self { Self(proof) }

    pub fn stage_normal_promotion(
        self,lock:&SessionLock,old:&NativePresentationGuard,protected:&NativePresentationGuard,
        seat_active:bool,
    )->Result<StagedInstalledWakePromotion,&'static str>{
        if !self.matches_pending(lock,protected,seat_active) {
            return Err("installed normal promotion has no current authenticated replay");
        }
        let normal=old.stage_installed_normal_successor((self.0).0.lease,seat_active)
            .map_err(|_|"installed normal promotion does not follow the revoked renderer")?;
        Ok(StagedInstalledWakePromotion{replay:self,normal})
    }

    pub fn matches_pending(
        &self,lock:&SessionLock,protected:&NativePresentationGuard,seat_active:bool,
    )->bool {
        let intent=&(self.0).0;
        lock.phase()==LockPhase::UnlockRequested && lock.revision()==intent.revision &&
            protected.accepts(intent.lease,seat_active) &&
            lock.restore.len()==intent.tickets.len() &&
            lock.restore.iter().all(|(expected,done)|!*done && intent.tickets.contains(expected))
    }
}

pub enum InstalledWakeAuthStatus {Waiting,Denied,RestoreRequired,Lost}

impl InstalledWakeKeyboard {
    /// Admission requires the real installed PAM policy and a fresh Ready
    /// receipt. Select a new timestamp so the key that chose the device and
    /// input buffered while painting can never enter the editor.
    pub fn arm(
        mut self,ready:InstalledWakeReady,lock:&mut SessionLock,
        protected:&NativePresentationGuard,registry:&crate::input_registry::NativeInputRegistry,
        layout:&str,interactive_after_us:u64,
    )->Option<InstalledWakeAuth>{
        if interactive_after_us==0 || !InstalledSessionLockController::policy_ready() ||
            !self.still_bound(lock,protected,registry) ||
            !ready.matches(&self.candidate) {
            return None;
        }
        let mut scope=self.candidate.scope;
        scope.presented_frame=ready.frame;
        let keyboard=crate::native_prompt_keyboard::ProtectedKeyboard::new(
            scope,self.device.clone(),registry.generation(),interactive_after_us,layout)?;
        lock.set(LockPhase::Locked);
        Some(InstalledWakeAuth{editor:InstalledPromptEditor{
            scope,lease:ready.lease,outputs:ready.outputs,
            device:self.device,registration:self.registration,keyboard,
        },authorized_restore:None})
    }
}

#[cfg(test)]
#[test]
fn installed_wake_ready_cannot_reuse_protected_notice_or_prior_lease() {
    let nz=|n|NonZeroU64::new(n).unwrap();
    let mut normal=NativePresentationGuard::default();
    normal.arm_initial(true).unwrap();
    let stale=normal.ticket(true).unwrap();
    normal.revoke();
    let live=normal.installed_protected_successor().unwrap().ticket(true).unwrap();
    let candidate=InstalledWakeEntryCandidate{lease:live,scope:crate::native_wake_auth::prompt_entry::EntryScope{
        session:SessionReauthScope{lock:nz(4),seat:live.owner_generation(),
            lease:live.protected_generation().unwrap(),topology:nz(3)},
        presented_frame:nz(7),
    }};
    let ready=|lease,topology,frame|InstalledWakeReady{
        lease,topology:nz(topology),frame:nz(frame),outputs:vec![2,3]};
    assert!(!ready(stale,3,8).matches(&candidate));
    assert!(!ready(live,4,8).matches(&candidate));
    assert!(!ready(live,3,7).matches(&candidate));
    assert!(ready(live,3,8).matches(&candidate));
}

impl InstalledWakeReady {
    fn matches(&self,candidate:&InstalledWakeEntryCandidate)->bool {
        self.lease==candidate.lease &&
            self.topology==candidate.scope.session.topology &&
            self.frame>candidate.scope.presented_frame
    }
}

impl InstalledWakeAuth {
    /// Move the proof into the replay request exactly once. With no
    /// current PAM success this returns None without affecting input.
    pub fn take_restore_permit(&mut self) -> Option<InstalledWakeRestorePermit> {
        self.authorized_restore.take()
    }

    pub fn retry_device(&self,registry:&crate::input_registry::NativeInputRegistry,device:&str)->bool{
        device==self.editor.device.as_str() &&
            registry.keyboard_registration(device)==Some(self.editor.registration)
    }

    pub fn rearm(
        &mut self,ready:InstalledWakeReady,lock:&mut SessionLock,protected:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,layout:&str,interactive_after_us:u64,
    )->Option<()>{
        let editor=&mut self.editor;
        if interactive_after_us==0 || !InstalledSessionLockController::policy_ready() ||
            lock.phase()!=LockPhase::LockRequested ||
            editor.scope.session.lock.get().checked_add(1)!=Some(lock.revision()) ||
            editor.lease!=ready.lease || !protected.accepts(ready.lease,registry.seat_active()) ||
            editor.scope.session.topology!=ready.topology || editor.outputs!=ready.outputs ||
            ready.frame<=editor.scope.presented_frame ||
            registry.keyboard_registration(&editor.device)!=Some(editor.registration) {
            return None;
        }
        let mut scope=editor.scope;
        scope.presented_frame=ready.frame;
        scope.session.lock=NonZeroU64::new(lock.revision().checked_add(1)?)?;
        let keyboard=crate::native_prompt_keyboard::ProtectedKeyboard::new(
            scope,editor.device.clone(),registry.generation(),interactive_after_us,layout)?;
        editor.scope=scope;
        editor.keyboard=keyboard;
        lock.set(LockPhase::Locked);
        Some(())
    }

    pub fn key(
        &mut self,reauth:&mut SessionReauth,lock:&SessionLock,protected:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
        device:&str,time_us:u64,seat_key_count:u32,code:u32,pressed:bool,
    )->io::Result<bool>{
        if device!=self.editor.device.as_str() {return Ok(false);}
        self.editor.handle_key(reauth,lock,protected,registry,
            crate::native_prompt_keyboard::PhysicalKey{device,registry_epoch:registry.generation(),
                time_us,seat_key_count,code,pressed})
    }

    /// A valid PAM reply can only start a restore. In particular this
    /// controller never uses the ordinary pre-suspend restore transport.
    /// Rejection retires the editor's target; a fresh Ready is required.
    pub fn poll(
        &mut self,reauth:&mut SessionReauth,lock:&mut SessionLock,protected:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
    )->InstalledWakeAuthStatus{
        self.authorized_restore=None;
        let editor=&mut self.editor;
        let current=(lock.current_auth_target(editor.scope.session,&editor.outputs) &&
            protected.accepts(editor.lease,registry.seat_active())).then_some(editor.scope);
        let same=registry.keyboard_registration(&editor.device)==Some(editor.registration);
        if !editor.keyboard.reconcile(current,registry.generation(),same) {
            reauth.invalidate_for_seat_loss(lock);
            return InstalledWakeAuthStatus::Lost;
        }
        match reauth.poll(lock,editor.scope.session,&editor.outputs) {
            ReauthProgress::Idle|ReauthProgress::Verifying=>InstalledWakeAuthStatus::Waiting,
            ReauthProgress::Denied=>{
                reauth.invalidate_for_seat_loss(lock);
                InstalledWakeAuthStatus::Denied
            },
            ReauthProgress::Restoring=>{
                self.authorized_restore=InstalledWakeRestorePermit::capture(editor,lock,protected,registry);
                if self.authorized_restore.is_some() {
                    InstalledWakeAuthStatus::RestoreRequired
                } else {
                    reauth.invalidate_for_seat_loss(lock);
                    InstalledWakeAuthStatus::Lost
                }
            },
        }
    }
}

impl InstalledWakeCoverage {
    pub fn matches(&self, lease:PresentationToken,primary:u32,outputs:usize)->bool{
        lease.normal_generation().is_none() && self.lease==lease &&
            self.primary==primary && self.outputs==outputs && outputs!=0
    }

    /// The upcoming editor is scoped to the next locked revision on the
    /// new protected frame. This does not open input or start PAM.
    pub fn pending_entry_scope(
        self,lock:&SessionLock,normal:&NativePresentationGuard,
        protected:&NativePresentationGuard,seat_active:bool,
    )->Option<InstalledWakeEntryCandidate>{
        if lock.phase()!=LockPhase::LockRequested || !normal.permanently_revoked() ||
            !protected.accepts(self.lease,seat_active) {
            return None;
        }
        let session=SessionReauthScope{
            lock:NonZeroU64::new(lock.revision().checked_add(1)?)?,
            seat:self.lease.owner_generation(),
            lease:self.lease.protected_generation()?,
            topology:self.topology,
        };
        Some(InstalledWakeEntryCandidate{lease:self.lease,scope:crate::native_wake_auth::prompt_entry::EntryScope{
            session,presented_frame:self.frame,
        }})
    }
}

pub(crate) struct InstalledWakeProtection {
    lease: PresentationToken,
    primary: u32,
    topology: MultiOutputScanoutEpoch,
    frame: NonZeroU64,
    fronts: Vec<(u32,u32,u32)>,
}

impl InstalledWakeProtection {
    /// Seal only the renderer-owned Ready repaint on the same scanout
    /// routes, and keep checking that new frame until authentication ends.
    pub(crate) fn confirm_ready<C:drm::control::Device>(
        &self,frame:NonZeroU64,primary:u32,receipts:&[MultiOutputFlipReceipt],
        dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<(Self,InstalledWakeReady),String>{
        let ready=Self::capture(self.lease,frame,primary,receipts,dispatcher)?;
        if primary!=self.primary || ready.topology!=self.topology || ready.frame<=self.frame ||
            ready.fronts.len()!=self.fronts.len() ||
            ready.fronts.iter().any(|(output,crtc,fb)|self.fronts.iter()
                .filter(|(old_output,old_crtc,old_fb)|
                    old_output==output && old_crtc==crtc && old_fb!=fb).count()!=1)
        {
            return Err("installed Ready repaint did not replace every protected front".into());
        }
        let receipt=InstalledWakeReady{lease:ready.lease,topology:ready.topology.generation(),
            frame,outputs:ready.fronts.iter().map(|(output,_,_)|*output).collect()};
        Ok((ready,receipt))
    }

    pub(crate) fn fronts(&self)->&[(u32,u32,u32)] {&self.fronts}

    pub(crate) fn report(&self,primary:u32)->InstalledWakeCoverage {
        InstalledWakeCoverage{lease:self.lease,primary,outputs:self.fronts.len(),
            frame:self.frame,topology:self.topology.generation()}
    }

    pub(crate) fn capture<C:drm::control::Device>(
        lease:PresentationToken,frame:NonZeroU64,primary:u32,
        receipts:&[MultiOutputFlipReceipt],dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<Self,String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        if lease.normal_generation().is_some() || primary==0 || fronts.is_empty() ||
            fronts.iter().filter(|(output,_,_)|*output==primary).count()!=1 ||
            receipts.len()!=fronts.len() ||
            receipts.iter().any(|receipt|receipt.generation!=frame.get()) ||
            fronts.iter().any(|(output,_,_)|receipts.iter()
                .filter(|receipt|u32::from(receipt.connector)==*output).count()!=1)
        {
            return Err("installed wake protection did not prove its exact fresh frame set".into());
        }
        check_current_protected_fronts(receipts,&fronts).map_err(str::to_owned)?;
        Ok(Self{lease,primary,topology,frame,fronts})
    }

    pub(crate) fn verify_live<C:drm::control::Device>(
        &self,lease:PresentationToken,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<(),String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        if lease!=self.lease || topology!=self.topology || fronts!=self.fronts {
            return Err("installed wake protected fronts or lease changed during hold".into());
        }
        Ok(())
    }
}

/// The password editor cannot use the initial opaque hold as proof that
/// its UI is visible. The renderer must submit a newer protected frame
/// containing the compositor-owned prompt on one active output and opaque
/// protection on all others. This capability never starts PAM itself.
pub(crate) struct InstalledPromptCoverage {
    hold: VerifiedInstalledProtection,
    frame: NonZeroU64,
    primary: u32,
    fronts: Vec<(u32,u32,u32)>,
}

impl VerifiedInstalledProtection {
    pub(crate) fn check_prompt<C:drm::control::Device>(
        self, frame:NonZeroU64, primary:u32, receipts:&[MultiOutputFlipReceipt],
        dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<InstalledPromptCoverage,String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        self.check_prompt_fronts(frame,primary,receipts,topology,&fronts).map_err(str::to_owned)
    }

    fn check_prompt_fronts(
        self,frame:NonZeroU64,primary:u32,receipts:&[MultiOutputFlipReceipt],
        topology:MultiOutputScanoutEpoch,fronts:&[(u32,u32,u32)],
    )->Result<InstalledPromptCoverage,&'static str>{
        if self.topology!=topology || frame<=self.frame || !self.outputs.contains(&primary) ||
            receipts.len()!=self.outputs.len() ||
            receipts.iter().any(|receipt|receipt.generation!=frame.get()) ||
            !self.outputs.iter().all(|output|receipts.iter()
                .filter(|receipt|u32::from(receipt.connector)==*output).count()==1)
        {
            return Err("installed prompt did not repaint its exact protected output set");
        }
        check_current_protected_fronts(receipts,fronts)?;
        Ok(InstalledPromptCoverage{hold:self,frame,primary,fronts:fronts.to_vec()})
    }
}

/// The renderer retains the exact kernel-confirmed prompt fronts while
/// the bridge owns the independent capability to arm the editor.
pub(crate) struct InstalledPromptFronts {
    topology: MultiOutputScanoutEpoch,
    lease: PresentationToken,
    frame: NonZeroU64,
    fronts: Vec<(u32,u32,u32)>,
}

impl InstalledPromptCoverage {
    pub(crate) fn renderer_fronts(&self)->InstalledPromptFronts{
        InstalledPromptFronts{
            topology:self.hold.topology,lease:self.hold.intent.lease,
            frame:self.frame,fronts:self.fronts.clone(),
        }
    }

    fn current_entry_scope(
        &self,lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Option<(SessionReauthScope,NonZeroU64,u32)>{
        if !lock.input_blocked() || !self.hold.intent.is_current(lock,presentation,seat_active) {
            return None;
        }
        let lease=self.hold.intent.lease;
        let scope=SessionReauthScope{
            lock:NonZeroU64::new(lock.revision().checked_add(1)?)?,
            seat:lease.owner_generation(),
            lease:lease.normal_generation()?,
            topology:self.hold.topology.generation(),
        };
        // Provisional scope for the next exact revision. Returning it must
        // not permit credentials until the separate editor is armed and the
        // bridge transitions to Locked under this same live presentation.
        Some((scope,self.frame,self.primary))
    }
}

/// The compositor-owned editor accepts only events from the exact
/// registered keyboard selected at protected prompt publication.
pub(crate) struct InstalledPromptEditor {
    scope: crate::native_wake_auth::prompt_entry::EntryScope,
    lease: PresentationToken,
    outputs: Vec<u32>,
    device: String,
    registration: crate::input_registry::DeviceRegistration,
    keyboard: crate::native_prompt_keyboard::ProtectedKeyboard,
}

impl InstalledPromptCoverage {
    /// The caller provides the current libinput clock and trusted session
    /// keymap. Never feed an environment- or Wayland-client-chosen layout.
    pub(crate) fn arm_editor(
        self,lock:&mut SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,
        device:&str,admitted_after_us:u64,session_layout:&str,
    )->Option<InstalledPromptEditor>{
        use crate::{native_prompt_keyboard::ProtectedKeyboard,native_wake_auth::prompt_entry::EntryScope};
        if admitted_after_us==0 {return None;}
        let registration=registry.keyboard_registration(device)?;
        let (session,frame,_primary)=self.current_entry_scope(lock,presentation,registry.seat_active())?;
        let scope=EntryScope{session,presented_frame:frame};
        let keyboard=ProtectedKeyboard::new(scope,device.to_owned(),registry.generation(),
            admitted_after_us,session_layout)?;
        let editor=InstalledPromptEditor{scope,lease:self.hold.intent.lease,
            outputs:self.hold.outputs,device:device.to_owned(),registration,keyboard};
        // Advance only after both the presented prompt and the local editor
        // are ready. The checked next revision is the editor's exact target.
        lock.set(LockPhase::Locked);
        Some(editor)
    }
}

impl InstalledPromptEditor {
    /// The installed path trusts only the live ordinary PAM receipt.
    /// A success creates a one-shot renderer request and keeps input
    /// isolated; a denial requires a newly verified protected prompt.
    pub(crate) fn poll_authentication(
        &mut self,reauth:&mut SessionReauth,lock:&mut SessionLock,
        presentation:&NativePresentationGuard,registry:&crate::input_registry::NativeInputRegistry,
    )->Result<InstalledAuthProgress,&'static str>{
        let current=(lock.current_auth_target(self.scope.session,&self.outputs) &&
            presentation.accepts(self.lease,registry.seat_active())).then_some(self.scope);
        let same=registry.keyboard_registration(&self.device)==Some(self.registration);
        if !self.keyboard.reconcile(current,registry.generation(),same) {
            reauth.revoke();
            return Err("installed authentication lost the original protected input scope");
        }
        Ok(match reauth.poll(lock,self.scope.session,&self.outputs) {
            ReauthProgress::Idle=>InstalledAuthProgress::Idle,
            ReauthProgress::Verifying=>InstalledAuthProgress::Verifying,
            ReauthProgress::Denied=>{
                if crate::native_gbm_scanout::installed_display_lock_vm_opt_in() {
                    println!("MELANIA_NATIVE_INSTALLED_LOCK_PAM_DENIED=true");
                }
                InstalledAuthProgress::Denied(InstalledRetryPermit{
                    scope:self.scope,lease:self.lease,outputs:self.outputs.clone(),
                })
            },
            ReauthProgress::Restoring=>{
                if crate::native_gbm_scanout::installed_display_lock_vm_opt_in() {
                    println!("MELANIA_NATIVE_INSTALLED_LOCK_PAM_ACCEPTED=true");
                }
                let intent=DesktopRestoreIntent::capture(lock,presentation,registry.seat_active())?;
                let (proof,proof_rx)=std::sync::mpsc::sync_channel(1);
                let (published,published_rx)=std::sync::mpsc::sync_channel(1);
                InstalledAuthProgress::Restoring(
                    InstalledDesktopRestoreRequest{
                        intent,topology:self.scope.session.topology,prompt_frame:self.scope.presented_frame,
                        proof,published:published_rx,
                    },
                    InstalledDesktopRestoreReply{proof:proof_rx,published},
                )
            }
        })
    }

    /// Re-arm only following a fresh rejected frame from the renderer.
    /// The caller drops the rejected editor instead of passing keys to it
    /// while awaiting this receipt; no password crosses that boundary.
    pub(crate) fn rearm_after_denial(
        self,receipt:InstalledRetryProof,lock:&mut SessionLock,
        presentation:&NativePresentationGuard,registry:&crate::input_registry::NativeInputRegistry,
        admitted_after_us:u64,session_layout:&str,
    )->Option<Self>{
        let permit=receipt.permit;
        if admitted_after_us==0 || permit.scope!=self.scope || permit.lease!=self.lease ||
            permit.outputs!=self.outputs ||
            !presentation.accepts(self.lease,registry.seat_active()) ||
            !lock.current_auth_target(self.scope.session,&self.outputs) ||
            registry.keyboard_registration(&self.device)!=Some(self.registration) ||
            receipt.frame<=self.scope.presented_frame {
            return None;
        }
        let mut scope=self.scope;
        scope.session.lock=NonZeroU64::new(lock.revision().checked_add(1)?)?;
        scope.presented_frame=receipt.frame;
        let keyboard=crate::native_prompt_keyboard::ProtectedKeyboard::new(
            scope,self.device.clone(),registry.generation(),admitted_after_us,session_layout)?;
        lock.set(LockPhase::Locked);
        Some(Self{scope,keyboard,..self})
    }

    /// Return only whether verification was started, never password bytes.
    /// No Wayland client, signal, or socket can invoke this route.
    pub(crate) fn handle_key(
        &mut self,reauth:&mut SessionReauth,lock:&SessionLock,presentation:&NativePresentationGuard,
        registry:&crate::input_registry::NativeInputRegistry,key:crate::native_prompt_keyboard::PhysicalKey<'_>,
    )->io::Result<bool>{
        let current=(lock.current_auth_target(self.scope.session,&self.outputs) &&
            presentation.accepts(self.lease,registry.seat_active())).then_some(self.scope);
        let same=registry.keyboard_registration(&self.device)==Some(self.registration);
        if !self.keyboard.reconcile(current,registry.generation(),same) {
            reauth.revoke();
            return Ok(false);
        }
        let Some(password)=self.keyboard.event(current,key) else {return Ok(false);};
        // Use the ordinary live-session PAM service, not a wake result or
        // diagnostic expected answer. Restore still requires its own proof.
        reauth.submit(lock,self.scope.session,&self.outputs,password)?;
        if crate::native_gbm_scanout::installed_display_lock_vm_opt_in() {
            // Fixed phase receipt only; never key values, length or input text.
            println!("MELANIA_NATIVE_INSTALLED_LOCK_PAM_SUBMISSION_STARTED=true");
        }
        Ok(true)
    }
}

pub(crate) enum InstalledAuthProgress {
    Idle,
    Verifying,
    Denied(InstalledRetryPermit),
    Restoring(InstalledDesktopRestoreRequest,InstalledDesktopRestoreReply),
}

/// Minted only after a negative ordinary PAM attempt. It can paint a
/// rejection, never authorize desktop pixels or accept new credentials.
pub(crate) struct InstalledRetryPermit {
    scope: crate::native_wake_auth::prompt_entry::EntryScope,
    lease: PresentationToken,
    outputs: Vec<u32>,
}

pub(crate) struct InstalledRetryProof {
    permit: InstalledRetryPermit,
    frame: NonZeroU64,
}

impl InstalledPromptFronts {
    pub(crate) fn check_retry_permit(&self,permit:&InstalledRetryPermit)->Result<(),String>{
        if self.lease!=permit.lease || self.topology.generation()!=permit.scope.session.topology ||
            self.frame!=permit.scope.presented_frame || self.fronts.len()!=permit.outputs.len() ||
            self.fronts.iter().any(|(output,_,_)|!permit.outputs.contains(output)) {
            return Err("installed retry lost its original protected prompt".into());
        }
        Ok(())
    }

    pub(crate) fn confirm_retry<C:drm::control::Device>(
        &mut self,permit:InstalledRetryPermit,frame:NonZeroU64,
        receipts:&[MultiOutputFlipReceipt],dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<InstalledRetryProof,String>{
        self.check_retry_permit(&permit)?;
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        if topology!=self.topology || frame<=self.frame ||
            receipts.len()!=self.fronts.len() ||
            receipts.iter().any(|receipt|receipt.generation!=frame.get()) ||
            !fronts.iter().all(|(output,crtc,_)|self.fronts.iter().any(|old|old.0==*output && old.1==*crtc)) ||
            fronts.iter().any(|front|self.fronts.contains(front)) {
            return Err("installed retry did not replace all original fronts".into());
        }
        check_current_protected_fronts(receipts,&fronts).map_err(str::to_owned)?;
        self.frame=frame;
        self.fronts=fronts;
        Ok(InstalledRetryProof{permit,frame})
    }
}

pub(crate) struct InstalledDesktopRestoreRequest {
    intent:DesktopRestoreIntent,
    topology:NonZeroU64,
    prompt_frame:NonZeroU64,
    proof:std::sync::mpsc::SyncSender<VerifiedDesktopRestore>,
    published:std::sync::mpsc::Receiver<PublishedDesktopRestore>,
}

impl InstalledDesktopRestoreRequest {
    // Must run on the original renderer and start from its current pinned
    // display topology, not a fresh desktop after hotplug or seat recovery.
    fn into_renderer_parts(
        self,lease:PresentationToken,topology:MultiOutputScanoutEpoch,prompt_frame:NonZeroU64,
    )->Result<(DesktopRestoreIntent,std::sync::mpsc::SyncSender<VerifiedDesktopRestore>,
        std::sync::mpsc::Receiver<PublishedDesktopRestore>),&'static str>{
        if self.topology!=topology.generation() || self.intent.lease!=lease || self.prompt_frame!=prompt_frame {
            return Err("installed restore does not match the protected display");
        }
        Ok((self.intent,self.proof,self.published))
    }
}

impl InstalledPromptFronts {
    pub(crate) fn topology(&self)->MultiOutputScanoutEpoch {self.topology}
    pub(crate) fn fronts(&self)->&[(u32,u32,u32)] {&self.fronts}

    pub(crate) fn check_live<C:drm::control::Device>(
        &self,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<(),String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        if topology!=self.topology || fronts!=self.fronts {
            return Err("installed lock lost its verified protected fronts".into());
        }
        Ok(())
    }

    /// Compare against the actual fronts again before staging any desktop
    /// pixels. Neither a different prompt nor an older render can restore.
    pub(crate) fn begin_restore<C:drm::control::Device>(
        self,request:InstalledDesktopRestoreRequest,lease:PresentationToken,
        frame:NonZeroU64,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<(AuthenticatedDesktopRestore,std::sync::mpsc::SyncSender<VerifiedDesktopRestore>,
        std::sync::mpsc::Receiver<PublishedDesktopRestore>),String>{
        if self.lease!=lease || frame<=self.frame {
            return Err("installed restore requires a newer frame from the original renderer".into());
        }
        let (intent,proof,published)=request.into_renderer_parts(lease,self.topology,self.frame)
            .map_err(str::to_owned)?;
        let restore=AuthenticatedDesktopRestore::begin(
            intent,lease,self.topology,&self.fronts,frame,dispatcher)?;
        Ok((restore,proof,published))
    }
}

pub(crate) struct InstalledDesktopRestoreReply {
    proof:std::sync::mpsc::Receiver<VerifiedDesktopRestore>,
    published:std::sync::mpsc::SyncSender<PublishedDesktopRestore>,
}

impl InstalledDesktopRestoreReply {
    pub(crate) fn publish_if_ready(
        &self,lock:&mut SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<bool,&'static str>{
        let Some(proof)=poll_installed_protection(&self.proof)? else {return Ok(false);};
        let lease=proof.0.lease;
        proof.publish(lock,presentation,seat_active)?;
        if self.published.try_send(PublishedDesktopRestore(lease)).is_err(){
            lock.revoke_on_output_change();
            return Err("installed renderer lost restore publication");
        }
        Ok(true)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ReauthProgress {
    Idle,
    Verifying,
    Denied,
    Restoring,
}

/// Session-owned adapter for a protected password UI. The UI can request
/// verification and observe progress, but cannot create a receipt.
/// The bridge owns this instance and may revoke it during seat loss.
/// This does not expose a credential request to Wayland clients.
#[derive(Default)]
pub struct SessionReauth {
    auth: SessionAuthSupervisor,
    live_outputs: Option<Vec<u32>>,
}

impl SessionReauth {
    pub(crate) fn submit(
        &mut self, lock: &SessionLock, scope: SessionReauthScope,
        active_outputs: &[u32], password: Password,
    ) -> io::Result<()> {
        if !lock.current_auth_target(scope, active_outputs) {
            self.revoke();
            return Err(io::Error::from(io::ErrorKind::PermissionDenied));
        }
        if crate::native_gbm_scanout::installed_display_lock_vm_opt_in() {
            self.auth.begin_session_vm_receipts(scope, password)?;
        } else {
            self.auth.begin_session(scope, password)?;
        }
        self.live_outputs = Some(active_outputs.to_vec());
        Ok(())
    }

    pub(crate) fn poll(
        &mut self, lock: &mut SessionLock, scope: SessionReauthScope, active_outputs: &[u32],
    ) -> ReauthProgress {
        if self.live_outputs.as_deref() != Some(active_outputs)
            || !lock.current_auth_target(scope, active_outputs) {
            self.revoke();
        }
        match self.auth.poll(scope) {
            ScopedAttemptStatus::Idle => ReauthProgress::Idle,
            ScopedAttemptStatus::Waiting => ReauthProgress::Verifying,
            ScopedAttemptStatus::Denied => {
                self.live_outputs = None;
                ReauthProgress::Denied
            }
            ScopedAttemptStatus::Verified(receipt) => {
                self.live_outputs = None;
                if lock.request_authenticated_unlock(&mut self.auth, receipt, scope, active_outputs) {
                    ReauthProgress::Restoring
                } else {
                    self.revoke();
                    ReauthProgress::Denied
                }
            }
        }
    }

    pub(crate) fn revoke(&mut self) {
        self.live_outputs = None;
        self.auth.revoke();
    }

    /// Open an ordinary lock request and cancel any leftover verification.
    /// Unlike seat loss, this makes one new revision and keeps it pending.
    /// The bridge must then isolate input; the renderer proves all outputs.
    pub fn begin_lock(&mut self, lock: &mut SessionLock) -> bool {
        if !lock.request_lock() {
            return false;
        }
        self.revoke();
        true
    }

    /// Called by the bridge before clearing the current seat's focus and grabs.
    /// Pending auth and rendering evidence are invalid after any such loss.
    /// Leave an ordinary unlocked session unlocked; a protected session
    /// stays isolated and must prove coverage again before authentication.
    pub fn invalidate_for_seat_loss(&mut self, lock: &mut SessionLock) {
        self.revoke();
        if lock.input_blocked() {
            lock.revoke_on_output_change();
        }
    }
}


#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LockPhase {Unlocked,LockRequested,Locked,UnlockRequested}
/// One expected output of the authenticated restore transaction. The token
/// does not itself prove a presentation; the backend must verify its receipt.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct DesktopRestoreTicket { revision:u64, output:u32 }

#[derive(Debug,Default)]
pub struct SessionLock {
    phase:LockPhase,revision:u64,
    restore:Vec<(DesktopRestoreTicket,bool)>,
}
impl Default for LockPhase {fn default()->Self {Self::Unlocked}}
impl SessionLock {
    pub fn phase(&self)->LockPhase {self.phase}
    pub fn revision(&self)->u64 {self.revision}
    fn set(&mut self,new:LockPhase) {
        self.phase=new;
        self.revision=self.revision.wrapping_add(1);
    }
    pub fn request_lock(&mut self)->bool {
        if self.phase!=LockPhase::Unlocked {return false;}
        self.set(LockPhase::LockRequested);true
    }
    // The model can stand in for the backend in unit tests only. A
    // production renderer must supply verified output and seat evidence.
    #[cfg(test)]
    fn confirm_outputs_covered(&mut self,all_outputs:bool,input_isolated:bool)->bool{
        if self.phase!=LockPhase::LockRequested || !all_outputs || !input_isolated {
            return false;
        }
        self.set(LockPhase::Locked);true
    }
    /// Consumes only an ordinary, current-session PAM receipt. Even a
    /// successful result starts restore, not permission to route input.
    fn request_authenticated_unlock(
        &mut self, auth: &mut SessionAuthSupervisor, receipt: SessionAuthReceipt,
        current: SessionReauthScope, active_outputs: &[u32],
    ) -> bool {
        if !self.current_auth_target(current, active_outputs)
            || !auth.consume(receipt, current) {
            return false;
        }
        self.start_restore(active_outputs);
        true
    }
    fn current_auth_target(&self, scope: SessionReauthScope, outputs: &[u32]) -> bool {
        scope.lock.get() == self.revision && self.can_restore(outputs)
    }
    fn can_restore(&self, active_outputs: &[u32]) -> bool {
        self.phase == LockPhase::Locked && !active_outputs.is_empty() &&
            active_outputs.len() <= crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS &&
            active_outputs.iter().enumerate().all(|(i,id)| *id != 0 && !active_outputs[..i].contains(id))
    }
    fn start_restore(&mut self,active_outputs:&[u32]) {
        self.set(LockPhase::UnlockRequested);
        self.restore=active_outputs.iter().map(|&output|
            (DesktopRestoreTicket {revision:self.revision,output},false)).collect();
    }
    #[cfg(test)]
    fn request_model_restore(&mut self,active_outputs:&[u32])->bool {
        if !self.can_restore(active_outputs) {return false;}
        self.start_restore(active_outputs);
        true
    }
    pub fn pending_restore_ticket(&self,output:u32)->Option<DesktopRestoreTicket>{
        if self.phase!=LockPhase::UnlockRequested {return None;}
        self.restore.iter().find(|(ticket,confirmed)|ticket.output==output && !*confirmed)
            .map(|(ticket,_)|*ticket)
    }
    /// Backend-only: call for an accepted desktop presentation on this output
    /// after verifying the actual route, not on request, callback or timeout.
    pub(crate) fn confirm_restored_output(&mut self,ticket:DesktopRestoreTicket)->bool {
        if self.phase!=LockPhase::UnlockRequested || ticket.revision!=self.revision {return false;}
        let Some((_,confirmed))=self.restore.iter_mut()
            .find(|(current,confirmed)|*current==ticket && !*confirmed) else {return false;};
        *confirmed=true;
        true
    }
    pub fn confirm_unlocked(&mut self)->bool {
        if self.phase!=LockPhase::UnlockRequested || self.restore.is_empty() ||
            self.restore.iter().any(|(_,confirmed)|!*confirmed) {return false;}
        self.restore.clear();
        self.set(LockPhase::Unlocked);true
    }
    /// A VT pause or output hotplug must cancel unlock and require
    /// verification of screen coverage before processing further input.
    pub fn revoke_on_output_change(&mut self){
        self.restore.clear();
        // A second hotplug or seat change may arrive while the renderer
        // is still covering outputs. It must retire that attempt too.
        self.set(LockPhase::LockRequested);
    }
    pub fn input_blocked(&self)->bool {self.phase!=LockPhase::Unlocked}
}
/// Bridge-owned intent. This state can only be prepared after the
/// ordinary authentication supervisor consumed a PAM receipt.
pub(crate) struct DesktopRestoreIntent {
    revision: u64,
    lease: PresentationToken,
    tickets: Vec<DesktopRestoreTicket>,
}

impl DesktopRestoreIntent {
    pub(crate) fn capture(
        lock:&SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<Self,&'static str>{
        if lock.phase()!=LockPhase::UnlockRequested || lock.restore.is_empty()
            || lock.restore.iter().any(|(_,done)|*done) {
            return Err("restore requires a current authenticated request");
        }
        let lease=presentation.ticket(seat_active)
            .filter(|lease|lease.normal_generation().is_some())
            .ok_or("restore needs the current normal presentation lease")?;
        Ok(Self{revision:lock.revision(),lease,
            tickets:lock.restore.iter().map(|(ticket,_)|*ticket).collect()})
    }
}

/// Render-owned transaction. This cannot access the lock state or release
/// input. The original black fronts must still be live when staging starts.
pub(crate) struct AuthenticatedDesktopRestore {
    intent: DesktopRestoreIntent,
    topology: MultiOutputScanoutEpoch,
    opaque: Vec<(u32,u32,u32)>,
    scanouts: ProtectedScanoutSet,
}

impl AuthenticatedDesktopRestore {
    pub(crate) fn begin<C: drm::control::Device>(
        intent: DesktopRestoreIntent, lease:PresentationToken,
        protected_epoch:MultiOutputScanoutEpoch, protected_fronts:&[(u32,u32,u32)],
        frame:NonZeroU64,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<Self,String>{
        let (topology,opaque)=dispatcher.checked_current_fronts()?;
        if intent.lease!=lease || protected_epoch!=topology || protected_fronts!=opaque.as_slice() {
            return Err("authenticated restore lost its original protected fronts".into());
        }
        Self::begin_on_fronts(intent,topology,frame,opaque).map_err(str::to_owned)
    }

    fn begin_on_fronts(
        intent:DesktopRestoreIntent,topology:MultiOutputScanoutEpoch,
        frame:NonZeroU64,opaque:Vec<(u32,u32,u32)>,
    )->Result<Self,&'static str>{
        if opaque.len()!=intent.tickets.len() || opaque.iter().any(|(output,_,_)|
            !intent.tickets.iter().any(|ticket|ticket.output==*output)) {
            return Err("restore requires tickets for every current output");
        }
        let scanouts=ProtectedScanoutSet::new(frame.get(),
            opaque.iter().map(|&(output,crtc,_)|(output,crtc)))?;
        Ok(Self{intent,topology,opaque,scanouts})
    }

    /// The caller stages only after drawing the authenticated desktop, and
    /// must not reuse a front still displaying an opaque lock frame.
    pub(crate) fn stage(&mut self,output:u32,crtc:u32,fb:u32)->Result<(),&'static str>{
        if self.opaque.iter().any(|&(_,_,front)|front==fb) {
            return Err("restored desktop must use a fresh framebuffer");
        }
        self.scanouts.stage(output,crtc,fb)
    }

    pub(crate) fn record(&mut self,flip:MultiOutputFlipReceipt)->Result<(),&'static str>{
        self.scanouts.record(flip)
    }

    pub(crate) fn finish<C: drm::control::Device>(
        self,dispatcher:&mut NativeMultiOutputFlips<'_,C>,
    )->Result<VerifiedDesktopRestore,String>{
        let (topology,fronts)=dispatcher.checked_current_fronts()?;
        self.finish_against_fronts(topology,&fronts).map_err(str::to_owned)
    }

    fn finish_against_fronts(
        self,topology:MultiOutputScanoutEpoch,fronts:&[(u32,u32,u32)],
    )->Result<VerifiedDesktopRestore,&'static str>{
        if self.topology!=topology {return Err("desktop restore topology is no longer current");}
        let receipts=self.scanouts.finish()?;
        check_current_protected_fronts(&receipts,fronts)?;
        Ok(VerifiedDesktopRestore(self.intent))
    }
}

/// Rendered and verified on all outputs; only the bridge can publish it.
pub(crate) struct VerifiedDesktopRestore(DesktopRestoreIntent);

impl VerifiedDesktopRestore {
    fn publish(
        self,lock:&mut SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<(),&'static str>{
        let intent=self.0;
        if lock.phase()!=LockPhase::UnlockRequested || lock.revision()!=intent.revision ||
            !presentation.accepts(intent.lease,seat_active) ||
            intent.tickets.len()!=lock.restore.len() ||
            !lock.restore.iter().all(|(expected,done)|!*done && intent.tickets.contains(expected)) {
            return Err("authenticated restore request is no longer current");
        }
        // No event dispatch or partial state publication between per-head
        // validation and the single transition that reopens normal input.
        for (_,done) in &mut lock.restore {*done=true;}
        if !lock.confirm_unlocked() {return Err("desktop restore did not complete");}
        Ok(())
    }
}

pub(crate) struct QemuDesktopRestoreRequest {
    pub(crate) intent: DesktopRestoreIntent,
    pub(crate) verified: std::sync::mpsc::SyncSender<VerifiedDesktopRestore>,
    pub(crate) publication: std::sync::mpsc::Receiver<PublishedDesktopRestore>,
}

pub(crate) struct QemuDesktopRestoreReply {
    proof: std::sync::mpsc::Receiver<VerifiedDesktopRestore>,
    published: std::sync::mpsc::SyncSender<PublishedDesktopRestore>,
}

pub(crate) struct PublishedDesktopRestore(PresentationToken);

impl QemuDesktopRestoreReply {
    pub(crate) fn publish_if_ready(
        &self,lock:&mut SessionLock,presentation:&NativePresentationGuard,seat_active:bool,
    )->Result<bool,&'static str>{
        use std::sync::mpsc::TryRecvError;
        let verified=match self.proof.try_recv() {
            Ok(verified)=>verified,
            Err(TryRecvError::Empty)=>return Ok(false),
            Err(TryRecvError::Disconnected)=>return Err("desktop restore renderer disconnected"),
        };
        let lease=verified.0.lease;
        verified.publish(lock,presentation,seat_active)?;
        if self.published.try_send(PublishedDesktopRestore(lease)).is_err() {
            lock.revoke_on_output_change();
            return Err("desktop restore publication did not reach the renderer");
        }
        Ok(true)
    }
}

impl PublishedDesktopRestore {
    pub(crate) fn is_for(self,lease:PresentationToken)->bool { self.0==lease }
}

/// Blackout receipts for one topology/seat epoch. This is coverage
/// bookkeeping, NOT authentication, actual KMS ownership or input routing.
/// Only a backend that has completed a real flip and verified the expected
/// framebuffer may provide the receipt. Each route needs its own fresh ACK.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct BlackoutTicket<T>{epoch:u64,output:T,sequence:u64}
#[derive(Debug)]
pub struct BlackoutCoverage<T>{
    epoch:u64,
    outputs:Vec<(T,u64,Option<BlackoutTicket<T>>,bool)>,
    revoked:bool,
}
impl<T:Copy+Eq> BlackoutCoverage<T>{
    pub fn new(epoch:u64,outputs:&[T])->Option<Self>{
        if epoch==0||outputs.is_empty()||outputs.len()>crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS||
            outputs.iter().enumerate().any(|(i,id)|outputs[..i].contains(id)){return None;}
        Some(Self{epoch,outputs:outputs.iter().map(|id|(*id,0,None,false)).collect(),revoked:false})
    }
    /// Reserve exactly one blackout frame for an output. A newer repaint
    /// invalidates that output's earlier proof until the new frame is ACKed.
    pub fn queue(&mut self,output:T,sequence:u64)->Option<BlackoutTicket<T>>{
        if self.revoked{return None;}
        let entry=self.outputs.iter_mut().find(|e|e.0==output)?;
        if entry.2.is_some()||sequence==0||sequence<=entry.1{return None;}
        let ticket=BlackoutTicket{epoch:self.epoch,output,sequence};
        entry.1=sequence;entry.2=Some(ticket);entry.3=false;Some(ticket)
    }
    /// Backend-only: call after successful GPU completion, black pixel
    /// verification (in the probe), a real flip and verified DRM route.
    pub(crate) fn confirm_verified(&mut self,ticket:BlackoutTicket<T>)->bool{
        if self.revoked||ticket.epoch!=self.epoch{return false;}
        let Some(entry)=self.outputs.iter_mut().find(|e|e.0==ticket.output)else{return false;};
        if entry.2!=Some(ticket){return false;}
        entry.2=None;entry.3=true;true
    }
    pub fn complete(&self)->bool{
        !self.revoked&&self.outputs.iter().all(|e|e.2.is_none()&&e.3)
    }
    /// Discard every pending receipt on hotplug, VT pause or failure.
    /// This instance cannot be re-armed. A fresh epoch must be acquired.
    pub fn revoke(&mut self){
        self.revoked=true;
        for entry in &mut self.outputs{entry.2=None;entry.3=false;}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_protection_waits_for_flip_and_rejects_replaced_seat_or_expiry() {
        use crate::input_registry::{InputCapabilities, NativeInputRegistry};
        use crate::native_lock_gesture::InstalledLockGesture;
        use std::time::{Duration, Instant};
        for scenario in ["drain", "unplug", "timeout", "new-revision"] {
            let mut registry = NativeInputRegistry::default();
            registry.set_seat_active(true);
            registry.device_added("keyboard".into(), InputCapabilities {
                keyboard:true, pointer:false, touch:false,
            }).unwrap();
            let mut gesture = InstalledLockGesture::default();
            for (key,pressed,count,time) in [
                (125,true,1,1),(38,true,1,2),(38,false,0,3),(125,false,0,4)
            ] {
                gesture.key(&registry,"keyboard",Some(key),pressed,count,time);
            }
            let intent = gesture.take_request(&registry).unwrap();
            let mut lock = SessionLock::default();
            let mut guard = NativePresentationGuard::default();
            guard.arm_initial(true).unwrap();
            assert!(lock.request_lock());
            let start = Instant::now();
            let mut pending = Some(PendingInstalledProtection::capture(
                intent,&lock,&guard,&registry,start
            ).unwrap());
            let poll = |pending: &mut Option<PendingInstalledProtection>, lock:&SessionLock,
                        registry:&NativeInputRegistry, elapsed:u64, quiet:bool|
                PendingInstalledProtection::take_when_quiescent(
                    pending,lock,&guard,registry,start+Duration::from_secs(elapsed),quiet
                );
            assert!(matches!(poll(&mut pending,&lock,&registry,1,false),Ok(None)));
            assert!(pending.is_some());
            match scenario {
                "drain" => assert!(matches!(poll(&mut pending,&lock,&registry,2,true),Ok(Some(_)))),
                "unplug" => {
                    registry.device_removed("keyboard");
                    assert!(poll(&mut pending,&lock,&registry,2,true).is_err());
                }
                "timeout" => assert!(poll(&mut pending,&lock,&registry,8,true).is_err()),
                _ => {
                    lock.revoke_on_output_change();
                    assert!(poll(&mut pending,&lock,&registry,2,true).is_err());
                }
            }
            assert!(pending.is_none());
            assert!(lock.input_blocked());
            assert_eq!(lock.phase(),LockPhase::LockRequested);
        }
    }

    #[test]
    fn coverage_requires_distinct_outputs_and_matching_fresh_receipts(){
        assert!(BlackoutCoverage::<u32>::new(1,&[]).is_none());
        assert!(BlackoutCoverage::new(1,&[1,1]).is_none());
        let mut coverage=BlackoutCoverage::new(1,&[1,2]).unwrap();
        let a=coverage.queue(1,1).unwrap();
        let b=coverage.queue(2,1).unwrap();
        assert!(!coverage.complete());
        assert!(coverage.queue(1,2).is_none());
        assert!(coverage.confirm_verified(a));assert!(!coverage.complete());
        assert!(!coverage.confirm_verified(a));
        assert!(coverage.confirm_verified(b));assert!(coverage.complete());
        let repaint=coverage.queue(1,2).unwrap();
        assert!(!coverage.complete());assert!(!coverage.confirm_verified(a));
        assert!(coverage.confirm_verified(repaint));assert!(coverage.complete());
        coverage.revoke();assert!(!coverage.complete());
        assert!(coverage.queue(2,2).is_none());
        let mut fresh=BlackoutCoverage::new(2,&[1,2]).unwrap();
        fresh.queue(1,2).unwrap();assert!(!fresh.confirm_verified(repaint));
    }
    #[test]
    fn lock_requires_full_output_coverage_and_isolated_input() {
        let mut s=SessionLock::default();
        assert!(s.request_lock());
        assert!(s.input_blocked());
        assert!(!s.confirm_outputs_covered(true,false));
        assert!(!s.confirm_outputs_covered(false,true));
        assert_eq!(s.phase(),LockPhase::LockRequested);
        assert!(s.confirm_outputs_covered(true,true));
        assert!(s.input_blocked());
        for invalid in [&[][..],&[0],&[1,1]] {
            assert!(!s.request_model_restore(invalid));
        }
        assert!(s.request_model_restore(&[1,2]));
        assert!(s.input_blocked());
        assert!(s.pending_restore_ticket(3).is_none());
        let left=s.pending_restore_ticket(1).unwrap();
        let right=s.pending_restore_ticket(2).unwrap();
        assert!(s.confirm_restored_output(left));
        assert!(!s.confirm_unlocked());
        assert!(s.input_blocked());
        assert!(s.confirm_restored_output(right));
        assert!(s.confirm_unlocked());
        assert!(!s.input_blocked());
    }
    #[test]
    fn bridge_seat_loss_preserves_isolation_without_locking_an_unlocked_session() {
        let mut reauth=SessionReauth::default();
        let mut lock=SessionLock::default();
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::Unlocked);
        assert!(!lock.input_blocked());
        assert!(lock.request_lock());
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.confirm_outputs_covered(true,true));
        assert!(lock.request_model_restore(&[1,2]));
        let obsolete=lock.pending_restore_ticket(1).unwrap();
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
        assert!(!lock.confirm_restored_output(obsolete));
        assert!(!lock.confirm_unlocked());
    }
    #[test]
    fn protected_ui_does_not_submit_outside_the_live_lock() {
        use std::num::NonZeroU64;
        let mut reauth = SessionReauth::default();
        let credential = || Password::from_owned(Box::from(&b"test"[..])).unwrap();
        let mut lock = SessionLock::default();
        let mut scope = SessionReauthScope {
            lock: NonZeroU64::MIN, seat: NonZeroU64::MIN,
            lease: NonZeroU64::MIN, topology: NonZeroU64::MIN,
        };
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        assert!(lock.request_lock());
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        assert!(lock.confirm_outputs_covered(true,true));
        assert_eq!(reauth.submit(&lock, scope, &[1,2], credential()).unwrap_err().kind(),
                   io::ErrorKind::PermissionDenied);
        scope.lock = NonZeroU64::new(lock.revision()).unwrap();
        for unavailable in [&[][..], &[1,1], &[0,2]] {
            assert_eq!(reauth.submit(&lock, scope, unavailable, credential()).unwrap_err().kind(),
                       io::ErrorKind::PermissionDenied);
        }
        lock.revoke_on_output_change();
        assert_eq!(reauth.poll(&mut lock, scope, &[1,2]), ReauthProgress::Idle);
        assert!(lock.input_blocked());
    }

    #[test]
    fn hotplug_cancels_unlock_and_requires_fresh_coverage() {
        let mut s=SessionLock::default();
        s.request_lock();
        s.confirm_outputs_covered(true,true);
        assert!(s.request_model_restore(&[1,2]));
        let unfinished=s.pending_restore_ticket(1).unwrap();
        s.revoke_on_output_change();
        assert_eq!(s.phase(),LockPhase::LockRequested);
        assert!(!s.confirm_unlocked());
        assert!(s.input_blocked());
        assert!(s.confirm_outputs_covered(true,true));
        assert!(s.request_model_restore(&[1]));
        let current=s.pending_restore_ticket(1).unwrap();
        assert_ne!(unfinished,current);
        assert!(!s.confirm_restored_output(unfinished));
        assert!(s.input_blocked());
        assert!(s.confirm_restored_output(current));
        assert!(s.confirm_unlocked());
    }

    #[test]
    fn every_protected_output_invalidation_retires_the_unfinished_attempt() {
        let mut lock=SessionLock::default();
        let mut reauth=SessionReauth::default();
        assert!(lock.request_lock());
        let initial=lock.revision();
        lock.revoke_on_output_change();
        let after_hotplug=lock.revision();
        assert_ne!(after_hotplug,initial);
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_ne!(lock.revision(),after_hotplug);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
    }


    fn filled_lock_frame(lock: &SessionLock, seat: &NativePresentationGuard) -> OrdinaryLockFrame {
        let topology=MultiOutputScanoutEpoch::allocate().unwrap();
        let intent=OrdinaryLockIntent::capture(lock,seat,true).unwrap();
        let mut frame=OrdinaryLockFrame::begin_on_routes(intent,topology,
            NonZeroU64::MIN,&[(1,11),(2,12)]).unwrap();
        frame.stage(1,11,101).unwrap();
        frame.stage(2,12,102).unwrap();
        for (connector,crtc,fb) in [(2,12,102),(1,11,101)] {
            frame.record(MultiOutputFlipReceipt{
                connector:drm::control::from_u32(connector).unwrap(),
                crtc:drm::control::from_u32(crtc).unwrap(),
                framebuffer:drm::control::from_u32(fb).unwrap(),generation:1,vblank:1,
            }).unwrap();
        }
        frame
    }

    fn finish_current(frame: OrdinaryLockFrame, lock: &SessionLock, seat: &NativePresentationGuard,
        active: bool, fronts: &[(u32, u32, u32)]) -> Result<(), &'static str> {
        let current=frame.topology;
        frame.finish_against_fronts(current,fronts)?
            .verify_against_fronts(lock,seat,active,current,fronts)
    }

    #[test]
    fn installed_protection_review_is_single_use_and_never_opens_input() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(lock.request_lock());
        let (worker,bridge)=InstalledProtectionRequest::exchange(
            OrdinaryLockIntent::capture(&lock,&seat,true).unwrap());
        assert!(!bridge.review_if_ready(&lock,&seat,true).unwrap());
        let frame=filled_lock_frame(&lock,&seat);
        let epoch=frame.topology;
        let proof=frame.finish_against_fronts(epoch,&[(1,11,101),(2,12,102)]).unwrap();
        worker.proof.try_send(proof).ok().unwrap();
        assert!(bridge.review_if_ready(&lock,&seat,true).unwrap());
        assert!(!bridge.review_if_ready(&lock,&seat,true).unwrap());
        assert!(worker.reviewed.try_recv().is_ok());
        assert!(worker.reviewed.try_recv().is_err());
        assert!(bridge.take_verified_scope(&lock,&seat,true).unwrap().is_none());
        drop(worker);
        assert!(bridge.take_verified_scope(&lock,&seat,true).is_err());
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
    }

    #[test]
    fn installed_protection_review_rejects_an_obsolete_lock_revision() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(lock.request_lock());
        let (worker,bridge)=InstalledProtectionRequest::exchange(
            OrdinaryLockIntent::capture(&lock,&seat,true).unwrap());
        let frame=filled_lock_frame(&lock,&seat);
        let epoch=frame.topology;
        let proof=frame.finish_against_fronts(epoch,&[(1,11,101),(2,12,102)]).unwrap();
        worker.proof.try_send(proof).ok().unwrap();
        lock.revoke_on_output_change();
        assert!(bridge.review_if_ready(&lock,&seat,true).is_err());
        assert!(worker.reviewed.try_recv().is_err());
        assert!(lock.input_blocked());
    }

    #[test]
    fn installed_prompt_rejects_stale_incomplete_and_foreign_fronts() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(lock.request_lock());
        let topology=MultiOutputScanoutEpoch::allocate().unwrap();
        let make_hold=||VerifiedInstalledProtection{
            intent:OrdinaryLockIntent::capture(&lock,&seat,true).unwrap(),topology,
            frame:NonZeroU64::MIN,outputs:vec![1,2],
        };
        let frame=NonZeroU64::new(2).unwrap();
        let receipts=[(1,11,101),(2,12,102)].map(|(connector,crtc,fb)|MultiOutputFlipReceipt{
            connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            framebuffer:drm::control::from_u32(fb).unwrap(),generation:2,vblank:1,
        });
        let fronts=[(1,11,101),(2,12,102)];
        for (frame,primary,receipts,observed) in [
            (NonZeroU64::MIN,1,&receipts[..],&fronts[..]),
            (frame,3,&receipts[..],&fronts[..]),
            (frame,1,&receipts[..1],&fronts[..1]),
            (frame,1,&receipts[..],&[(1,11,101),(2,12,109)][..]),
        ] {
            assert!(make_hold().check_prompt_fronts(frame,primary,receipts,topology,observed).is_err());
        }
        let proof=make_hold().check_prompt_fronts(frame,1,&receipts,topology,&fronts).unwrap();
        assert!(proof.current_entry_scope(&lock,&seat,true).is_some());
        let renderer=proof.renderer_fronts();
        assert_eq!(renderer.frame,frame);
        assert!(renderer.topology==topology);
        assert_eq!(renderer.fronts,fronts);
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        seat.revoke();
        assert!(proof.current_entry_scope(&lock,&seat,false).is_none());
        assert!(lock.input_blocked());
    }

    #[test]
    fn ordinary_lock_frame_checks_all_current_fronts_without_unlocking_input() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(lock.request_lock());
        let current=[(2,12,102),(1,11,101)];
        assert!(finish_current(filled_lock_frame(&lock,&seat),&lock,&seat,true,&current).is_ok());
        assert_eq!(lock.phase(),LockPhase::LockRequested);
        assert!(lock.input_blocked());
        let mut frame=filled_lock_frame(&lock,&seat);
        assert!(frame.stage(1,11,101).is_err());
        assert!(finish_current(frame,&lock,&seat,true,&current).is_err());
        for observed in [&current[..1],&[(2,12,102),(1,11,105)],&[(2,12,102),(2,12,102)]] {
            assert!(finish_current(filled_lock_frame(&lock,&seat),&lock,&seat,true,observed).is_err());
        }
    }

    #[test]
    fn ordinary_lock_frame_retires_when_its_revisions_or_seat_change() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(lock.request_lock());
        let current=[(2,12,102),(1,11,101)];
        let newer=MultiOutputScanoutEpoch::allocate().unwrap();
        assert!(filled_lock_frame(&lock,&seat).finish_against_fronts(newer,&current).is_err());
        let frame=filled_lock_frame(&lock,&seat);
        lock.revoke_on_output_change();
        assert!(finish_current(frame,&lock,&seat,true,&current).is_err());
        let frame=filled_lock_frame(&lock,&seat);
        seat.revoke();
        assert!(finish_current(frame,&lock,&seat,false,&current).is_err());
    }

    #[test]
    fn checked_lock_presentation_cannot_outlive_its_installed_fronts_or_pending_request() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(SessionReauth::default().begin_lock(&mut lock));
        let current=[(2,12,102),(1,11,101)];
        let frame=filled_lock_frame(&lock,&seat);
        let epoch=frame.topology;
        let reply=frame.finish_against_fronts(epoch,&current).unwrap();
        assert!(reply.verify_against_fronts(&lock,&seat,true,epoch,&[(2,12,103),(1,11,101)]).is_err());

        let frame=filled_lock_frame(&lock,&seat);
        let epoch=frame.topology;
        let reply=frame.finish_against_fronts(epoch,&current).unwrap();
        lock.revoke_on_output_change();
        assert!(reply.verify_against_fronts(&lock,&seat,true,epoch,&current).is_err());
        assert!(lock.input_blocked());
    }

    #[test]
    fn ordinary_render_handoff_needs_a_pending_lock_and_its_original_active_seat() {
        let mut lock=SessionLock::default();
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        assert!(OrdinaryLockIntent::capture(&lock,&seat,true).is_err());
        assert!(SessionReauth::default().begin_lock(&mut lock));
        assert!(OrdinaryLockIntent::capture(&lock,&seat,false).is_err());

        let intent=OrdinaryLockIntent::capture(&lock,&seat,true).unwrap();
        let mut other_seat=NativePresentationGuard::default();
        other_seat.arm_initial(true).unwrap();
        assert!(intent.is_current(&lock,&seat,true));
        assert!(!intent.is_current(&lock,&other_seat,true));
        lock.revoke_on_output_change();
        assert!(!intent.is_current(&lock,&seat,true));
    }

    #[test]
    fn authenticated_restore_publishes_all_outputs_or_keeps_input_blocked() {
        for case in 0..5 {
            let mut seat=NativePresentationGuard::default();
            seat.arm_initial(true).unwrap();
            let topology=MultiOutputScanoutEpoch::allocate().unwrap();
            let mut lock=SessionLock::default();
            assert!(lock.request_lock());
            assert!(lock.confirm_outputs_covered(true,true));
            let opaque=vec![(1,11,101),(2,12,102)];
            let frame=NonZeroU64::new(2).unwrap();
            assert!(DesktopRestoreIntent::capture(&lock,&seat,true).is_err());
            assert!(lock.request_model_restore(&[1,2]));
            let wrong=DesktopRestoreIntent::capture(&lock,&seat,true).unwrap();
            assert!(AuthenticatedDesktopRestore::begin_on_fronts(wrong,topology,
                frame,vec![(1,11,101),(3,13,103)]).is_err());
            let intent=DesktopRestoreIntent::capture(&lock,&seat,true).unwrap();
            let mut restore=AuthenticatedDesktopRestore::begin_on_fronts(intent,
                topology,frame,opaque).unwrap();
            assert!(restore.stage(1,11,101).is_err());
            let fresh=[(1,11,201),(2,12,202)];
            for (output,crtc,fb) in fresh {restore.stage(output,crtc,fb).unwrap();}
            for (output,crtc,fb) in fresh {
                if case==1 && output==2 {continue;}
                restore.record(MultiOutputFlipReceipt {
                    connector:drm::control::from_u32(output).unwrap(),
                    crtc:drm::control::from_u32(crtc).unwrap(),
                    framebuffer:drm::control::from_u32(fb).unwrap(),generation:2,vblank:1,
                }).unwrap();
            }
            if case==2 {lock.revoke_on_output_change();}
            let fronts=[(1,11,201),(2,12,if case==3 {204} else {202})];
            let settled=restore.finish_against_fronts(topology,&fronts)
                .and_then(|proof|proof.publish(&mut lock,&seat,case!=4));
            assert_eq!(settled.is_ok(),case==0);
            assert_eq!(lock.input_blocked(),case!=0);
            if case!=0 {assert!(!lock.confirm_unlocked());}
        }
    }

    #[test]
    fn installed_restore_request_requires_the_original_renderer_and_topology() {
        let mut seat=NativePresentationGuard::default();
        seat.arm_initial(true).unwrap();
        let lease=seat.ticket(true).unwrap();
        let mut foreign=NativePresentationGuard::default();
        foreign.arm_initial(true).unwrap();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let other_epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let mut lock=SessionLock::default();
        assert!(lock.request_lock());
        assert!(lock.confirm_outputs_covered(true,true));
        assert!(lock.request_model_restore(&[1,2]));
        let frame=NonZeroU64::new(2).unwrap();
        for (worker,current,prompt_frame,accepted) in [
            (lease,epoch,frame,true), (lease,other_epoch,frame,false),
            (lease,epoch,NonZeroU64::MIN,false),
            (foreign.ticket(true).unwrap(),epoch,frame,false),
        ] {
            let (proof,_)=std::sync::mpsc::sync_channel(1);
            let (_,published)=std::sync::mpsc::sync_channel(1);
            let request=InstalledDesktopRestoreRequest{
                intent:DesktopRestoreIntent::capture(&lock,&seat,true).unwrap(),
                topology:epoch.generation(),prompt_frame:frame,proof,published,
            };
            assert_eq!(request.into_renderer_parts(worker,current,prompt_frame).is_ok(),accepted);
            assert!(lock.input_blocked());
        }
    }

    #[test]
    fn installed_restore_transport_fails_closed_on_disconnect_and_stale_revision() {
        for case in 0..4 {
            let mut seat=NativePresentationGuard::default();
            seat.arm_initial(true).unwrap();
            let lease=seat.ticket(true).unwrap();
            let mut lock=SessionLock::default();
            assert!(lock.request_lock());
            assert!(lock.confirm_outputs_covered(true,true));
            assert!(lock.request_model_restore(&[1,2]));
            let (proof,proof_rx)=std::sync::mpsc::sync_channel(1);
            let (published,published_rx)=std::sync::mpsc::sync_channel(1);
            let mut published_rx=Some(published_rx);
            let reply=InstalledDesktopRestoreReply{proof:proof_rx,published};
            assert_eq!(reply.publish_if_ready(&mut lock,&seat,true),Ok(false));
            // Exercise the receiving end only. Kernel readback is verified
            // separately before constructing the proof in the renderer.
            if case!=1 {
                proof.try_send(VerifiedDesktopRestore(
                    DesktopRestoreIntent::capture(&lock,&seat,true).unwrap(),
                )).ok().unwrap();
            }
            drop(proof);
            if case==2 {lock.revoke_on_output_change();}
            if case==3 {drop(published_rx.take());}
            let result=reply.publish_if_ready(&mut lock,&seat,true);
            assert_eq!(result==Ok(true),case==0);
            assert_eq!(lock.input_blocked(),case!=0);
            if case==0 {
                let PublishedDesktopRestore(actual)=published_rx.unwrap().try_recv().ok().unwrap();
                assert!(actual==lease);
            } else {
                assert!(result.is_err());
            }
        }
    }

    #[test]
    fn diagnostic_publication_requires_a_current_receipt_and_keeps_input_blocked() {
        for (rekey, active) in [(false,true),(true,true),(false,false)] {
            let mut lock=SessionLock::default();
            let mut seat=NativePresentationGuard::default();
            seat.arm_initial(true).unwrap();
            assert!(lock.request_lock());
            let (request,reply)=QemuLockReviewRequest::capture(&lock,&seat,true).unwrap();
            assert!(matches!(reply.publish_if_ready(&mut lock,&seat,true),Ok(None)));
            // Exercise the receiving end only; actual construction from
            // live fronts is covered by the QEMU integration fixture.
            let QemuLockReviewRequest{intent,verified,..}=request;
            let topology=MultiOutputScanoutEpoch::allocate().unwrap();
            assert!(verified.try_send(VerifiedQemuLock{intent,topology,outputs:vec![1,2]}).is_ok());
            if rekey { lock.revoke_on_output_change(); }
            let published=reply.publish_if_ready(&mut lock,&seat,active);
            if !rekey && active {
                assert!(matches!(published,Ok(Some(_))));
                assert_eq!(lock.phase(),LockPhase::Locked);
            } else {
                assert!(published.is_err());
                assert_eq!(lock.phase(),LockPhase::LockRequested);
            }
            assert!(lock.input_blocked());
            assert!(matches!(reply.publish_if_ready(&mut lock,&seat,active),Ok(None)));
        }
    }

    #[test]
    fn new_lock_preserves_its_revision_until_an_actual_seat_loss() {
        let mut lock = SessionLock::default();
        let mut reauth = SessionReauth::default();
        assert!(reauth.begin_lock(&mut lock));
        let pending = lock.revision();
        assert_eq!(lock.phase(), LockPhase::LockRequested);
        assert!(lock.input_blocked());
        assert!(!reauth.begin_lock(&mut lock));
        assert_eq!(lock.revision(), pending);
        reauth.invalidate_for_seat_loss(&mut lock);
        assert_ne!(lock.revision(), pending);
        assert_eq!(lock.phase(), LockPhase::LockRequested);
        assert!(lock.input_blocked());
    }

}
