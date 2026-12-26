//! Test all active scanout targets on one DRM card in a single atomic
//! request. Preserve the existing connector bindings; when requested,
//! attach temporary blobs for exact, advertised candidate modes and test
//! complete unrotated plane geometry with caller-owned trial framebuffers.
//! Applying entry points are separately scoped to mode transactions and
//! a protected wake cohort; preflight paths never alter display state.

use std::{collections::BTreeSet,error::Error,os::fd::AsFd};
use drm::{ClientCapability,Device as _,control::{
    atomic::AtomicModeReq, connector, crtc, framebuffer, property, AtomicCommitFlags, Device as ControlDevice, Mode,
    PlaneType, ResourceHandle,
}};
use smithay::backend::drm::DrmDeviceFd;
use crate::native_output_topology::{self,ActiveOutputRoute};

const MAX_PROPERTIES:usize=256;
const MAX_PLANES:usize=128;

#[derive(Clone,Copy,Debug)]
pub struct ActiveTarget {
    pub route:ActiveOutputRoute,
    pub owned_framebuffer:framebuffer::Handle,
}

fn find_property(card:&impl ControlDevice,object:impl ResourceHandle,name:&[u8])
    ->Result<Option<(property::Handle,u64)>,Box<dyn Error>> {
    let properties=card.get_properties(object)?;
    if properties.iter().count()>MAX_PROPERTIES {
        return Err("unbounded DRM object properties".into());
    }
    let mut matched=None;
    for (&handle,&value) in properties.iter() {
        if card.get_property(handle)?.name().to_bytes()==name {
            if matched.replace((handle,value)).is_some() {
                return Err("duplicate KMS atomic property".into());
            }
        }
    }
    Ok(matched)
}

pub(crate) fn get_property(card:&impl ControlDevice,object:impl ResourceHandle,name:&[u8])
    ->Result<(property::Handle,u64),Box<dyn Error>> {
    find_property(card,object,name)?.ok_or_else(||
        format!("required KMS atomic property missing: {}",String::from_utf8_lossy(name)).into())
}

/// Mode blobs created on this descriptor belong only to this request.
#[path = "native_selected_refresh_write.rs"]
pub(crate) mod native_selected_refresh_write;

struct TrialModeBlobs<'a> {
    card:&'a DrmDeviceFd,
    ids:Vec<u64>,
}
impl TrialModeBlobs<'_> {
    fn create(&mut self,mode:&Mode)->Result<u64,Box<dyn Error>> {
        let property::Value::Blob(id)=self.card.create_property_blob(mode)? else {
            return Err("DRM did not allocate a mode blob".into());
        };
        if id==0 {return Err("DRM returned a null trial mode blob".into());}
        self.ids.push(id);
        Ok(id)
    }
    fn close(&mut self)->Result<(),Box<dyn Error>> {
        while let Some(&id)=self.ids.last() {
            self.card.destroy_property_blob(id)?;
            self.ids.pop();
        }
        Ok(())
    }
}
impl Drop for TrialModeBlobs<'_> {
    fn drop(&mut self) {
        for id in self.ids.drain(..) {
            if let Err(error)=self.card.destroy_property_blob(id) {
                eprintln!("MELANIA_NATIVE_TRIAL_MODE_BLOB_DROP_ERROR={error}");
            }
        }
    }
}

pub fn test_active_targets(
    card:&DrmDeviceFd,targets:&[ActiveTarget],guard:impl FnMut()->Result<(),String>,
)->Result<usize,Box<dyn Error>> {
    Ok(test_targets(card,targets,&[],Commit::TestOnly,guard)?.0)
}

/// A subset of active connectors may request a different resolution or
/// refresh. The complete card still has one target per active connector.
pub fn test_proposed_modes(
    card:&DrmDeviceFd,targets:&[ActiveTarget],desired:&[(connector::Handle,Mode)],
    guard:impl FnMut()->Result<(),String>,
)->Result<usize,Box<dyn Error>> {
    if desired.is_empty() {return Err("no proposed DRM output modes".into());}
    Ok(test_targets(card,targets,desired,Commit::TestOnly,guard)?.0)
}

/// Ask DRM about the selected same-extent mode on the current owned fronts.
/// Unlike the general trial-buffer preflight, this changes only the selected
/// CRTC's MODE_ID property in TEST_ONLY. No KMS mutation or lease authority
/// follows from success. The caller must own the epoch and idle event queue.
pub(crate) fn test_selected_refresh(
    card:&DrmDeviceFd,
    plan:&native_output_topology::SelectedRefreshPlan<Mode>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let candidate=plan.candidate();
    let (topology,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    plan.verify_baseline(&topology,&timings)?;
    let route=topology.active.iter().find(|r|r.crtc==candidate.crtc)
        .ok_or("selected refresh CRTC vanished before TEST_ONLY")?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let connector_info=card.get_connector(route.connector,false)?;
    let label=crate::outputs::exact_mode_key(&candidate.mode)
        .ok_or("selected candidate has no exact timing label")?;
    let mut offers=connector_info.modes().iter().filter(|mode|
        crate::outputs::exact_mode_key(mode)==Some(label));
    if connector_info.state()!=connector::State::Connected ||
        offers.next()!=Some(&candidate.mode) || offers.next().is_some() {
        return Err("selected refresh is no longer uniquely advertised".into());
    }
    let (key, current)=get_property(card,candidate.crtc,b"MODE_ID")?;
    let info=card.get_property(key)?;
    if current==0 || !info.mutable() || info.value_type()!=property::ValueType::Blob ||
        get_property(card,candidate.crtc,b"ACTIVE")?.1!=1 {
        return Err("selected CRTC no longer has an active mode".into());
    }
    let mut blobs=TrialModeBlobs{card,ids:Vec::new()};
    let blob=blobs.create(&candidate.mode)?;
    let mut request=AtomicModeReq::new();
    request.add_raw_property(candidate.crtc.into(),key,blob);
    let (topology,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    plan.verify_baseline(&topology,&timings)?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let tested=card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,request);
    // Inspect even on kernel refusal; never conflate refusal with confirmed
    // preservation of both the selected and the spectator outputs.
    let (topology,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    plan.verify_baseline(&topology,&timings)?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    blobs.close()?;
    tested?;
    Ok(())
}

/// Rebind the exact protected routes after sleep. Changing ACTIVE on a
/// still-bound route is not sufficient with some transport implementations.
/// Detach all owned black scanouts together, then restore their exact modes
/// and plane bindings in one transaction. Never bind a console/client FB.
pub(super) fn reactivate_protected_wake_cohort(
    card:&DrmDeviceFd,fronts:&[(u32,u32,u32)],mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let (baseline,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if baseline.active.is_empty() || baseline.active.len()!=fronts.len() ||
        baseline.active.iter().any(|route|fronts.iter().filter(|front|
            **front==(route.connector.into(),route.crtc.into(),route.original_fb.into())).count()!=1) {
        return Err("cannot rebind a cohort that differs from its owned black fronts".into());
    }
    let planes=card.plane_handles()?;
    let mut blobs=TrialModeBlobs{card,ids:Vec::new()};
    let mut scoped=Vec::new();
    let mut off=AtomicModeReq::new();
    let mut on=AtomicModeReq::new();
    for &route in &baseline.active {
        let plane=primary_plane(card,route,&planes)?;
        let (active,enabled)=get_property(card,route.crtc,b"ACTIVE")?;
        let (mode_prop,old_blob)=get_property(card,route.crtc,b"MODE_ID")?;
        let (connector_crtc,connector_binding)=get_property(card,route.connector,b"CRTC_ID")?;
        let (plane_crtc,plane_binding)=get_property(card,plane,b"CRTC_ID")?;
        let (plane_fb,front)=get_property(card,plane,b"FB_ID")?;
        let crtc_id=u64::from(u32::from(route.crtc));
        if enabled!=1 || old_blob==0 || connector_binding!=crtc_id ||
            plane_binding!=crtc_id || front!=u64::from(u32::from(route.original_fb)) {
            return Err("protected wake did not have an active pinned mode and framebuffer".into());
        }
        let timing=timings.iter().find(|t|t.crtc==route.crtc).ok_or("missing protected wake timing")?;
        let new_blob=blobs.create(&timing.mode)?;
        scoped.push((route,plane,old_blob,new_blob));
        for (object,property,value) in [
            (route.connector.into(),connector_crtc,crtc_id),
            (route.crtc.into(),active,1),
            (route.crtc.into(),mode_prop,new_blob),
            (plane.into(),plane_crtc,crtc_id),
            (plane.into(),plane_fb,front),
        ] {
            off.add_raw_property(object,property,0);
            on.add_raw_property(object,property,value);
        }
        // Keep exact physical source/destination geometry on this plane.
        for name in [b"SRC_X".as_slice(),b"SRC_Y",b"SRC_W",b"SRC_H",b"CRTC_X",b"CRTC_Y",b"CRTC_W",b"CRTC_H"] {
            let (property,value)=get_property(card,plane,name)?;
            on.add_raw_property(plane.into(),property,value);
        }
    }
    let verify=|stage:u8|->Result<(),Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        for &(route,plane,old_blob,new_blob) in &scoped {
            let conn=card.get_connector(route.connector,false)?;
            let scanout=card.get_plane(plane)?;
            let attached=stage!=1;
            let crtc_id=if attached {u64::from(u32::from(route.crtc))} else {0};
            let mode_blob=match stage {0=>old_blob,1=>0,_=>new_blob};
            if conn.state()!=connector::State::Connected ||
                conn.current_encoder()!=attached.then_some(route.original_encoder) ||
                get_property(card,route.connector,b"CRTC_ID")?.1!=crtc_id ||
                get_property(card,route.crtc,b"MODE_ID")?.1!=mode_blob ||
                get_property(card,route.crtc,b"ACTIVE")?.1!=u64::from(attached) ||
                scanout.crtc()!=attached.then_some(route.crtc) ||
                scanout.framebuffer()!=attached.then_some(route.original_fb) {
                return Err(format!("protected wake route changed during atomic rebind stage {stage}").into());
            }
        }
        Ok(())
    };
    let modeset=AtomicCommitFlags::ALLOW_MODESET;
    verify(0)?;
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|modeset,on.clone())?;
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|modeset,off.clone())?;
    guard()?;
    verify(0)?;
    card.atomic_commit(modeset,off)?;
    guard()?;
    verify(1)?;
    println!("MELANIA_NATIVE_INSTALLED_SLEEP_BLACK_ROUTES_DETACHED={}",fronts.len());
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|modeset,on.clone())?;
    guard()?;
    verify(1)?;
    card.atomic_commit(modeset,on)?;
    guard()?;
    verify(2)?;
    let (live,live_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    native_output_topology::verify_unchanged_scanout_epoch(&baseline,&timings,&live,&live_timings)?;
    blobs.close()?;
    guard()?;
    Ok(())
}

/// Used only by libseat/udev-gated disposable QEMU transactions.
/// TEST_ONLY and the commit share the same request and owned
/// mode blob. The event proves presentation only after live readback.
pub(crate) fn apply_qemu_mode(
    card:&DrmDeviceFd,target:ActiveTarget,mode:Mode,guard:impl FnMut()->Result<(),String>,
)->Result<u32,Box<dyn Error>> {
    let desired=[(target.route.connector,mode)];
    let receipts=apply_qemu_modes(card,&[target],&desired,guard)?;
    match receipts.as_slice() {
        [(_,vblank)]=>Ok(*vblank),
        _=>Err("missing atomic modeset vblank".into()),
    }
}

#[derive(Clone,Copy,PartialEq,Eq)]
enum Commit {TestOnly,Present,EmergencyRestore}

fn apply_qemu_modes(
    card:&DrmDeviceFd,targets:&[ActiveTarget],desired:&[(connector::Handle,Mode)],
    guard:impl FnMut()->Result<(),String>,
)->Result<Vec<(crtc::Handle,u32)>,Box<dyn Error>> {
    if desired.is_empty() {return Err("no exact modes in atomic preview".into());}
    Ok(test_targets(card,targets,desired,Commit::Present,guard)?.1)
}

pub(crate) fn read_orientation(
    card:&impl ControlDevice,route:ActiveOutputRoute,
)->Result<crate::native_mode_preview::OutputOrientation,Box<dyn Error>> {
    use crate::native_mode_preview::OutputOrientation::*;
    let plane=primary_plane(card,route,&card.plane_handles()?)?;
    match find_property(card,plane,b"rotation")?.map_or(1,|(_,value)|value) {
        1=>Ok(Normal),2=>Ok(Degrees90),4=>Ok(Degrees180),8=>Ok(Degrees270),
        _=>Err("unsupported primary plane rotation/reflection state".into()),
    }
}

fn primary_plane(
    card:&impl ControlDevice,route:ActiveOutputRoute,planes:&[drm::control::plane::Handle],
)->Result<drm::control::plane::Handle,Box<dyn Error>> {
    if planes.is_empty() || planes.len()>MAX_PLANES {
        return Err("invalid DRM plane inventory for atomic output test".into());
    }
    let mut primary=None;
    for &plane in planes {
        let state=card.get_plane(plane)?;
        if state.crtc()!=Some(route.crtc) ||
            state.framebuffer()!=Some(route.original_fb) {continue;}
        if get_property(card,plane,b"type")?.1!=PlaneType::Primary as u64 {continue;}
        if primary.replace(plane).is_some() {
            return Err("multiple primary planes matched one output".into());
        }
    }
    primary.ok_or_else(||"no active matching primary plane for atomic framebuffer test".into())
}

