//! Test all active scanout targets on one DRM card in a single atomic
//! request. Keep the existing connector bindings and exact MODE_IDs; only
//! substitute the caller-owned trial framebuffers in a TEST_ONLY request.
//! Success is not a modeset, rollback, or proof of a differently timed mode.

use std::{collections::BTreeSet,error::Error,os::fd::AsFd};
use drm::{ClientCapability,Device as _,control::{
    atomic::AtomicModeReq, framebuffer, property, AtomicCommitFlags, Device as ControlDevice,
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

fn get_property(card:&DrmDeviceFd,object:impl ResourceHandle,name:&[u8])
    ->Result<(property::Handle,u64),Box<dyn Error>> {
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
    matched.ok_or_else(||format!("required KMS atomic property missing: {}",String::from_utf8_lossy(name)).into())
}

pub fn test_active_targets(
    card:&DrmDeviceFd,targets:&[ActiveTarget],mut guard:impl FnMut()->Result<(),String>,
)->Result<usize,Box<dyn Error>> {
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    // This changes the descriptor's supported ioctl API, not output state.
    card.set_client_capability(ClientCapability::Atomic,true)?;
    let (before,before_modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if before.active.len()!=targets.len() ||
        before.active.iter().any(|route|targets.iter().filter(|target|target.route==*route).count()!=1) {
        return Err("atomic framebuffer test must cover each active kernel output exactly once".into());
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
    for target in targets {
        guard()?;
        let route=target.route;
        let mode=before_modes.iter().find(|mode|mode.crtc==route.crtc)
            .ok_or("missing atomic mode baseline")?;
        if mode.position!=(0,0) ||
            card.get_framebuffer(target.owned_framebuffer)?.size()!=(u32::from(route.width),u32::from(route.height)) {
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
        let mut primary=None;
        for &plane in &planes {
            let state=card.get_plane(plane)?;
            if state.crtc()!=Some(route.crtc) ||
                state.framebuffer()!=Some(route.original_fb) {continue;}
            if get_property(card,plane,b"type")?.1!=PlaneType::Primary as u64 {continue;}
            if primary.replace(plane).is_some() {
                return Err("multiple primary planes matched one output".into());
            }
        }
        let plane=primary.ok_or("no active matching primary plane for atomic framebuffer test")?;
        let (fb_prop,front)=get_property(card,plane,b"FB_ID")?;
        if front!=u64::from(u32::from(route.original_fb)) {
            return Err("primary plane changed framebuffer before test".into());
        }
        request.add_raw_property(route.connector.into(),connector_crtc,crtc_value);
        request.add_raw_property(route.crtc.into(),mode_prop,mode_blob);
        request.add_raw_property(route.crtc.into(),active_prop,active);
        request.add_property(plane,fb_prop,property::Value::Framebuffer(Some(target.owned_framebuffer)));
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    // One kernel request for all CRTCs, never per-output commits.
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY | AtomicCommitFlags::ALLOW_MODESET,request)?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    guard()?;
    let (after,after_modes)=native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    native_output_topology::verify_unchanged_scanout_epoch(&before,&before_modes,&after,&after_modes)?;
    if !crate::kms_restore::capture_read_only(card)?.unchanged_since(&baseline) {
        return Err("atomic framebuffer TEST_ONLY changed observed output state".into());
    }
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    guard()?;
    Ok(targets.len())
}
