//! Private selected-only diagnostic Wayland publication. No caller/flags yet.
use super::*;
use std::num::NonZeroU64;
use drm::control::{self, connector};
use melania_native::native_output_topology::{
    ActiveOutputTiming, NativeOutputTopology, verify_unchanged_scanout_epoch,
};

struct SelectedPublication<'a> {
    epoch:PresentationToken,
    queue:NonZeroU64,
    cookie:NonZeroU64,
    selected:connector::Handle,
    routes:&'a NativeOutputTopology,
    before:&'a [ActiveOutputTiming<control::Mode>],
    target:&'a [ActiveOutputTiming<control::Mode>],
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct PublicationAck {
    epoch:PresentationToken, queue:NonZeroU64, cookie:NonZeroU64, shown:Instant,
}
type ObservedCohort=(NativeOutputTopology,Vec<ActiveOutputTiming<control::Mode>>);

fn wire(timing:&control::Mode)->Result<Mode,Box<dyn Error>>{
    let key=melania_native::outputs::exact_mode_key(timing).ok_or("lost exact publication mode")?;
    Ok(Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
            refresh:i32::try_from(key.refresh_millihz)?})
}

fn publish_exact_single_timing(
    request:&SelectedPublication<'_>, globals:&[(u32,Output)],
    mut active:impl FnMut()->Option<PresentationToken>,
    before_publish_readback:impl FnOnce()->Result<ObservedCohort,Box<dyn Error>>,
)->Result<PublicationAck,Box<dyn Error>> {
    if active()!=Some(request.epoch) || request.routes.active.len()!=2 || globals.len()!=2 || globals[0].1==globals[1].1 {
        return Err("selected publication lacks distinct registered outputs and live seat".into());
    }
    let readback=before_publish_readback()?;
    verify_unchanged_scanout_epoch(request.routes,request.target,&readback.0,&readback.1)?;
    verify_unchanged_scanout_epoch(request.routes,request.before,request.routes,request.before)?;
    let mut update=None;
    for route in &request.routes.active {
        let find=|modes:&[ActiveOutputTiming<control::Mode>]|modes.iter()
            .find(|row|row.crtc==route.crtc).copied().ok_or("lost selected publication CRTC");
        let (before,target)=(find(request.before)?,find(request.target)?);
        if before.position!=target.position {return Err("selected publication changed framebuffer viewport".into());}
        let mut matched=globals.iter().filter(|(id,_)|*id==u32::from(route.connector));
        let (_,output)=matched.next().ok_or("lost original registered global")?;
        if matched.next().is_some() {return Err("duplicate output connector".into());}
        let (old,new)=(wire(&before.mode)?,wire(&target.mode)?);
        if output.current_mode()!=Some(old) {
            return Err("original global no longer advertises the pinned mode".into());
        }
        if route.connector==request.selected {
            if old.size!=new.size || old.refresh==new.refresh || update.replace((output,new)).is_some() {
                return Err("selected publication is not one same-size timing change".into());
            }
        } else if before!=target {
            return Err("selected publication attempted to alter a spectator".into());
        }
    }
    let (output,mode)=update.ok_or("selected output is not in original scope")?;
    if active()!=Some(request.epoch) {return Err("seat revoked before selected publication".into());}
    output.change_current_state(Some(mode),None,None,None);
    if output.current_mode()!=Some(mode) {return Err("verified mode not installed on original global".into());}
    Ok(PublicationAck{epoch:request.epoch,queue:request.queue,cookie:request.cookie,shown:Instant::now()})
}

struct ReadOnlyKmsFd<'a>(std::os::fd::BorrowedFd<'a>);
impl std::os::fd::AsFd for ReadOnlyKmsFd<'_> {
    fn as_fd(&self)->std::os::fd::BorrowedFd<'_> {self.0}
}
impl drm::Device for ReadOnlyKmsFd<'_> {}
impl drm::control::Device for ReadOnlyKmsFd<'_> {}