fn test_targets(
    card:&DrmDeviceFd,targets:&[ActiveTarget],desired:&[(connector::Handle,Mode)],
    commit:Commit,mut guard:impl FnMut()->Result<(),String>,
)->Result<(usize,Vec<(crtc::Handle,u32)>),Box<dyn Error>> {
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    // This changes the descriptor's supported ioctl API, not output state.
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let (before,before_modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if before.active.len()!=targets.len() ||
        before.active.iter().any(|route|targets.iter().filter(|target|target.route==*route).count()!=1) {
        return Err("atomic framebuffer test must cover each active kernel output exactly once".into());
    }
    let mut desired_ids=BTreeSet::new();
    if desired.len()>targets.len() || desired.iter().any(|(connector,_)|
        !desired_ids.insert(u32::from(*connector)) ||
        !targets.iter().any(|target|target.route.connector==*connector)) {
        return Err("unknown or repeated connector in trial mode request".into());
    }
    let mut trial_ids=BTreeSet::new();
    for target in targets {
        if !trial_ids.insert(u32::from(target.owned_framebuffer)) ||
            before.active.iter().any(|route|route.original_fb==target.owned_framebuffer) {
            return Err("atomic framebuffer test requires distinct owned non-front buffers".into());
        }
    }
    let baseline=crate::kms_restore::capture_read_only(card)?;
    let planes=card.plane_handles()?;
    if planes.is_empty() || planes.len()>MAX_PLANES {
        return Err("invalid DRM plane inventory for atomic output test".into());
    }
    let mut request=AtomicModeReq::new();
    let mut blobs=TrialModeBlobs{card,ids:Vec::new()};
    for target in targets {
        guard()?;
        let route=target.route;
        let mode=before_modes.iter().find(|mode|mode.crtc==route.crtc)
            .ok_or("missing atomic mode baseline")?;
        let proposal=desired.iter().find(|(connector,_)|*connector==route.connector).map(|(_,mode)|mode);
        let proposed_size=proposal.map_or((route.width,route.height),Mode::size);
        let (w,h)=(u32::from(proposed_size.0),u32::from(proposed_size.1));
        if mode.position!=(0,0) ||
            card.get_framebuffer(target.owned_framebuffer)?.size()!=(w,h) {
            return Err("trial framebuffer does not exactly cover a zero-offset CRTC viewport".into());
        }
        let (connector_crtc,crtc_value)=get_property(card,route.connector,b"CRTC_ID")?;
        if crtc_value!=u64::from(u32::from(route.crtc)) {
            return Err("atomic connector changed CRTC before test".into());
        }
        let (mode_prop,mode_blob)=get_property(card,route.crtc,b"MODE_ID")?;
        let (active_prop,active)=get_property(card,route.crtc,b"ACTIVE")?;
        if mode_blob==0 || active!=1 {
            return Err("atomic test cannot reuse a missing or inactive mode".into());
        }
        let plane=primary_plane(card,route,&planes)?;
        let (fb_prop,front)=get_property(card,plane,b"FB_ID")?;
        if front!=u64::from(u32::from(route.original_fb)) {
            return Err("primary plane changed framebuffer before test".into());
        }
        let candidate_blob=if let Some(mode)=proposal {
            let info=card.get_connector(route.connector,false)?;
            if info.state()!=connector::State::Connected || !info.modes().contains(mode) ||
                crate::outputs::exact_mode_key(mode).is_none() {
                return Err("candidate mode is not exactly advertised by this live connector".into());
            }
            crate::renderer::validate_gbm_output_dimensions(w,h,2)?;
            // DRM_MODE_ROTATE_0 is bit 0; reflection/rotation require
            // different source/destination geometry and are not tested here.
            if find_property(card,plane,b"rotation")?.is_some_and(|(_,orientation)|orientation!=1) {
                return Err("unrotated candidate mode needs an unrotated primary plane".into());
            }
            // These are output-local rectangles, not desktop coordinates.
            // Normalize to an unrotated full-screen primary plane. No
            // scaling/rotation is inferred from framebuffer dimensions.
            for (name,value) in [
                (b"SRC_X".as_slice(),0), (b"SRC_Y".as_slice(),0),
                (b"SRC_W".as_slice(),u64::from(w)<<16), (b"SRC_H".as_slice(),u64::from(h)<<16),
                (b"CRTC_X".as_slice(),0), (b"CRTC_Y".as_slice(),0),
                (b"CRTC_W".as_slice(),u64::from(w)), (b"CRTC_H".as_slice(),u64::from(h)),
            ] {
                let (prop,_)=get_property(card,plane,name)?;
                request.add_raw_property(plane.into(),prop,value);
            }
            blobs.create(mode)?
        } else {mode_blob};
        request.add_raw_property(route.connector.into(),connector_crtc,crtc_value);
        request.add_raw_property(route.crtc.into(),mode_prop,candidate_blob);
        request.add_raw_property(route.crtc.into(),active_prop,active);
        request.add_property(plane,fb_prop,property::Value::Framebuffer(Some(target.owned_framebuffer)));
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    // One kernel request for all CRTCs, never per-output commits.
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET,request.clone())?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    guard()?;
    let (after,after_modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    native_output_topology::verify_unchanged_scanout_epoch(&before,&before_modes,&after,&after_modes)?;
    if !crate::kms_restore::capture_read_only(card)?.unchanged_since(&baseline) {
        return Err("atomic framebuffer TEST_ONLY changed observed output state".into());
    }
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    guard()?;
    let mut receipts=Vec::new();
    if commit!=Commit::TestOnly {
        use std::time::{Duration,Instant};
        // All heads are armed before reading the shared DRM event batch.
        // Every target got a different framebuffer, so every CRTC must
        // signal a completion even if only one of its timings changed.
        let crtcs=targets.iter().map(|target|target.route.crtc).collect::<Vec<_>>();
        let mut router=crate::native_drm_flip::DrmFlipEventRouter::default();
        router.bind_active_crtcs(&crtcs)?;
        let flags=match commit {
            Commit::Present=>AtomicCommitFlags::PAGE_FLIP_EVENT|AtomicCommitFlags::ALLOW_MODESET,
            _=>AtomicCommitFlags::ALLOW_MODESET,
        };
        card.atomic_commit(flags,request)?;
        if commit==Commit::Present {
            for &crtc in &crtcs {router.arm_flip(crtc)?;}
            let deadline=Instant::now()+Duration::from_secs(3);
            for &crtc in &crtcs {
                guard()?;
                let frame=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                    card,crtc,deadline.saturating_duration_since(Instant::now()),&mut router)?;
                receipts.push((crtc,frame));
            }
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        if live.active.len()!=targets.len() {
            return Err("atomic modeset changed the acquired output inventory".into());
        }
        for target in targets {
            let route=target.route;
            let old=before_modes.iter().find(|mode|mode.crtc==route.crtc).ok_or("lost original timing")?;
            let timing=desired.iter().find(|(connector,_)|*connector==route.connector)
                .map_or(old.mode,|(_,mode)|*mode);
            if !live.active.iter().any(|head|head.connector==route.connector && head.crtc==route.crtc &&
                head.original_encoder==route.original_encoder && head.original_fb==target.owned_framebuffer &&
                (head.width,head.height)==timing.size()) ||
                !modes.iter().any(|mode|mode.crtc==route.crtc && mode.mode==timing && mode.position==(0,0)) {
                return Err("atomic modeset receipt does not match exact live timing, encoder and framebuffer".into());
            }
        }
    }
    blobs.close()?;
    Ok((targets.len(),receipts))
}

/// One genuine installed full-resolution atomic transition. The caller
/// must retain both old and new owned swapchains and the immutable
/// console snapshot until the exact live topology and new publisher
/// independently acknowledge this receipt. Never use as ordinary client
/// frame credit.
pub(crate) struct InstalledResolutionReceipt {
    pub(crate) scope:crate::native_mode_preview::ModePreviewEpoch,
    pub(crate) generation:u64,
    pub(crate) restored:bool,
    pub(crate) before:native_output_topology::NativeOutputTopology,
    pub(crate) before_timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
    pub(crate) after:native_output_topology::NativeOutputTopology,
    pub(crate) after_timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
    pub(crate) events:Vec<(crtc::Handle,u32)>,
}

fn installed_modeset_queue_idle(card:&impl std::os::fd::AsFd)->Result<(),Box<dyn Error>> {
    use rustix::event::{poll,PollFd,PollFlags};
    let mut fds=[PollFd::new(card,PollFlags::IN)];
    poll(&mut fds,0)?;
    if !fds[0].revents().is_empty() {return Err("installed resolution event queue not exclusively idle".into());}
    Ok(())
}

fn installed_resolution_timing_matches(
    topology:&native_output_topology::NativeOutputTopology,
    timings:&[native_output_topology::ActiveOutputTiming<Mode>],
    cohort:&[crate::native_mode_preview::OutputMode<crate::InstalledRawMode>],
)->bool {
    topology.active.len()==cohort.len() && timings.len()==cohort.len() &&
        topology.active.iter().all(|route|cohort.iter().filter(|mode|
            mode.connector==u32::from(route.connector) && mode.crtc==u32::from(route.crtc) &&
            (route.width,route.height)==mode.timing.0.size() &&
            timings.iter().any(|timing|timing.crtc==route.crtc && (timing.mode,timing.position)==mode.timing)
        ).count()==1)
}

/// The raw wake path must not impersonate a normal preview. This
/// receipt is scoped to the protected-only lease and actual opaque
/// scanout cohort; it is not an ordinary callback or PAM receipt.
#[allow(dead_code)]
pub(crate) struct InstalledProtectedRawWakeReceipt {
    pub(crate) lease:crate::native_presentation_guard::PresentationToken,
    pub(crate) epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
    pub(crate) before:native_output_topology::NativeOutputTopology,
    pub(crate) before_timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
    pub(crate) after:native_output_topology::NativeOutputTopology,
    pub(crate) after_timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
    pub(crate) events:Vec<(crtc::Handle,u32)>,
}
impl InstalledProtectedRawWakeReceipt {
    #[allow(dead_code)]
    pub(crate) fn verify_current(&self,card:&DrmDeviceFd,
        mut guard:impl FnMut()->Result<(),String>)->Result<(),Box<dyn Error>> {
        guard()?;
        if self.lease.protected_generation().is_none() {
            return Err("raw wake receipt lacks protected-only scope".into());
        }
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        installed_modeset_queue_idle(card)?;
        let (after,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        native_output_topology::verify_unchanged_scanout_epoch(&self.after,&self.after_timings,&after,&timings)?;
        if self.events.len()!=after.active.len() || after.active.iter().any(|route|
            self.events.iter().filter(|(crtc,_)|*crtc==route.crtc).count()!=1) {
            return Err("raw wake receipt no longer covers exact live CRTC events".into());
        }
        guard()?;
        Ok(())
    }
}

fn protected_raw_targets_are_distinct(
    before:&native_output_topology::NativeOutputTopology,targets:&[ActiveTarget],
)->bool {
    matches!(before.active.len(),1|2) && targets.len()==before.active.len() &&
        native_output_topology::validate_active_routes(&before.active).is_ok() &&
        targets.iter().enumerate().all(|(i,target)|{
            before.active.iter().filter(|route|**route==target.route).count()==1 &&
                !before.active.iter().any(|route|route.original_fb==target.owned_framebuffer) &&
                !targets[..i].iter().any(|old|old.route.connector==target.route.connector ||
                    old.owned_framebuffer==target.owned_framebuffer)
        })
}

/// Reapply the complete previously confirmed raw timing change set only while the
/// freshly acquired renderer remains protected. The caller must pass the
/// exact just-rendered live black fronts and *new* owned target FBs
/// already painted using ProtectedOpaque, not retained client pixels.
/// This function is not yet a wake entry point; no caller may infer
/// protected permission from the plan or perform the write outside the
/// independent actual seat/lease/renderer guard. Leave uncertainty armed
/// on success as well: only adoption and fresh protected repaint proof
/// can retire that transaction and allow a password prompt.
#[allow(dead_code)]
pub(crate) fn apply_installed_protected_raw_wake(
    card:&DrmDeviceFd,
    seed:&native_output_topology::InstalledKeptRawResumeCohort<Mode>,
    lease:crate::native_presentation_guard::PresentationToken,
    epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
    black_receipts:&[crate::native_output_dispatch::MultiOutputFlipReceipt],
    targets:&[ActiveTarget],
    uncertain:&std::sync::atomic::AtomicBool,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledProtectedRawWakeReceipt,Box<dyn Error>> {
    use std::sync::atomic::Ordering;
    if lease.protected_generation().is_none() || lease.normal_generation().is_some() ||
        uncertain.load(Ordering::Acquire) {
        return Err("raw wake requires fresh protected-only presentation scope".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    let (before,before_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    let black=before.active.iter().map(|route|
        (route.connector.into(),route.crtc.into(),route.original_fb.into())).collect::<Vec<_>>();
    crate::native_protected_scanout::check_current_protected_fronts(black_receipts,&black)?;
    if black_receipts.first().is_none_or(|first|first.generation==0 ||
        black_receipts.iter().any(|receipt|receipt.generation!=first.generation)) ||
        !protected_raw_targets_are_distinct(&before,targets) {
        return Err("raw wake lost the distinct original protected scanout and owned destination cohort".into());
    }
    // A conservative first real wake path requires the console and
    // black-owned FBs to share the original (0,0) per-CRTC source viewport.
    // The full timing snapshot (not the display key alone) must match.
    let desired=seed.targets_after_verified_console(
        &before,&before_timings,|mode|crate::outputs::exact_mode_key(&mode))?;
    if before_timings.iter().any(|timing|timing.position!=(0,0)) {
        return Err("raw wake currently requires zero framebuffer source origins".into());
    }
    for &(connector,wanted) in &desired {
        let route=before.active.iter().find(|r|r.connector==connector)
            .ok_or("raw wake target connector disappeared")?;
        let live=before_timings.iter().find(|timing|timing.crtc==route.crtc)
            .ok_or("raw wake target lost its current CRTC timing")?;
        let info=card.get_connector(connector,false)?;
        if info.state()!=connector::State::Connected {
            return Err("raw wake target is no longer connected".into());
        }
        for mode in [live.mode,wanted] {
            let key=crate::outputs::exact_mode_key(&mode).ok_or("invalid exact raw wake timing key")?;
            let mut offerings=info.modes().iter().filter(|offered|crate::outputs::exact_mode_key(offered)==Some(key));
            if offerings.next()!=Some(&mode) || offerings.any(|offered|offered!=&mode) {
                return Err("raw wake timing is not uniquely advertised by the fresh connector".into());
            }
        }
    }
    for route in &before.active {
        if read_orientation(card,*route)?!=crate::native_mode_preview::OutputOrientation::Normal {
            return Err("raw wake requires unrotated physical primary planes".into());
        }
    }
    // One protected TEST_ONLY / actual atomic transaction, even when
    // both previously confirmed monitor timings differ from the console.
    test_proposed_modes(card,targets,&desired,&mut guard)?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let (checked,checked_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    native_output_topology::verify_unchanged_scanout_epoch(&before,&before_timings,&checked,&checked_timings)?;
    installed_modeset_queue_idle(card)?;
    // With no new ordinary authority, only the protected caller may
    // own and retain *every* target until adoption and verification.
    uncertain.store(true,Ordering::Release);
    let events=apply_qemu_modes(card,targets,&desired,&mut guard)?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    let (after,after_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    seed.verify_restored_kept(&after,&after_timings,|mode|crate::outputs::exact_mode_key(&mode))?;
    if events.len()!=after.active.len() || targets.len()!=after.active.len() ||
        after.active.iter().any(|route|{
            events.iter().filter(|(crtc,_)|*crtc==route.crtc).count()!=1 ||
                targets.iter().filter(|target|
                    (target.route.connector,target.route.original_encoder,target.route.crtc,target.owned_framebuffer)==
                    (route.connector,route.original_encoder,route.crtc,route.original_fb)).count()!=1
        }) {
        return Err("protected raw wake lost the exact new KMS completion and owned fronts".into());
    }
    guard()?;
    Ok(InstalledProtectedRawWakeReceipt{lease,epoch,before,before_timings,after,after_timings,events})
}

#[cfg(test)]
#[test]
fn installed_physical_cohort_bounds_raw_wake_destinations_are_distinct() {
    fn active(conn:u32,crtc:u32,fb:u32)->ActiveOutputRoute {
        ActiveOutputRoute{connector:drm::control::from_u32(conn).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            original_encoder:drm::control::from_u32(conn+1000).unwrap(),
            original_fb:drm::control::from_u32(fb).unwrap(),width:1280,height:800}
    }
    let a=active(36,35,51);let b=active(43,42,53);
    let target=|route,fb:u32|ActiveTarget{route,owned_framebuffer:drm::control::from_u32(fb).unwrap()};
    let before=native_output_topology::NativeOutputTopology{active:vec![a,b]};
    assert!(protected_raw_targets_are_distinct(&before,&[target(a,61),target(b,63)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,51),target(b,63)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,53),target(b,63)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,61),target(b,61)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,61),target(a,63)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,61),target(active(43,42,59),63)]));
    assert!(!protected_raw_targets_are_distinct(&before,&[target(a,61)]));
    let one=native_output_topology::NativeOutputTopology{active:vec![a]};
    assert!(protected_raw_targets_are_distinct(&one,&[target(a,61)]));
    assert!(!protected_raw_targets_are_distinct(&one,&[target(a,51)]));
}

/// Full installed resolution leg, separate from the isolated QEMU
/// roundtrip. Actual observed current fronts and all raw timings must
/// match the independently prepared catalog/role layout. This writes
/// only a single exact selected new raw timing and all owned newly
/// painted fronts in one real atomic request. Unknown outcome leaves
/// uncertainty armed so the outer owner retires rather than dropping
/// potentially-scanned buffers or guessing a rollback.
pub(crate) fn apply_installed_resolution_leg(
    card:&DrmDeviceFd,prepared:&crate::PreparedInstalledResolution,
    original_layout:&crate::output_scale::ScaledDesktopLayout,
    current_layout:&crate::output_scale::ScaledDesktopLayout,
    targets:&[ActiveTarget],scope:crate::native_mode_preview::ModePreviewEpoch,
    generation:u64,restored:bool,uncertain:&std::sync::atomic::AtomicBool,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledResolutionReceipt,Box<dyn Error>> {
    use std::sync::atomic::Ordering;
    use crate::{native_mode_preview::OutputOrientation,output_scale::ScanoutProjection};
    if generation==0 || scope.presentation.normal_generation().is_none() ||
        scope.routing_revision==0 || targets.is_empty() || targets.len()>crate::output_layout::MAX_LAYOUT_OUTPUTS ||
        uncertain.load(Ordering::Acquire)!=restored {
        return Err("resolution leg lacks its original acquisition or expected transaction phase".into());
    }
    let trial=prepared.layout.candidate_if_current(original_layout)
        .map_err(|_|"resolution catalog lost its original layout")?;
    let (prior,next,prior_layout,next_layout) = if restored {
        (&prepared.proposed,&prepared.acquired,trial,original_layout.projections())
    } else {
        (&prepared.acquired,&prepared.proposed,original_layout.projections(),trial)
    };
    if current_layout.projections()!=prior_layout || prior.len()!=targets.len() || next.len()!=targets.len() ||
        prior_layout.len()!=targets.len() || next_layout.len()!=targets.len() {
        return Err("resolution transaction lost its original projection cohort".into());
    }
    let target_mode=next.iter().find(|mode|mode.connector==prepared.connector)
        .ok_or("resolution selected connector is missing")?;
    let prior_mode=prior.iter().find(|mode|mode.connector==prepared.connector)
        .ok_or("resolution selected original connector is missing")?;
    if prior_mode.timing.0.size()==target_mode.timing.0.size() ||
        prior_mode.crtc!=target_mode.crtc || prior_mode.orientation!=target_mode.orientation ||
        prior_mode.timing.1!=target_mode.timing.1 || target_mode.timing.1!=(0,0) ||
        prior.iter().filter(|head|head.connector!=prepared.connector).any(|head|!next.contains(head)) {
        return Err("resolution leg is not a single raw extent change on the original cohort".into());
    }
    let match_projection=|projections:&[ScanoutProjection],cohort:&[crate::native_mode_preview::OutputMode<crate::InstalledRawMode>]| {
        cohort.iter().all(|mode|projections.iter().any(|mapping|{
            let raw=mapping.native_head();
            raw.id==mode.connector && (raw.physical_width,raw.physical_height)==
                (u32::from(mode.timing.0.size().0),u32::from(mode.timing.0.size().1)) &&
                mapping.orientation()==mode.orientation
        }))
    };
    if !match_projection(prior_layout,prior) || !match_projection(next_layout,next) {
        return Err("resolution raw timing disagrees with software projection".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    let (before,before_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if !installed_resolution_timing_matches(&before,&before_timings,prior) ||
        before.active.iter().any(|route|!targets.iter().any(|target|target.route==*route)) {
        return Err("resolution precommit full kernel cohort changed".into());
    }
    let route=before.active.iter().find(|route|u32::from(route.connector)==prepared.connector)
        .ok_or("resolution connector is not active")?;
    let info=card.get_connector(route.connector,false)?;
    for mode in [prior_mode.timing.0,target_mode.timing.0] {
        let key=crate::outputs::exact_mode_key(&mode).ok_or("resolution has invalid exact mode key")?;
        let mut offerings=info.modes().iter().filter(|offered|crate::outputs::exact_mode_key(offered)==Some(key));
        if offerings.next()!=Some(&mode) || offerings.any(|offered|offered!=&mode) {
            return Err("resolution source or destination is no longer uniquely advertised".into());
        }
    }
    for route in &before.active {
        if read_orientation(card,*route)?!=OutputOrientation::Normal {
            return Err("installed resolution requires an unrotated physical primary plane".into());
        }
    }
    let desired=[(route.connector,target_mode.timing.0)];
    // TEST_ONLY owns no authority. The actual write path repeats TEST_ONLY
    // and coherent readback, with the original live lease guard.
    test_proposed_modes(card,targets,&desired,&mut guard)?;
    guard()?;
    installed_modeset_queue_idle(card)?;
    uncertain.store(true,Ordering::Release);
    let events=apply_qemu_modes(card,targets,&desired,&mut guard)?;
    guard()?;
    installed_modeset_queue_idle(card)?;
    let (after,after_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if !installed_resolution_timing_matches(&after,&after_timings,next) ||
        after.active.len()!=before.active.len() || events.len()!=after.active.len() ||
        after.active.iter().any(|route|
            !targets.iter().any(|target|(target.route.connector,target.route.original_encoder,target.route.crtc,target.owned_framebuffer)==
                (route.connector,route.original_encoder,route.crtc,route.original_fb)) ||
            event_sequence(&events,route.crtc).is_none()) {
        return Err("actual resolution mode event differs from complete prepared owned cohort".into());
    }
    for route in &after.active {
        if read_orientation(card,*route)?!=OutputOrientation::Normal {
            return Err("installed resolution unexpectedly changed a physical primary plane".into());
        }
    }
    guard()?;
    Ok(InstalledResolutionReceipt{scope,generation,restored,before,before_timings,after,after_timings,events})
}

impl InstalledResolutionReceipt {
    pub(crate) fn verify_current(&self,card:&DrmDeviceFd,mut guard:impl FnMut()->Result<(),String>)->Result<(),Box<dyn Error>> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        native_output_topology::verify_unchanged_scanout_epoch(&self.after,&self.after_timings,&live,&timings)?;
        installed_modeset_queue_idle(card)?;
        guard()?;
        Ok(())
    }
}

/// Actual installed two-head withdrawal, scoped to the current acquired
/// route and owned fronts. It can retire a disconnected orphan CRTC but
/// does not choose a replacement mode, move a window, or acknowledge the
/// surviving Wayland output. Those require an independently staged and
/// freshly painted survivor scene under a new routing revision.
#[allow(dead_code)]
#[derive(Clone)]
pub(crate) struct InstalledWithdrawalReceipt {
    pub(crate) scope:crate::native_mode_preview::ModePreviewEpoch,
    pub(crate) generation:u64,
    pub(crate) survivor:ActiveOutputRoute,
    pub(crate) removed:ActiveOutputRoute,
    pub(crate) survivor_timing:native_output_topology::ActiveOutputTiming<Mode>,
    pub(crate) removed_timing:native_output_topology::ActiveOutputTiming<Mode>,
    returning_timing:native_output_topology::ActiveOutputTiming<Mode>,
    pub(crate) removed_owned:[framebuffer::Handle;2],
    pub(crate) survivor_owned:[framebuffer::Handle;2],
    pub(crate) detached_by_worker:bool,
}

fn installed_withdrawal_owned_pairs(
    expected:&native_output_topology::NativeOutputTopology,
    pairs:&[(connector::Handle,[framebuffer::Handle;2])],
)->bool {
    if expected.active.len()!=2 || pairs.len()!=2 {return false;}
    let mut ids=BTreeSet::new();
    expected.active.iter().all(|route|{
        let mut matching=pairs.iter().filter(|(connector,_)|*connector==route.connector);
        let Some((_,pair))=matching.next() else {return false;};
        matching.next().is_none() && pair.contains(&route.original_fb) &&
            pair.iter().all(|fb|ids.insert(u32::from(*fb)))
    })
}

#[cfg(test)]
#[test]
fn installed_scale_plan_withdrawal_cannot_borrow_old_or_foreign_scanout_pairs() {
    fn route(id:u32,crtc:u32,fb:u32)->ActiveOutputRoute {
        ActiveOutputRoute{connector:drm::control::from_u32(id).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            original_encoder:drm::control::from_u32(id+1000).unwrap(),
            original_fb:drm::control::from_u32(fb).unwrap(),width:1024,height:768}
    }
    let a=route(10,20,30);let b=route(11,21,40);
    let fb=|id|drm::control::from_u32::<framebuffer::Handle>(id).unwrap();
    let expected=native_output_topology::NativeOutputTopology{active:vec![a,b]};
    let good=[(a.connector,[fb(30),fb(31)]),(b.connector,[fb(40),fb(41)])];
    assert!(installed_withdrawal_owned_pairs(&expected,&good));
    assert!(!installed_withdrawal_owned_pairs(&expected,&[(a.connector,[fb(30),fb(40)]),good[1]]));
    assert!(!installed_withdrawal_owned_pairs(&expected,&[(a.connector,[fb(31),fb(32)]),good[1]]));
    assert!(!installed_withdrawal_owned_pairs(&expected,&[good[0],good[0]]));
    assert!(!installed_withdrawal_owned_pairs(&expected,&good[..1]));
}

/// Strict independent scanout readback after a connector has genuinely
/// disconnected. A detached CRTC must have no plane on either of the
/// old owned framebuffers, including planes outside the active inventory.
pub(crate) fn verify_installed_removed_scanout(
    card:&impl ControlDevice,removed:ActiveOutputRoute,pair:[framebuffer::Handle;2],
)->Result<(),Box<dyn Error>> {
    let descriptor=card.get_connector(removed.connector,false)?;
    let scanout=card.get_crtc(removed.crtc)?;
    if descriptor.state()!=connector::State::Disconnected || descriptor.current_encoder().is_some() ||
        scanout.mode().is_some() || scanout.framebuffer().is_some() ||
        get_property(card,removed.connector,b"CRTC_ID")?.1!=0 ||
        get_property(card,removed.crtc,b"ACTIVE")?.1!=0 ||
        get_property(card,removed.crtc,b"MODE_ID")?.1!=0 {
        return Err("installed withdrawal has not detached its original connector and CRTC".into());
    }
    let planes=card.plane_handles()?;
    if planes.is_empty() || planes.len()>MAX_PLANES {return Err("unknown plane inventory after installed withdrawal".into());}
    for plane in planes {
        let state=card.get_plane(plane)?;
        let crtc=get_property(card,plane,b"CRTC_ID")?.1;
        let raw=get_property(card,plane,b"FB_ID")?.1;
        if state.crtc()==Some(removed.crtc) || crtc==u64::from(u32::from(removed.crtc)) ||
            state.framebuffer().is_some_and(|fb|pair.contains(&fb)) ||
            pair.iter().any(|fb|raw==u64::from(u32::from(*fb))) ||
            raw!=state.framebuffer().map(|fb|u64::from(u32::from(fb))).unwrap_or(0) {
            return Err("withdrawn CRTC or owned buffer is still bound to a hardware plane".into());
        }
    }
    Ok(())
}

impl InstalledWithdrawalReceipt {
    #[allow(dead_code)]
    pub(crate) fn verify_current(&self,card:&impl ControlDevice,
        mut guard:impl FnMut()->Result<(),String>)->Result<(),Box<dyn Error>> {
        self.verify_survivor_front(card,self.survivor.original_fb,&mut guard)
    }
    /// If the actually disappearing head itself owned a live raw-mode
    /// trial, retain the original advertised full timing rather than
    /// the detached temporary mode for a later reconnect. Both the
    /// candidate and predecessor owned pair must be unbound now.
    pub(crate) fn retain_original_resolution_for_reconnect(
        &mut self,card:&DrmDeviceFd,prepared:&crate::PreparedInstalledResolution,
        retained:&[(connector::Handle,[framebuffer::Handle;2])],
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<[framebuffer::Handle;2],Box<dyn Error>> {
        let id=u32::from(self.removed.connector);
        let crtc=u32::from(self.removed.crtc);
        let original=prepared.acquired.iter().find(|mode|mode.connector==id && mode.crtc==crtc)
            .ok_or("withdrawn resolution lost original acquired raw mode")?;
        let candidate=prepared.proposed.iter().find(|mode|mode.connector==id && mode.crtc==crtc)
            .ok_or("withdrawn resolution lost actual qualified raw candidate")?;
        if prepared.connector!=id || original.timing!=prepared.original || candidate.timing!=prepared.candidate ||
            candidate.timing!=(self.removed_timing.mode,self.removed_timing.position) ||
            prepared.acquired.len()!=2 || prepared.proposed.len()!=2 || retained.len()!=2 ||
            original.timing==candidate.timing || original.timing.1!=(0,0) ||
            crate::outputs::exact_mode_key(&original.timing.0).is_none() {
            return Err("withdrawn resolution does not name its actual removed candidate and original mode".into());
        }
        let survivor=u32::from(self.survivor.connector);
        let survivor_crtc=u32::from(self.survivor.crtc);
        let unchanged=(self.survivor_timing.mode,self.survivor_timing.position);
        if !prepared.acquired.iter().any(|mode|mode.connector==survivor && mode.crtc==survivor_crtc && mode.timing==unchanged) ||
            !prepared.proposed.iter().any(|mode|mode.connector==survivor && mode.crtc==survivor_crtc && mode.timing==unchanged) {
            return Err("withdrawn resolution changed the actual surviving raw timing".into());
        }
        let mut pairs=retained.iter().filter(|(connector,_)|*connector==self.removed.connector);
        let old=pairs.next().ok_or("withdrawn resolution lost original retained pair")?.1;
        if pairs.next().is_some() || old[0]==old[1] ||
            old.iter().any(|fb|self.removed_owned.contains(fb) || self.survivor_owned.contains(fb)) ||
            retained.iter().find(|(connector,_)|*connector==self.survivor.connector).map(|(_,pair)|*pair)!=Some(self.survivor_owned) {
            return Err("withdrawn resolution predecessor pair has foreign ownership".into());
        }
        guard()?;
        self.verify_current(card,&mut guard)?;
        verify_installed_removed_scanout(card,self.removed,old)?;
        self.verify_current(card,&mut guard)?;
        self.returning_timing=native_output_topology::ActiveOutputTiming{
            crtc:self.removed.crtc,mode:original.timing.0,position:original.timing.1,
        };
        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_ORIGINAL_RESOLUTION_PINNED connector={id} size={}x{}",
            original.timing.0.size().0,original.timing.0.size().1);
        Ok(old)
    }

    /// After a genuine new survivor repaint, the only permitted change
    /// from this detached snapshot is that survivor's other owned FB.
    pub(crate) fn verify_survivor_front(&self,card:&impl ControlDevice,front:framebuffer::Handle,
        mut guard:impl FnMut()->Result<(),String>)->Result<(),Box<dyn Error>> {
        if !self.survivor_owned.contains(&front) || self.removed_owned.contains(&front) {
            return Err("withdrawal repaint used a framebuffer outside the original survivor pair".into());
        }
        let mut survivor=self.survivor;
        survivor.original_fb=front;
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        installed_modeset_queue_idle(card)?;
        let (live,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        native_output_topology::verify_unchanged_scanout_epoch(
            &native_output_topology::NativeOutputTopology{active:vec![survivor]},
            std::slice::from_ref(&self.survivor_timing),&live,&timings)?;
        verify_installed_removed_scanout(card,self.removed,self.removed_owned)?;
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(())
    }
}

/// Detach ONLY the one actually disconnected, still-owned orphan. The
/// caller must park all ordinary submitters/readers at the exact idle
/// front boundary before entering. The surviving CRTC is not included in
/// the write; never guess a fallback timing from a stale connector.
/// Uncertain ioctl outcomes cannot authorize buffer retirement.
#[allow(dead_code)]
pub(crate) fn detach_installed_withdrawn_scanout(
    card:&DrmDeviceFd,expected:&native_output_topology::NativeOutputTopology,
    timings:&[native_output_topology::ActiveOutputTiming<Mode>],
    pairs:&[(connector::Handle,[framebuffer::Handle;2])],
    scope:crate::native_mode_preview::ModePreviewEpoch,generation:u64,
    uncertain:&std::sync::atomic::AtomicBool,mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledWithdrawalReceipt,Box<dyn Error>> {
    use std::sync::atomic::Ordering;
    if scope.presentation.normal_generation().is_none() || scope.routing_revision==0 || generation==0 ||
        uncertain.load(Ordering::Acquire) || !installed_withdrawal_owned_pairs(expected,pairs) {
        return Err("withdrawal lacks its original idle owned two-head cohort".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let read=||->Result<_,Box<dyn Error>>{
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,live_timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        let survivor=live.single_active()?;
        let removed=*expected.active.iter().find(|route|route.connector!=survivor.connector)
            .ok_or("withdrawal lost named original connector")?;
        native_output_topology::verify_single_preview_survivor(expected,timings,removed.connector,&live,&live_timings)?;
        let survivor_timing=*live_timings.first().ok_or("withdrawal lost surviving timing")?;
        let removed_timing=timings.iter().find(|timing|timing.crtc==removed.crtc)
            .ok_or("withdrawal lost old timing")?;
        if read_orientation(card,survivor)?!=crate::native_mode_preview::OutputOrientation::Normal {
            return Err("withdrawal requires the verified original primary plane".into());
        }
        let (_,removed_pair)=pairs.iter().find(|(connector,_)|*connector==removed.connector)
            .ok_or("withdrawal lost removed owned swapchain")?;
        let descriptor=card.get_connector(removed.connector,false)?;
        if descriptor.state()!=connector::State::Disconnected ||
            descriptor.current_encoder().is_some_and(|encoder|encoder!=removed.original_encoder) {
            return Err("withdrawn connector is still connected or has a foreign route".into());
        }
        let crtc=card.get_crtc(removed.crtc)?;
        let id=u64::from(u32::from(removed.crtc));
        let binding=get_property(card,removed.connector,b"CRTC_ID")?.1;
        let active=get_property(card,removed.crtc,b"ACTIVE")?.1;
        let mode=get_property(card,removed.crtc,b"MODE_ID")?.1;
        let planes=card.plane_handles()?;
        if planes.is_empty() || planes.len()>MAX_PLANES {return Err("unknown withdrawal plane inventory".into());}
        let mut attached=None;
        for plane in planes {
            let state=card.get_plane(plane)?;
            let bound=get_property(card,plane,b"CRTC_ID")?.1;
            let raw=get_property(card,plane,b"FB_ID")?.1;
            let legacy=state.framebuffer();
            if raw!=legacy.map(|fb|u64::from(u32::from(fb))).unwrap_or(0) {
                return Err("withdrawal observed inconsistent plane framebuffer property".into());
            }
            if bound==id || state.crtc()==Some(removed.crtc) ||
                legacy.is_some_and(|fb|removed_pair.contains(&fb)) {
                if bound!=id || state.crtc()!=Some(removed.crtc) ||
                    legacy!=Some(removed.original_fb) ||
                    get_property(card,plane,b"type")?.1!=PlaneType::Primary as u64 ||
                    attached.replace(plane).is_some() {
                    return Err("withdrawal would disturb a foreign or inconsistent plane".into());
                }
            }
        }
        let retained=if binding==0 && active==0 && mode==0 && crtc.mode().is_none() &&
            crtc.framebuffer().is_none() && attached.is_none() {
            false
        } else if binding==id && active==1 && mode!=0 && crtc.mode()==Some(removed_timing.mode) &&
            crtc.position()==removed_timing.position && crtc.framebuffer()==Some(removed.original_fb) &&
            attached.is_some() {
            true
        } else {
            return Err("withdrawal CRTC is neither detached nor exact retained ownership".into());
        };
        Ok((survivor,removed,survivor_timing,*removed_pair,retained,attached))
    };
    let first=read()?;
    guard()?;
    if read()?!=first {return Err("withdrawal inventory changed during independent readback".into());}
    let (survivor,removed,survivor_timing,removed_owned,retained,plane)=first;
    if retained {
        let plane=plane.ok_or("withdrawal omitted orphan primary plane")?;
        let request=||->Result<AtomicModeReq,Box<dyn Error>>{
            let mut detach=AtomicModeReq::new();
            for (object,property) in [
                (removed.connector.into(),get_property(card,removed.connector,b"CRTC_ID")?.0),
                (removed.crtc.into(),get_property(card,removed.crtc,b"ACTIVE")?.0),
                (removed.crtc.into(),get_property(card,removed.crtc,b"MODE_ID")?.0),
                (plane.into(),get_property(card,plane,b"CRTC_ID")?.0),
                (plane.into(),get_property(card,plane,b"FB_ID")?.0),
            ] {detach.add_raw_property(object,property,0);}
            Ok(detach)
        };
        let test=request()?;
        guard()?;
        if read()?!=first {return Err("withdrawal changed before TEST_ONLY".into());}
        card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,test)?;
        guard()?;
        if read()?!=first {return Err("withdrawal TEST_ONLY changed the original survivor".into());}
        installed_modeset_queue_idle(card)?;
        let detach=request()?;
        guard()?;
        if read()?!=first {return Err("withdrawal changed before real detach".into());}
        uncertain.store(true,Ordering::Release);
        card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,detach)?;
        guard()?;
        let after=read()?;
        if after!=(survivor,removed,survivor_timing,removed_owned,false,None) || read()?!=after {
            return Err("actual withdrawal detach failed complete survivor proof".into());
        }
    }
    let survivor_owned=pairs.iter().find(|(connector,_)|*connector==survivor.connector)
        .ok_or("withdrawal lost surviving pair")?.1;
    let removed_timing=*timings.iter().find(|timing|timing.crtc==removed.crtc)
        .ok_or("withdrawal omitted immutable departed timing")?;
    let receipt=InstalledWithdrawalReceipt{scope,generation,survivor,removed,survivor_timing,
        removed_timing,returning_timing:removed_timing,removed_owned,survivor_owned,detached_by_worker:retained};
    receipt.verify_current(card,&mut guard)?;
    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_DETACHED generation={generation} survivor={} removed={} written={retained}",
        u32::from(survivor.connector),u32::from(removed.connector));
    Ok(receipt)
}

/// When the disappearing connector is not the selected one, an active
/// raw-resolution trial on the survivor must be restored, never silently
/// confirmed. The detached orphan stays detached; use the original
/// retained selected-head pair and exact advertised original timing.
#[derive(Clone)]
#[allow(dead_code)]
pub(crate) struct InstalledWithdrawalRawRestore {
    pub(crate) detached:InstalledWithdrawalReceipt,
    pub(crate) restored:InstalledWithdrawalReceipt,
    pub(crate) actual_modeset_sequence:u32,
    pub(crate) retired_candidate:[framebuffer::Handle;2],
}
impl InstalledWithdrawalRawRestore {
    pub(crate) fn verify_survivor_front(&self,card:&impl ControlDevice,front:framebuffer::Handle,
        mut guard:impl FnMut()->Result<(),String>)->Result<(),Box<dyn Error>> {
        self.restored.verify_survivor_front(card,front,&mut guard)?;
        verify_installed_removed_scanout(card,self.detached.removed,self.retired_candidate)?;
        self.restored.verify_survivor_front(card,front,&mut guard)?;
        Ok(())
    }
}

#[allow(dead_code)]
pub(crate) fn restore_installed_withdrawn_survivor_resolution(
    card:&DrmDeviceFd,detached:&InstalledWithdrawalReceipt,prepared:&crate::PreparedInstalledResolution,
    retained:&[(connector::Handle,[framebuffer::Handle;2])],
    uncertain:&std::sync::atomic::AtomicBool,
    mut paint_initial:impl FnMut(framebuffer::Handle)->Result<(),String>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledWithdrawalRawRestore,Box<dyn Error>> {
    use std::sync::atomic::Ordering;
    let active=detached.survivor;
    let id=u32::from(active.connector);
    let crtc=u32::from(active.crtc);
    let original=prepared.acquired.iter().find(|mode|mode.connector==id && mode.crtc==crtc)
        .ok_or("withdrawal rollback lost original selected surviving raw timing")?;
    let candidate=prepared.proposed.iter().find(|mode|mode.connector==id && mode.crtc==crtc)
        .ok_or("withdrawal rollback lost actual surviving candidate timing")?;
    if prepared.connector!=id || original.timing!=prepared.original || candidate.timing!=prepared.candidate ||
        candidate.timing!=(detached.survivor_timing.mode,detached.survivor_timing.position) ||
        original.timing.0.size()==candidate.timing.0.size() ||
        original.timing.1!=(0,0) || candidate.timing.1!=(0,0) ||
        original.orientation!=candidate.orientation ||
        prepared.acquired.len()!=2 || prepared.proposed.len()!=2 || retained.len()!=2 {
        return Err("withdrawal survivor raw rollback is not its exact original active resolution trial".into());
    }
    let removed=u32::from(detached.removed.connector);
    let removed_crtc=u32::from(detached.removed.crtc);
    let removed_raw=(detached.removed_timing.mode,detached.removed_timing.position);
    if !prepared.acquired.iter().any(|mode|mode.connector==removed && mode.crtc==removed_crtc && mode.timing==removed_raw) ||
        !prepared.proposed.iter().any(|mode|mode.connector==removed && mode.crtc==removed_crtc && mode.timing==removed_raw) {
        return Err("withdrawal survivor raw rollback lost exact unchanged disappeared connector".into());
    }
    let mut matching=retained.iter().filter(|(connector,_)|*connector==active.connector);
    let old_pair=matching.next().ok_or("withdrawal raw rollback lost original retained pair")?.1;
    if matching.next().is_some() || old_pair[0]==old_pair[1] ||
        old_pair.iter().any(|fb|detached.survivor_owned.contains(fb) || detached.removed_owned.contains(fb)) ||
        retained.iter().find(|(connector,_)|*connector==detached.removed.connector).map(|(_,pair)|*pair)!=Some(detached.removed_owned) {
        return Err("withdrawal survivor rollback would borrow a detached or candidate pair".into());
    }
    let old_mode=original.timing.0;
    let (w,h)=(u32::from(old_mode.size().0),u32::from(old_mode.size().1));
    for fb in old_pair {
        if card.get_framebuffer(fb)?.size()!=(w,h) {return Err("withdrawal rollback old pair has wrong original mode extent".into());}
    }
    let verify_candidate=|guard:&mut dyn FnMut()->Result<(),String>|->Result<(),Box<dyn Error>>{
        detached.verify_current(card,&mut *guard)?;
        verify_installed_removed_scanout(card,detached.removed,old_pair)?;
        let info=card.get_connector(active.connector,false)?;
        if info.state()!=connector::State::Connected || info.current_encoder()!=Some(active.original_encoder) {
            return Err("withdrawal raw rollback lost surviving connector identity".into());
        }
        for mode in [old_mode,candidate.timing.0] {
            let key=crate::outputs::exact_mode_key(&mode).ok_or("withdrawal rollback invalid exact mode key")?;
            let mut offered=info.modes().iter().filter(|item|crate::outputs::exact_mode_key(item)==Some(key));
            if offered.next()!=Some(&mode) || offered.any(|item|item!=&mode) {
                return Err("withdrawal rollback original raw mode no longer uniquely advertised".into());
            }
        }
        if read_orientation(card,active)?!=crate::native_mode_preview::OutputOrientation::Normal {
            return Err("withdrawal raw rollback needs exact unrotated physical primary plane".into());
        }
        Ok(())
    };
    verify_candidate(&mut guard)?;
    paint_initial(old_pair[0])?;
    verify_candidate(&mut guard)?;
    let target=[ActiveTarget{route:active,owned_framebuffer:old_pair[0]}];
    let desired=[(active.connector,old_mode)];
    test_proposed_modes(card,&target,&desired,&mut guard)?;
    verify_candidate(&mut guard)?;
    uncertain.store(true,Ordering::Release);
    // Actual single-CRTC modeset event; the removed route is absent
    // from every atomic target. No new or guessed route is acquired.
    let events=apply_qemu_modes(card,&target,&desired,&mut guard)?;
    let [(event_crtc,sequence)]=events.as_slice() else {
        return Err("withdrawal raw rollback did not return sole actual surviving CRTC event".into());
    };
    if *event_crtc!=active.crtc {
        return Err("withdrawal raw rollback returned an unrelated modeset event".into());
    }
    guard()?;
    installed_modeset_queue_idle(card)?;
    let mut restored=detached.clone();
    restored.survivor.original_fb=old_pair[0];
    (restored.survivor.width,restored.survivor.height)=old_mode.size();
    restored.survivor_timing=native_output_topology::ActiveOutputTiming{
        crtc:active.crtc,mode:old_mode,position:original.timing.1};
    restored.survivor_owned=old_pair;
    let result=InstalledWithdrawalRawRestore{detached:detached.clone(),restored,
        actual_modeset_sequence:*sequence,retired_candidate:detached.survivor_owned};
    result.verify_survivor_front(card,old_pair[0],&mut guard)?;
    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_RAW_RESTORE_KMS generation={} connector={} crtc={} sequence={}",
        detached.generation,id,crtc,sequence);
    // A real mode event does not settle the new routing, fresh repaint,
    // shell configure or bridge publication. Keep uncertainty armed.
    Ok(result)
}

/// Same-card reconnect plan for the exact originally withdrawn connector.
/// The survivor remains in the same actual raw mode, CRTC and owned
/// front. Initial scope restores the originally advertised timing and
/// original now-unused encoder/CRTC only; never guesses a foreign route.
#[allow(dead_code)]
#[derive(Clone,Debug,PartialEq,Eq)]
pub(crate) struct InstalledReconnectPlan {
    pub(crate) scope:crate::native_mode_preview::ModePreviewEpoch,
    pub(crate) survivor:ActiveOutputRoute,
    pub(crate) survivor_timing:native_output_topology::ActiveOutputTiming<Mode>,
    pub(crate) returning:ActiveOutputRoute,
    pub(crate) timing:native_output_topology::ActiveOutputTiming<Mode>,
    pub(crate) plane:drm::control::plane::Handle,
    old_pairs:[[framebuffer::Handle;2];2],
}
fn installed_reconnect_pair_distinct(old:[[framebuffer::Handle;2];2],new:[framebuffer::Handle;2])->bool {
    new[0]!=new[1] && new.iter().all(|fb|old.iter().all(|pair|!pair.contains(fb)))
}
#[cfg(test)]
#[test]
fn installed_scale_plan_reconnect_uses_fresh_distinct_pair_not_predecessor_buffers() {
    let fb=|id|drm::control::from_u32::<framebuffer::Handle>(id).unwrap();
    let old=[[fb(1),fb(2)],[fb(3),fb(4)]];
    assert!(installed_reconnect_pair_distinct(old,[fb(5),fb(6)]));
    for pair in [[fb(5),fb(5)],[fb(2),fb(5)],[fb(5),fb(4)]] {
        assert!(!installed_reconnect_pair_distinct(old,pair));
    }
}

#[allow(dead_code)]
pub(crate) fn prepare_installed_reconnect(
    card:&DrmDeviceFd,withdrawn:&InstalledWithdrawalReceipt,
    survivor_front:framebuffer::Handle,scope:crate::native_mode_preview::ModePreviewEpoch,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledReconnectPlan,Box<dyn Error>> {
    if scope.presentation.normal_generation().is_none() ||
        scope.presentation==withdrawn.scope.presentation || scope.routing_revision==0 ||
        scope.routing_revision==withdrawn.scope.routing_revision ||
        !withdrawn.survivor_owned.contains(&survivor_front) ||
        withdrawn.removed_owned.contains(&survivor_front) {
        return Err("reconnect lacks the verified successor survivor acquisition".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let mut survivor=withdrawn.survivor;survivor.original_fb=survivor_front;
    let mut returning=withdrawn.removed;
    let timing=withdrawn.returning_timing;
    (returning.width,returning.height)=timing.mode.size();
    if timing.crtc!=returning.crtc || timing.position!=(0,0) ||
        timing.mode.size()!=(returning.width,returning.height) {
        return Err("reconnect original raw viewport cannot fit one new dedicated owned pair".into());
    }
    let inspect=||->Result<drm::control::plane::Handle,Box<dyn Error>>{
        let (live,modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        native_output_topology::verify_unchanged_scanout_epoch(
            &native_output_topology::NativeOutputTopology{active:vec![survivor]},
            std::slice::from_ref(&withdrawn.survivor_timing),&live,&modes)?;
        let resources=card.resource_handles()?;
        if !resources.connectors().contains(&returning.connector) ||
            !resources.crtcs().contains(&returning.crtc) ||
            !resources.encoders().contains(&returning.original_encoder) {
            return Err("reconnect original kernel object no longer exists".into());
        }
        let connector=card.get_connector(returning.connector,false)?;
        if connector.state()!=connector::State::Connected || connector.current_encoder().is_some() ||
            !connector.encoders().contains(&returning.original_encoder) ||
            !connector.modes().iter().any(|mode|*mode==timing.mode) ||
            crate::outputs::exact_mode_key(&timing.mode).is_none() {
            return Err("reconnect does not advertise the original exact unused connector and timing".into());
        }
        let encoder=card.get_encoder(returning.original_encoder)?;
        if encoder.crtc().is_some() || !resources.filter_crtcs(encoder.possible_crtcs()).contains(&returning.crtc) {
            return Err("reconnect original encoder has foreign CRTC ownership".into());
        }
        let crtc=card.get_crtc(returning.crtc)?;
        if crtc.mode().is_some() || crtc.framebuffer().is_some() ||
            get_property(card,returning.connector,b"CRTC_ID")?.1!=0 ||
            get_property(card,returning.crtc,b"ACTIVE")?.1!=0 ||
            get_property(card,returning.crtc,b"MODE_ID")?.1!=0 {
            return Err("reconnect original CRTC is not fully detached".into());
        }
        for &id in resources.connectors() {
            let item=card.get_connector(id,false)?;
            if id==returning.connector || id==survivor.connector {
                if item.state()!=connector::State::Connected {return Err("reconnect connection changed".into());}
            } else if item.state()!=connector::State::Disconnected {
                return Err("reconnect observed unexpected other connector".into());
            }
        }
        let planes=card.plane_handles()?;
        if planes.is_empty() || planes.len()>MAX_PLANES {return Err("reconnect plane inventory invalid".into());}
        let mut selected=None;
        for plane in planes {
            let state=card.get_plane(plane)?;
            let raw=get_property(card,plane,b"FB_ID")?.1;
            let bound=get_property(card,plane,b"CRTC_ID")?.1;
            if raw!=state.framebuffer().map(|fb|u64::from(u32::from(fb))).unwrap_or(0) ||
                state.crtc()==Some(returning.crtc) ||
                bound==u64::from(u32::from(returning.crtc)) ||
                state.framebuffer().is_some_and(|fb|withdrawn.removed_owned.contains(&fb)) {
                return Err("reconnect found inconsistent or predecessor-bound plane".into());
            }
            if state.crtc().is_none() && state.framebuffer().is_none() && bound==0 && raw==0 &&
                resources.filter_crtcs(state.possible_crtcs()).contains(&returning.crtc) &&
                get_property(card,plane,b"type")?.1==PlaneType::Primary as u64 {
                if find_property(card,plane,b"rotation")?.is_some_and(|(_,r)|r!=1) ||
                    selected.replace(plane).is_some() {
                    return Err("reconnect requires one unrotated original-compatible primary plane".into());
                }
            }
        }
        selected.ok_or_else(||"reconnect has no free compatible primary plane".into())
    };
    let plane=inspect()?;
    guard()?;
    if inspect()?!=plane {return Err("reconnect inventory changed across complete readbacks".into());}
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    Ok(InstalledReconnectPlan{scope,survivor,survivor_timing:withdrawn.survivor_timing,
        returning,timing,plane,old_pairs:[withdrawn.survivor_owned,withdrawn.removed_owned]})
}

/// Actual atomic attach and independent readback. A synchronous commit
/// is not a new presentation permit: a newly bound dispatcher must
/// still perform full retained-scene repaints and bridge publication.
#[allow(dead_code)]
#[derive(Clone)]
pub(crate) struct InstalledReconnectReceipt {
    pub(crate) plan:InstalledReconnectPlan,
    pub(crate) new_pair:[framebuffer::Handle;2],
    pub(crate) routes:native_output_topology::NativeOutputTopology,
    pub(crate) timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
}
impl InstalledReconnectReceipt {
    /// Independent actual readback permits only the new returning pair
    /// and the original surviving pair, with unchanged full raw modes.
    /// No old detached pair may still appear on any plane.
    pub(crate) fn verify_repaint_fronts(
        &self,card:&impl ControlDevice,
        fronts:&[(connector::Handle,framebuffer::Handle)],
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),Box<dyn Error>> {
        if fronts.len()!=2 {return Err("reconnect proof lacks both owned fronts".into());}
        let mut expected=self.routes.clone();
        let mut seen=BTreeSet::new();
        for route in &mut expected.active {
            let pair=if route.connector==self.plan.survivor.connector {
                self.plan.old_pairs[0]
            } else if route.connector==self.plan.returning.connector {
                self.new_pair
            } else {return Err("reconnect proof contains a foreign connector".into());};
            let mut matching=fronts.iter().filter(|(id,_)|*id==route.connector);
            let (_,front)=matching.next().ok_or("reconnect proof lacks original connector's front")?;
            if matching.next().is_some() || !pair.contains(front) ||
                self.plan.old_pairs[1].contains(front) || !seen.insert(u32::from(*front)) {
                return Err("reconnect proof borrowed or aliased an old buffer".into());
            }
            route.original_fb=*front;
        }
        let returning=expected.active.iter().find(|r|r.connector==self.plan.returning.connector)
            .ok_or("reconnect proof lost the returning route")?;
        let verify=||->Result<(),Box<dyn Error>>{
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            installed_modeset_queue_idle(card)?;
            let (mut current,mut timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
            current.active.sort_unstable_by_key(|r|u32::from(r.connector));
            timings.sort_unstable_by_key(|t|u32::from(t.crtc));
            native_output_topology::verify_unchanged_scanout_epoch(&expected,&self.timings,&current,&timings)?;
            let plane=card.get_plane(self.plan.plane)?;
            if plane.crtc()!=Some(returning.crtc) || plane.framebuffer()!=Some(returning.original_fb) ||
                read_orientation(card,*returning)?!=crate::native_mode_preview::OutputOrientation::Normal {
                return Err("reconnect proof lost returning owned primary plane".into());
            }
            let (w,h)=(u64::from(returning.width),u64::from(returning.height));
            for (name,value) in [
                (b"SRC_X".as_slice(),0),(b"SRC_Y".as_slice(),0),
                (b"SRC_W".as_slice(),w<<16),(b"SRC_H".as_slice(),h<<16),
                (b"CRTC_X".as_slice(),0),(b"CRTC_Y".as_slice(),0),
                (b"CRTC_W".as_slice(),w),(b"CRTC_H".as_slice(),h),
            ] {
                if get_property(card,self.plan.plane,name)?.1!=value {
                    return Err("reconnected plane no longer matches exact raw viewport".into());
                }
            }
            let survivor=expected.active.iter().find(|r|r.connector==self.plan.survivor.connector)
                .ok_or("reconnect proof lost the original survivor")?;
            if read_orientation(card,*survivor)?!=crate::native_mode_preview::OutputOrientation::Normal {
                return Err("reconnect changed surviving hardware-plane rotation".into());
            }
            let planes=card.plane_handles()?;
            if planes.is_empty() || planes.len()>MAX_PLANES {return Err("reconnect proof invalid plane inventory".into());}
            for plane in planes {
                let state=card.get_plane(plane)?;
                let raw=get_property(card,plane,b"FB_ID")?.1;
                if raw!=state.framebuffer().map(|fb|u64::from(u32::from(fb))).unwrap_or(0) ||
                    self.plan.old_pairs[1].iter().any(|fb|raw==u64::from(u32::from(*fb))) {
                    return Err("reconnect has a still-bound predecessor buffer".into());
                }
            }
            Ok(())
        };
        guard()?;
        verify()?;
        guard()?;
        verify()?;
        guard()?;
        Ok(())
    }

    pub(crate) fn survivor_owned(&self)->[framebuffer::Handle;2] {self.plan.old_pairs[0]}
}

#[allow(dead_code)]
pub(crate) fn activate_installed_reconnect(
    card:&DrmDeviceFd,withdrawn:&InstalledWithdrawalReceipt,plan:&InstalledReconnectPlan,
    pair:[framebuffer::Handle;2],uncertain:&std::sync::atomic::AtomicBool,
    mut paint_initial:impl FnMut(framebuffer::Handle)->Result<(),String>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<InstalledReconnectReceipt,Box<dyn Error>> {
    use std::sync::atomic::Ordering;
    if uncertain.load(Ordering::Acquire) || !installed_reconnect_pair_distinct(plan.old_pairs,pair) {
        return Err("reconnect requires fresh isolated driver-owned swapchain".into());
    }
    let (w,h)=(u32::from(plan.returning.width),u32::from(plan.returning.height));
    for fb in pair {
        if card.get_framebuffer(fb)?.size()!=(w,h) {
            return Err("reconnect actual new framebuffer size does not match exact raw timing".into());
        }
    }
    let check=|guard:&mut dyn FnMut()->Result<(),String>|->Result<(),Box<dyn Error>> {
        let actual=prepare_installed_reconnect(card,withdrawn,plan.survivor.original_fb,plan.scope,guard)?;
        if actual!=*plan {return Err("reconnect lost exact independently prepared cohort".into());}
        for plane in card.plane_handles()? {
            let state=card.get_plane(plane)?;
            let raw=get_property(card,plane,b"FB_ID")?.1;
            if raw!=state.framebuffer().map(|fb|u64::from(u32::from(fb))).unwrap_or(0) ||
                state.framebuffer().is_some_and(|fb|pair.contains(&fb)) ||
                pair.iter().any(|fb|raw==u64::from(u32::from(*fb))) {
                return Err("reconnect fresh pair already belongs to a hardware plane".into());
            }
        }
        Ok(())
    };
    check(&mut guard)?;
    paint_initial(pair[0])?;
    check(&mut guard)?;
    let mut blobs=TrialModeBlobs{card,ids:Vec::new()};
    let blob=blobs.create(&plan.timing.mode)?;
    let mut request=AtomicModeReq::new();
    for (object,property,value) in [
        (plan.returning.connector.into(),get_property(card,plan.returning.connector,b"CRTC_ID")?.0,u64::from(u32::from(plan.returning.crtc))),
        (plan.returning.crtc.into(),get_property(card,plan.returning.crtc,b"ACTIVE")?.0,1),
        (plan.returning.crtc.into(),get_property(card,plan.returning.crtc,b"MODE_ID")?.0,blob),
        (plan.plane.into(),get_property(card,plan.plane,b"CRTC_ID")?.0,u64::from(u32::from(plan.returning.crtc))),
        (plan.plane.into(),get_property(card,plan.plane,b"FB_ID")?.0,u64::from(u32::from(pair[0]))),
    ] {request.add_raw_property(object,property,value);}
    let geometry=[
        (b"SRC_X".as_slice(),0),(b"SRC_Y".as_slice(),0),
        (b"SRC_W".as_slice(),u64::from(w)<<16),(b"SRC_H".as_slice(),u64::from(h)<<16),
        (b"CRTC_X".as_slice(),0),(b"CRTC_Y".as_slice(),0),
        (b"CRTC_W".as_slice(),u64::from(w)),(b"CRTC_H".as_slice(),u64::from(h)),
    ];
    for (name,value) in geometry {request.add_raw_property(plan.plane.into(),get_property(card,plan.plane,name)?.0,value);}
    check(&mut guard)?;
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,request.clone())?;
    check(&mut guard)?;
    uncertain.store(true,Ordering::Release);
    card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,request)?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    installed_modeset_queue_idle(card)?;
    let mut returning=plan.returning;returning.original_fb=pair[0];
    let mut expected=native_output_topology::NativeOutputTopology{active:vec![plan.survivor,returning]};
    let mut expected_timings=vec![plan.survivor_timing,plan.timing];
    expected.active.sort_unstable_by_key(|r|u32::from(r.connector));
    expected_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    let verify=||->Result<(),Box<dyn Error>> {
        let (mut current,mut timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        current.active.sort_unstable_by_key(|r|u32::from(r.connector));
        timings.sort_unstable_by_key(|t|u32::from(t.crtc));
        native_output_topology::verify_unchanged_scanout_epoch(&expected,&expected_timings,&current,&timings)?;
        let plane=card.get_plane(plan.plane)?;
        if plane.crtc()!=Some(returning.crtc) || plane.framebuffer()!=Some(pair[0]) ||
            get_property(card,returning.connector,b"CRTC_ID")?.1!=u64::from(u32::from(returning.crtc)) ||
            get_property(card,returning.crtc,b"ACTIVE")?.1!=1 {
            return Err("reconnect actual atomic route does not match prepared owned new front".into());
        }
        for (name,value) in geometry {
            if get_property(card,plan.plane,name)?.1!=value {
                return Err("reconnect actual plane geometry differs from prepared raw extent".into());
            }
        }
        Ok(())
    };
    verify()?;
    guard()?;
    verify()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    blobs.close()?;
    println!("MELANIA_NATIVE_INSTALLED_RECONNECT_ATOMIC_READBACK survivor={} returning={}",
        u32::from(plan.survivor.connector),u32::from(returning.connector));
    // Keep uncertainty until genuine new-route repaint and independent
    // bridge verification. A successful ioctl alone cannot authorize ACK.
    Ok(InstalledReconnectReceipt{plan:plan.clone(),new_pair:pair,routes:expected,timings:expected_timings})
}

/// Complete snapshot of one atomic presentation. Construction is local to
/// the KMS worker, after both routed page-flips and exact kernel readback.
/// The event records are paired by physical CRTC, never vector order.
pub(crate) struct LiveModeCohort {
    heads: Vec<(crate::native_mode_preview::ModeReadback<Mode>, u32)>,
}

fn event_sequence<C:Eq+Copy>(events:&[(C,u32)],crtc:C)->Option<u32> {
    let mut matched=events.iter().filter(|(id,_)|*id==crtc);
    let seq=matched.next()?.1;
    matched.next().is_none().then_some(seq)
}

impl LiveModeCohort {
    fn from_readback(card:&DrmDeviceFd,expected:&[ActiveTarget],modes:&[(connector::Handle,Mode)],
        events:&[(crtc::Handle,u32)])->Result<Self,Box<dyn Error>> {
        use crate::native_mode_preview::{ModeReadback,OutputOrientation};
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        if expected.len()!=2 || live.active.len()!=expected.len() ||
            timings.len()!=expected.len() || events.len()!=expected.len() || modes.len()!=expected.len() {
            return Err("atomic mode notice requires one verified event and timing per active head".into());
        }
        let mut heads=Vec::with_capacity(expected.len());
        for target in expected {
            let old=target.route;
            let route=*live.active.iter().find(|head|head.connector==old.connector && head.crtc==old.crtc &&
                head.original_encoder==old.original_encoder && head.original_fb==target.owned_framebuffer)
                .ok_or("atomic mode notice lost its connector, encoder, CRTC or front")?;
            let timing=timings.iter().find(|t|t.crtc==route.crtc && t.position==(0,0))
                .ok_or("atomic mode notice lacks a zero-offset CRTC readback")?.mode;
            let orientation=read_orientation(card,route)?;
            if !modes.iter().any(|(connector,mode)|*connector==route.connector && *mode==timing) ||
                timing.size()!=(route.width,route.height) || orientation!=OutputOrientation::Normal {
                return Err("atomic mode notice disagrees with exact timing or orientation".into());
            }
            let sequence=event_sequence(events,route.crtc).ok_or("atomic mode notice event missing or duplicated")?;
            let readback=ModeReadback{route:[u32::from(route.connector),u32::from(route.crtc),
                u32::from(route.original_encoder)],timing,framebuffer:u32::from(route.original_fb),orientation};
            heads.push((readback,sequence));
        }
        Ok(Self{heads})
    }

    /// Check renderer geometry with exact catalog labels, not just sizes.
    /// No Wayland state is published here; a bridge consumer must also
    /// fence the seat epoch and stage the corresponding input viewport.
    pub(crate) fn verify_layout(&self,layout:&crate::output_scale::ScaledDesktopLayout,
        labels:&[(u32,crate::outputs::ExactModeKey)])->Result<(),&'static str> {
        let keys=self.heads.iter().map(|(head,_)|
            crate::outputs::exact_mode_key(&head.timing).map(|key|(head.route[0],key))
                .ok_or("invalid receipt timing label")).collect::<Result<Vec<_>,_>>()?;
        verify_projected_timing_labels(&keys,layout,labels)
    }
}

/// A confirmed software transform does not transpose the mode returned
/// by GETCRTC. Compare raw sizes and clocks; never use the upright image
/// extent (portrait) as a framebuffer or as an advertised KMS mode.
fn verify_projected_timing_labels(
    keys:&[(u32,crate::outputs::ExactModeKey)],
    layout:&crate::output_scale::ScaledDesktopLayout,
    labels:&[(u32,crate::outputs::ExactModeKey)],
)->Result<(),&'static str> {
    if keys.len()!=layout.projections().len() || keys.len()!=labels.len() {
        return Err("mode receipt/layout head count differs");
    }
    for mapping in layout.projections() {
        let out=mapping.native_head();
        let mut kernel=keys.iter().filter(|(id,_)|*id==out.id);
        let key=kernel.next().ok_or("staged output has no connector receipt")?.1;
        let mut matching=labels.iter().filter(|(id,_)|*id==out.id);
        if kernel.next().is_some() ||
            matching.next().map(|(_,label)|*label)!=Some(key) || matching.next().is_some() ||
            (out.physical_width,out.physical_height)!=(u32::from(key.width),u32::from(key.height)) {
            return Err("mode receipt does not match staged raw scanout and exact clock");
        }
    }
    Ok(())
}

#[cfg(test)]
mod live_mode_cohort_tests {
    use super::{event_sequence,verify_projected_timing_labels,LiveScanoutChange};

    #[test]
    fn portrait_notice_receipts_pin_raw_timing_not_upright_dimensions() {
        use crate::{native_mode_preview::OutputOrientation::*,outputs::ExactModeKey,
            output_scale::{ScaledDesktopLayout,ScaledOutput,ScanoutProjection,OutputScale120}};
        let left=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
        let raw=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
        let label=[(36,left),(43,raw)];
        let mut layout=ScaledDesktopLayout::default();
        let head=|id,x,key:ExactModeKey,scale|ScaledOutput{id,logical_x:x,logical_y:0,
            physical_width:u32::from(key.width),physical_height:u32::from(key.height),
            scale:OutputScale120::new(scale).unwrap()};
        let right=head(43,1280,raw,180);
        layout.reconfigure_projected(vec![
            ScanoutProjection::new(right,Degrees270).unwrap(),
            ScanoutProjection::new(head(36,0,left,120),Normal).unwrap(),
        ]).unwrap();
        assert_eq!(verify_projected_timing_labels(&[(43,raw),(36,left)],&layout,&label),Ok(()));
        assert!(verify_projected_timing_labels(&[(36,left),(36,left)],&layout,&label).is_err());
        assert!(verify_projected_timing_labels(&label,&layout,&[(36,left),(36,left)]).is_err());
        let wrong=ExactModeKey{width:768,height:1024,..raw};
        assert!(verify_projected_timing_labels(&label,&layout,&[(36,left),(43,wrong)]).is_err());
        assert!(verify_projected_timing_labels(&[(36,left),(43,wrong)],&layout,&[(36,left),(43,wrong)]).is_err());
        assert!(verify_projected_timing_labels(&label,&layout,
            &[(36,left),(43,ExactModeKey{refresh_millihz:60000,..raw})]).is_err());
    }

    #[test]
    fn unchanged_full_timing_requires_a_new_exactly_owned_painted_front() {
        let before=(1280,800,74994,120);
        let same_label_different_timing=(1280,800,74994,121);
        let timing=LiveScanoutChange::Timing;
        let half=LiveScanoutChange::SoftwareOrientation{painted_connector:43,painted_front:55};
        assert!(timing.validates(43,54,55,&before,&same_label_different_timing));
        assert!(!timing.validates(43,54,55,&before,&before));
        assert!(half.validates(43,54,55,&before,&before));
        assert!(!half.validates(43,54,55,&before,&same_label_different_timing));
        assert!(!half.validates(36,54,55,&before,&before));
        assert!(!half.validates(43,54,56,&before,&before));
        assert!(!half.validates(43,55,55,&before,&before));
        assert!(!timing.validates(43,55,55,&before,&same_label_different_timing));
    }

    #[test]
    fn connector_loss_keeps_the_resolution_and_software_rotation_policies_distinct() {
        let timing:LiveScanoutChange<u32,u32>=LiveScanoutChange::Timing;
        let half=LiveScanoutChange::SoftwareOrientation{painted_connector:43,painted_front:55};
        assert!(timing.permits_survivor_restore(43,false));
        assert!(!timing.permits_survivor_restore(43,true));
        assert!(half.permits_survivor_restore(43,true));
        assert!(!half.permits_survivor_restore(36,true));
        assert!(!half.permits_survivor_restore(43,false));
        assert!(!half.permits_survivor_restore(36,false));
    }

    #[test]
    fn exact_crtc_event_join_refuses_missing_and_duplicate_events() {
        assert_eq!(event_sequence(&[(43,3),(36,0)],36),Some(0));
        assert_eq!(event_sequence(&[(43,3),(36,0)],43),Some(3));
        assert_eq!(event_sequence(&[(43,3),(36,0)],44),None);
        assert_eq!(event_sequence(&[(36,0),(36,1)],36),None);
    }
}

#[derive(Clone,Copy)]
pub(crate) enum LiveModeRevert {
    Expired,
    Requested(std::time::Instant),
    Adopted(std::time::Instant),
}

/// Independent kernel rollback baseline. Unlike Wayland metadata this
/// owns full DRM timings, CRTC origins and FB IDs. A preview captures one
/// from the currently confirmed rendering cohort; the outer session can
/// separately pin its true console cohort without ever replacing it.
pub(crate) struct QemuPairedModeBaseline {
    connectors:Vec<connector::Handle>,
    crtcs:Vec<crtc::Handle>,
    encoders:Vec<drm::control::encoder::Handle>,
    topology:native_output_topology::NativeOutputTopology,
    timings:Vec<native_output_topology::ActiveOutputTiming<Mode>>,
}

impl QemuPairedModeBaseline {
    pub(crate) fn pin(card:&DrmDeviceFd)->Result<Self,Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let resources=card.resource_handles()?;
        let (topology,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        if topology.active.len()!=2 || timings.len()!=2 ||
            topology.active.iter().any(|route|!timings.iter().any(|timing|
                timing.crtc==route.crtc && timing.position==(0,0))) {
            return Err("isolated rollback baseline requires two paired zero-offset CRTCs".into());
        }
        let pinned=Self{connectors:resources.connectors().to_vec(),crtcs:resources.crtcs().to_vec(),
            encoders:resources.encoders().to_vec(),topology,timings};
        pinned.verify(card)?;
        Ok(pinned)
    }

    fn check_inventory(&self,card:&DrmDeviceFd)->Result<(),Box<dyn Error>> {
        let live=card.resource_handles()?;
        if live.connectors()!=self.connectors.as_slice() || live.crtcs()!=self.crtcs.as_slice() ||
            live.encoders()!=self.encoders.as_slice() {
            return Err("live roundtrip kernel resource inventory changed".into());
        }
        Ok(())
    }

    /// Reattach the pinned pair from a known worker-owned scanout.
    /// The caller must fence the dispatcher and provide exactly its
    /// active swapchain IDs; equal timings never authorize a foreign FB.
    pub(crate) fn restore_owned_cohort(
        &self,card:&DrmDeviceFd,
        owned:&[(connector::Handle,[framebuffer::Handle;2])],
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),Box<dyn Error>> {
        guard()?;
        self.check_inventory(card)?;
        let current=Self::pin(card)?;
        if owned.len()!=self.topology.active.len() {
            return Err("paired console restore lacks complete owned fronts".into());
        }
        let mut targets=Vec::new();
        let mut modes=Vec::new();
        for old in &self.topology.active {
            let front=*current.topology.active.iter().find(|route|
                route.connector==old.connector && route.crtc==old.crtc &&
                route.original_encoder==old.original_encoder)
                .ok_or("console restore would replace a foreign KMS route")?;
            if owned.iter().filter(|(id,slots)|*id==front.connector &&
                slots.contains(&front.original_fb)).count()!=1 ||
                self.topology.active.iter().any(|route|route.original_fb==front.original_fb) {
                return Err("console restore requires a live worker-owned non-console front".into());
            }
            let timing=self.timings.iter().find(|timing|timing.crtc==old.crtc)
                .ok_or("console restore lacks the original complete mode")?;
            targets.push(ActiveTarget{route:front,owned_framebuffer:old.original_fb});
            modes.push((old.connector,timing.mode));
        }
        guard()?;
        current.verify(card)?;
        let events=apply_qemu_modes(card,&targets,&modes,&mut guard)?;
        guard()?;
        self.verify(card)?;
        // Require independent real event/route/full timing joins on both heads.
        LiveModeCohort::from_readback(card,&targets,&modes,&events)?;
        guard()?;
        Ok(())
    }

    pub(crate) fn verify(&self,card:&DrmDeviceFd)->Result<(),Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        self.check_inventory(card)?;
        let (live,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        native_output_topology::verify_unchanged_scanout_epoch(&self.topology,&self.timings,&live,&timings)?;
        for route in live.active {
            if read_orientation(card,route)?!=crate::native_mode_preview::OutputOrientation::Normal {
                return Err("live roundtrip baseline has a foreign orientation".into());
            }
        }
        Ok(())
    }
}

/// A mode change must select a different full DRM timing. A software
/// half-turn must instead keep that timing bit-for-bit unchanged. In the
/// latter case a verified renderer must bind the proof to the actual new
/// framebuffer and connector before KMS can display it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum LiveScanoutChange<C, F> {
    Timing,
    SoftwareOrientation { painted_connector: C, painted_front: F },
}

impl<C: Copy + Eq, F: Copy + Eq> LiveScanoutChange<C, F> {
    fn validates<M: Eq>(
        self,
        owner: C,
        original_front: F,
        candidate_front: F,
        before: &M,
        after: &M,
    ) -> bool {
        if original_front == candidate_front {
            return false;
        }
        match self {
            Self::Timing => before != after,
            Self::SoftwareOrientation { painted_connector, painted_front } => {
                before == after && painted_connector == owner && painted_front == candidate_front
            }
        }
    }

    fn permits_survivor_restore(self, removed:C, unchanged_timing:bool)->bool {
        match self {
            Self::Timing=>!unchanged_timing,
            Self::SoftwareOrientation{painted_connector,..}=>{
                painted_connector==removed && unchanged_timing
            }
        }
    }
}

/// One exact KMS-side termination of a two-head preview. This is not
/// authority to publish Wayland state or release any candidate BO: the
/// consumer must still bind the receipt to its live seat and verify a
/// fresh surviving-head flip from the original client scene.
#[derive(Debug)]
pub(crate) struct LivePreviewWithdrawal {
    pub(crate) survivor: ActiveOutputRoute,
    pub(crate) withdrawn: ActiveOutputRoute,
    pub(crate) restored_mode: Mode,
    pub(crate) restored_vblank: u32,
}
impl std::fmt::Display for LivePreviewWithdrawal {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        let (width,height)=self.restored_mode.size();
        write!(f,"isolated preview lost connector {}; survivor {} restored to {}x{} at event {}",
            u32::from(self.withdrawn.connector),u32::from(self.survivor.connector),
            width,height,self.restored_vblank)
    }
}
impl Error for LivePreviewWithdrawal {}

/// Retire the private preview BOs only after proving none of them are
/// present on any hardware plane, including planes no longer in the
/// active connector cohort. The caller still owns these buffers and
/// the exact seat; this never performs an ioctl to change scanout.
pub(crate) fn verify_preview_candidate_retirement(
    card:&DrmDeviceFd,loss:&LivePreviewWithdrawal,candidates:&[framebuffer::Handle],
    mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let ids=candidates.iter().map(|fb|u64::from(u32::from(*fb))).collect::<BTreeSet<_>>();
    if candidates.len()!=4 || ids.len()!=candidates.len() ||
        ids.contains(&u64::from(u32::from(loss.survivor.original_fb))) {
        return Err("retiring buffers do not match the bounded preview-owned swapchain".into());
    }
    let mut snapshot=||->Result<_,Box<dyn Error>> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (topology,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        let route=topology.single_active()?;
        let gone=card.get_connector(loss.withdrawn.connector,false)?;
        let disabled=card.get_crtc(loss.withdrawn.crtc)?;
        if route.connector!=loss.survivor.connector || route.crtc!=loss.survivor.crtc ||
            route.original_encoder!=loss.survivor.original_encoder ||
            (route.width,route.height)!=loss.restored_mode.size() ||
            ids.contains(&u64::from(u32::from(route.original_fb))) ||
            !timings.iter().any(|mode|
                mode.crtc==route.crtc && mode.position==(0,0) && mode.mode==loss.restored_mode) ||
            read_orientation(card,route)?!=crate::native_mode_preview::OutputOrientation::Normal ||
            gone.state()!=connector::State::Disconnected || disabled.framebuffer().is_some() ||
            disabled.mode().is_some() {
            return Err("survivor or disconnected CRTC changed before buffer retirement".into());
        }
        let planes=card.plane_handles()?;
        if planes.is_empty() || planes.len()>MAX_PLANES {
            return Err("unknown plane inventory during preview retirement".into());
        }
        let mut fronts=Vec::new();
        for plane in planes {
            let state=card.get_plane(plane)?;
            let raw=get_property(card,plane,b"FB_ID")?.1;
            let legacy=state.framebuffer().map(|fb|u64::from(u32::from(fb))).unwrap_or(0);
            let crtc=get_property(card,plane,b"CRTC_ID")?.1;
            if raw!=legacy || ids.contains(&raw) ||
                crtc==u64::from(u32::from(loss.withdrawn.crtc)) {
                return Err("a preview candidate might still be held by a hardware plane".into());
            }
            fronts.push((u32::from(plane),crtc,raw));
        }
        fronts.sort_unstable();
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok((route,fronts))
    };
    if snapshot()?!=snapshot()? {return Err("planes changed while pinning preview buffer retirement".into());}
    Ok(())
}

/// Classify a missing route and optionally perform the tightly guarded
/// physical detach and KMS rollback. Observing absence or TEST_ONLY
/// success alone does not produce a withdrawal receipt.
fn observe_preview_connector_loss(
    card:&DrmDeviceFd,pinned:&QemuPairedModeBaseline,
    expected:&native_output_topology::NativeOutputTopology,
    timings:&[native_output_topology::ActiveOutputTiming<Mode>],
    change:LiveScanoutChange<connector::Handle,framebuffer::Handle>,
)->Result<Option<LivePreviewWithdrawal>,Box<dyn Error>> {
    use native_output_topology::{inspect_stable_active_outputs_with_timings,verify_single_preview_survivor};
    let read=||->Result<_,Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        pinned.check_inventory(card)?;
        let (live,live_timings)=inspect_stable_active_outputs_with_timings(card)?;
        let survivor=live.single_active()?;
        let gone=expected.active.iter().find(|r|r.connector!=survivor.connector)
            .ok_or("preview loss has no named connector")?;
        verify_single_preview_survivor(expected,timings,gone.connector,&live,&live_timings)?;
        let descriptor=card.get_connector(gone.connector,false)?;
        if descriptor.state()!=connector::State::Disconnected {
            return Err("unavailable preview route did not report disconnected".into());
        }
        let crtc=card.get_crtc(gone.crtc)?;
        let id=u64::from(u32::from(gone.crtc));
        let binding=get_property(card,gone.connector,b"CRTC_ID")?.1;
        let active=get_property(card,gone.crtc,b"ACTIVE")?.1;
        let mode=get_property(card,gone.crtc,b"MODE_ID")?.1;
        let planes=card.plane_handles()?;
        if planes.is_empty() || planes.len()>MAX_PLANES {
            return Err("invalid plane inventory during preview loss".into());
        }
        let mut attached=Vec::new();
        for plane in planes {
            let state=card.get_plane(plane)?;
            let bound=get_property(card,plane,b"CRTC_ID")?.1;
            let plane_front=get_property(card,plane,b"FB_ID")?.1;
            let legacy_bound=state.crtc()==Some(gone.crtc);
            let reuses_gone_front=state.framebuffer()==Some(gone.original_fb) ||
                plane_front==u64::from(u32::from(gone.original_fb));
            if bound==id || legacy_bound || reuses_gone_front {
                if bound!=id || !legacy_bound || state.framebuffer()!=Some(gone.original_fb) ||
                    plane_front!=u64::from(u32::from(gone.original_fb)) ||
                    get_property(card,plane,b"type")?.1!=PlaneType::Primary as u64 {
                    return Err("lost preview route has a foreign or inconsistent plane".into());
                }
                attached.push(plane);
            }
        }
        let expected_timing=timings.iter().find(|t|t.crtc==gone.crtc)
            .ok_or("lost preview route has no pinned timing")?;
        let retained=if binding==0 && active==0 && mode==0 && crtc.mode().is_none() &&
            crtc.framebuffer().is_none() && attached.is_empty() {
            false
        } else if binding==id && active==1 && mode!=0 && crtc.mode()==Some(expected_timing.mode) &&
            crtc.position()==expected_timing.position && crtc.framebuffer()==Some(gone.original_fb) &&
            attached.len()==1 {
            true
        } else {
            return Err("lost preview CRTC is neither detached nor exactly retained".into());
        };
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok((survivor,*gone,retained,mode,attached))
    };
    let first=read()?;
    if read()?!=first {return Err("preview loss readback changed between samples".into());}
    let (survivor,gone,retained,_,attached)=&first;
    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_READBACK survivor={} crtc={} fb={} removed={} route={}",
        u32::from(survivor.connector),u32::from(survivor.crtc),u32::from(survivor.original_fb),
        u32::from(gone.connector),if *retained {"retained"} else {"detached"});
    if !*retained {return Ok(None);}
    // Validate the rollback shape before either atomic request. A timing
    // preview has a distinct mode on the survivor. For a software half-turn
    // on the lost output, restore the pinned survivor FB at the same mode.
    let stable=pinned.topology.active.iter().find(|r|r.connector==survivor.connector &&
        r.crtc==survivor.crtc && r.original_encoder==survivor.original_encoder)
        .ok_or("no previous survivor route in the pinned preview baseline")?;
    let old=pinned.timings.iter().find(|t|t.crtc==stable.crtc)
        .ok_or("no previous survivor mode in the pinned preview baseline")?;
    let candidate_timing=timings.iter().find(|t|t.crtc==survivor.crtc)
        .ok_or("no current survivor preview timing")?;
    let verify_restore_target=||->Result<(),Box<dyn Error>> {
        if stable.original_fb==survivor.original_fb ||
            !change.permits_survivor_restore(gone.connector,old.mode==candidate_timing.mode) ||
            old.position!=(0,0) || old.mode.size()!=(stable.width,stable.height) ||
            read_orientation(card,*survivor)?!=crate::native_mode_preview::OutputOrientation::Normal ||
            !card.get_connector(stable.connector,false)?.modes().contains(&old.mode) {
            return Err("preview survivor has no authorized restorable previous front and timing".into());
        }
        Ok(())
    };
    verify_restore_target()?;
    let [plane]=attached.as_slice() else {return Err("lost head lacks its pinned primary plane".into());};
    // Prepare recovery without touching the still-visible scanout.
    // The QEMU trial covers only the proved, disconnected cohort.
    let request=||->Result<AtomicModeReq,Box<dyn Error>> {
        let mut detach=AtomicModeReq::new();
        for (object,property) in [
            (gone.connector.into(),get_property(card,gone.connector,b"CRTC_ID")?.0),
            (gone.crtc.into(),get_property(card,gone.crtc,b"ACTIVE")?.0),
            (gone.crtc.into(),get_property(card,gone.crtc,b"MODE_ID")?.0),
            ((*plane).into(),get_property(card,*plane,b"CRTC_ID")?.0),
            ((*plane).into(),get_property(card,*plane,b"FB_ID")?.0),
        ] {detach.add_raw_property(object,property,0);}
        Ok(detach)
    };
    let dry_run=request()?;
    if read()?!=first {return Err("preview loss changed before detach test".into());}
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,dry_run)?;
    if read()?!=first {return Err("preview loss changed during detach test".into());}
    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_DETACH_TEST_ONLY survivor={} fb={} removed={}",
        u32::from(survivor.connector),u32::from(survivor.original_fb),u32::from(gone.connector));
    match std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH").as_deref() {
        Err(std::env::VarError::NotPresent)=>return Ok(None),
        Ok("YES_DISPOSABLE_QEMU")
            if std::env::args_os().nth(1).is_some_and(|a|a=="--experimental-wayland-seat")=>{},
        _=>return Err("preview detach requires the guarded QEMU Wayland seat".into()),
    }
    // This diagnostic never changes the survivor mode or hands off a
    // Wayland layout. It proves solely that the orphan can be disabled
    // while the same surviving scanout is still owned by this process.
    let detach=request()?;
    if read()?!=first {return Err("preview loss changed before real detach".into());}
    card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,detach)?;
    let settled=read()?;
    if settled.0!=*survivor || settled.1!=*gone || settled.2 || settled.3!=0 ||
        !settled.4.is_empty() || get_property(card,*plane,b"CRTC_ID")?.1!=0 ||
        get_property(card,*plane,b"FB_ID")?.1!=0 || read()?!=settled {
        return Err("preview loss detach did not preserve the exact survivor".into());
    }
    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_REAL_DETACH survivor={} crtc={} fb={} removed={}",
        u32::from(survivor.connector),u32::from(survivor.crtc),u32::from(survivor.original_fb),
        u32::from(gone.connector));
    let guard_loss=||->Result<(),String> {
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|e|e.to_string())?;
        pinned.check_inventory(card).map_err(|e|e.to_string())?;
        let absent=card.get_connector(gone.connector,false).map_err(|e|e.to_string())?;
        let disabled=card.get_crtc(gone.crtc).map_err(|e|e.to_string())?;
        if absent.state()!=connector::State::Disconnected ||
            disabled.framebuffer().is_some() || disabled.mode().is_some() ||
            get_property(card,gone.connector,b"CRTC_ID").map_err(|e|e.to_string())?.1!=0 ||
            get_property(card,gone.crtc,b"ACTIVE").map_err(|e|e.to_string())?.1!=0 ||
            get_property(card,gone.crtc,b"MODE_ID").map_err(|e|e.to_string())?.1!=0 ||
            get_property(card,*plane,b"CRTC_ID").map_err(|e|e.to_string())?.1!=0 ||
            get_property(card,*plane,b"FB_ID").map_err(|e|e.to_string())?.1!=0 {
            return Err("withdrawn scanout changed during survivor rollback".into());
        }
        Ok(())
    };
    if read()?!=settled {return Err("preview survivor changed before rollback".into());}
    verify_restore_target()?;
    let vblank=apply_qemu_mode(card,ActiveTarget{route:*survivor,owned_framebuffer:stable.original_fb},
        old.mode,guard_loss)?;
    guard_loss()?;
    let (observed,observed_timings)=inspect_stable_active_outputs_with_timings(card)?;
    native_output_topology::verify_unchanged_scanout_epoch(
        &native_output_topology::NativeOutputTopology{active:vec![*stable]},
        std::slice::from_ref(old),&observed,&observed_timings)?;
    if read_orientation(card,*stable)?!=crate::native_mode_preview::OutputOrientation::Normal {
        return Err("survivor rollback changed the pinned KMS orientation".into());
    }
    guard_loss()?;
    let key=crate::outputs::exact_mode_key(&old.mode).ok_or("invalid restored timing label")?;
    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SURVIVOR_RESTORED survivor={} crtc={} fb={} removed={} size={}x{} refresh_millihz={} vblank={}",
        u32::from(stable.connector),u32::from(stable.crtc),u32::from(stable.original_fb),
        u32::from(gone.connector),key.width,key.height,key.refresh_millihz,vblank);
    Ok(Some(LivePreviewWithdrawal{
        survivor:*stable,withdrawn:*gone,restored_mode:old.mode,restored_vblank:vblank,
    }))
}

/// Run one real candidate-and-restore transaction while the isolated
/// persistent worker is between client frames. Both candidate BOs
/// already contain that worker's retained scene. A timely Keep may hand
/// those fronts to the session; a rollback restores the preceding pair.
pub(crate) fn qemu_live_scene_roundtrip(
    card:&DrmDeviceFd,targets:&[ActiveTarget],desired:&[(connector::Handle,Mode)],
    candidate_slots:&[(connector::Handle,[framebuffer::Handle;2])],
    change:LiveScanoutChange<connector::Handle,framebuffer::Handle>,
    mut guard:impl FnMut()->Result<(),String>,
    mut present_live_frames:impl FnMut(
        &mut dyn FnMut()->Result<(),String>,
        &dyn Fn(&[framebuffer::Handle],bool)->Result<(),Box<dyn Error>>,
        std::time::Instant,
        &LiveModeCohort,
    )->Result<(Vec<framebuffer::Handle>,LiveModeRevert),Box<dyn Error>>,
    mut restored:impl FnMut(&LiveModeCohort)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
    use crate::native_mode_preview::OutputOrientation;
    if targets.len()!=2 || desired.len()!=1 || candidate_slots.len()!=targets.len() {
        return Err("isolated live roundtrip requires one mode change over two scanouts".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let pinned=QemuPairedModeBaseline::pin(card)?;
    if targets.iter().any(|target|!pinned.topology.active.contains(&target.route)) {
        return Err("live roundtrip targets do not match the acquired unrotated fronts".into());
    }
    let old_modes=targets.iter().map(|target|{
        let old=pinned.timings.iter().find(|mode|mode.crtc==target.route.crtc)
            .ok_or("live roundtrip missing original CRTC mode")?;
        Ok::<_,&str>((target.route.connector,old.mode))
    }).collect::<Result<Vec<_>,_>>()?;
    // Refuse to touch KMS if rollback cannot be requested exactly too.
    // The full timing equality rejects a merely equal resolution or rate.
    for &(id,mode) in &old_modes {
        let c=card.get_connector(id,false)?;
        if c.state()!=connector::State::Connected || !c.modes().contains(&mode) {
            return Err("live roundtrip original mode is no longer exactly available".into());
        }
    }
    let (selected_connector,selected_mode)=desired[0];
    let picked=targets.iter().find(|target|target.route.connector==selected_connector)
        .ok_or("live roundtrip target is no longer acquired")?;
    let (_,before)=old_modes.iter().find(|(owner,_)|*owner==selected_connector)
        .ok_or("live roundtrip lacks the selected connector's original timing")?;
    if !change.validates(selected_connector,picked.route.original_fb,picked.owned_framebuffer,before,&selected_mode) {
        return Err("live roundtrip lacks a valid timing change or verified software rotation front".into());
    }
    let withdrawn=std::cell::RefCell::new(None);
    let restore_targets=|expected_fronts:Option<&[framebuffer::Handle]>,emergency:bool,at_frame_boundary:bool|
        ->Result<Vec<ActiveTarget>,Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        pinned.check_inventory(card)?;
        let (live,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if live.active.len()!=targets.len() {
            // Tearing down a half-read frame cannot be a safe handoff:
            // a new reader would interpret that packet's suffix as a header.
            if live.active.len()==1 && at_frame_boundary {
                if let Some(fronts)=expected_fronts.filter(|fronts|fronts.len()==targets.len()) {
                    let expected=(||->Result<_,Box<dyn Error>> {
                        let mut routes=Vec::with_capacity(targets.len());
                        let mut timings=Vec::with_capacity(targets.len());
                        for (target,&front) in targets.iter().zip(fronts) {
                            let mut route=target.route;
                            let (_,mode)=desired.iter().find(|(id,_)|*id==route.connector)
                                .or_else(||old_modes.iter().find(|(id,_)|*id==route.connector))
                                .ok_or("missing expected preview timing")?;
                            let (_,slots)=candidate_slots.iter().find(|(id,_)|*id==route.connector)
                                .ok_or("missing expected preview scanout slots")?;
                            if !slots.contains(&front) {return Err("unowned preview front evidence".into());}
                            route.original_fb=front;
                            (route.width,route.height)=mode.size();
                            routes.push(route);
                            timings.push(native_output_topology::ActiveOutputTiming{
                                crtc:route.crtc,mode:*mode,position:(0,0)});
                        }
                        Ok((native_output_topology::NativeOutputTopology{active:routes},timings))
                    })();
                    match expected.and_then(|(routes,timings)|
                        observe_preview_connector_loss(card,&pinned,&routes,&timings,change)) {
                        Ok(Some(receipt))=>{withdrawn.replace(Some(receipt));},
                        Ok(None)=>{},
                        Err(error)=>println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_UNCLASSIFIED={error}"),
                    }
                }
            }
            return Err("live roundtrip output inventory changed".into());
        }
        let mut restore=Vec::new();
        for (index,target) in targets.iter().enumerate() {
            let old=target.route;
            let expected=desired.iter().find(|(id,_)|*id==old.connector)
                .or_else(||old_modes.iter().find(|(id,_)|*id==old.connector))
                .ok_or("live roundtrip missing candidate mode")?.1;
            let (_,slots)=candidate_slots.iter().find(|(id,_)|*id==old.connector)
                .ok_or("live roundtrip missing connector swapchain")?;
            let allowed_front=|front|{
                let owned=front==target.owned_framebuffer || slots.contains(&front);
                owned && if emergency {true}
                else if let Some(expected)=expected_fronts {expected.get(index)==Some(&front)}
                else {front==target.owned_framebuffer}
            };
            let bound=live.active.iter().find(|head|head.connector==old.connector &&
                head.crtc==old.crtc && head.original_encoder==old.original_encoder &&
                allowed_front(head.original_fb) &&
                (head.width,head.height)==expected.size())
                .ok_or("live roundtrip will not restore over a foreign scanout")?;
            if !timings.iter().any(|mode|
                mode.crtc==bound.crtc && mode.position==(0,0) && mode.mode==expected) ||
                read_orientation(card,*bound)?!=OutputOrientation::Normal {
                return Err("live roundtrip candidate no longer matches exact KMS readback".into());
            }
            restore.push(ActiveTarget{route:*bound,owned_framebuffer:old.original_fb});
        }
        Ok(restore)
    };
    let work=(||->Result<(),Box<dyn Error>> {
        guard()?;
        pinned.verify(card)?;
        let applied_events=apply_qemu_modes(card,targets,desired,&mut guard)?;
        guard()?;
        restore_targets(None,false,false)?;
        let combined=old_modes.iter().map(|&(id,old)|
            (id,desired.iter().find(|(connector,_)|*connector==id).map_or(old,|(_,mode)|*mode))
        ).collect::<Vec<_>>();
        let candidate=LiveModeCohort::from_readback(card,targets,&combined,&applied_events)?;
        if let LiveScanoutChange::SoftwareOrientation{painted_connector,painted_front}=change {
            let (head,_)=candidate.heads.iter().find(|(head,_)|head.route[0]==u32::from(painted_connector)
                && head.framebuffer==u32::from(painted_front) && head.timing==*before)
                .ok_or("rotated renderer proof is not the current KMS front")?;
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_KERNEL connector={} crtc={} fb={} plane={:?}",
                head.route[0],head.route[1],head.framebuffer,head.orientation);
        }
        guard()?;
        let visible=std::time::Instant::now();
        let deadline=visible+crate::native_mode_preview::MODE_CONFIRMATION_WINDOW;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_CRTCS=2");
        let verify_fronts=|fronts:&[framebuffer::Handle],boundary| restore_targets(Some(fronts),false,boundary).map(|_|());
        let (fronts,reason)=present_live_frames(&mut guard,&verify_fronts,deadline,&candidate)?;
        guard()?;
        let restore=restore_targets(Some(&fronts),false,false)?;
        match reason {
            LiveModeRevert::Expired if std::time::Instant::now()>=deadline=>{},
            LiveModeRevert::Requested(accepted)|LiveModeRevert::Adopted(accepted)
                if accepted>=visible && accepted<deadline=>{},
            _=>return Err("live preview rollback lacks expiry or a timely same-generation request".into()),
        }
        if matches!(reason,LiveModeRevert::Adopted(_)) {
            // The caller takes the current, independently verified
            // presenter and keeps its resources alive past this transaction.
            return Ok(());
        }
        let restored_events=apply_qemu_modes(card,&restore,&old_modes,&mut guard)?;
        guard()?;
        pinned.verify(card)?;
        let receipt=LiveModeCohort::from_readback(card,&restore,&old_modes,&restored_events)?;
        guard()?;
        restored(&receipt)?;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORED_CRTCS=2");
        let cause=if matches!(reason,LiveModeRevert::Expired) {"TIMEOUT"}else{"MANUAL_REVERT"};
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_{cause}_MS={}",visible.elapsed().as_millis());
        Ok(())
    })();
    if let Some(receipt)=withdrawn.borrow_mut().take() {
        // Do not run paired cleanup over a proved single-head topology.
        // The worker still treats this as terminal until it can stage
        // the surviving scene and prove fresh scanout before publishing.
        guard()?;
        return Err(Box::new(receipt));
    }
    if work.is_err() {
        // An event can fail after commit. If the lease is still ours and
        // both candidate heads match exactly, restore both together even
        // without an event. Never perform emergency writes on a foreign
        // route or infer success from the cleanup path.
        let cleanup=(||->Result<(),Box<dyn Error>> {
            guard()?;
            if pinned.verify(card).is_ok() {return Ok(());}
            let restore=restore_targets(None,true,false)?;
            test_targets(card,&restore,&old_modes,Commit::EmergencyRestore,&mut guard)?;
            pinned.verify(card)
        })();
        if let Err(cleanup)=cleanup {
            return Err(format!("live roundtrip did not safely settle: {work:?}; cleanup: {cleanup}").into());
        }
    }
    work
}

/// Exercise a real two-CRTC preview and expiry on the dedicated QEMU
/// console, before starting the private scene probe. Not the live shell:
/// exposing a Settings endpoint requires the persistent worker to adopt
/// the new buffers/layout after the same kernel receipts.
fn qemu_two_output_mode_timeout(
    card:&DrmDeviceFd,guard:&mut dyn FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    use crate::{
        native_mode_preview::{ModePreviewEpoch,NativeModePreview,OutputMode,OutputOrientation,PreviewState},
        native_output_dispatch::MultiOutputFlipReceipt,
        native_presentation_guard::NativePresentationGuard,
    };
    use smithay::backend::{
        allocator::{dmabuf::DmabufAllocator,gbm::{GbmAllocator,GbmBufferFlags,GbmDevice},Allocator,Fourcc,Modifier},
        drm::gbm::framebuffer_from_dmabuf,
        egl::{EGLContext,EGLDisplay},
        renderer::{gles::GlesRenderer,Bind,Color32F,Frame,Renderer},
    };
    use smithay::utils::{Rectangle,Transform};
    use std::time::{Duration,Instant};

    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let (baseline,timings)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if baseline.active.len()!=2 || timings.iter().any(|mode|mode.position!=(0,0)) {
        return Err("two-output preview requires exactly two independent zero-offset virtio routes".into());
    }
    let mut authority=NativePresentationGuard::default();
    authority.arm_initial(true).map_err(|error|format!("two-output lease: {error:?}"))?;
    let epoch=ModePreviewEpoch{presentation:authority.ticket(true).ok_or("missing two-output epoch")?,
        routing_revision:1};
    let catalog=crate::native_display_catalog::NativeDisplayCatalog::inspect(card,epoch,&mut *guard)?;
    use melania_control::display_catalog::{CatalogCommand,CatalogReply,DisplayChoice,Orientation};
    let CatalogReply::Catalog{revision,heads:2}=catalog.describe(Some(epoch),CatalogCommand::List) else {
        return Err("display catalog must report exactly both acquired heads".into());
    };
    let mut before=Vec::new();
    let mut proposed=Vec::new();
    let mut requested_choice=None;
    for route in &baseline.active {
        guard()?;
        let info=card.get_connector(route.connector,false)?;
        let prior=timings.iter().find(|mode|mode.crtc==route.crtc).ok_or("missing original timing")?.mode;
        if info.interface()!=connector::Interface::Virtual || !info.modes().contains(&prior) ||
            read_orientation(card,*route)?!=OutputOrientation::Normal ||
            card.get_framebuffer(route.original_fb)?.size()!=(u32::from(route.width),u32::from(route.height)) {
            return Err("two-output mode preview cannot atomically restore this baseline".into());
        }
        let mode=if requested_choice.is_none() && info.interface_id()==1 {
            let mode=info.modes().iter().filter_map(|mode|{
                let key=crate::outputs::exact_mode_key(mode)?;
                (mode.size()!=prior.size() && crate::kms_test::acceptable_test_mode(key.width,key.height))
                    .then_some((*mode,key))
            }).min_by_key(|(_,key)|(key.width.abs_diff(1024),key.height.abs_diff(768),key.refresh_millihz))
                .ok_or("Virtual-1 lacks a different advertised trial mode")?.0;
            // Exercise the same revision-qualified choice that the
            // Settings client will make. Never accept a guessed mode or
            // substitute another timing sharing the same rounded Hz.
            let (id,number)= (0..2).find_map(|index| {
                match catalog.describe(Some(epoch),CatalogCommand::Head{revision,index}) {
                    CatalogReply::Head{connector,modes,..} if connector==u32::from(route.connector)=>
                        Some((connector,modes)),
                    _=>None,
                }
            }).ok_or("display catalog did not list the candidate output")?;
            let timing_key=crate::outputs::exact_mode_key(&mode).ok_or("invalid exact catalog candidate")?;
            let label=(0..number).find(|index|{
                matches!(catalog.describe(Some(epoch),CatalogCommand::Mode{revision,connector:id,index:*index}),
                    CatalogReply::Mode{width,height,refresh_millihz,..} if
                    (width,height,refresh_millihz)==(timing_key.width,timing_key.height,timing_key.refresh_millihz))
            }).ok_or("display catalog did not list the real trial mode")?;
            let choice=DisplayChoice{revision,connector:id,mode:label,orientation:Orientation::Normal};
            let Some((selected,exact))=catalog.select(Some(epoch),choice) else {
                return Err("display catalog rejected the real candidate".into());
            };
            if selected!=route.connector || exact!=mode ||
                catalog.select(None,choice).is_some() ||
                catalog.select(Some(epoch),DisplayChoice{revision:revision.saturating_add(1),..choice}).is_some() {
                return Err("display catalog substituted a timing or accepted a stale request".into());
            }
            println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CATALOG_EXACT=true");
            requested_choice=Some(choice);
            exact
        } else {prior};
        let original=OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
            timing:prior,orientation:OutputOrientation::Normal};
        proposed.push(OutputMode{timing:mode,..original.clone()});
        before.push(original);
    }
    let requested_choice=requested_choice.ok_or("two-output preview requires a Virtual-1 route")?;
    let mut socket=crate::native_mode_preview_ipc::QemuPreviewSocket::open()?;
    socket.announce();
    {
        use std::io::Write;
        std::io::stdout().flush()?;
    }
    let selection_deadline=Instant::now()+Duration::from_secs(8);
    let mut queued=None;
    while queued.is_none() {
        guard()?;
        if Instant::now()>=selection_deadline {return Err("no live exact mode request arrived".into());}
        socket.pump_catalog(&catalog,Some(epoch),&mut queued,|choice|choice==requested_choice)?;
        if queued.is_none() {std::thread::sleep(Duration::from_millis(12));}
    }
    if queued!=Some(requested_choice) {return Err("unexpected queued mode preview".into());}
    let (selected,timing)=catalog.revalidate_choice(card,Some(epoch),requested_choice,&mut *guard)?;
    if !proposed.iter().any(|mode|mode.connector==u32::from(selected) && mode.timing==timing) {
        return Err("queued resolution no longer matches the staged mode".into());
    }
    println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_IPC_ACCEPTED=true");
    use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
    let mut original_layout=ScaledDesktopLayout::default();
    let scale=OutputScale120::new(120).map_err(|_|"invalid disposable scale")?;
    let planned_heads=crate::native_output_probe_plan::plan_extended_output_layout(&baseline)?;
    original_layout.reconfigure(planned_heads.iter().map(|head|ScaledOutput{
        id:head.id,logical_x:head.x,logical_y:head.y,physical_width:head.width,physical_height:head.height,scale,
    }).collect()).map_err(|_|"invalid original two-output desktop")?;
    let mode_labels=proposed.iter().map(|mode|Ok((mode.connector,
        crate::outputs::exact_mode_key(&mode.timing).ok_or("invalid exact candidate mode")?)))
        .collect::<Result<Vec<_>,&str>>()?;
    let (trial_layout,trial_viewport)=crate::retained_gpu_layout::stage_horizontal_mode_layout(
        &original_layout,&mode_labels)?;
    let (desktop_width,desktop_height)=trial_viewport.size();

    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let egl=unsafe {EGLDisplay::new(gbm.clone())}?;
    let context=EGLContext::new(&egl)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let mut resources=Vec::new();
    let mut targets=Vec::new();
    let mut swapchains=Vec::new();
    for (index,(route,mode)) in baseline.active.iter().zip(&proposed).enumerate() {
        let (w,h)=mode.timing.size();
        crate::renderer::validate_gbm_output_dimensions(u32::from(w),u32::from(h),3)?;
        let mut handles=Vec::new();
        // Pin the first real modeset front and a normal two-BO swapchain
        // until rollback. The diagnostic owns all three for this preview.
        for slot in 0..3 {
            guard()?;
            let mut buffer=allocator.create_buffer(u32::from(w),u32::from(h),Fourcc::Argb8888,&[Modifier::Linear])?;
            let fb=framebuffer_from_dmabuf(card,&gbm,&buffer,true,true)?;
            if slot==0 {
                let size=(i32::from(w),i32::from(h));
                let mut target=renderer.bind(&mut buffer)?;
                let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                let color=if index==0 {Color32F::new(0.1,0.3,0.6,1.0)}
                    else {Color32F::new(0.2,0.5,0.3,1.0)};
                frame.clear(color,&[Rectangle::from_size(size.into())])?;
                frame.finish()?.wait()?;
            }
            handles.push(*fb.as_ref());
            resources.push((*fb.as_ref(),buffer,fb));
        }
        let [first,next,back]=handles.as_slice() else {return Err("missing owned candidate buffers".into());};
        targets.push(ActiveTarget{route:*route,owned_framebuffer:*first});
        swapchains.push((route.connector,[*next,*back]));
    }
    let old_modes=baseline.active.iter().zip(&before).map(|(route,mode)|(route.connector,mode.timing)).collect::<Vec<_>>();
    let new_modes=baseline.active.iter().zip(&proposed).map(|(route,mode)|(route.connector,mode.timing)).collect::<Vec<_>>();
    #[derive(Clone,Copy)]
    enum Fronts<'a> {Baseline,Expected(&'a [framebuffer::Handle]),AnyPreview}
    let exact_readback=|fronts:Fronts<'_>| {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (current,modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        if current.active.len()!=2 {
            return Err("two-output mode preview lost its output inventory".into());
        }
        let mut plans=Vec::new();
        let mut restore=Vec::new();
        for (index,route) in baseline.active.iter().enumerate() {
            let expected_mode=if matches!(fronts,Fronts::Baseline) {before[index].timing}
                else {proposed[index].timing};
            let live=current.active.iter().find(|head|{
                if head.connector!=route.connector || head.crtc!=route.crtc ||
                    head.original_encoder!=route.original_encoder {return false;}
                match fronts {
                    Fronts::Baseline=>head.original_fb==route.original_fb,
                    Fronts::Expected(fbs)=>fbs.get(index)==Some(&head.original_fb),
                    Fronts::AnyPreview=>head.original_fb==targets[index].owned_framebuffer ||
                        swapchains[index].1.contains(&head.original_fb),
                }
            }).ok_or("two-output mode preview found a foreign route or framebuffer")?;
            let timing=modes.iter().find(|mode|mode.crtc==live.crtc && mode.mode==expected_mode &&
                mode.position==(0,0)).ok_or("two-output mode preview timing changed")?;
            let orientation=read_orientation(card,*live)?;
            if orientation!=OutputOrientation::Normal {
                return Err("two-output mode preview orientation changed".into());
            }
            plans.push(OutputMode{connector:u32::from(live.connector),crtc:u32::from(live.crtc),
                timing:timing.mode,orientation});
            restore.push(ActiveTarget{route:*live,owned_framebuffer:route.original_fb});
        }
        Ok::<_,Box<dyn Error>>((plans,restore))
    };
    let mut preview=NativeModePreview::new(epoch,1,before.clone(),proposed.clone(),Instant::now())
        .map_err(|error|format!("invalid two-output preview: {error:?}"))?;
    let work=(||->Result<(),Box<dyn Error>>{
        let received=apply_qemu_modes(card,&targets,&new_modes,&mut *guard)?;
        let initial_fronts=targets.iter().map(|target|target.owned_framebuffer).collect::<Vec<_>>();
        let (shown,_)=exact_readback(Fronts::Expected(&initial_fronts))?;
        let now=Instant::now();
        for (crtc,vblank) in received {
            let target=targets.iter().find(|target|target.route.crtc==crtc).ok_or("uncorrelated preview CRTC event")?;
            if !preview.observe(&MultiOutputFlipReceipt{connector:target.route.connector,crtc,
                framebuffer:target.owned_framebuffer,generation:1,vblank},Some(epoch),now) {
                return Err("two-output preview did not accept actual candidate receipt".into());
            }
            let mode=shown.iter().find(|mode|mode.crtc==u32::from(crtc)).ok_or("missing shown mode")?;
            let timing=crate::outputs::exact_mode_key(&mode.timing).ok_or("candidate timing not exact")?;
            println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_CANDIDATE connector={} crtc={} fb={} width={} height={} refresh_millihz={}",
                mode.connector,mode.crtc,u32::from(target.owned_framebuffer),timing.width,timing.height,timing.refresh_millihz);
        }
        let PreviewState::AwaitingConfirmation(deadline)=preview.verify_scanout(shown,Some(epoch),now)
            .map_err(|error|format!("unverified two-output candidate: {error:?}"))? else {
            return Err("two-output preview did not start its confirmation clock".into());
        };
        println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_VISIBLE outputs=2 timeout_seconds=50");
        {
            use std::io::Write;
            std::io::stdout().flush()?;
        }
        let later_fronts=present_updated_preview_heads(card,&swapchains,None,&trial_layout,&mut *guard,3,
            "MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_NEXT_FLIP",|connector,fb|{
            let index=swapchains.iter().position(|(id,_)|*id==connector).ok_or("lost preview paint output")?;
            let (_,buffer,_)=resources.iter_mut().find(|(id,_,_)|*id==fb).ok_or("lost preview paint target")?;
            let (w,h)=proposed[index].timing.size();
            let size=(i32::from(w),i32::from(h));
            let color=if index==0 {Color32F::new(0.3,0.1,0.55,1.0)}
                else {Color32F::new(0.48,0.4,0.2,1.0)};
            let mut target=renderer.bind(buffer)?;
            let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
            frame.clear(color,&[Rectangle::from_size(size.into())])?;
            frame.finish()?.wait()?;
            Ok(())
        })?;
        exact_readback(Fronts::Expected(&later_fronts))?;
        println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_LAYOUT={desktop_width}x{desktop_height}");
        let mut requested_revert=false;
        while preview.tick(Some(epoch),Instant::now())==PreviewState::AwaitingConfirmation(deadline) {
            guard()?;
            exact_readback(Fronts::Expected(&later_fronts))?;
            socket.pump(&mut preview,Some(epoch),&mut requested_revert)?;
            if requested_revert {return Err("timeout fixture received a manual revert".into());}
            std::thread::sleep(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
        }
        guard()?;
        let (_,rollback)=exact_readback(Fronts::Expected(&later_fronts))?;
        let expired=Instant::now();
        if expired<deadline || preview.confirm(1,Some(epoch),expired).is_ok() {
            return Err("two-output preview allowed keep after the deadline".into());
        }
        preview.begin_restore(2,Some(epoch),expired).map_err(|error|format!("two-output rollback: {error:?}"))?;
        let events=apply_qemu_modes(card,&rollback,&old_modes,&mut *guard)?;
        let (restored,_)=exact_readback(Fronts::Baseline)?;
        let at=Instant::now();
        for (crtc,vblank) in events {
            let target=rollback.iter().find(|target|target.route.crtc==crtc).ok_or("uncorrelated rollback CRTC event")?;
            if !preview.observe(&MultiOutputFlipReceipt{connector:target.route.connector,crtc,
                framebuffer:target.owned_framebuffer,generation:2,vblank},Some(epoch),at) {
                return Err("two-output preview did not accept actual rollback receipt".into());
            }
            let mode=restored.iter().find(|mode|mode.crtc==u32::from(crtc)).ok_or("missing restored mode")?;
            let timing=crate::outputs::exact_mode_key(&mode.timing).ok_or("original timing not exact")?;
            println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_ROLLBACK connector={} crtc={} fb={} width={} height={} refresh_millihz={}",
                mode.connector,mode.crtc,u32::from(target.owned_framebuffer),timing.width,timing.height,timing.refresh_millihz);
        }
        if preview.verify_scanout(restored,Some(epoch),at)!=Ok(PreviewState::Restored) {
            return Err("two-output mode preview failed to verify the exact baseline".into());
        }
        println!("MELANIA_NATIVE_QEMU_TWO_OUTPUT_PREVIEW_TIMEOUT_RESTORED outputs=2 elapsed_ms={}",
            at.duration_since(now).as_millis());
        Ok(())
    })();
    // If the event/readback path failed, do not claim a presentation. If
    // both live routes are exactly our candidate, restore them together;
    // never mutate a foreign/revoked route or wait for an ambiguous event.
    let cleanup=(||->Result<(),Box<dyn Error>>{
        guard()?;
        if exact_readback(Fronts::Baseline).is_ok() {return Ok(());}
        let (_,rollback)=exact_readback(Fronts::AnyPreview)?;
        test_targets(card,&rollback,&old_modes,Commit::EmergencyRestore,&mut *guard)?;
        exact_readback(Fronts::Baseline)?;
        Ok(())
    })();
    drop(resources);
    cleanup.map_err(|error|format!("two-output mode preview cleanup: {error}; proof: {work:?}"))?;
    work
}

