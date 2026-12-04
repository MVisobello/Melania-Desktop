//! Test all active scanout targets on one DRM card in a single atomic
//! request. Preserve the existing connector bindings; when requested,
//! attach temporary blobs for exact, advertised candidate modes and test
//! complete unrotated plane geometry with caller-owned trial framebuffers.
//! The only applying entry point is the isolated QEMU mode preview;
//! ordinary preflight paths never apply a mode or release a client buffer.

use std::{collections::BTreeSet,error::Error,os::fd::AsFd};
use drm::{ClientCapability,Device as _,control::{
    atomic::AtomicModeReq, connector, framebuffer, property, AtomicCommitFlags, Device as ControlDevice, Mode,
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

fn find_property(card:&DrmDeviceFd,object:impl ResourceHandle,name:&[u8])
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

fn get_property(card:&DrmDeviceFd,object:impl ResourceHandle,name:&[u8])
    ->Result<(property::Handle,u64),Box<dyn Error>> {
    find_property(card,object,name)?.ok_or_else(||
        format!("required KMS atomic property missing: {}",String::from_utf8_lossy(name)).into())
}

/// Mode blobs created on this descriptor belong only to this request.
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
    Ok(test_targets(card,targets,&[],false,guard)?.0)
}

/// A subset of active connectors may request a different resolution or
/// refresh. The complete card still has one target per active connector.
pub fn test_proposed_modes(
    card:&DrmDeviceFd,targets:&[ActiveTarget],desired:&[(connector::Handle,Mode)],
    guard:impl FnMut()->Result<(),String>,
)->Result<usize,Box<dyn Error>> {
    if desired.is_empty() {return Err("no proposed DRM output modes".into());}
    Ok(test_targets(card,targets,desired,false,guard)?.0)
}

/// Used only by the standalone, libseat/udev-gated disposable QEMU
/// transaction. TEST_ONLY and the commit share the same request and owned
/// mode blob. The event proves presentation only after live readback.
pub(crate) fn apply_qemu_mode(
    card:&DrmDeviceFd,target:ActiveTarget,mode:Mode,guard:impl FnMut()->Result<(),String>,
)->Result<u32,Box<dyn Error>> {
    let desired=[(target.route.connector,mode)];
    test_targets(card,&[target],&desired,true,guard)?.1
        .ok_or_else(||"missing atomic modeset vblank".into())
}

pub(crate) fn read_orientation(
    card:&DrmDeviceFd,route:ActiveOutputRoute,
)->Result<crate::native_mode_preview::OutputOrientation,Box<dyn Error>> {
    use crate::native_mode_preview::OutputOrientation::*;
    let plane=primary_plane(card,route,&card.plane_handles()?)?;
    match find_property(card,plane,b"rotation")?.map_or(1,|(_,value)|value) {
        1=>Ok(Normal),2=>Ok(Degrees90),4=>Ok(Degrees180),8=>Ok(Degrees270),
        _=>Err("unsupported primary plane rotation/reflection state".into()),
    }
}

fn primary_plane(
    card:&DrmDeviceFd,route:ActiveOutputRoute,planes:&[drm::control::plane::Handle],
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
    apply:bool,mut guard:impl FnMut()->Result<(),String>,
)->Result<(usize,Option<u32>),Box<dyn Error>> {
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
    let vblank=if apply {
        let [target]=targets else {return Err("QEMU preview requires one real CRTC".into());};
        let crtc=target.route.crtc;
        let mut router=crate::native_drm_flip::DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[crtc])?;
        card.atomic_commit(AtomicCommitFlags::PAGE_FLIP_EVENT | AtomicCommitFlags::ALLOW_MODESET,request)?;
        router.arm_flip(crtc)?;
        let frame=crate::native_drm_flip::wait_for_kms_page_flip_routed(
            card,crtc,std::time::Duration::from_secs(3),&mut router)?;
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Some(frame)
    } else {None};
    blobs.close()?;
    Ok((targets.len(),vblank))
}