/// Source seam for eventual tagged-cookie / parked client+producer handoff.
/// No extra FD, event read, output registration, layout or input changes.
fn publish_existing_selected_global(
    state:&BridgeState,parked:&ParkedBridgeProducers,request:&SelectedPublication<'_>,fd:std::os::fd::BorrowedFd<'_>,
    mut may_publish:impl FnMut()->bool,
)->Result<PublicationAck,Box<dyn Error>>{
    if request.epoch!=parked.epoch || authenticated_park_roles(state)?!=parked.roles {
        return Err("selected publication lost original parked roles or seat".into());
    }
    state.continuous_submission_failure.check()?;
    let layout=state.verified_shm_outputs.as_ref().ok_or("missing current native Wayland projection")?;
    if !state.selected_frame_producers_parked || state.continuous_inflight.is_some() || layout.legacy_physical_scale.is_some() ||
        layout.layout.projections().len()!=2 || state.window_interaction.active_key().is_some() ||
        !state.pointer_buttons_held.is_empty() || state.known_window_surfaces.live_count()!=2 ||
        state.known_window_surfaces.retiring_count()!=0 {
        return Err("selected publication requires idle retained two-role bridge".into());
    }
    let globals=request.routes.active.iter().map(|route|{
        let id=u32::from(route.connector);
        let mapping=layout.layout.projections().iter().find(|map|map.native_head().id==id)
            .ok_or("selected publication lost original projection")?;
        let native=mapping.native_head();
        if (native.physical_width,native.physical_height)!=(u32::from(route.width),u32::from(route.height)) {
            return Err("selected publication drifted from original projection");
        }
        let output=state.presented_output_membership.registered_output(id)
            .ok_or("selected publication lost existing registered output")?;
        Ok((id,output))
    }).collect::<Result<Vec<_>,_>>()?;
    publish_exact_single_timing(request,&globals,
        ||may_publish().then(||state.native_presentation_guard.ticket(state.lifecycle.seat_active())).flatten(),
        ||{
            melania_native::native_drm_master::verify_drm_master(fd)?;
            let cohort=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&ReadOnlyKmsFd(fd))?;
            melania_native::native_drm_master::verify_drm_master(fd)?;
            Ok(cohort)
        })
}

#[cfg(test)]
#[path="selected_tagged_publication/tests.rs"]
mod tests;

/// Holds the only bridge-side ordinary frame producers, not a DRM event-reader
/// capability. A future worker reply must be minted on its exclusive reader.
struct ParkedFrameProducers<Worker, Gpu, Roles> {
    worker: Worker,
    gpu: Gpu,
    roles: Roles,
    epoch: PresentationToken,
}

impl<Worker,Gpu,Roles:PartialEq> ParkedFrameProducers<Worker,Gpu,Roles> {
    fn take(worker:&mut Option<Worker>,gpu:&mut Option<Gpu>,roles:Roles,epoch:PresentationToken)
        ->Result<Self,&'static str>{
        if worker.is_none() || gpu.is_none() {return Err("both original producer endpoints are required");}
        Ok(Self{worker:worker.take().unwrap(),gpu:gpu.take().unwrap(),roles,epoch})
    }

    fn validate_return(&self,roles:&Roles,epoch:Option<PresentationToken>,empty_endpoints:bool)
        ->Result<(),&'static str>{
        if epoch!=Some(self.epoch) || self.roles!=*roles || !empty_endpoints {
            return Err("parked producers cannot return to a changed seat, role set or queue");
        }
        Ok(())
    }
}

type ParkedBridgeProducers=ParkedFrameProducers<
    ContinuousKmsWorker,std::sync::mpsc::SyncSender<melania_native::continuous_kms_stream::DirectGpuFrame>,Vec<(u64,WlSurface)>>;

fn authenticated_park_roles(state:&BridgeState)->Result<Vec<(u64,WlSurface)>,Box<dyn Error>> {
    let roles=retained_sleep_or_vt_roles(state,2,true,false)?;
    // Two roles can share one Wayland connection. Resource identity, exact
    // slot and current owning peer must still agree, not a PID/queued label.
    if roles[0].0==roles[1].0 || roles[0].1==roles[1].1 ||
        roles.iter().any(|(_,surface)|surface.client().is_none()) {
        return Err("refusing to park missing or duplicate Wayland roles".into());
    }
    Ok(roles)
}

fn park_bridge_frame_producers(state:&mut BridgeState)->Result<ParkedBridgeProducers,Box<dyn Error>> {
    park_bridge_frame_producers_at(state,false)
}