/// A new mode must permit ordinary per-head presentation, not merely a
/// static successful modeset. Capture the already-verified modeset front
/// as the baseline, then render and flip to separately owned back BOs.
pub(crate) fn present_updated_preview_heads(
    card:&DrmDeviceFd,swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    owned_fronts:Option<&[(connector::Handle,framebuffer::Handle)]>,
    desktop:&crate::output_scale::ScaledDesktopLayout,
    guard:&mut dyn FnMut()->Result<(),String>,
    generation:u64,receipt_marker:&'static str,
    mut render:impl FnMut(connector::Handle,framebuffer::Handle)->Result<(),Box<dyn Error>>,
)->Result<Vec<framebuffer::Handle>,Box<dyn Error>> {
    use crate::native_output_dispatch::NativeMultiOutputFlips;
    use rustix::event::{poll,PollFd,PollFlags};
    use std::time::{Duration,Instant};
    guard()?;
    let mut flips=NativeMultiOutputFlips::capture_qemu_preview_layout(
        card,swapchains,owned_fronts,desktop)?;
    // The full validated logical layout now belongs to this recaptured
    // worker even when every raw mode/CRTC stayed exactly the same.
    for head in flips.scaled_layout().outputs() {
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PREVIEW_RECAPTURE generation={generation} connector={} scale120={}",
            head.id,head.scale.numerator());
    }
    if !flips.verify_quiescent_topology()? {
        return Err("preview scanout not quiescent before successor frame".into());
    }
    let mut writes=Vec::with_capacity(swapchains.len());
    for (connector,buffers) in swapchains {
        let slot=if let Some(fronts)=owned_fronts {
            let front=fronts.iter().find(|(id,_)|id==connector).ok_or("missing owned preview front")?.1;
            crate::native_mode_preview::candidate_back_slot(buffers,&front)
                .ok_or("live preview has no distinct writable back buffer")?
        } else {0};
        let writable=buffers[slot];
        guard()?;
        render(*connector,writable)?;
        guard()?;
        flips.queue(*connector,writable,generation,Duration::from_secs(3))?;
        writes.push((*connector,writable));
    }
    let mut confirmed=BTreeSet::new();
    while confirmed.len()<swapchains.len() {
        guard()?;
        flips.check_deadlines(Instant::now())?;
        let mut fd=[PollFd::new(card,PollFlags::IN)];
        match poll(&mut fd,50) {
            Ok(_)=>{},
            Err(error) if error==rustix::io::Errno::INTR=>continue,
            Err(error)=>return Err(error.into()),
        }
        let ready=fd[0].revents();
        if ready.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
            return Err("preview scanout lost its DRM event source".into());
        }
        if !ready.contains(PollFlags::IN) {continue;}
        for receipt in flips.receive_ready()? {
            if receipt.generation!=generation || !confirmed.insert(u32::from(receipt.connector)) ||
                !writes.iter().any(|(connector,fb)|receipt.connector==*connector &&
                    receipt.framebuffer==*fb) {
                return Err("unrelated preview successor flip receipt".into());
            }
            println!("{receipt_marker} connector={} crtc={} fb={}",
                u32::from(receipt.connector),u32::from(receipt.crtc),u32::from(receipt.framebuffer));
        }
    }
    guard()?;
    if !flips.verify_quiescent_topology()? {
        return Err("preview successor frame did not leave two verified fronts".into());
    }
    Ok(writes.into_iter().map(|(_,fb)|fb).collect())
}

/// Give the disposable two-scanout virtio guest an active second CRTC.
/// Never used by a login path. The QEMU CLI supplies its verified libseat
/// epoch, and the caller pins this fixture until the test has rolled back.
pub fn with_qemu_secondary_output(
    card:&DrmDeviceFd,
    guard:&mut dyn FnMut()->Result<(),String>,
    observe_active_disconnect:bool,
    retain_across_disconnect:bool,
    run:impl FnOnce(&mut dyn FnMut()->Result<(),String>)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    use smithay::backend::{
        allocator::{dmabuf::DmabufAllocator,gbm::{GbmAllocator,GbmBufferFlags,GbmDevice},Allocator,Fourcc,Modifier},
        drm::gbm::framebuffer_from_dmabuf,
        egl::{EGLContext,EGLDisplay},
        renderer::{gles::GlesRenderer,Bind,Color32F,Frame,Renderer},
    };
    use smithay::utils::{Rectangle,Transform};
    let mode_timeout=match std::env::var("MELANIA_NATIVE_VM_DUAL_MODE_TIMEOUT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if !observe_active_disconnect && !retain_across_disconnect &&
            std::env::args_os().nth(1).is_some_and(|arg|arg=="--experimental-multi-output-gbm-kms")=>true,
        _=>return Err("two-output mode timeout requires the dedicated virtual KMS command".into()),
    };
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let (original,original_modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    let first=original.single_active()?;
    let resources=card.resource_handles()?;
    if resources.connectors().len()!=2 || resources.crtcs().len()!=2 {
        return Err("dual virtio fixture needs exactly two connector and CRTC objects".into());
    }
    let secondary=*resources.connectors().iter().find(|c|**c!=first.connector)
        .ok_or("missing virtual secondary connector")?;
    let second=*resources.crtcs().iter().find(|c|**c!=first.crtc)
        .ok_or("missing inactive secondary CRTC")?;
    let info=card.get_connector(secondary,false)?;
    if info.interface()!=connector::Interface::Virtual || info.interface_id()!=2 ||
        info.state()!=connector::State::Connected || info.current_encoder().is_some() ||
        card.get_connector(first.connector,false)?.interface()!=connector::Interface::Virtual {
        return Err("dual virtio fixture requires an unused, connected Virtual-2".into());
    }
    let before=card.get_crtc(second)?;
    if before.mode().is_some() || before.framebuffer().is_some() {
        return Err("dual virtio fixture would displace an existing CRTC".into());
    }
    let mut encoders=Vec::new();
    for &handle in info.encoders() {
        let encoder=card.get_encoder(handle)?;
        if handle!=first.original_encoder && encoder.crtc().is_none() &&
            resources.filter_crtcs(encoder.possible_crtcs()).contains(&second) {
            encoders.push(handle);
        }
    }
    let [encoder]=encoders.as_slice() else {
        return Err("dual virtio fixture needs one unclaimed encoder for Virtual-2".into());
    };
    let owned_refresh=std::env::var("MELANIA_NATIVE_QEMU_OWNED_SELECTED_REFRESH").as_deref()==Ok("YES_DISPOSABLE_QEMU")
        && std::env::args_os().nth(1).is_some_and(|arg|arg=="--experimental-wayland-seat");
    let mut matched=info.modes().iter().filter(|mode|mode.size()==(1024,768) &&
        crate::outputs::exact_mode_key(mode).is_some_and(|key|!owned_refresh || key.refresh_millihz==60004));
    let mode=*matched.next().ok_or("Virtual-2 did not advertise exact 1024x768 timing")?;
    if owned_refresh && matched.any(|other|*other!=mode) {
        return Err("isolated refresh fixture found ambiguous original timing".into());
    }
    let planes=card.plane_handles()?;
    if planes.is_empty() || planes.len()>MAX_PLANES {
        return Err("dual virtio fixture invalid plane inventory".into());
    }
    let mut primary=None;
    for plane in planes {
        let state=card.get_plane(plane)?;
        if state.crtc().is_none() && state.framebuffer().is_none() &&
            resources.filter_crtcs(state.possible_crtcs()).contains(&second) &&
            get_property(card,plane,b"type")?.1==PlaneType::Primary as u64 {
            if primary.replace(plane).is_some() {
                return Err("dual virtio fixture found multiple unused primary planes".into());
            }
        }
    }
    let plane=primary.ok_or("dual virtio fixture has no free matching primary plane")?;
    if find_property(card,plane,b"rotation")?.is_some_and(|(_,rotation)|rotation!=1) {
        return Err("dual virtio fixture needs an unrotated plane".into());
    }
    let (w,h)=(1024u32,768u32);
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let mut buffer=allocator.create_buffer(w,h,Fourcc::Argb8888,&[Modifier::Linear])?;
    let owned_fb=framebuffer_from_dmabuf(card,&gbm,&buffer,true,true)?;
    let fb=*owned_fb.as_ref();
    {
        let egl=unsafe {EGLDisplay::new(gbm)}?;
        let context=EGLContext::new(&egl)?;
        let mut renderer=unsafe {GlesRenderer::new(context)}?;
        let mut target=renderer.bind(&mut buffer)?;
        let size=(w as i32,h as i32);
        let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
        frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
        frame.finish()?.wait()?;
    }

    let mut blobs=TrialModeBlobs{card,ids:Vec::new()};
    let blob=blobs.create(&mode)?;
    let mut activate=AtomicModeReq::new();
    let mut detach=AtomicModeReq::new();
    let (binding,old_binding)=get_property(card,secondary,b"CRTC_ID")?;
    let (active,old_active)=get_property(card,second,b"ACTIVE")?;
    let (mode_id,old_mode)=get_property(card,second,b"MODE_ID")?;
    let (plane_crtc,old_plane_crtc)=get_property(card,plane,b"CRTC_ID")?;
    let (plane_fb,old_plane_fb)=get_property(card,plane,b"FB_ID")?;
    if [old_binding,old_active,old_mode,old_plane_crtc,old_plane_fb]!=[0;5] {
        return Err("dual virtio fixture refuses to replace a nonempty atomic route".into());
    }
    for (object,property,value) in [
        (secondary.into(),binding,u64::from(u32::from(second))),
        (second.into(),active,1),
        (second.into(),mode_id,blob),
        (plane.into(),plane_crtc,u64::from(u32::from(second))),
        (plane.into(),plane_fb,u64::from(u32::from(fb))),
    ] {
        activate.add_raw_property(object,property,value);
        detach.add_raw_property(object,property,0);
    }
    for (name,value) in [
        (b"SRC_X".as_slice(),0),(b"SRC_Y".as_slice(),0),
        (b"SRC_W".as_slice(),u64::from(w)<<16),(b"SRC_H".as_slice(),u64::from(h)<<16),
        (b"CRTC_X".as_slice(),0),(b"CRTC_Y".as_slice(),0),
        (b"CRTC_W".as_slice(),u64::from(w)),(b"CRTC_H".as_slice(),u64::from(h)),
    ] {
        let (property,old)=get_property(card,plane,name)?;
        activate.add_raw_property(plane.into(),property,value);
        detach.add_raw_property(plane.into(),property,old);
    }
    let verify_lower=|installed:bool|->Result<(),Box<dyn Error>> {
        let (observed,modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        let primaries=crate::native_output_topology::NativeOutputTopology {
            active:observed.active.iter().copied().filter(|route|route.connector!=secondary).collect(),
        };
        let primary_modes=modes.iter().filter(|timing|timing.crtc!=second).cloned().collect::<Vec<_>>();
        native_output_topology::verify_unchanged_scanout_epoch(&original,&original_modes,&primaries,&primary_modes)?;
        let crtc=card.get_crtc(second)?;
        let conn=card.get_connector(secondary,false)?;
        if installed {
            if observed.active.len()!=2 || conn.state()!=connector::State::Connected ||
                conn.current_encoder()!=Some(*encoder) || crtc.mode()!=Some(mode) ||
                crtc.framebuffer()!=Some(fb) || crtc.position()!=(0,0) ||
                card.get_plane(plane)?.framebuffer()!=Some(fb) {
                return Err("secondary fixture readback does not match the owned exact route".into());
            }
        } else if observed.active.len()!=1 || conn.current_encoder().is_some() ||
            crtc.mode().is_some() || crtc.framebuffer().is_some() ||
            card.get_plane(plane)?.crtc().is_some() || card.get_plane(plane)?.framebuffer().is_some() {
            return Err("secondary fixture did not return to inactive baseline".into());
        }
        Ok(())
    };
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    verify_lower(false)?;
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,activate.clone())?;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    verify_lower(false)?;
    println!("MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_TEST_ONLY=true");
    card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,activate)?;
    if observe_active_disconnect {
        use std::{io::Write,time::{Duration,Instant}};
        if retain_across_disconnect {
            // Present the scene first and return to the exact bootstrap
            // framebuffer. The subsequent observation is read-only.
            run(guard)?;
        }
        guard()?;
        verify_lower(true)?;
        println!("MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_ARMED connector={} crtc={} fb={}",
            u32::from(secondary),u32::from(second),u32::from(fb));
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(8);
        let mut old_epoch_revoked=false;
        while Instant::now()<deadline {
            // Service the existing fail-closed seat/udev guard. After it
            // revokes, only bounded readback is permitted on this FD.
            if !old_epoch_revoked {
                old_epoch_revoked=guard().is_err();
            }
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            let observed=card.get_connector(secondary,false)?;
            if observed.interface()!=connector::Interface::Virtual || observed.interface_id()!=2 {
                return Err("active disconnect observer lost secondary identity".into());
            }
            if observed.state()==connector::State::Disconnected {
                let (surviving,surviving_modes)=
                    native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
                native_output_topology::verify_unchanged_scanout_epoch(
                    &original,&original_modes,&surviving,&surviving_modes)?;
                let crtc=card.get_crtc(second)?;
                let plane_state=card.get_plane(plane)?;
                let conn=card.get_connector(secondary,false)?;
                if conn.state()!=connector::State::Disconnected {
                    return Err("active virtual disconnect changed during readback".into());
                }
                // A disconnected connector can keep its old hardware
                // assignment until the framebuffer owner releases it.
                // Accept that exact old lease-owned route, or a full
                // detachment, never a new/foreign scanout.
                let owned=conn.current_encoder()==Some(*encoder) &&
                    crtc.framebuffer()==Some(fb) && crtc.mode()==Some(mode) &&
                    crtc.position()==(0,0) && plane_state.crtc()==Some(second) &&
                    plane_state.framebuffer()==Some(fb);
                let detached=conn.current_encoder().is_none() &&
                    crtc.framebuffer().is_none() && crtc.mode().is_none() &&
                    plane_state.crtc().is_none() && plane_state.framebuffer().is_none();
                if !owned && !detached {
                    return Err("active virtual disconnect changed into an unowned route".into());
                }
                println!("MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_OBSERVED connector={} primary={} old_fb_bound={owned}",
                    u32::from(secondary),u32::from(first.connector));
                // No further modeset or flip on this lease. The fixture
                // destroys its GBM objects and closes its libseat FD.
                // The guest independently verifies actual detachment.
                return Ok(());
            }
            if old_epoch_revoked {
                return Err("unexpected DRM event before active connector loss".into());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        return Err("DRM did not report active virtual connector disconnected".into());
    }
    let work=(||->Result<(),Box<dyn Error>> {
        guard()?;
        verify_lower(true)?;
        println!("MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_ACTIVE={}",u32::from(second));
        if mode_timeout {qemu_two_output_mode_timeout(card,guard)?;}
        run(guard)
    })();
    let restored=(||->Result<(),Box<dyn Error>> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        // A narrowly opted-in preview may already have detached this exact
        // secondary and restored the primary's original console. Replaying a
        // second two-head detach would fail on a legitimately missing route.
        // Confirm the original single console and every owned atomic binding,
        // twice under the live seat. This is cleanup only: the inner result
        // still governs whether the protocol/worker succeeded.
        if std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::args_os().nth(1).is_some_and(|a|a=="--experimental-wayland-seat") &&
            card.get_connector(secondary,false)?.state()==connector::State::Disconnected {
            let detached_console=||->Result<(),Box<dyn Error>> {
                crate::native_drm_master::verify_drm_master(card.as_fd())?;
                verify_lower(false)?;
                if card.get_connector(secondary,false)?.state()!=connector::State::Disconnected ||
                    get_property(card,secondary,b"CRTC_ID")?.1!=0 ||
                    get_property(card,second,b"ACTIVE")?.1!=0 ||
                    get_property(card,second,b"MODE_ID")?.1!=0 ||
                    get_property(card,plane,b"CRTC_ID")?.1!=0 ||
                    get_property(card,plane,b"FB_ID")?.1!=0 ||
                    read_orientation(card,first)?!=crate::native_mode_preview::OutputOrientation::Normal {
                    return Err("disconnected secondary or original console changed during final readback".into());
                }
                Ok(())
            };
            detached_console()?;
            guard()?;
            detached_console()?;
            guard()?;
            blobs.close()?;
            println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SINGLE_CONSOLE_RESTORED survivor={} crtc={} fb={} removed={}",
                u32::from(first.connector),u32::from(first.crtc),u32::from(first.original_fb),
                u32::from(secondary));
            return Ok(());
        }
        // Never disable an unknown scanout, even after an inner failure.
        verify_lower(true)?;
        card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,detach.clone())?;
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        verify_lower(true)?;
        card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,detach)?;
        guard()?;
        verify_lower(false)?;
        blobs.close()?;
        println!("MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true");
        Ok(())
    })();
    match (work,restored) {
        (Ok(()),Ok(()))=>Ok(()),
        (Err(error),Ok(()))|(Ok(()),Err(error))=>Err(error),
        (Err(error),Err(restore))=>Err(format!("{error}; secondary fixture rollback: {restore}").into()),
    }
}