fn park_bridge_frame_producers_at(state:&mut BridgeState,after_original_frame:bool)
    ->Result<ParkedBridgeProducers,Box<dyn Error>> {
    let settled=if after_original_frame {
        state.selected_one_frame.as_ref().is_some_and(|(_,epoch,deadline,submitted)|*submitted &&
            Instant::now()<*deadline && state.native_presentation_guard.accepts(*epoch,state.lifecycle.seat_active())) &&
            state.continuous_frame_count==3 && state.frame_callback_count==3 && qemu_retained_pair_quiescent(state)
    } else {
        state.selected_one_frame.is_none() && qemu_sleep_idle_pair(state)
    };
    if state.selected_frame_producers_parked || !settled ||
        state.continuous_presentation_token.is_some() || !state.client_dmabuf_imports.is_empty() ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() {
        return Err("selected bridge park requires the two original idle KMS-confirmed SHM roles".into());
    }
    let epoch=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .ok_or("no current seat for selected bridge park")?;
    let roles=authenticated_park_roles(state)?;
    let parked=ParkedFrameProducers::take(&mut state.continuous_worker,&mut state.direct_gpu_sender,roles,epoch)?;
    state.selected_frame_producers_parked=true;
    Ok(parked)
}

// Call only after a worker-authenticated reader return and independent kernel
// restoration proof. This function returns *bridge producers*, not DRM ownership.
fn return_bridge_frame_producers(state:&mut BridgeState,parked:&mut Option<ParkedBridgeProducers>)
    ->Result<(),Box<dyn Error>> {
    parked.as_ref().ok_or("missing original parked producers")?.validate_return(&authenticated_park_roles(state)?,
        state.native_presentation_guard.ticket(state.lifecycle.seat_active()),
        state.selected_frame_producers_parked && state.continuous_worker.is_none() &&
            state.direct_gpu_sender.is_none())?;
    state.continuous_submission_failure.check()?;
    let parked=parked.take().expect("validated original parked producers");
    state.continuous_worker=Some(parked.worker);
    state.direct_gpu_sender=Some(parked.gpu);
    state.selected_frame_producers_parked=false;
    Ok(())
}

use melania_native::native_gbm_scanout::{LateQueueWorker,LateQueueCommand,LateQueueKey,LateQueueReceipt};

pub(super) struct LateBridge {
    commands:std::sync::mpsc::SyncSender<LateQueueCommand>,
    receipts:std::sync::mpsc::Receiver<LateQueueReceipt>,
    pub(super) live:Arc<AtomicBool>,
}

pub(super) fn new_late_bridge()->(LateBridge,LateQueueWorker) {
    let (command,commands)=std::sync::mpsc::sync_channel(1);
    let (receipt,receipts)=std::sync::mpsc::sync_channel(1);
    let live=Arc::new(AtomicBool::new(true));
    (LateBridge{commands:command,receipts,live},LateQueueWorker{commands,receipts:receipt})
}

pub(super) fn exercise_late_bridge(
    state:&mut BridgeState,lane:&LateBridge,
    mut pulse:impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    let mut parked=Some(park_bridge_frame_producers(state)?);
    let ticket=parked.as_ref().unwrap();
    // Exactly one exchange per fresh worker/channel, not a DRM ioctl cookie.
    let key=LateQueueKey(ticket.epoch);
    let original_roles=ticket.roles.clone();
    let attempt=(||->Result<(),Box<dyn Error>>{
        let deadline=Instant::now()+Duration::from_secs(2);
        let mut next=|expected|{
            loop {
                pulse(state)?;
                state.continuous_submission_failure.check()?;
                if !state.native_presentation_guard.accepts(key.0,state.lifecycle.seat_active()) ||
                    authenticated_park_roles(state)?!=original_roles || Instant::now()>=deadline {
                    return Err::<(),Box<dyn Error>>("late queue bridge lost the original seat, roles or bounded deadline".into());
                }
                match lane.receipts.try_recv() {
                    Ok(receipt) if receipt==expected=>return Ok(()),
                    Err(std::sync::mpsc::TryRecvError::Empty)=>{},
                    _=>return Err("late queue bridge received a foreign or closed worker reply".into()),
                }
            }
        };
        lane.commands.try_send(LateQueueCommand::Park(key))?;
        next(LateQueueReceipt::Parked(key))?;
        lane.commands.try_send(LateQueueCommand::Return(key))?;
        next(LateQueueReceipt::Returned(key))?;
        return_bridge_frame_producers(state,&mut parked)
    })();
    if attempt.is_ok() {
        println!("MELANIA_NATIVE_QEMU_LATE_QUEUE_BRIDGE_READ_ONLY_RETURNED=true");
    } else {
        lane.live.store(false,Ordering::Release);
    }
    attempt
}

use melania_native::native_mode_preview::{ModePreviewEpoch,OutputMode,OutputOrientation,
    PreviewState,QemuSelectedModePolicy};

/// Include full kernel front identity + CRTC origin in same-geometry policy
/// comparison; timing-only evidence cannot lock the spectator scanout.
type PolicyHead=(control::Mode,(u32,u32),control::framebuffer::Handle,control::encoder::Handle);

fn cohort_policy_heads(routes:&NativeOutputTopology,timings:&[ActiveOutputTiming<control::Mode>])
    ->Result<Vec<OutputMode<PolicyHead>>,Box<dyn Error>> {
    verify_unchanged_scanout_epoch(routes,timings,routes,timings)?;
    routes.active.iter().map(|route|{
        let timing=timings.iter().find(|row|row.crtc==route.crtc).ok_or("missing policy CRTC")?;
        Ok(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
            timing:(timing.mode,timing.position,route.original_fb,route.original_encoder),
            orientation:OutputOrientation::Normal})
    }).collect()
}

/// Code seam only: dispatch caller must prove a real tagged event produced
/// by the exclusive parked worker and supply its original submit Instant.
/// The read-only LateQueueReceipt never qualifies as this evidence.
#[cfg(all(target_os="linux",target_arch="x86_64",target_pointer_width="64",target_endian="little"))]
fn publish_verified_candidate_and_arm_policy(
    state:&BridgeState,parked:&ParkedBridgeProducers,request:&SelectedPublication<'_>,
    fd:std::os::fd::BorrowedFd<'_>, routing_revision:u64,generation:u64,
    proven:&melania_native::native_atomic_output_test::VerifiedTaggedModeCompletion,
)->Result<(QemuSelectedModePolicy<PolicyHead>,PublicationAck),Box<dyn Error>>{
    // Do a genuine borrowed readback before granting policy authority.
    let epoch=ModePreviewEpoch{presentation:request.epoch,routing_revision};
    let active=||state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .filter(|&token|token==parked.epoch).map(|presentation|ModePreviewEpoch{presentation,routing_revision});
    if active()!=Some(epoch) || request.epoch!=parked.epoch || authenticated_park_roles(state)?!=parked.roles {
        return Err("candidate arrived on a stale or replaced parked lease".into());
    }
    melania_native::native_drm_master::verify_drm_master(fd)?;
    let actual=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&ReadOnlyKmsFd(fd))?;
    verify_unchanged_scanout_epoch(request.routes,request.target,&actual.0,&actual.1)?;
    let selected=request.routes.active.iter().find(|r|r.connector==request.selected)
        .ok_or("missing exact selected route")?;
    let (crtc,cookie,submit_started,exact_tagged_event_at)=proven.identity();
    let independently_verified=Instant::now();
    if crtc!=selected.crtc || cookie!=request.cookie || exact_tagged_event_at>independently_verified {
        return Err("selected candidate completion did not match the authorized route/cookie".into());
    }
    let mut policy=QemuSelectedModePolicy::from_verified_candidate(epoch,generation,request.queue,request.cookie,
        (u32::from(selected.connector),u32::from(selected.crtc)),
        cohort_policy_heads(request.routes,request.before)?,cohort_policy_heads(request.routes,request.target)?,
        cohort_policy_heads(&actual.0,&actual.1)?,submit_started,independently_verified)
        .map_err(|error|format!("selected candidate policy refused: {error:?}"))?;
    let ack=publish_existing_selected_global(state,parked,request,fd,||policy.may_publish(active(),Instant::now()))?;
    if ack.epoch!=epoch.presentation || !matches!(policy.accept_publication(ack.queue,ack.cookie,active(),ack.shown),
        Ok(PreviewState::AwaitingConfirmation(_))) {
        // Caller still owns the original front/blob; no publication failure
        // issues a restore or authorizes reuse of an uncertain lease.
        return Err("selected candidate publication did not arm exact confirmation".into());
    }
    Ok((policy,ack))
}

#[cfg(all(target_os="linux",target_arch="x86_64",target_pointer_width="64",target_endian="little"))]
#[path="selected_tagged_publication/active_wire.rs"]
mod active_wire;

#[cfg(all(target_os="linux",target_arch="x86_64",target_pointer_width="64",target_endian="little"))]
pub(super) use active_wire::exercise_active_wire;
