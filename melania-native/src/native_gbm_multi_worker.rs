//! Persistent SHM-only transport for two already active, independent DRM
//! heads. The bridge owns libseat/udev, the original DRM file, and the
//! Wayland resources. This worker owns swapchains for the acquired epoch.
use super::*;
use crate::{
    continuous_kms_stream::{DirectGpuFrame,DirectGpuUpdate},
    native_frame_order::FrameIdentity,
    native_output_dispatch::NativeMultiOutputFlips,
    native_persistent_frame_receive::{FrameAdmission,FrameBoundary,FrameReadPhase,PersistentFrameRead,MAX_PARTIAL_FRAME_TIME},
    native_shm_multi_presenter::NativeShmMultiPresenter,
    output_scale::{ScaledOutput,ScanoutProjection},
    outputs::ActiveOutputModes,
    retained_gpu_layout::{GpuViewport,RecoverableLogicalScene,RecoverableLogicalWindow,RetainedGpuLayout},
};
use rustix::event::{poll,PollFd,PollFlags};
use std::io;
use crate::{
    native_display_catalog::{DisplayDelta,RenderedOrientation,SelectedDisplay},
    native_mode_preview::OutputOrientation,
};
use melania_control::display_catalog::Orientation;

/// Preserve the existing live two-head scene clear on opt-in X11 replay.
pub(super) fn live_multihead_background()->Color32F {
    Color32F::new(0.08,0.12,0.18,1.0)
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct SoftwareRotationHead {connector:connector::Handle,rendered:RenderedOrientation,fractional:bool}

fn render_orientation(rotation:Option<SoftwareRotationHead>,connector:u32)->OutputOrientation {
    use OutputOrientation::*;
    match rotation.filter(|head|u32::from(head.connector)==connector)
        .map_or(Orientation::Normal,|head|head.rendered.current()) {
        Orientation::Normal=>Normal,
        Orientation::Degrees90=>Degrees90,
        Orientation::Degrees180=>Degrees180,
        Orientation::Degrees270=>Degrees270,
    }
}

/// Exact raw connector geometry, timing, and separate software orientation.
pub type QemuVerifiedOutput=(ScaledOutput,crate::outputs::ExactModeKey,OutputOrientation);

pub struct QemuMultiShmReady {
    pub projections:Vec<crate::output_scale::ScanoutProjection>,
    pub absolute_output_names:Option<crate::native_absolute_output::AbsoluteOutputNames>,
    pub modes:ActiveOutputModes,
    pub viewport:GpuViewport,
    pub live_half_turn_connector:Option<u32>,
    pub live_portrait_connector:Option<u32>,
    pub isolated_refresh_routing:Option<u64>,
    pub installed_scale_roundtrip:Option<InstalledScaleScanoutProof>,
}

/// Verified scale repaint, not a Wayland frame ACK or new seat authority.
pub struct InstalledScaleScanoutProof {
    lease:crate::native_presentation_guard::PresentationToken,
    epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
    generation:u64,
    projections:Vec<ScanoutProjection>,
    routes:crate::native_output_topology::NativeOutputTopology,
    timings:Vec<crate::native_output_topology::ActiveOutputTiming<control::Mode>>,
    receipts:Vec<crate::native_output_dispatch::MultiOutputFlipReceipt>,
}
impl InstalledScaleScanoutProof {
    pub fn preview_epoch(&self)->crate::native_mode_preview::ModePreviewEpoch {
        crate::native_mode_preview::ModePreviewEpoch{presentation:self.lease,
            routing_revision:self.epoch.generation().get()}
    }
    pub fn readback_modes(&self)->Result<Vec<crate::native_mode_preview::OutputMode<(control::Mode,(u32,u32))>>,Box<dyn Error>> {
        if self.routes.active.len()!=self.timings.len() ||
            self.routes.active.len()!=self.projections.len() {
            return Err("display proof does not cover the acquired raw output cohort".into());
        }
        let mut seen_connectors=std::collections::BTreeSet::new();
        let mut seen_crtcs=std::collections::BTreeSet::new();
        self.routes.active.iter().map(|route|{
            let connector=u32::from(route.connector);
            let crtc=u32::from(route.crtc);
            if !seen_connectors.insert(connector) || !seen_crtcs.insert(crtc) {
                return Err("display proof has duplicate acquired routes".into());
            }
            let mut timings=self.timings.iter().filter(|t|t.crtc==route.crtc);
            let timing=timings.next().ok_or("display proof lacks an acquired raw timing")?;
            let mut projections=self.projections.iter().filter(|p|p.native_head().id==connector);
            let projection=projections.next().ok_or("display proof lacks rendered projection")?;
            let raw=projection.native_head();
            let size=timing.mode.size();
            if timings.next().is_some() || projections.next().is_some() ||
                (raw.physical_width,raw.physical_height)!=(u32::from(size.0),u32::from(size.1)) {
                return Err("rendered raw extent differs from acquired display timing".into());
            }
            // The plane itself must still read back Normal. Software
            // orientation is proven by the complete-cohort rendered
            // projection; it must never be invented from the UI request.
            Ok(crate::native_mode_preview::OutputMode{connector,crtc,
                timing:(timing.mode,timing.position),orientation:projection.orientation()})
        }).collect()
    }
    pub fn verified_receipts(&self)->&[crate::native_output_dispatch::MultiOutputFlipReceipt] {&self.receipts}
    pub fn projections(&self)->&[ScanoutProjection] {&self.projections}
    /// Initial or newly painted output admission must cover every
    /// independent connector/CRTC/front in this exact generation. A
    /// settled Keep/rejection readback deliberately uses the separate
    /// verify_live_scanout because it must not claim new page flips.
    pub fn verify_fresh_complete_output_cohort(&self,fd:std::os::fd::BorrowedFd<'_>,
        lease:crate::native_presentation_guard::PresentationToken,
        expected:&[ScanoutProjection])->Result<(),Box<dyn Error>> {
        let routes=self.routes.active.iter().map(|route|
            (u32::from(route.connector),u32::from(route.crtc),u32::from(route.original_fb)))
            .collect::<Vec<_>>();
        verify_fresh_installed_output_receipts(self.generation,&routes,&self.receipts)?;
        self.verify_live_scanout(fd,lease,expected)
    }
    pub fn verify_live_scanout(&self,fd:std::os::fd::BorrowedFd<'_>,
        lease:crate::native_presentation_guard::PresentationToken,
        expected:&[ScanoutProjection])->Result<(),Box<dyn Error>> {
        use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
            verify_unchanged_scanout_epoch};
        if self.lease!=lease || self.projections!=expected || self.generation==0 {
            return Err("installed scale receipt belongs to a different presentation".into());
        }
        self.readback_modes()?;
        let card=BorrowedPreviewCard(fd);
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(&card)?;
        routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
        timings.sort_unstable_by_key(|t|u32::from(t.crtc));
        verify_unchanged_scanout_epoch(&self.routes,&self.timings,&routes,&timings)?;
        for route in &routes.active {
            if crate::native_atomic_output_test::read_orientation(&card,*route)?!=OutputOrientation::Normal {
                return Err("unrotated scale repaint no longer matches the original plane".into());
            }
        }
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(())
    }
}

/// Cohort-level receipt check independent of renderer ordering, suitable
/// for both the current VM pair and the eventual physical route count.
/// Does not grant device, renderer or login authority.
fn verify_fresh_installed_output_receipts(generation:u64,
    routes:&[(u32,u32,u32)],
    receipts:&[crate::native_output_dispatch::MultiOutputFlipReceipt],
)->Result<(),&'static str> {
    use crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS;
    use std::collections::BTreeSet;
    if generation==0 || !(1..=MAX_ACTIVE_DRM_OUTPUTS).contains(&routes.len()) ||
        receipts.len()!=routes.len() {
        return Err("fresh installed output proof has an incomplete cohort");
    }
    let mut connectors=BTreeSet::new();
    let mut crtcs=BTreeSet::new();
    let mut fbs=BTreeSet::new();
    let mut expected=BTreeSet::new();
    for &(connector,crtc,fb) in routes {
        if connector==0 || crtc==0 || fb==0 || !connectors.insert(connector) ||
            !crtcs.insert(crtc) || !fbs.insert(fb) {
            return Err("fresh installed output proof has ambiguous routes");
        }
        expected.insert((connector,crtc,fb));
    }
    for receipt in receipts {
        if receipt.generation!=generation ||
            !expected.remove(&(receipt.connector.into(),receipt.crtc.into(),receipt.framebuffer.into())) {
            return Err("fresh installed output proof has stale, duplicate or foreign receipt");
        }
    }
    if !expected.is_empty() {return Err("fresh installed output proof omitted an acquired route");}
    Ok(())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum InstalledSameModeChange { ScaleOnly, SoftwareOrientation }

/// A same-raw-mode transaction is never permission to resize a GBM BO
/// or change physical timings. Only a single selected scale OR a single
/// software orientation can change, with the entire horizontal logical
/// cohort reflowed at its exact fractional extent.
fn validate_installed_same_mode_change(before:&[ScanoutProjection],after:&[ScanoutProjection],
    kind:InstalledSameModeChange)->bool {
    use crate::output_scale::{installed_same_mode_updates,InstalledSameModeChange as PublicationChange};
    let selected=before.iter().find_map(|old|{
        let a=old.native_head();
        let new=after.iter().find(|p|p.native_head().id==a.id)?;
        let changed=match kind {
            InstalledSameModeChange::ScaleOnly=>a.scale!=new.native_head().scale,
            InstalledSameModeChange::SoftwareOrientation=>old.orientation()!=new.orientation(),
        };
        changed.then_some(a.id)
    });
    let Some(selected)=selected else {return false;};
    let publication=match kind {
        InstalledSameModeChange::ScaleOnly=>PublicationChange::Scale,
        InstalledSameModeChange::SoftwareOrientation=>PublicationChange::Orientation,
    };
    installed_same_mode_updates(before,after,selected,publication).is_ok()
}

#[cfg(test)]
#[test]
fn installed_scale_plan_same_mode_renderer_gate_preserves_raw_swapchains() {
    use crate::output_scale::OutputScale120;
    let projection=|id,x,w,h,scale,orientation|ScanoutProjection::new(ScaledOutput{
        id,logical_x:x,logical_y:0,physical_width:w,physical_height:h,
        scale:OutputScale120::new(scale).unwrap()
    },orientation).unwrap();
    let normal=OutputOrientation::Normal;
    let rotated=OutputOrientation::Degrees90;
    let before=vec![projection(36,0,1280,800,120,normal),projection(43,1280,1024,768,180,normal)];
    let after=vec![projection(36,0,1280,800,120,rotated),projection(43,800,1024,768,180,normal)];
    let kind=InstalledSameModeChange::SoftwareOrientation;
    assert!(validate_installed_same_mode_change(&before,&after,kind));
    assert!(validate_installed_same_mode_change(&after,&before,kind));
    assert!(!validate_installed_same_mode_change(&before,&after,InstalledSameModeChange::ScaleOnly));
    let scaled=vec![projection(36,0,1280,800,150,normal),projection(43,1024,1024,768,180,normal)];
    assert!(validate_installed_same_mode_change(&before,&scaled,InstalledSameModeChange::ScaleOnly));
    assert!(!validate_installed_same_mode_change(&before,&scaled,kind));
    let raw_resize=vec![projection(36,0,1024,768,120,rotated),projection(43,768,1024,768,180,normal)];
    let both=vec![projection(36,0,1280,800,120,rotated),projection(43,800,1024,768,180,rotated)];
    let combined=vec![projection(36,0,1280,800,150,rotated),projection(43,640,1024,768,180,normal)];
    let stale_seam=vec![after[0],before[1]];
    let foreign=vec![after[0],projection(99,800,1024,768,180,normal)];
    for rejected in [raw_resize,both,combined,stale_seam,foreign,before.clone()] {
        assert!(!validate_installed_same_mode_change(&before,&rejected,kind));
    }
}

/// Preserve the installed scale path; rotation remains a distinct,
/// explicitly selected same-mode transaction, never implicitly enabled
/// by a scale request.
fn repaint_installed_scale_layout(
    card:&DrmDeviceFd,flips:&mut NativeMultiOutputFlips<'_,DrmDeviceFd>,
    swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    plan:&crate::output_scale::PreparedInstalledScaleLayout,
    lease:crate::native_presentation_guard::PresentationToken,generation:u64,
    draw:impl FnMut(ScanoutProjection,framebuffer::Handle)->Result<(),String>,
    guard:&mut dyn FnMut()->Result<(),String>,
)->Result<InstalledScaleScanoutProof,Box<dyn Error>> {
    repaint_installed_same_mode_layout(card,flips,swapchains,plan,lease,generation,
        InstalledSameModeChange::ScaleOnly,draw,guard)
}

/// Same-mode scale/software-rotation transition: actual complete-cohort
/// TEST_ONLY, draw each raw-sized owned inactive front with its explicit
/// projection, match events and independently read back the live cohort.
/// A caller must separately stage and verify the full shell/Wayland scene.
fn repaint_installed_same_mode_layout(
    card:&DrmDeviceFd,flips:&mut NativeMultiOutputFlips<'_,DrmDeviceFd>,
    swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    plan:&crate::output_scale::PreparedInstalledScaleLayout,
    lease:crate::native_presentation_guard::PresentationToken,generation:u64,
    kind:InstalledSameModeChange,
    mut draw:impl FnMut(ScanoutProjection,framebuffer::Handle)->Result<(),String>,
    guard:&mut dyn FnMut()->Result<(),String>,
)->Result<InstalledScaleScanoutProof,Box<dyn Error>> {
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
        verify_unchanged_scanout_epoch};
    use crate::native_atomic_output_test::{ActiveTarget,test_active_targets};
    guard()?;
    let (epoch,fronts)=flips.checked_current_fronts()?;
    if generation==0 || !flips.dirty_outputs().is_empty() {
        return Err("scale repaint requires a settled original scene".into());
    }
    let previous=flips.scaled_layout().projections().to_vec();
    let candidate=plan.candidate_if_current(flips.scaled_layout())
        .map_err(|e|format!("scale repaint plan is stale: {e:?}"))?.to_vec();
    if !validate_installed_same_mode_change(&previous,&candidate,kind) {
        return Err("display repaint requires exactly one qualified same-raw-mode change".into());
    }
    let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(card)?;
    routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
    timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    let mut targets=Vec::new();
    for route in &routes.active {
        let id=u32::from(route.connector);
        if crate::native_atomic_output_test::read_orientation(card,*route)?!=OutputOrientation::Normal {
            return Err("unrotated scale repaint cannot change the hardware plane".into());
        }
        if !fronts.contains(&(id,u32::from(route.crtc),u32::from(route.original_fb))) {
            return Err("scale repaint lost its settled original front".into());
        }
        let pair=swapchains.iter().find(|(connector,_)|*connector==route.connector)
            .ok_or("scale repaint has no original swapchain")?.1;
        if pair[0]==pair[1] || !pair.contains(&route.original_fb) {
            return Err("scale repaint front is not in the original swapchain".into());
        }
        let back=pair.into_iter().find(|fb|*fb!=route.original_fb)
            .ok_or("scale repaint has no inactive owned framebuffer")?;
        targets.push(ActiveTarget{route:*route,owned_framebuffer:back});
    }
    if targets.len()!=candidate.len() || targets.len()!=fronts.len() {
        return Err("scale repaint does not cover the acquired CRTC set".into());
    }
    test_active_targets(card,&targets,&mut *guard)?;
    guard()?;
    if !flips.reconfigure_projected_layout(candidate.clone())? {
        return Err("prepared scale mapping was not adopted by the renderer".into());
    }
    if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|out,fb,_|{
        guard()?;
        let id=out.native_head().id;
        if !targets.iter().any(|target|u32::from(target.route.connector)==id &&
            target.owned_framebuffer==fb) {
            return Err("scale repaint selected an untested back buffer".into());
        }
        draw(out,fb)?;
        guard()
    })?!=targets.len() {
        return Err("scale repaint did not submit the whole output cohort".into());
    }
    let mut seen=std::collections::BTreeSet::new();
    let mut receipts=Vec::new();
    while seen.len()!=targets.len() {
        guard()?;
        flips.check_deadlines(Instant::now())?;
        if !drm_readable(card)? {continue;}
        for receipt in flips.receive_ready()? {
            if receipt.generation!=generation ||
                !targets.iter().any(|target|target.route.connector==receipt.connector &&
                    target.route.crtc==receipt.crtc && target.owned_framebuffer==receipt.framebuffer) ||
                !seen.insert(u32::from(receipt.connector)) {
                return Err("scale repaint received a foreign or duplicate KMS event".into());
            }
            println!("MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation={} connector={} crtc={} fb={}",
                receipt.generation,u32::from(receipt.connector),u32::from(receipt.crtc),u32::from(receipt.framebuffer));
            receipts.push(receipt);
        }
    }
    guard()?;
    let (after_epoch,after_fronts)=flips.checked_current_fronts()?;
    if after_epoch!=epoch || !flips.dirty_outputs().is_empty() ||
        flips.scaled_layout().projections()!=candidate.as_slice() ||
        after_fronts.len()!=targets.len() || targets.iter().any(|target|!after_fronts.contains(&(
            u32::from(target.route.connector),u32::from(target.route.crtc),u32::from(target.owned_framebuffer)))) {
        return Err("scale repaint did not settle to its verified cohort".into());
    }
    for route in &mut routes.active {
        route.original_fb=targets.iter().find(|target|target.route.connector==route.connector)
            .ok_or("scale repaint target disappeared")?.owned_framebuffer;
    }
    let (mut live,mut live_timings)=inspect_stable_active_outputs_with_timings(card)?;
    live.active.sort_unstable_by_key(|r|u32::from(r.connector));
    live_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    verify_unchanged_scanout_epoch(&routes,&timings,&live,&live_timings)?;
    guard()?;
    let proof=InstalledScaleScanoutProof{lease,epoch,generation,projections:candidate,routes,timings,receipts};
    proof.readback_modes()?;
    Ok(proof)
}

/// A raw-extent leg consumes a separately allocated destination swapchain.
/// The old pair must remain owned until the bridge has verified publication
/// and the preview settles. Neither the modeset event nor a prepaint is a
/// Wayland frame ACK: the adopted dispatcher must complete a fresh dirty
/// repaint on both genuine CRTCs before returning the scene proof.
#[allow(dead_code)]
fn repaint_installed_resolution_layout(
    card:&DrmDeviceFd,flips:&mut NativeMultiOutputFlips<'_,DrmDeviceFd>,
    old_pairs:&[(connector::Handle,[framebuffer::Handle;2])],
    next_pairs:&[(connector::Handle,[framebuffer::Handle;2])],
    prepared:&crate::PreparedInstalledResolution,
    original:&crate::output_scale::ScaledDesktopLayout,
    staged:&crate::output_scale::ScaledDesktopLayout,
    lease:crate::native_presentation_guard::PresentationToken,
    generation:u64,restored:bool,uncertain:&std::sync::atomic::AtomicBool,
    mut draw:impl FnMut(ScanoutProjection,framebuffer::Handle)->Result<(),String>,
    mut adopt_owned_pair:impl FnMut()->Result<(),String>,
    guard:&mut dyn FnMut()->Result<(),String>,
)->Result<InstalledScaleScanoutProof,Box<dyn Error>> {
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
        verify_unchanged_scanout_epoch};
    use crate::native_atomic_output_test::{ActiveTarget,apply_installed_resolution_leg};
    guard()?;
    let (epoch,fronts)=flips.checked_current_fronts()?;
    let scope=crate::native_mode_preview::ModePreviewEpoch{presentation:lease,
        routing_revision:epoch.generation().get()};
    let trial=prepared.layout.candidate_if_current(original)
        .map_err(|_|"resolution lost its original layout revision")?;
    let expected=if restored {original.projections()} else {trial};
    let count=expected.len();
    if generation==0 || count==0 || count>crate::output_layout::MAX_LAYOUT_OUTPUTS ||
        staged.projections()!=expected || old_pairs.len()!=count ||
        next_pairs.len()!=count || fronts.len()!=count || !flips.dirty_outputs().is_empty() {
        return Err("resolution requires exact staged complete scene and settled swapchains".into());
    }
    let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(card)?;
    routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
    timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    let mut targets=Vec::new();
    let mut inventory=std::collections::BTreeSet::new();
    for route in &routes.active {
        let id=u32::from(route.connector);
        let pair=|pairs:&[(connector::Handle,[framebuffer::Handle;2])]| {
            let mut matching=pairs.iter().filter(|(connector,_)|*connector==route.connector);
            let (_,pair)=matching.next().ok_or("resolution lost a connector swapchain")?;
            if matching.next().is_some() || pair[0]==pair[1] {
                return Err("resolution found a duplicate swapchain");
            }
            Ok(*pair)
        };
        let old=pair(old_pairs)?;
        let next=pair(next_pairs)?;
        if !old.contains(&route.original_fb) ||
            !fronts.contains(&(id,u32::from(route.crtc),u32::from(route.original_fb))) ||
            next.iter().any(|fb|!inventory.insert(u32::from(*fb))) ||
            (if id==prepared.connector {
                next.iter().any(|fb|old.contains(fb) || old_pairs.iter().any(|(_,pair)|pair.contains(fb)))
            } else {next!=old}) {
            return Err("resolution candidate does not own exactly one distinct raw-size pair".into());
        }
        let back=next.into_iter().find(|fb|*fb!=route.original_fb)
            .ok_or("resolution has no inactive destination framebuffer")?;
        let mapping=*expected.iter().find(|p|p.native_head().id==id)
            .ok_or("resolution candidate lost an acquired projection")?;
        guard()?;
        draw(mapping,back)?;
        targets.push(ActiveTarget{route:*route,owned_framebuffer:back});
    }
    if targets.len()!=count || inventory.len()!=count*2 {
        return Err("resolution candidate does not cover the original CRTC cohort".into());
    }
    let receipt=apply_installed_resolution_leg(card,prepared,original,flips.scaled_layout(),
        &targets,scope,generation,restored,uncertain,&mut *guard)?;
    for (crtc,sequence) in &receipt.events {
        println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation={generation} restored={restored} crtc={} sequence={sequence}",
            u32::from(*crtc));
    }
    flips.adopt_installed_resolution(&receipt,next_pairs,staged,&mut *guard)?;
    // Ownership changes only after the actual retained modeset receipt
    // and dispatcher have checked the new live CRTC pair. On error the
    // caller's uncertainty must remain armed and all BOs stay retained.
    adopt_owned_pair()?;
    let after=receipt.after.active.iter().map(|route|{
        let pair=next_pairs.iter().find(|(connector,_)|*connector==route.connector)
            .ok_or("resolution repaint lost an adopted swapchain")?.1;
        let fb=pair.into_iter().find(|fb|*fb!=route.original_fb)
            .ok_or("resolution repaint lost an inactive adopted framebuffer")?;
        Ok::<_,Box<dyn Error>>(ActiveTarget{route:*route,owned_framebuffer:fb})
    }).collect::<Result<Vec<_>,_>>()?;
    if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|out,fb,_|{
        guard()?;
        if !after.iter().any(|target|u32::from(target.route.connector)==out.native_head().id &&
            target.owned_framebuffer==fb) {
            return Err("resolution repaint selected a framebuffer outside the new pair".into());
        }
        draw(out,fb)?;
        guard()
    })?!=after.len() {
        return Err("resolution repaint missed an acquired output".into());
    }
    let mut seen=std::collections::BTreeSet::new();
    let mut receipts=Vec::new();
    while seen.len()!=after.len() {
        guard()?;
        flips.check_deadlines(Instant::now())?;
        if !drm_readable(card)? {continue;}
        for frame in flips.receive_ready()? {
            if frame.generation!=generation ||
                !after.iter().any(|target|target.route.connector==frame.connector &&
                    target.route.crtc==frame.crtc && target.owned_framebuffer==frame.framebuffer) ||
                !seen.insert(u32::from(frame.connector)) {
                return Err("resolution repaint received an unrelated frame completion".into());
            }
            println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS generation={} connector={} crtc={} fb={}",
                frame.generation,u32::from(frame.connector),u32::from(frame.crtc),u32::from(frame.framebuffer));
            receipts.push(frame);
        }
    }
    let (live_epoch,live_fronts)=flips.checked_current_fronts()?;
    if live_epoch!=epoch || !flips.dirty_outputs().is_empty() ||
        flips.scaled_layout().projections()!=expected || live_fronts.len()!=after.len() ||
        after.iter().any(|target|!live_fronts.contains(&(u32::from(target.route.connector),
            u32::from(target.route.crtc),u32::from(target.owned_framebuffer)))) {
        return Err("resolution full repaint failed to settle within the original lease".into());
    }
    routes=receipt.after;
    timings=receipt.after_timings;
    for route in &mut routes.active {
        route.original_fb=after.iter().find(|target|target.route.connector==route.connector)
            .ok_or("resolution lost its final repaint target")?.owned_framebuffer;
    }
    let (mut live,mut live_timings)=inspect_stable_active_outputs_with_timings(card)?;
    routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
    timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    live.active.sort_unstable_by_key(|r|u32::from(r.connector));
    live_timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    verify_unchanged_scanout_epoch(&routes,&timings,&live,&live_timings)?;
    guard()?;
    let proof=InstalledScaleScanoutProof{lease,epoch,generation,projections:expected.to_vec(),routes,timings,receipts};
    proof.readback_modes()?;
    Ok(proof)
}

/// Complete a genuinely detached survivor on the same live master FD,
/// but a newly allocated routing epoch. The caller has already staged
/// the latest retained scene (including explicit shell reflow), and
/// independently verified original layer binding authority. No old
/// frame credit or old preview decision can escape this repaint.
#[allow(dead_code)]
fn repaint_installed_withdrawal(
    card:&DrmDeviceFd,flips:&mut NativeMultiOutputFlips<'_,DrmDeviceFd>,
    receipt:&crate::native_atomic_output_test::InstalledWithdrawalReceipt,
    staged:&crate::output_scale::ScaledDesktopLayout,
    restore:Option<ScanoutProjection>,
    raw_restore:Option<&crate::native_atomic_output_test::InstalledWithdrawalRawRestore>,
    lease:crate::native_presentation_guard::PresentationToken,
    mut draw:impl FnMut(ScanoutProjection,framebuffer::Handle)->Result<(),String>,
    guard:&mut dyn FnMut()->Result<(),String>,
)->Result<(InstalledScaleScanoutProof,crate::native_presentation_guard::InstalledSurvivorProof),Box<dyn Error>> {
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
    if receipt.scope.presentation!=lease ||
        flips.presentation_epoch().is_none_or(|epoch|epoch.generation().get()!=receipt.scope.routing_revision) {
        return Err("withdrawal repaint lost original presentation and routing identity".into());
    }
    let old_front=receipt.survivor.original_fb;
    let back=receipt.survivor_owned.into_iter().find(|fb|*fb!=old_front)
        .ok_or("withdrawal repaint has no original inactive survivor buffer")?;
    let id=u32::from(receipt.survivor.connector);
    let [projection]=staged.projections() else {return Err("withdrawal repaint requires exactly one output".into());};
    if projection.native_head().id!=id {
        return Err("withdrawal repaint targets a foreign output".into());
    }
    guard()?;
    receipt.verify_current(card,&mut *guard)?;
    let epoch=if let Some(raw)=raw_restore {
        let baseline=restore.ok_or("raw withdrawal rollback lacks original projection")?;
        flips.adopt_installed_withdrawal_raw_restored(raw,staged,baseline,&mut *guard)?
    } else {
        flips.adopt_installed_withdrawal(receipt,staged,restore,&mut *guard)?
    };
    if flips.render_projected_dirty_outputs(receipt.generation,Duration::from_secs(3),|out,fb,_|{
        guard()?;
        if out!=*projection || fb!=back {return Err("withdrawal repaint selected a foreign surviving FB".into());}
        draw(out,fb)?;
        guard()
    })?!=1 {
        return Err("withdrawal repaint did not submit the real surviving CRTC".into());
    }
    let mut frames=Vec::new();
    while frames.is_empty() {
        guard()?;
        flips.check_deadlines(Instant::now())?;
        if !drm_readable(card)? {continue;}
        for frame in flips.receive_ready()? {
            if !frames.is_empty() || frame.generation!=receipt.generation ||
                frame.connector!=receipt.survivor.connector || frame.crtc!=receipt.survivor.crtc ||
                frame.framebuffer!=back {
                return Err("withdrawal repaint received a foreign or duplicate CRTC event".into());
            }
            frames.push(frame);
        }
    }
    let (observed,fronts)=flips.checked_current_fronts()?;
    if epoch!=observed || !flips.dirty_outputs().is_empty() ||
        fronts!=vec![(id,u32::from(receipt.survivor.crtc),u32::from(back))] ||
        flips.scaled_layout().projections()!=staged.projections() {
        return Err("withdrawal repaint did not settle to the exact surviving projection".into());
    }
    if let Some(raw)=raw_restore {
        raw.verify_survivor_front(card,back,&mut *guard)?;
    } else {
        receipt.verify_survivor_front(card,back,&mut *guard)?;
    }
    let (routes,timings)=inspect_stable_active_outputs_with_timings(card)?;
    let mut survivor=receipt.survivor;survivor.original_fb=back;
    verify_unchanged_scanout_epoch(
        &crate::native_output_topology::NativeOutputTopology{active:vec![survivor]},
        std::slice::from_ref(&receipt.survivor_timing),&routes,&timings)?;
    let proof=InstalledScaleScanoutProof{lease,epoch,generation:receipt.generation,
        projections:staged.projections().to_vec(),routes,timings,receipts:frames};
    proof.verify_live_scanout(card.as_fd(),lease,staged.projections())?;
    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_REPAINT generation={} connector={} crtc={} fb={}",
        receipt.generation,id,u32::from(receipt.survivor.crtc),u32::from(back));
    let key=crate::native_presentation_guard::InstalledTopologyKey{
        previous_routing:receipt.scope.routing_revision,generation:receipt.generation,survivor:id,
        removed:u32::from(receipt.removed.connector)};
    let actual=proof.receipts.first().ok_or("withdrawal omitted its actual repaint event")?;
    let survivor=crate::native_presentation_guard::InstalledSurvivorProof::from_verified_flip(
        lease,key,epoch.generation().get(),u32::from(old_front),actual)
        .ok_or("withdrawal cannot mint a fresh survivor proof")?;
    Ok((proof,survivor))
}

/// Actual full retained-scene repaint after a genuine returning known
/// connector was attached. First acquire a fresh dispatcher epoch and
/// bind the exact two owned swapchains; both genuine new flips are
/// required and neither contributes ordinary frame callback credit.
#[allow(dead_code)]
fn repaint_installed_reconnect(
    card:&DrmDeviceFd,flips:&mut NativeMultiOutputFlips<'_,DrmDeviceFd>,
    receipt:&crate::native_atomic_output_test::InstalledReconnectReceipt,
    staged:&crate::output_scale::ScaledDesktopLayout,
    lease:crate::native_presentation_guard::PresentationToken,generation:u64,
    mut draw:impl FnMut(ScanoutProjection,framebuffer::Handle)->Result<(),String>,
    guard:&mut dyn FnMut()->Result<(),String>,
)->Result<(InstalledScaleScanoutProof,crate::native_presentation_guard::InstalledReconnectProof),Box<dyn Error>> {
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
    use crate::native_presentation_guard::{InstalledReconnectKey,InstalledReconnectProof};
    let plan=&receipt.plan;
    if plan.scope.presentation!=lease || generation==0 ||
        flips.presentation_epoch().is_none_or(|epoch|epoch.generation().get()!=plan.scope.routing_revision) ||
        staged.projections().len()!=2 {return Err("reconnect repaint lost original survivor admission".into());}
    let survivor_pair=receipt.survivor_owned();
    let survivor_back=survivor_pair.into_iter().find(|fb|*fb!=plan.survivor.original_fb)
        .ok_or("reconnect lost exact survivor inactive buffer")?;
    let returning_back=receipt.new_pair[1];
    let survivor_id=u32::from(plan.survivor.connector);
    let returning_id=u32::from(plan.returning.connector);
    let expected=[
        (plan.survivor.connector,plan.survivor.crtc,plan.survivor.original_fb,survivor_back),
        (plan.returning.connector,plan.returning.crtc,receipt.new_pair[0],returning_back),
    ];
    guard()?;
    receipt.verify_repaint_fronts(card,&[(expected[0].0,expected[0].2),(expected[1].0,expected[1].2)],&mut *guard)?;
    let epoch=flips.adopt_installed_reconnect(receipt,staged,&mut *guard)?;
    if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|out,fb,_|{
        guard()?;
        if !expected.iter().any(|(connector,_,_,back)|u32::from(*connector)==out.native_head().id && *back==fb) {
            return Err("reconnect repaint selected a foreign owned buffer".into());
        }
        draw(out,fb)?;
        guard()
    })?!=2 {return Err("reconnect repaint did not submit both actual CRTCs".into());}
    let mut frames=Vec::new();
    while frames.len()<2 {
        guard()?;
        flips.check_deadlines(Instant::now())?;
        if !drm_readable(card)? {continue;}
        for frame in flips.receive_ready()? {
            if frames.iter().any(|old:&crate::native_output_dispatch::MultiOutputFlipReceipt|old.connector==frame.connector) ||
                frame.generation!=generation ||
                !expected.iter().any(|(connector,crtc,_,back)|frame.connector==*connector && frame.crtc==*crtc && frame.framebuffer==*back) {
                return Err("reconnect repaint received duplicate or foreign CRTC receipt".into());
            }
            println!("MELANIA_NATIVE_INSTALLED_RECONNECT_REPAINT_KMS generation={generation} connector={} crtc={} fb={}",
                u32::from(frame.connector),u32::from(frame.crtc),u32::from(frame.framebuffer));
            frames.push(frame);
        }
    }
    let (observed,fronts)=flips.checked_current_fronts()?;
    if epoch!=observed || !flips.dirty_outputs().is_empty() ||
        fronts.len()!=2 || !expected.iter().all(|(connector,crtc,_,back)|
            fronts.contains(&(u32::from(*connector),u32::from(*crtc),u32::from(*back)))) ||
        flips.scaled_layout().projections()!=staged.projections() {
        return Err("reconnect repaint did not settle to both exact new-route projections".into());
    }
    let owned_fronts=expected.iter().map(|(connector,_,_,back)|(*connector,*back)).collect::<Vec<_>>();
    receipt.verify_repaint_fronts(card,&owned_fronts,&mut *guard)?;
    let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(card)?;
    routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
    timings.sort_unstable_by_key(|t|u32::from(t.crtc));
    let mut actual=receipt.routes.clone();
    for route in &mut actual.active {
        route.original_fb=owned_fronts.iter().find(|(connector,_)|*connector==route.connector)
            .ok_or("reconnect lost actual successor front")?.1;
    }
    verify_unchanged_scanout_epoch(&actual,&receipt.timings,&routes,&timings)?;
    let scanout=InstalledScaleScanoutProof{lease,epoch,generation,projections:staged.projections().to_vec(),routes,timings,receipts:frames};
    scanout.verify_live_scanout(card.as_fd(),lease,staged.projections())?;
    let key=InstalledReconnectKey{previous_routing:plan.scope.routing_revision,generation,survivor:survivor_id,returning:returning_id};
    let original_fronts=expected.map(|(connector,crtc,old,_)|(u32::from(connector),u32::from(crtc),u32::from(old)));
    let proof=InstalledReconnectProof::from_verified_flips(lease,key,epoch.generation().get(),original_fronts,scanout.verified_receipts())
        .ok_or("reconnect cannot mint actual two-CRTC fresh proof")?;
    println!("MELANIA_NATIVE_INSTALLED_RECONNECT_FRESH_REPAINT generation={generation} survivor={survivor_id} returning={returning_id}");
    Ok((scanout,proof))
}

/// Independent bridge publication for an actually detached survivor.
/// Contains the original same-master withdrawal evidence and one genuine
/// new-route full repaint; never a synthetic or ordinary frame ACK.
pub struct InstalledWithdrawalSceneNotice {
    pub key:crate::native_presentation_guard::InstalledTopologyKey,
    pub discarded_trial:Option<u64>,
    pub before:crate::native_presentation_guard::PresentationToken,
    pub proof:crate::native_presentation_guard::InstalledSurvivorProof,
    pub scanout:InstalledScaleScanoutProof,
    pub viewport:GpuViewport,
    pub rects:Vec<(u64,crate::retained_gpu_layout::GpuRect)>,
    pub observed:std::sync::mpsc::SyncSender<crate::native_presentation_guard::PresentationToken>,
    receipt:crate::native_atomic_output_test::InstalledWithdrawalReceipt,
    raw_restore:Option<crate::native_atomic_output_test::InstalledWithdrawalRawRestore>,
}
impl InstalledWithdrawalSceneNotice {
    pub fn raw_restored(&self)->bool {self.raw_restore.is_some()}
    pub fn verify_live_scanout(&self,fd:std::os::fd::BorrowedFd<'_>,
        expected:&[ScanoutProjection])->Result<(),Box<dyn Error>> {
        let [projection]=expected else {return Err("withdrawal publication requires one exact surviving projection".into());};
        let [frame]=self.scanout.verified_receipts() else {return Err("withdrawal publication requires only actual survivor repaint".into());};
        let (crtc,old_fb,actual_fb)=self.proof.scanout();
        if self.key!=self.proof.scope() || self.key.survivor!=projection.native_head().id ||
            self.key.removed!=u32::from(self.receipt.removed.connector) ||
            self.receipt.scope.presentation!=self.before ||
            self.receipt.scope.routing_revision!=self.key.previous_routing ||
            self.scanout.preview_epoch().routing_revision!=self.proof.routing_revision() ||
            self.scanout.preview_epoch().presentation!=self.before ||
            self.receipt.generation!=self.key.generation || frame.generation!=self.key.generation ||
            frame.crtc!=self.receipt.survivor.crtc || crtc!=u32::from(frame.crtc) ||
            old_fb!=u32::from(self.receipt.survivor.original_fb) || actual_fb!=u32::from(frame.framebuffer) {
            return Err("withdrawal publication lost the same original proof or new routing epoch".into());
        }
        let card=BorrowedPreviewCard(fd);
        if let Some(raw)=self.raw_restore.as_ref() {
            if raw.restored.scope!=self.receipt.scope || raw.restored.generation!=self.key.generation ||
                raw.restored.survivor!=self.receipt.survivor ||
                raw.restored.survivor_timing!=self.receipt.survivor_timing ||
                raw.restored.survivor_owned!=self.receipt.survivor_owned || raw.detached.removed!=self.receipt.removed ||
                self.discarded_trial.is_none() {
                return Err("raw survivor rollback publication lost detached predecessor or actual restored timing".into());
            }
            raw.verify_survivor_front(&card,frame.framebuffer,||Ok(()))?;
        } else {
            self.receipt.verify_survivor_front(&card,frame.framebuffer,||Ok(()))?;
        }
        self.scanout.verify_live_scanout(fd,self.before,expected)?;
        Ok(())
    }
}

/// Independent bridge publication of the actual returning connector.
pub struct InstalledReconnectSceneNotice {
    pub key:crate::native_presentation_guard::InstalledReconnectKey,
    pub before:crate::native_presentation_guard::PresentationToken,
    pub proof:crate::native_presentation_guard::InstalledReconnectProof,
    pub scanout:InstalledScaleScanoutProof,
    pub viewport:GpuViewport,
    pub rects:Vec<(u64,crate::retained_gpu_layout::GpuRect)>,
    pub observed:std::sync::mpsc::SyncSender<crate::native_presentation_guard::PresentationToken>,
    receipt:crate::native_atomic_output_test::InstalledReconnectReceipt,
}
impl InstalledReconnectSceneNotice {
    pub fn verify_live_scanout(&self,fd:std::os::fd::BorrowedFd<'_>,
        expected:&[ScanoutProjection])->Result<(),Box<dyn Error>> {
        let plan=&self.receipt.plan;
        if expected.len()!=2 || self.key!=self.proof.scope() ||
            self.key.previous_routing!=plan.scope.routing_revision || self.before!=plan.scope.presentation ||
            self.key.survivor!=u32::from(plan.survivor.connector) ||
            self.key.returning!=u32::from(plan.returning.connector) ||
            self.scanout.preview_epoch().routing_revision!=self.proof.routing_revision() ||
            self.scanout.preview_epoch().presentation!=self.before ||
            self.scanout.verified_receipts().len()!=2 ||
            self.scanout.verified_receipts().iter().any(|frame|frame.generation!=self.key.generation) {
            return Err("reconnect publication lacks exact returning and surviving repaint scope".into());
        }
        let expected_previous=[
            (self.key.survivor,u32::from(plan.survivor.crtc),u32::from(plan.survivor.original_fb)),
            (self.key.returning,u32::from(plan.returning.crtc),u32::from(self.receipt.new_pair[0])),
        ];
        let fronts=self.proof.scanout();
        let mut current=Vec::new();
        for (connector,crtc,old,actual) in fronts {
            if !expected_previous.contains(&(connector,crtc,old)) ||
                !self.scanout.verified_receipts().iter().any(|frame|
                    u32::from(frame.connector)==connector && u32::from(frame.crtc)==crtc &&
                    u32::from(frame.framebuffer)==actual) {
                return Err("reconnect publication mismatched actual paired flip receipt".into());
            }
            current.push((drm::control::from_u32(connector).ok_or("invalid reconnect connector")?,
                drm::control::from_u32(actual).ok_or("invalid reconnect framebuffer")?));
        }
        let card=BorrowedPreviewCard(fd);
        self.receipt.verify_repaint_fronts(&card,&current,||Ok(()))?;
        self.scanout.verify_live_scanout(fd,self.before,expected)?;
        Ok(())
    }
}

/// One verified change to the same two Wayland globals. The worker does
/// not release the matching stream frame before the bridge consumes it.
pub struct QemuLiveModeNotice {
    pub epoch:crate::native_presentation_guard::PresentationToken,
    pub catalog_revision:u64,
    pub restored:bool,
    pub kept:bool,
    pub rearm_after_keep:bool,
    pub outputs:Vec<QemuVerifiedOutput>,
    pub viewport:GpuViewport,
    pub rects:Vec<(u64,crate::retained_gpu_layout::GpuRect)>,
    pub observed:std::sync::mpsc::SyncSender<()>,
}
pub enum QemuLiveModeEvent {
    Preview(QemuLiveModeNotice),
    Withdrawal(QemuLiveWithdrawalNotice),
    SelectedRefresh(QemuSelectedRefreshNotice),
    InstalledScale(InstalledScaleSceneNotice),
    InstalledWithdrawalAdmission{
        before:crate::native_presentation_guard::PresentationToken,
        key:crate::native_presentation_guard::InstalledTopologyKey,
        discarded_trial:Option<u64>,
        last:FrameIdentity,
        observed:std::sync::mpsc::SyncSender<Vec<crate::layer_surface_layout::LayerReflowRole>>,
    },
    InstalledWithdrawalScene(InstalledWithdrawalSceneNotice),
    InstalledReconnectAdmission{
        before:crate::native_presentation_guard::PresentationToken,
        key:crate::native_presentation_guard::InstalledReconnectKey,
        last:FrameIdentity,returning:ScanoutProjection,
        observed:std::sync::mpsc::SyncSender<()>,
    },
    InstalledReconnectScene(InstalledReconnectSceneNotice),
    InstalledRefresh(InstalledRefreshNotice),
    InstalledRefreshReady{control:std::sync::Arc<crate::InstalledRefreshControl>,generation:u64},
    InstalledRefreshSettled{control:std::sync::Arc<crate::InstalledRefreshControl>,generation:u64,restored:bool},
}
/// In-process witness for a settled retained-scene repaint. The receiver
/// independently checks the original seat FD and staged role geometry.
/// This handshake is not permission to submit or complete a client frame.
/// Only a bridge that has finished the exact ordinary KMS receipt and
/// fenced new submissions can initiate the trial at a stream boundary.
/// The existing scale path and the prospective installed orientation
/// path both carry an exact user choice. Orientation additionally pins
/// the catalog that was verified from the original owned DRM descriptor.
#[derive(Clone)]
pub enum InstalledGeometrySelection {
    Scale(melania_control::display_catalog::ScaleChoice),
    Orientation {
        choice:melania_control::display_catalog::DisplayChoice,
        catalog:std::sync::Arc<crate::InstalledOrientationCatalog>,
    },
    Refresh {
        choice:melania_control::display_catalog::DisplayChoice,
        catalog:std::sync::Arc<crate::InstalledOrientationCatalog>,
    },
    Resolution {
        choice:melania_control::display_catalog::DisplayChoice,
        catalog:std::sync::Arc<crate::InstalledOrientationCatalog>,
    },
}
impl InstalledGeometrySelection {
    pub fn connector(&self)->u32 {
        match self {Self::Scale(choice)=>choice.connector,Self::Orientation{choice,..}|Self::Refresh{choice,..}|Self::Resolution{choice,..}=>choice.connector}
    }
    fn same_transaction(&self,other:&Self)->bool {
        match (self,other) {
            (Self::Scale(a),Self::Scale(b))=>a==b,
            (Self::Orientation{choice:a,catalog:before},Self::Orientation{choice:b,catalog:after})|
            (Self::Refresh{choice:a,catalog:before},Self::Refresh{choice:b,catalog:after})|
            (Self::Resolution{choice:a,catalog:before},Self::Resolution{choice:b,catalog:after})=>
                a==b && std::sync::Arc::ptr_eq(before,after),
            _=>false,
        }
    }
    fn renderer_change(&self)->Result<InstalledSameModeChange,Box<dyn Error>> {
        match self {
            Self::Scale(_)=>Ok(InstalledSameModeChange::ScaleOnly),
            Self::Orientation{..}=>Ok(InstalledSameModeChange::SoftwareOrientation),
            Self::Refresh{..}|Self::Resolution{..}=>Err("raw timing cannot enter a same-mode geometry repaint".into()),
        }
    }
}
pub struct InstalledScaleRequest {
    pub lease:crate::native_presentation_guard::PresentationToken,
    pub last:FrameIdentity,
    pub choice:InstalledGeometrySelection,
    pub generation:u64,
    pub layer_reflow:Option<Vec<crate::layer_surface_layout::LayerReflowRole>>,
    pub restored:bool,
    pub kept:bool,
}
pub struct InstalledScaleSceneNotice {
    pub restored:bool,
    pub kept:bool,
    pub rejected:bool,
    pub proof:InstalledScaleScanoutProof,
    pub viewport:GpuViewport,
    pub rects:Vec<(u64,crate::retained_gpu_layout::GpuRect)>,
    pub observed:std::sync::mpsc::SyncSender<InstalledScaleScanoutProof>,
}
impl InstalledScaleSceneNotice {
    pub fn generation(&self)->u64 {self.proof.generation}
}
fn attest_installed_scale_scene(
    lane:&QemuLiveModeLane,proof:InstalledScaleScanoutProof,restored:bool,kept:bool,
    viewport:GpuViewport,scene:&RecoverableLogicalScene,
)->Result<InstalledScaleScanoutProof,Box<dyn Error>> {
    let (observed,ack)=std::sync::mpsc::sync_channel(1);
    let mut rects=scene.windows().iter().map(|role|(role.id,role.rect)).collect::<Vec<_>>();
    rects.sort_unstable_by_key(|(slot,_)|*slot);
    let generation=proof.generation;
    lane.1.try_send(QemuLiveModeEvent::InstalledScale(InstalledScaleSceneNotice{
        restored,kept,rejected:false,proof,viewport,rects,observed})).map_err(|_|"installed scale bridge unavailable")?;
    let proof=ack.recv_timeout(std::time::Duration::from_secs(2))?;
    if proof.lease!=lane.0 || proof.generation!=generation {
        return Err("installed scale bridge returned a stale receipt".into());
    }
    Ok(proof)
}
/// Notify the bridge of an unsuccessful pre-write trial only. This is
/// a proof of the unchanged original live fronts, not a compensating KMS
/// write, confirmation, ordinary presentation or new epoch.
fn attest_installed_resolution_rejection(
    lane:&QemuLiveModeLane,proof:InstalledScaleScanoutProof,viewport:GpuViewport,scene:&RecoverableLogicalScene,
)->Result<InstalledScaleScanoutProof,Box<dyn Error>> {
    let (observed,ack)=std::sync::mpsc::sync_channel(1);
    let mut rects=scene.windows().iter().map(|role|(role.id,role.rect)).collect::<Vec<_>>();
    rects.sort_unstable_by_key(|(slot,_)|*slot);
    let generation=proof.generation;
    lane.1.try_send(QemuLiveModeEvent::InstalledScale(InstalledScaleSceneNotice{
        restored:false,kept:false,rejected:true,proof,viewport,rects,observed}))
        .map_err(|_|"resolution rejection bridge unavailable")?;
    let proof=ack.recv_timeout(std::time::Duration::from_secs(2))?;
    if proof.lease!=lane.0 || proof.generation!=generation || !proof.receipts.is_empty() {
        return Err("resolution rejection received a stale or presented proof".into());
    }
    Ok(proof)
}
pub struct QemuSelectedRefreshNotice {
    pub publication:crate::native_output_dispatch::SelectedRefreshPublication,
    pub observed:std::sync::mpsc::SyncSender<crate::native_output_dispatch::SelectedRefreshPublished>,
}
/// Exact same-raw-size KMS selected refresh event. The bridge verifies
/// the original acquired cohort independently before publishing, and
/// acknowledges this very cookie. No ordinary frame callback is implied.
pub struct InstalledRefreshNotice {
    pub publication:crate::native_output_dispatch::SelectedRefreshPublication,
    pub control:std::sync::Arc<crate::InstalledRefreshControl>,
    pub restored:bool,
    pub generation:u64,
    pub observed:std::sync::mpsc::SyncSender<crate::native_output_dispatch::SelectedRefreshPublished>,
}
pub type QemuLiveModeLane=(crate::native_presentation_guard::PresentationToken,
    std::sync::mpsc::SyncSender<QemuLiveModeEvent>);

/// The event-loop verifies this exact picture against its *borrowed* DRM
/// primary FD. It is not a request from a Wayland client or Settings, does
/// not acquire a new lease, and never authorizes an old frame callback.
pub struct QemuLiveWithdrawalNotice {
    pub before:crate::native_presentation_guard::PresentationToken,
    pub key:crate::native_presentation_guard::QemuPreviewTopologyKey,
    pub proof:crate::native_presentation_guard::QemuPreviewSurvivorProof,
    pub output:QemuVerifiedOutput,
    pub viewport:GpuViewport,
    pub rects:Vec<(u64,crate::retained_gpu_layout::GpuRect)>,
    pub observed:std::sync::mpsc::SyncSender<()>,
    survivor:crate::native_output_topology::ActiveOutputRoute,
    removed:crate::native_output_topology::ActiveOutputRoute,
    mode:control::Mode,
}

struct BorrowedPreviewCard<'fd>(std::os::fd::BorrowedFd<'fd>);
impl AsFd for BorrowedPreviewCard<'_> {
    fn as_fd(&self)->std::os::fd::BorrowedFd<'_> {self.0}
}
impl drm::Device for BorrowedPreviewCard<'_> {}
impl drm::control::Device for BorrowedPreviewCard<'_> {}

/// Confirm the missing route has not reappeared, including bindings on
/// inactive planes, without touching any connector, CRTC or input state.
fn verify_departed_route(card:&impl ControlDevice,
    gone:crate::native_output_topology::ActiveOutputRoute)->Result<(),Box<dyn Error>> {
    use crate::native_atomic_output_test::get_property;
    let c=card.get_connector(gone.connector,false)?;
    let scanout=card.get_crtc(gone.crtc)?;
    if c.interface()!=connector::Interface::Virtual || c.interface_id()!=2 ||
        c.state()!=connector::State::Disconnected || c.current_encoder().is_some() ||
        scanout.mode().is_some() || scanout.framebuffer().is_some() ||
        get_property(card,gone.connector,b"CRTC_ID")?.1!=0 ||
        get_property(card,gone.crtc,b"ACTIVE")?.1!=0 ||
        get_property(card,gone.crtc,b"MODE_ID")?.1!=0 {
        return Err("preview survivor no longer owns the proved disconnected cohort".into());
    }
    let planes=card.plane_handles()?;
    if planes.is_empty() || planes.len()>32 {return Err("unexpected survivor plane inventory".into());}
    for plane in planes {
        if card.get_plane(plane)?.crtc()==Some(gone.crtc) ||
            get_property(card,plane,b"CRTC_ID")?.1==u64::from(u32::from(gone.crtc)) {
            return Err("departed CRTC has a live plane".into());
        }
    }
    Ok(())
}

impl QemuLiveWithdrawalNotice {
    pub fn verify_live_scanout(&self,fd:std::os::fd::BorrowedFd<'_>)->Result<(),Box<dyn Error>> {
        use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
            verify_unchanged_scanout_epoch,NativeOutputTopology,ActiveOutputTiming};
        let card=BorrowedPreviewCard(fd);
        let (crtc,_,front)=self.proof.scanout();
        if self.key.survivor!=u32::from(self.survivor.connector) ||
            self.key.removed!=u32::from(self.removed.connector) ||
            self.output.0.id!=self.key.survivor ||
            crtc!=u32::from(self.survivor.crtc) || front!=u32::from(self.survivor.original_fb) {
            return Err("survivor receipt disagrees with its immutable scene notice".into());
        }
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        verify_departed_route(&card,self.removed)?;
        let (live,timings)=inspect_stable_active_outputs_with_timings(&card)?;
        verify_unchanged_scanout_epoch(&NativeOutputTopology{active:vec![self.survivor]},
            &[ActiveOutputTiming{crtc:self.survivor.crtc,mode:self.mode,position:(0,0)}],
            &live,&timings)?;
        if crate::native_atomic_output_test::read_orientation(&card,self.survivor)?!=OutputOrientation::Normal {
            return Err("survivor orientation changed before protocol publication".into());
        }
        verify_departed_route(&card,self.removed)?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(())
    }
}

fn publish_live_mode(
    lane:&QemuLiveModeLane,catalog_revision:u64,
    receipt:&crate::native_atomic_output_test::LiveModeCohort,
    layout:&crate::output_scale::ScaledDesktopLayout,
    labels:&[(u32,crate::outputs::ExactModeKey)],viewport:GpuViewport,
    scene:&RecoverableLogicalScene,half:Option<SoftwareRotationHead>,restored:bool,kept:bool,rearm_after_keep:bool,
)->Result<(),Box<dyn Error>> {
    receipt.verify_layout(layout,labels)?;
    let outputs=layout.projections().iter().map(|mapping|{
        let head=mapping.native_head();
        let key=labels.iter().find(|(id,_)|*id==head.id).ok_or("missing verified head mode")?.1;
        if mapping.orientation()!=render_orientation(half,head.id) {
            return Err("display notice disagrees with the verified renderer projection");
        }
        Ok::<_,&str>((head,key,mapping.orientation()))
    }).collect::<Result<Vec<_>,_>>()?;
    let rects=scene.windows().iter().map(|window|(window.id,window.rect)).collect();
    let (observed,ack)=std::sync::mpsc::sync_channel(1);
    lane.1.try_send(QemuLiveModeEvent::Preview(QemuLiveModeNotice{
        epoch:lane.0,catalog_revision,restored,kept,rearm_after_keep,outputs,viewport,rects,observed}))
        .map_err(|_|"live Wayland mode notice lane is full or closed")?;
    ack.recv_timeout(Duration::from_secs(2))?;
    Ok(())
}

/// Wait at most one slice for actual DRM event readiness. Deadlines are
/// enforced by the dispatcher; lack of POLLIN is never a presentation.
pub(super) fn drm_readable(card:&DrmDeviceFd)->Result<bool,Box<dyn Error>> {
    let mut fds=[PollFd::new(card,PollFlags::IN)];
    match poll(&mut fds,50) {
        Ok(_)=>{},
        Err(error) if error==rustix::io::Errno::INTR=>return Ok(false),
        Err(error)=>return Err(error.into()),
    }
    let flags=fds[0].revents();
    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
        return Err("multihead DRM event source lost".into());
    }
    Ok(flags.contains(PollFlags::IN))
}

/// Consume the authenticated direct control header. The payload travels on
/// the separate bounded owned-SHM lane and must match all three identities.
fn frame_identity(header:&[u8;32],previous:Option<FrameIdentity>)
    ->Result<FrameIdentity,&'static str> {
    if &header[..4]!=b"MLG1" || header[28..]!=[0;4] {
        return Err("multihead worker accepts only direct zero-byte frames");
    }
    let read=|range:std::ops::Range<usize>|u64::from_le_bytes(
        header[range].try_into().expect("fixed direct header"));
    let identity=FrameIdentity::new(read(4..12),read(12..20),read(20..28));
    if identity.generation==0 || !identity.accepted_after(previous,true) {
        return Err("stale, invalid, or reordered multihead worker frame");
    }
    Ok(identity)
}

// Revert and expiry may only stop the reader at the boundary before a frame
// without losing bytes. A partial input still retains its own guard.
fn read_next_frame(
    stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
    previous:Option<FrameIdentity>,expiry:Option<Instant>,requested:impl Fn()->bool,
    guard:impl FnMut(FrameReadPhase)->io::Result<()>,
)->Result<Option<(FrameIdentity,DirectGpuFrame)>,Box<dyn Error>> {
    match read_frame_event_phase(stream,gpu,previous,guard,||
        Ok(expiry.is_some_and(|deadline|requested() || Instant::now()>=deadline).then_some(())))? {
        ReadEvent::Frame(identity,frame)=>Ok(Some((identity,frame))),
        ReadEvent::Control(())=>Ok(None),
        ReadEvent::Closed if expiry.is_none()=>Ok(None),
        ReadEvent::Closed=>Err("client disconnected while two-head preview was active".into()),
    }
}

enum ReadEvent<C> {
    Frame(FrameIdentity,DirectGpuFrame),
    Control(C),
    Closed,
}

fn read_frame_event<C>(
    stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
    previous:Option<FrameIdentity>,mut guard:impl FnMut()->io::Result<()>,
    control:impl FnMut()->io::Result<Option<C>>,
)->Result<ReadEvent<C>,Box<dyn Error>> {
    read_frame_event_phase(stream,gpu,previous,|_|guard(),control)
}

fn read_frame_event_phase<C>(
    stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
    previous:Option<FrameIdentity>,mut guard:impl FnMut(FrameReadPhase)->io::Result<()>,
    mut control:impl FnMut()->io::Result<Option<C>>,
)->Result<ReadEvent<C>,Box<dyn Error>> {
    read_frame_event_parkable(stream,gpu,previous,
        |phase|guard(phase).map(|_|FrameAdmission::Ready),|_|control())
}

fn read_frame_event_parkable<C>(
    stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
    previous:Option<FrameIdentity>,mut guard:impl FnMut(FrameReadPhase)->io::Result<FrameAdmission>,
    control:impl FnMut(FrameAdmission)->io::Result<Option<C>>,
)->Result<ReadEvent<C>,Box<dyn Error>> {
    let mut header=[0u8;32];
    let read=match PersistentFrameRead::begin_or_control_phase_parked(
        stream,&mut header,MAX_PARTIAL_FRAME_TIME,&mut guard,control,
    )? {
        FrameBoundary::Started(read)=>read,
        FrameBoundary::Control(command)=>return Ok(ReadEvent::Control(command)),
        FrameBoundary::Closed=>return Ok(ReadEvent::Closed),
    };
    let identity=frame_identity(&header,previous)?;
    let mut inflight=|| {
        if guard(FrameReadPhase::InFlight)?!=FrameAdmission::Ready {
            return Err(io::Error::other("parked connector boundary cannot complete ordinary frame"));
        }
        Ok(())
    };
    read.read_payload_guarded(stream,&mut [],&mut inflight)?;
    let limit=Instant::now().checked_add(Duration::from_secs(2)).ok_or("direct channel deadline overflow")?;
    let frame=receive_gpu_update_guarded(gpu,limit,&mut inflight)?;
    let ticket=frame.0;
    if (ticket.ticket.epoch,ticket.ticket.sequence,ticket.generation)!=
        (identity.epoch,identity.sequence,identity.generation) {
        return Err("multihead SHM payload does not match the direct header".into());
    }
    Ok(ReadEvent::Frame(identity,frame))
}

fn acknowledge(stream:&mut UnixStream,identity:FrameIdentity)->io::Result<()> {
    let mut ack=[0u8;29];
    ack[..4].copy_from_slice(b"MLA1");
    ack[4..12].copy_from_slice(&identity.epoch.to_le_bytes());
    ack[12..20].copy_from_slice(&identity.sequence.to_le_bytes());
    ack[20..28].copy_from_slice(&identity.generation.to_le_bytes());
    stream.write_all(&ack)?;
    stream.flush()
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct PreviewUploads {
    textures: usize,
    bytes: usize,
}

impl PreviewUploads {
    fn add(&mut self, other: Self) {
        self.textures += other.textures;
        self.bytes += other.bytes;
    }
}

/// Texture ownership is local to one EGL context and immutable client
/// pixel allocations. Layout, visibility and rotation may change while
/// the SHM bytes are shared across both scanouts and the Keep handoff.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct ShmTextureShape {
    width:usize,
    height:usize,
    alpha:crate::owned_shm::AlphaType,
}
impl ShmTextureShape {
    fn of(window:&RecoverableLogicalWindow)->Self {
        let pixels=window.pixels();
        Self{width:pixels.width,height:pixels.height,alpha:pixels.alpha}
    }
}
struct PreviewTextureCache<T> {
    entries: std::collections::BTreeMap<u64, (RecoverableLogicalWindow, T)>,
    // At most one spare per visible role, in the same renderer/EGL epoch.
    // No spare holds CPU pixel ownership or participates in drawing.
    spares: std::collections::BTreeMap<u64, (ShmTextureShape,T)>,
}

impl<T> PreviewTextureCache<T> {
    fn empty() -> Self {
        Self { entries: std::collections::BTreeMap::new(),spares:std::collections::BTreeMap::new() }
    }

    fn synchronize<E>(
        &mut self,
        scene: &RecoverableLogicalScene,
        mut load: impl FnMut(&RecoverableLogicalWindow) -> Result<T, E>,
    ) -> Result<PreviewUploads, E> {
        let mut replacements=Vec::new();
        let mut uploads=PreviewUploads::default();
        for window in scene.windows().iter().filter(|window|window.visible) {
            if self.entries.get(&window.id).is_some_and(|(source,_)|
                std::ptr::eq(source.pixels(),window.pixels())) {
                continue;
            }
            // Do not change any cache owner until all requested imports
            // succeed. A partial failure cannot mix old pixel identity
            // with a texture imported for an uncommitted scene.
            let tex=load(window)?;
            uploads.textures+=1;
            uploads.bytes+=window.pixels().data.len();
            replacements.push((window.id,(window.clone(),tex)));
        }
        // Hidden windows keep their owned CPU pixels in the scene. Drop
        // their renderer-owned textures and only re-import on reveal.
        self.entries.retain(|id,_|scene.get(*id).is_some_and(|window|window.visible));
        self.entries.extend(replacements);
        Ok(uploads)
    }

    /// Installed rendering can recycle a retired memory texture. Never
    /// overwrite the texture currently associated with a scene: on a
    /// failed upload all active entries still name their original pixels.
    /// A spare is consumed before mutation; errors discard that spare.
    fn synchronize_reusing<E>(
        &mut self,scene:&RecoverableLogicalScene,
        mut load:impl FnMut(&RecoverableLogicalWindow,Option<T>)->Result<T,E>,
    )->Result<PreviewUploads,E> {
        let mut replacements=Vec::new();
        let mut uploads=PreviewUploads::default();
        for window in scene.windows().iter().filter(|window|window.visible) {
            if self.entries.get(&window.id).is_some_and(|(source,_)|
                std::ptr::eq(source.pixels(),window.pixels())) {continue;}
            let key=ShmTextureShape::of(window);
            let spare=self.spares.remove(&window.id)
                .and_then(|(shape,tex)|(shape==key).then_some(tex));
            let tex=load(window,spare)?;
            uploads.textures+=1;
            uploads.bytes+=window.pixels().data.len();
            replacements.push((window.id,(window.clone(),tex)));
        }
        self.entries.retain(|id,_|scene.get(*id).is_some_and(|w|w.visible));
        self.spares.retain(|id,_|scene.get(*id).is_some_and(|w|w.visible));
        for (id,new) in replacements {
            let shape=ShmTextureShape::of(&new.0);
            if let Some((old_source,old_texture))=self.entries.insert(id,new) {
                // Allocation dimensions and format are immutable. Never
                // upload into a differently shaped/alpha-mode spare.
                if ShmTextureShape::of(&old_source)==shape {
                    self.spares.insert(id,(shape,old_texture));
                }
            }
        }
        Ok(uploads)
    }

    fn clear(&mut self) {self.spares.clear();self.entries.clear();}

    fn texture(&self,id:u64)->Option<&T> {self.entries.get(&id).map(|(_,tex)|tex)}
}

struct QemuPreviewPainter {
    // Drop the textures while their owning EGL renderer is still alive.
    cache: PreviewTextureCache<smithay::backend::renderer::gles::GlesTexture>,
    renderer: GlesRenderer,
}

fn paint_qemu_mode_probe(
    painter:&mut QemuPreviewPainter,buffer:&mut smithay::backend::allocator::dmabuf::Dmabuf,
    scene:&RecoverableLogicalScene,mapping:ScanoutProjection,
    verify_opposite:bool,verify_sample:bool,
)->Result<PreviewUploads,Box<dyn Error>> {
    let out=mapping.native_head();
    let QemuPreviewPainter{cache,renderer:painter}=painter;
    let uploads=cache.synchronize(scene,|window|{
        let image=window.pixels();
        Ok::<_,Box<dyn Error>>(painter.import_memory(&image.data,window.format(),
            (i32::try_from(image.width)?,i32::try_from(image.height)?).into(),false)?)
    })?;
    let windows=scene.windows().iter().filter(|window|window.visible_on_output(out.id)).map(|window|{
        let texture=cache.texture(window.id).ok_or("candidate lost a confirmed SHM role")?;
        let rect=window.rect;
        Ok::<_,&str>(LogicalGpuWindow{texture,x:rect.x,y:rect.y,
            width:rect.width as u32,height:rect.height as u32})
    }).collect::<Result<Vec<_>,_>>()?;
    let size=(i32::try_from(out.physical_width)?,i32::try_from(out.physical_height)?);
    let mut target=painter.bind(buffer)?;
    let mut frame=painter.render(&mut target,size.into(),Transform::Normal)?;
    frame.clear(Color32F::new(0.08,0.12,0.18,1.0),&[Rectangle::from_size(size.into())])?;
    draw_oriented_logical_output_scene(&mut frame,out,mapping.orientation(),&windows)?;
    frame.finish()?.wait()?;
    if !verify_sample {return Ok(uploads);}
    verify_qemu_preview_sample(painter,scene,out,mapping.orientation(),verify_opposite)?;
    Ok(uploads)
}

/// Match a real asymmetric pixel against the SHM source and the opposite
/// background. Read the actual projected rectangle rather than relying on
/// nominal scale, which can differ by one pixel at fractional boundaries.
fn verify_qemu_preview_sample(
    painter:&mut GlesRenderer,scene:&RecoverableLogicalScene,out:ScaledOutput,
    orientation:OutputOrientation,verify_opposite:bool,
)->Result<(),Box<dyn Error>> {
    use crate::{output_scale::ScanoutProjection,owned_shm::AlphaType};
    let projection=ScanoutProjection::new(out,orientation).ok_or("invalid preview sample geometry")?;
    let visible=scene.windows().iter().filter(|window|window.visible_on_output(out.id)).filter_map(|window|{
        let (rect,source)=(window.rect,window.pixels());
        let target=projection.project_texture(rect.x,rect.y,rect.width as u32,rect.height as u32,
            source.width as u32,source.height as u32)?;
        Some((source,target))
    }).collect::<Vec<_>>();
    let [(source,target)]=visible.as_slice() else {
        return Err("preflight requires one unambiguous client projection per head".into());
    };
    if source.alpha!=AlphaType::Opaque {
        return Err("live preflight pixel comparison requires an opaque fixture".into());
    }
    let background=[20u8,31,46];
    let d=target.destination;
    let locations=[(d.width/4,d.height/4),(3*d.width/4,d.height/4),
        (d.width/4,3*d.height/4),(3*d.width/4,3*d.height/4),(d.width/2,d.height/2)];
    let flat_source=|sx:f64,sy:f64|->Option<[u8;3]> {
        // GLES may interpolate across the four surrounding texel centers
        // when a fractional scale rounds the destination outward. An exact
        // RGB oracle requires a flat neighborhood, not an arbitrary texel.
        let (x,y)=((sx-0.5).floor(),(sy-0.5).floor());
        if x<0.0 || y<0.0 || x+1.0>=source.width as f64 || y+1.0>=source.height as f64 {
            return None;
        }
        let rgb=|x:usize,y:usize|{
            let at=(y*source.width+x)*4;
            [source.data[at+2],source.data[at+1],source.data[at]]
        };
        let (x,y)=(x as usize,y as usize);
        let sample=rgb(x,y);
        [(x+1,y),(x,y+1),(x+1,y+1)].into_iter().all(|(x,y)|rgb(x,y)==sample).then_some(sample)
    };
    let (x,y,rgb,opposite)=locations.into_iter().find_map(|(u,v)|{
        let (x,y)=(d.x+u,d.y+v);
        let reverse=(out.physical_width-1-x,out.physical_height-1-y);
        if verify_opposite && visible.iter().any(|(_,other)|
            other.source_at_pixel(reverse.0,reverse.1,orientation).is_some()) {
            return None;
        }
        let (sx,sy)=target.source_at_pixel(x,y,orientation)?;
        let rgb=flat_source(sx,sy)?;
        if verify_opposite && rgb.into_iter().zip(background).all(|(a,b)|a.abs_diff(b)<=8) {
            return None;
        }
        Some((x,y,rgb,reverse))
    }).ok_or("no distinct flat client sample on the candidate output")?;
    let actual=sample_direct_gpu_pixel(painter,i32::try_from(x)?,i32::try_from(y)?)?;
    if verify_opposite {
        let opposite=sample_direct_gpu_pixel(painter,i32::try_from(opposite.0)?,i32::try_from(opposite.1)?)?;
        if !opposite.into_iter().zip(background).all(|(a,b)|a.abs_diff(b)<=4) {
            return Err("live orientation proof did not see opposite background".into());
        }
    }
    if !actual.into_iter().zip(rgb).all(|(a,b)|a.abs_diff(b)<=4) {
        return Err(format!("candidate head {} projected client pixel {x},{y}: {actual:?} expected {rgb:?}",out.id).into());
    }
    Ok(())
}

/// Prove that the current live SHM scene can populate a candidate
/// timing on both heads. TEST_ONLY must not touch the live front, the
/// ordinary dispatcher, Wayland's output state or a client frame ACK.
/// A separate VM opt-in exercises an actual roundtrip with the same
/// candidate BOs and exact original fronts; it has no Settings UI.
struct PreviewInput<'a> {
    stream:&'a mut UnixStream,
    gpu:&'a std::sync::mpsc::Receiver<DirectGpuFrame>,
    presented:FrameIdentity,
    admitted:Option<AdmittedMode>,
    rearm_after_keep:bool,
}
struct ExpiredLivePreview {
    scene:RecoverableLogicalScene,
    last:FrameIdentity,
    rearm:Option<(u64,PreviewSocket)>,
}

enum LivePreviewEnd<'card> {
    PreflightOnly,
    Restored(ExpiredLivePreview),
    Adopted(KeptLivePreview<'card>),
    Withdrawn(PresentedPreviewSurvivor<'card>),
}

/// A preview may replace pixels for a previously confirmed role, but
/// may not implicitly move it, resize it, or reuse another head's density.
fn verify_preview_geometry(
    extent:(i32,i32),provided:Option<crate::retained_gpu_layout::GpuRect>,
    retained:crate::retained_gpu_layout::GpuRect,head:ScaledOutput,
)->Result<(),&'static str> {
    let (width,height)=(u32::try_from(retained.width).ok().filter(|w|*w!=0),
        u32::try_from(retained.height).ok().filter(|h|*h!=0));
    let expected=(width.and_then(|w|head.scale.physical_extent(w)),
        height.and_then(|h|head.scale.physical_extent(h)));
    let supplied=(u32::try_from(extent.0).ok(),u32::try_from(extent.1).ok());
    if expected.0.is_none() || expected.1.is_none() || supplied!=expected ||
        match provided {
            Some(rect)=>rect!=retained,
            None=>head.scale.numerator()!=120,
        } {
        return Err("preview SHM changed its confirmed logical extent or raster density");
    }
    Ok(())
}

fn inspect_fresh_preview_shm<'a>(
    update:&'a DirectGpuUpdate,retained:&RecoverableLogicalWindow,
    layout:&crate::output_scale::ScaledDesktopLayout,
)->Result<&'a crate::owned_shm::RetainedShmPixels,&'static str> {
    let (pixels,provided)=match update {
        DirectGpuUpdate::Shm(pixels)=>(pixels,None),
        DirectGpuUpdate::ShmLogical{source,rect,..}=>(source,Some(*rect)),
        _=>return Err("preview expected a new real SHM commit"),
    };
    let r=retained.rect;
    let (width,height)=(u32::try_from(r.width).map_err(|_|"invalid retained SHM width")?,
        u32::try_from(r.height).map_err(|_|"invalid retained SHM height")?);
    let id=layout.surface_output_assignment(r.x,r.y,width,height,None)
        .preferred.ok_or("preview role has no scanout head")?.0;
    let head=*layout.outputs().iter().find(|out|out.id==id).ok_or("lost preview SHM head")?;
    verify_preview_geometry(pixels.dimensions(),provided,r,head)?;
    if !pixels.is_opaque() || pixels.bytes()==retained.pixels().data.as_slice() {
        return Err("preview did not receive new opaque client pixels");
    }
    Ok(pixels)
}

type QemuHeadSlots=Vec<(connector::Handle,[framebuffer::Handle;2])>;
type KeptDraw<'card>=Box<dyn FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle,bool)
    ->Result<PreviewUploads,String>+'card>;

struct KeptLivePreview<'card> {
    state:KeptFrameState<'card>,
    slots:QemuHeadSlots,
    viewport:GpuViewport,
    draw:KeptDraw<'card>,
    endpoint:Option<PreviewSocket>,
    half:Option<SoftwareRotationHead>,
    revision:u64,
    deadline:Instant,
    accepted:Instant,
}

/// State retained by the adopted renderer across transport boundaries.
/// The preview timer only marks fixture observations; it cannot end drawing.
struct KeptFrameState<'card> {
    flips:NativeMultiOutputFlips<'card,DrmDeviceFd>,
    scene:RecoverableLogicalScene,
    last:FrameIdentity,
    fronts:Vec<framebuffer::Handle>,
    presenter:NativeShmMultiPresenter,
}

enum KeptFrameBoundary<C> {TransportClosed,Control(C)}

impl KeptFrameState<'_> {
    fn run_until_boundary<C>(
        &mut self,card:&DrmDeviceFd,stream:&mut UnixStream,
        gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,viewport:GpuViewport,
        slots:&[(connector::Handle,[framebuffer::Handle;2])],deadline:Instant,
        mut lease:impl FnMut()->Result<(),String>,
        mut control:impl FnMut()->io::Result<Option<C>>,
        mut draw:impl FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle,bool)->Result<PreviewUploads,String>,
    )->Result<KeptFrameBoundary<C>,Box<dyn Error>> {
        loop {
            let frame=read_frame_event(stream,gpu,Some(self.last),||{
                lease().map_err(io::Error::other)?;
                if !self.flips.verify_quiescent_topology().map_err(io::Error::other)? {
                    return Err(io::Error::other("kept frame reader encountered a pending DRM flip"));
                }
                Ok(())
            },&mut control)?;
            let (identity,job)=match frame {
                ReadEvent::Frame(identity,job)=>(identity,job),
                ReadEvent::Closed=>return Ok(KeptFrameBoundary::TransportClosed),
                ReadEvent::Control(command)=>{
                    // A control transition cannot abandon an in-flight
                    // flip or transfer a foreign KMS cohort to the caller.
                    lease()?;
                    if !self.flips.verify_quiescent_topology()? ||
                        !self.flips.dirty_outputs().is_empty() {
                        return Err("kept frame control boundary is not quiescent".into());
                    }
                    return Ok(KeptFrameBoundary::Control(command));
                }
            };
            let ticket=job.0;
            let role=job.1;
            let sample=identity.sequence<=12;
            let expected_bytes=if sample {
                let before=self.scene.get(role).ok_or("kept frame lost its mapped role")?;
                let pixels=inspect_fresh_preview_shm(&job.2,before,self.flips.scaled_layout())?;
                if let DirectGpuUpdate::ShmLogical{rect,..}=&job.2 {
                    let head=self.flips.scaled_layout().surface_output_assignment(
                        rect.x,rect.y,rect.width as u32,rect.height as u32,None)
                        .preferred.ok_or("kept logical SHM role lost its scanout head")?.0;
                    if self.flips.scaled_layout().outputs().iter().any(|out|out.id==head && out.scale.numerator()==180) {
                        let (w,h)=pixels.dimensions();
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_DENSE sequence={} scale120=180 source={w}x{h} logical={}x{}",
                            identity.sequence,rect.width,rect.height);
                    }
                }
                Some(pixels.bytes().len())
            } else {None};
            let placement=match &job.2 {
                DirectGpuUpdate::Shm(pixels) if self.scene.get(role).is_none()=>{
                    let (w,h)=pixels.dimensions();
                    Some(RetainedGpuLayout::with_viewport(viewport)
                        .place_multihead_buffer(role,w,h,self.flips.scaled_layout().outputs())?)
                }
                _=>None,
            };
            let mut uploads=PreviewUploads::default();
            self.presenter.submit_projected(&mut self.flips,&self.scene,job,placement,Duration::from_secs(3),
                &mut lease,|scene,mapping,id,_|{
                    let out=mapping.native_head();
                    uploads.add(draw(scene,mapping,id,sample)?);
                    if sample {
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence={} connector={} fb={}",
                            identity.sequence,out.id,u32::from(id));
                    }
                    Ok(())
                })?;
            let fronts=&mut self.fronts;
            loop {
                lease()?;
                self.presenter.check_deadline(&mut self.flips,Instant::now())?;
                if !drm_readable(card)? {continue;}
                if let Some(confirmed)=self.presenter.on_drm_readable_with(
                    &mut self.flips,&mut self.scene,&mut lease,|flip|{
                        let index=slots.iter().position(|(id,_)|*id==flip.connector)
                            .ok_or("kept frame reached a foreign connector")?;
                        fronts[index]=flip.framebuffer;
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={} generation={} connector={} crtc={} fb={}",
                            identity.sequence,flip.generation,u32::from(flip.connector),u32::from(flip.crtc),u32::from(flip.framebuffer));
                        Ok(())
                    })? {
                    if confirmed!=ticket {return Err("kept presenter acknowledged a foreign frame".into());}
                    break;
                }
            }
            if !self.flips.verify_quiescent_topology()? {
                return Err("kept presenter cannot acknowledge an unresolved flip".into());
            }
            if let Some(bytes)=expected_bytes {
                if uploads!=(PreviewUploads{textures:1,bytes}) {
                    return Err("kept scanout uploaded more than the changed client buffer".into());
                }
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEXTURES_FRESH={} uploads=1 bytes={}",identity.sequence,bytes);
                if Instant::now()>=deadline {
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_FRAME_AFTER_DEADLINE={}",identity.sequence);
                }
            }
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={} generation={}",identity.sequence,identity.generation);
            acknowledge(stream,identity)?;
            self.last=identity;
        }
    }
}

type FixtureMode=(connector::Handle,control::Mode);
type PreviewSocket=crate::native_mode_preview_ipc::QemuPreviewSocket;
type ModeChoice=melania_control::display_catalog::DisplayChoice;

struct AdmittedMode {
    endpoint:PreviewSocket,
    revision:u64,
    target:SelectedDisplay,
}

struct ShiftedPreDetachScope {
    layouts:crate::retained_gpu_layout::QemuShiftedPreDetachLayouts,
    right:FixtureMode,
}

fn allowed_shifted_selection(right:FixtureMode,target:SelectedDisplay)->bool {
    (target.connector,target.timing)==right &&
        matches!(target.delta,DisplayDelta::SoftwareOrientation{
            from:Orientation::Normal,to:Orientation::Degrees180
        })
}

// The disposable harness exercises the same renderer, buffer stream and
// Wayland output objects as the live multihead worker. It is not enabled
// for geometry previews, session suspension or the default desktop.
const ISOLATED_REFRESH_ROUTING:u64=1;
static NEXT_LIVE_LOCK_FRAME: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
static NEXT_LIVE_REFRESH:std::sync::atomic::AtomicU64=std::sync::atomic::AtomicU64::new(1);

struct LiveRefresh {
    catalog:crate::native_display_catalog::NativeDisplayCatalog,
    endpoint:PreviewSocket,
    epoch:crate::native_mode_preview::ModePreviewEpoch,
    transaction:Option<(crate::native_output_dispatch::PreparedSelectedRefresh,
        crate::native_refresh_confirmation::RefreshConfirmation,Instant)>,
}

enum LiveBoundary {
    Geometry(ModeChoice), RefreshBegin(ModeChoice), RefreshDecide,
    Protect(crate::session_lock::QemuLockReviewRequest),
    Installed(crate::session_lock::InstalledRendererRequest),
    InstalledScale(InstalledScaleRequest),
    InstalledWithdrawal,
    InstalledReconnect,
}

impl LiveRefresh {
    fn catalog(card:&DrmDeviceFd,epoch:crate::native_mode_preview::ModePreviewEpoch,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<crate::native_display_catalog::NativeDisplayCatalog,Box<dyn Error>> {
        let (routes,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        let mut supported=Vec::new();
        for route in routes.active {
            guard()?;
            let timing=timings.iter().find(|mode|mode.crtc==route.crtc).ok_or("missing current refresh")?;
            let info=card.get_connector(route.connector,false)?;
            supported.extend(info.modes().iter().filter(|mode|mode.size()==timing.mode.size())
                .map(|&mode|(route.connector,mode)));
        }
        crate::native_display_catalog::NativeDisplayCatalog::inspect_with_rendered_orientation(
            card,epoch,None,Some(&supported),guard)
    }

    fn poll(&mut self,ready:bool)->io::Result<Option<LiveBoundary>> {
        if let Some((_,txn,_))=self.transaction.as_mut() {
            let active=Some((self.epoch,txn.scope().scanout));
            self.endpoint.pump_selected_refresh(txn,active)?;
            return Ok(txn.advance(active,Instant::now()).map(|_|LiveBoundary::RefreshDecide));
        }
        let epoch=Some(self.epoch);
        let mut queued=None;
        self.endpoint.pump_catalog(&self.catalog,epoch,&mut queued,|choice|
            ready && self.catalog.select_rendered(epoch,choice).is_some_and(|s|s.delta==DisplayDelta::RefreshOnly))?;
        Ok(queued.map(LiveBoundary::RefreshBegin))
    }
}

fn send_live_refresh_notice(
    publication:crate::native_output_dispatch::SelectedRefreshPublication,
    lane:&QemuLiveModeLane,mut guard:impl FnMut()->Result<(),String>,
)->Result<crate::native_output_dispatch::SelectedRefreshPublished,Box<dyn Error>> {
    let (observed,reply)=std::sync::mpsc::sync_channel(1);
    guard()?;
    lane.1.try_send(QemuLiveModeEvent::SelectedRefresh(QemuSelectedRefreshNotice{publication,observed}))
        .map_err(|_|"selected refresh publication queue unavailable")?;
    let deadline=Instant::now()+Duration::from_secs(2);
    while Instant::now()<deadline {
        guard()?;
        match reply.recv_timeout(Duration::from_millis(8)) {
            Ok(ack)=>{guard()?;return Ok(ack);}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
        }
    }
    Err("selected Wayland publication was not acknowledged".into())
}

fn send_installed_refresh_notice(
    publication:crate::native_output_dispatch::SelectedRefreshPublication,
    control:&std::sync::Arc<crate::InstalledRefreshControl>,restored:bool,generation:u64,
    lane:&QemuLiveModeLane,mut guard:impl FnMut()->Result<(),String>,
)->Result<crate::native_output_dispatch::SelectedRefreshPublished,Box<dyn Error>> {
    let (observed,reply)=std::sync::mpsc::sync_channel(1);
    guard()?;
    lane.1.try_send(QemuLiveModeEvent::InstalledRefresh(InstalledRefreshNotice{
        publication,control:std::sync::Arc::clone(control),restored,generation,observed,
    })).map_err(|_|"installed refresh publication queue unavailable")?;
    let deadline=Instant::now()+Duration::from_secs(2);
    while Instant::now()<deadline {
        guard()?;
        match reply.recv_timeout(Duration::from_millis(8)) {
            Ok(ack)=>{guard()?;return Ok(ack);}
            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>break,
            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
        }
    }
    Err("installed refresh publication was not acknowledged".into())
}

struct LiveModeAdmission {
    shifted_right:Option<FixtureMode>,
    endpoint:PreviewSocket,
    catalog:crate::native_display_catalog::NativeDisplayCatalog,
    epoch:crate::native_mode_preview::ModePreviewEpoch,
    supported:Vec<FixtureMode>,
    revision:u64,
}

impl LiveModeAdmission {
    fn open(card:&DrmDeviceFd,presentation:crate::native_presentation_guard::PresentationToken,
        supported:Vec<FixtureMode>,half:Option<SoftwareRotationHead>,guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        let endpoint=PreviewSocket::open()?;
        let ready=Self::with_endpoint(card,presentation,supported,half,endpoint,guard)?;
        ready.endpoint.announce_live_timeout_fixture();
        std::io::stdout().flush()?;
        Ok(ready)
    }

    fn with_endpoint(card:&DrmDeviceFd,presentation:crate::native_presentation_guard::PresentationToken,
        supported:Vec<FixtureMode>,half:Option<SoftwareRotationHead>,endpoint:PreviewSocket,mut guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        use crate::{native_display_catalog::NativeDisplayCatalog,native_mode_preview::ModePreviewEpoch};
        use melania_control::display_catalog::{CatalogCommand,CatalogReply};
        guard()?;
        let epoch=ModePreviewEpoch{presentation,routing_revision:1};
        // Catalogue rows and the request gate use the same verified cohort.
        // The isolated mixed-density case supports only rotation.
        let supported=if half.is_some_and(|head|head.fractional) {Vec::new()}else{supported};
        let catalog=NativeDisplayCatalog::inspect_with_rendered_orientation(card,epoch,
            half.map(|head|(head.connector,head.rendered)),Some(&supported),&mut guard)?;
        let CatalogReply::Catalog{revision,heads:2}=catalog.describe(Some(epoch),CatalogCommand::List) else {
            return Err("live worker did not acquire a valid two-head catalog".into());
        };
        Ok(Self{endpoint,catalog,epoch,supported,revision,shifted_right:None})
    }

    fn poll(&mut self,ready:bool)->io::Result<Option<ModeChoice>> {
        let mut chosen=None;
        let epoch=Some(self.epoch);
        let catalog=&self.catalog;
        let supported=&self.supported;
        let shifted=self.shifted_right;
        self.endpoint.pump_catalog(catalog,epoch,&mut chosen,|choice|
            ready && catalog.select_rendered(epoch,choice).is_some_and(|target|
                shifted.map_or_else(||allowed_selection(supported,target),|right|allowed_shifted_selection(right,target))))?;
        Ok(chosen)
    }

    fn admit(self,card:&DrmDeviceFd,choice:ModeChoice,mut guard:impl FnMut()->Result<(),String>)
        ->Result<AdmittedMode,Box<dyn Error>> {
        let target=self.catalog.revalidate_rendered_choice(card,Some(self.epoch),choice,&mut guard)?;
        if !self.shifted_right.map_or_else(||allowed_selection(&self.supported,target),
            |right|allowed_shifted_selection(right,target)) {
            return Err("live selection lost its exact approved timing".into());
        }
        let mode=crate::outputs::exact_mode_key(&target.timing).ok_or("missing selected display metadata")?;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_SELECTION connector={} size={}x{} refresh_millihz={}",
            u32::from(target.connector),mode.width,mode.height,mode.refresh_millihz);
        if let DisplayDelta::SoftwareOrientation{from,to}=target.delta {
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_SELECTED connector={} from={} to={}",
                u32::from(target.connector),from.degrees(),to.degrees());
        }
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_REQUEST_ACCEPTED=true");
        Ok(AdmittedMode{target,endpoint:self.endpoint,revision:self.revision})
    }
}

fn allowed_selection(supported:&[FixtureMode],target:SelectedDisplay)->bool {
    match target.delta {
        DisplayDelta::Timing=>supported.contains(&(target.connector,target.timing)),
        // This worker stages replacement swapchains for geometry changes.
        // Refresh-only choices belong to a same-extent transaction.
        DisplayDelta::RefreshOnly=>false,
        DisplayDelta::SoftwareOrientation{..}=>true, // catalog and preflight both fence the renderer
    }
}

fn rearm_kept_admission(
    card:&DrmDeviceFd,presentation:crate::native_presentation_guard::PresentationToken,
    previous:u64,endpoint:PreviewSocket,half:Option<SoftwareRotationHead>,mut guard:impl FnMut()->Result<(),String>,
)->Result<LiveModeAdmission,Box<dyn Error>> {
    let fixture=qemu_fixture_modes(card,&mut guard)?;
    let next=LiveModeAdmission::with_endpoint(card,presentation,fixture.supported,half,endpoint,&mut guard)?;
    if next.revision<=previous {return Err("display catalog revision was reused after kept rendering".into());}
    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_CATALOG_REARMED old={previous} new={}",next.revision);
    Ok(next)
}

impl KeptLivePreview<'_> {
    fn repaint_restored(
        &mut self,card:&DrmDeviceFd,scene:RecoverableLogicalScene,last:FrameIdentity,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),Box<dyn Error>> {
        guard()?;
        if !self.state.flips.verify_quiescent_topology()? {
            return Err("restored kept dispatcher lost its front cohort".into());
        }
        for (connector,_) in &self.slots {self.state.flips.invalidate_output(*connector);}
        if self.state.flips.render_projected_dirty_outputs(last.generation,Duration::from_secs(3),|mapping,id,_|{
            guard()?;
            (self.draw)(&scene,mapping,id,true)?;
            guard()
        })?!=2 {return Err("did not repaint both restored kept heads".into());}
        let mut seen=std::collections::BTreeSet::new();
        while seen.len()!=2 {
            guard()?;
            self.state.flips.check_deadlines(Instant::now())?;
            if !drm_readable(card)? {continue;}
            for flip in self.state.flips.receive_ready()? {
                let index=self.slots.iter().position(|(id,_)|*id==flip.connector)
                    .ok_or("restored kept repaint reached a foreign connector")?;
                if flip.generation!=last.generation || !seen.insert(u32::from(flip.connector)) {
                    return Err("unrelated kept repaint receipt".into());
                }
                self.state.fronts[index]=flip.framebuffer;
            }
        }
        if !self.state.flips.verify_quiescent_topology()? ||
            !self.state.flips.dirty_outputs().is_empty() {
            return Err("restored kept scene remained unsettled".into());
        }
        self.state.scene=scene;
        self.state.last=last;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_BASELINE_REPAINTED_CRTCS=2");
        Ok(())
    }
}

// Backwards-compatible focused diagnostic; the ordinary service polls
// LiveModeAdmission from the frame boundary instead of using this loop.
fn require_live_preview_request(
    card:&DrmDeviceFd,targets:Vec<FixtureMode>,lane:&QemuLiveModeLane,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<AdmittedMode,Box<dyn Error>> {
    let mut admission=LiveModeAdmission::open(card,lane.0,targets,None,&mut guard)?;
    let deadline=Instant::now()+Duration::from_secs(8);
    loop {
        guard()?;
        if Instant::now()>=deadline {return Err("no exact live worker preview request arrived".into());}
        if let Some(choice)=admission.poll(true)? {return admission.admit(card,choice,&mut guard);}
        std::thread::sleep(Duration::from_millis(12));
    }
}

struct FixtureModes {
    original:Vec<(u32,crate::outputs::ExactModeKey)>,
    supported:Vec<FixtureMode>,
    primary:Option<FixtureMode>,
}

fn qemu_fixture_modes(
    card:&DrmDeviceFd,mut guard:impl FnMut()->Result<(),String>,
)->Result<FixtureModes,Box<dyn Error>> {
    use crate::outputs::exact_mode_key;
    guard()?;
    let (topology,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if topology.active.len()!=2 {return Err("live preflight requires two verified heads".into());}
    let mut supported=Vec::new();
    let mut primary=None;
    let mut original_labels=Vec::new();
    for route in &topology.active {
        guard()?;
        let before=timings.iter().find(|timing|timing.crtc==route.crtc)
            .ok_or("missing persistent live mode")?.mode;
        original_labels.push((u32::from(route.connector),exact_mode_key(&before).ok_or("invalid original live timing")?));
        let info=card.get_connector(route.connector,false)?;
        if info.interface()!=connector::Interface::Virtual {return Err("fixture requires only virtual heads".into());}
        if info.modes().len()>512 {return Err("unbounded fixture mode inventory".into());}
        match info.interface_id() {
            1=>{
                // Preserve the certified diagnostic incumbent.
                let mut matching=info.modes().iter().copied().filter(|mode|
                    mode.size()==(1024,768) && mode!=&before &&
                    exact_mode_key(mode).is_some_and(|key|key.refresh_millihz==60004));
                if let Some(exact)=matching.next() {
                    if matching.any(|mode|mode!=exact) {return Err("ambiguous primary scene timing".into());}
                    let target=(route.connector,exact);
                    primary=Some(target);
                    supported.push(target);
                }
            },
            2=>{
                // This head may expose a different EDID. Allow only safe
                // advertised sizes with an actual dimension change. The
                // catalog independently disallows ambiguous timing labels.
                supported.extend(info.modes().iter().copied().filter(|mode|{
                    let (w,h)=mode.size();
                    mode.size()!=before.size() && (640..=1600).contains(&w)
                        && (480..=1200).contains(&h) && exact_mode_key(mode).is_some()
                }).map(|mode|(route.connector,mode)));
            },
            _=>return Err("unrelated virtual head in the fixture".into()),
        }
    }
    Ok(FixtureModes{original:original_labels,supported,primary})
}

struct StagedPreviewWithdrawal {
    plan:crate::output_hotplug::RetainedPlacementRecovery,
    source:RecoverableLogicalScene,
    topology:crate::output_hotplug::OutputTopology,
    layout:crate::output_scale::ScaledDesktopLayout,
    last:FrameIdentity,
}
struct PresentedPreviewSurvivor<'card> {
    flips:NativeMultiOutputFlips<'card,DrmDeviceFd>,
    scene:RecoverableLogicalScene,
    last:FrameIdentity,
    survivor:crate::native_output_topology::ActiveOutputRoute,
    removed:crate::native_output_topology::ActiveOutputRoute,
    restored_mode:control::Mode,
    originally_restored_fb:framebuffer::Handle,
    preview_revision:u64,
}

type RepaintPreviewSurvivor<'a,'card>=dyn FnMut(StagedPreviewWithdrawal,
    &crate::native_atomic_output_test::LivePreviewWithdrawal,
    &mut dyn FnMut()->Result<(),String>)->Result<PresentedPreviewSurvivor<'card>,Box<dyn Error>>+'a;

/// Independent samples from each opaque fixture texture must be visible
/// in the same scanout BO (not inferred from a renderer import or flip).
fn sample_preview_survivor_roles(
    renderer:&mut GlesRenderer,scene:&RecoverableLogicalScene,projection:ScanoutProjection,
)->Result<(),Box<dyn Error>> {
    let head=projection.native_head();
    let dense_left=std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if projection.orientation()!=OutputOrientation::Normal || head.scale.numerator()!=if dense_left {180}else{120} ||
        (head.logical_x,head.logical_y)!=(0,0) || scene.windows().len()!=2 {
        return Err("retained survivor samples require two roles on the pinned unrotated fixture".into());
    }
    let mixed=std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let mut samples=std::collections::BTreeSet::new();
    for window in scene.windows() {
        let r=window.rect;
        let source=window.pixels();
        let source_scale=match (window.id,mixed,dense_left) {
            (1,true,true)|(2,true,false)=>180,
            (1,_,false)|(2,_,true)|(2,false,false)=>120,
            _=>return Err("retained survivor sample references a foreign role".into()),
        };
        let expected=crate::output_scale::OutputScale120::new(source_scale)
            .map_err(|_|"invalid retained fixture scale")?;
        if !window.visible || source.alpha!=crate::owned_shm::AlphaType::Opaque ||
            expected.physical_extent(u32::try_from(r.width)?)!=Some(u32::try_from(source.width)?) ||
            expected.physical_extent(u32::try_from(r.height)?)!=Some(u32::try_from(source.height)?) {
            return Err("retained survivor role did not have original opaque pixels at the verified density".into());
        }
        let (x,y)=(r.x+r.width/2,r.y+r.height/2);
        if scene.windows().iter().filter(|other|other.visible).filter(|other|{
                let r=other.rect;
                r.x<=x && x<r.x+r.width && r.y<=y && y<r.y+r.height
            }).count()!=1 {
            return Err("retained survivor sample is occluded or outside scanout".into());
        }
        let at=((source.height/2)*source.width+source.width/2)*4;
        let rgb=[source.data[at+2],source.data[at+1],source.data[at]];
        let (raw_x,raw_y)=projection.desktop_to_scanout(f64::from(x),f64::from(y))
            .ok_or("retained survivor sample falls outside the exact CRTC projection")?;
        let actual=sample_direct_gpu_pixel(renderer,raw_x.floor() as i32,raw_y.floor() as i32)?;
        if !samples.insert(rgb) || !actual.into_iter().zip(rgb).all(|(a,b)|a.abs_diff(b)<=4) {
            return Err(format!("retained survivor role {} sample mismatch: {actual:?} != {rgb:?}",window.id).into());
        }
    }
    Ok(())
}

/// Select the surviving display from the previous confirmed geometry,
/// then place the exact confirmed role pixels in its viewport. This
/// creates a plan only; a later single-head paint must verify a new
/// scanout before any Wayland output or window event can use it.
fn stage_preview_withdrawal(
    previous:&crate::output_scale::ScaledDesktopLayout,
    base_scene:&RecoverableLogicalScene,
    last_confirmed:&RecoverableLogicalScene,
    last:FrameIdentity,
    receipt:&crate::native_atomic_output_test::LivePreviewWithdrawal,
)->Result<StagedPreviewWithdrawal,Box<dyn Error>> {
    use crate::output_hotplug::{OutputTopology,RetainedPlacementRecovery};
    let survivor=u32::from(receipt.survivor.connector);
    let withdrawn=u32::from(receipt.withdrawn.connector);
    let outputs=previous.logical().outputs();
    if outputs.len()!=2 || survivor==withdrawn ||
        !outputs.iter().any(|head|head.id==withdrawn) {
        return Err("preview withdrawal does not match the confirmed desktops".into());
    }
    let head=previous.projections().iter().find(|projection|
        projection.native_head().id==survivor).ok_or("lost surviving confirmed desktop")?;
    let native=head.native_head();
    if (native.physical_width,native.physical_height)!=
        (u32::from(receipt.survivor.width),u32::from(receipt.survivor.height)) ||
        (native.logical_x,native.logical_y)!=(0,0) {
        return Err("preview withdrawal does not match the restored output geometry".into());
    }
    let remaining=previous.logical().get(survivor).ok_or("missing surviving output rect")?;
    let mut topology=OutputTopology::default();
    topology.replace_all(outputs).map_err(|e|format!("preview withdrawal baseline: {e:?}"))?;
    let source=last_confirmed.restore_mode_geometry(base_scene)?;
    let plan=RetainedPlacementRecovery::stage(&topology,last.generation,&[remaining],&source)
        .map_err(|e|format!("preview withdrawal placement: {e:?}"))?;
    let roles=plan.candidate().windows();
    if roles.len()!=2 || roles.iter().zip(source.windows()).any(|(new,old)|
        new.id!=old.id || !new.visible || new.visible!=old.visible ||
        (new.rect.width,new.rect.height)!=(old.rect.width,old.rect.height) ||
        !std::ptr::eq(new.pixels(),old.pixels())) ||
        !roles.iter().zip(source.windows()).any(|(new,old)|new.rect!=old.rect) {
        return Err("preview withdrawal did not relocate the same visible roles and pixels".into());
    }
    let mut layout=crate::output_scale::ScaledDesktopLayout::default();
    layout.reconfigure_projected(vec![*head])
        .map_err(|e|format!("preview withdrawal projection: {e:?}"))?;
    Ok(StagedPreviewWithdrawal{plan,source,topology,layout,last})
}

/// Test the newly staged scene on the original owned survivor swapchain.
/// The returned proof remains local to the fixture: do not publish output
/// removal or ACK an additional Wayland frame merely from this repaint.
fn repaint_preview_survivor<'card>(
    card:&'card DrmDeviceFd,stage:StagedPreviewWithdrawal,
    loss:&crate::native_atomic_output_test::LivePreviewWithdrawal,
    swapchains:&[(connector::Handle,[framebuffer::Handle;2])],
    mut guard:impl FnMut()->Result<(),String>,
    mut paint:impl FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle)->Result<(),String>,
)->Result<PresentedPreviewSurvivor<'card>,Box<dyn Error>> {
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
        verify_unchanged_scanout_epoch,NativeOutputTopology,ActiveOutputTiming};
    let mut validate_loss=||->Result<(),String> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|e|e.to_string())?;
        let missing=card.get_connector(loss.withdrawn.connector,false).map_err(|e|e.to_string())?;
        let disabled=card.get_crtc(loss.withdrawn.crtc).map_err(|e|e.to_string())?;
        if missing.state()!=connector::State::Disconnected ||
            disabled.framebuffer().is_some() || disabled.mode().is_some() {
            return Err("withdrawn route changed before the retained-scene repaint".into());
        }
        Ok(())
    };
    validate_loss()?;
    let (outputs,timings)=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&NativeOutputTopology{active:vec![loss.survivor]},
        &[ActiveOutputTiming{crtc:loss.survivor.crtc,mode:loss.restored_mode,position:(0,0)}],
        &outputs,&timings)?;
    let own=swapchains.iter().filter(|(id,_)|*id==loss.survivor.connector).copied().collect::<Vec<_>>();
    let [(_,slots)]=own.as_slice() else { return Err("survivor lacks exactly one original swapchain".into()); };
    let front=loss.survivor.original_fb;
    let back=slots.iter().copied().find(|fb|*fb!=front).filter(|_|slots.contains(&front))
        .ok_or("survivor front is not in the original swapchain")?;
    let fronts=[(loss.survivor.connector,front)];
    let StagedPreviewWithdrawal{plan,mut source,mut topology,layout,last}=stage;
    let mut flips=NativeMultiOutputFlips::capture_qemu_preview_layout(card,&own,Some(&fronts),&layout)?;
    let epoch=flips.presentation_epoch().ok_or("survivor dispatcher lost its own epoch")?;
    let generation=last.generation.checked_add(1).ok_or("survivor repaint generation exhausted")?;
    if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|mapping,fb,_|{
        validate_loss()?;
        if mapping.native_head().id!=u32::from(loss.survivor.connector) || fb!=back {
            return Err("retained-scene repaint selected a foreign framebuffer".into());
        }
        paint(plan.candidate(),mapping,fb)?;
        validate_loss()
    })?!=1 {return Err("retained-scene recovery did not queue one real flip".into());}
    let mut proof=plan.require_scanout(epoch,generation,[(u32::from(loss.survivor.connector),
        loss.survivor.crtc,back)]).map_err(|e|format!("survivor scanout proof: {e:?}"))?;
    let mut actual=None;
    while !proof.ready() {
        validate_loss()?;
        flips.check_deadlines(Instant::now())?;
        if !drm_readable(card)? {continue;}
        for receipt in flips.receive_ready()? {
            proof.observe(flips.presentation_epoch(),&receipt)
                .map_err(|e|format!("survivor frame receipt: {e:?}"))?;
            actual=Some(receipt);
        }
    }
    validate_loss()?;
    if !flips.verify_quiescent_topology()? || !flips.dirty_outputs().is_empty() {
        return Err("retained scene never settled on the surviving scanout".into());
    }
    let presented=actual.ok_or("no verified retained-scene flip")?;
    let placements=proof.publish(flips.presentation_epoch(),&mut topology,last.generation,&mut source)
        .map_err(|e|format!("survivor local scene acquisition: {e:?}"))?;
    if topology.layout().outputs().len()!=1 || placements.len()!=2 || source.windows().len()!=2 {
        return Err("retained-scene proof did not keep both original roles".into());
    }
    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SCENE_REPAINTED survivor={} crtc={} old_fb={} fb={} source_sequence={} generation={} roles=2",
        u32::from(presented.connector),u32::from(presented.crtc),u32::from(front),
        u32::from(presented.framebuffer),last.sequence,presented.generation);
    let mut survivor=loss.survivor;
    survivor.original_fb=presented.framebuffer;
    Ok(PresentedPreviewSurvivor{flips,scene:source,last,survivor,removed:loss.withdrawn,
        restored_mode:loss.restored_mode,originally_restored_fb:front,preview_revision:0})
}

impl PresentedPreviewSurvivor<'_> {
    fn continue_original_pair(
        &mut self,card:&DrmDeviceFd,stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
        lane:&QemuLiveModeLane,mut guard:impl FnMut()->Result<(),String>,
        mut paint:impl FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle,FrameIdentity,u64)->Result<(),String>,
    )->Result<(),Box<dyn Error>> {
        use crate::native_presentation_guard::{QemuPreviewTopologyKey,QemuPreviewSurvivorProof};
        let departed=self.removed;
        let check=|guard:&mut dyn FnMut()->Result<(),String>|->Result<(),String> {
            guard()?;
            crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|e|e.to_string())?;
            verify_departed_route(card,departed).map_err(|e|e.to_string())
        };
        check(&mut guard)?;
        if self.last.sequence!=10 || self.scene.windows().len()!=2 || !self.flips.verify_quiescent_topology()? {
            return Err("continued fixture did not start at the expected retained frame boundary".into());
        }
        let key=QemuPreviewTopologyKey{catalog_revision:self.preview_revision,
            survivor:u32::from(self.survivor.connector),removed:u32::from(self.removed.connector)};
        let proof=QemuPreviewSurvivorProof::from_verified_flip(lane.0,key,u32::from(self.survivor.crtc),
            u32::from(self.originally_restored_fb),u32::from(self.survivor.original_fb))
            .ok_or("no verified fresh survivor front")?;
        let [projection]=self.flips.scaled_layout().projections() else {
            return Err("continued fixture did not acquire exactly one renderer projection".into());
        };
        let output=projection.native_head();
        let timing=crate::outputs::exact_mode_key(&self.restored_mode).ok_or("survivor has no exact mode")?;
        let viewport=GpuViewport::for_single_origin_projection(*projection,key.survivor)?;
        let rects=self.scene.windows().iter().map(|w|(w.id,w.rect)).collect();
        let (observed,ack)=std::sync::mpsc::sync_channel(1);
        lane.1.try_send(QemuLiveModeEvent::Withdrawal(QemuLiveWithdrawalNotice{
            before:lane.0,key,proof,output:(output,timing,projection.orientation()),
            viewport,rects,observed,survivor:self.survivor,removed:self.removed,mode:self.restored_mode,
        })).map_err(|_|"survivor notice could not reach the original Wayland event loop")?;
        ack.recv_timeout(Duration::from_secs(8))?;
        check(&mut guard)?;
        let deadline=Instant::now()+Duration::from_secs(18);
        let mut presenter=NativeShmMultiPresenter::default();
        for index in 11..=12 {
            let frame=read_frame_event(stream,gpu,Some(self.last),||check(&mut guard).map_err(io::Error::other),
                ||Ok((Instant::now()>=deadline).then_some(())))?;
            let ReadEvent::Frame(identity,job)=frame else {
                return Err("original client did not provide both post-withdrawal frames".into());
            };
            let slot=if index==11 {1}else{2};
            let before=self.scene.get(slot).ok_or("original survivor role disappeared")?;
            if identity.sequence!=index || job.1!=slot || !before.visible {
                return Err("survivor got a replacement role or reordered frame".into());
            }
            let pixels=inspect_fresh_preview_shm(&job.2,before,self.flips.scaled_layout())?;
            if output.scale.numerator()==180 {
                let (width,height)=pixels.dimensions();
                println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_DENSE_SURVIVOR_BUFFER sequence={index} role={slot} source={width}x{height}");
            }
            let geometry=before.rect;
            let ticket=job.0;
            let old=self.survivor.original_fb;
            presenter.submit_projected(&mut self.flips,&self.scene,job,Some(geometry),Duration::from_secs(3),
                ||check(&mut guard),|scene,projection,fb,_|paint(scene,projection,fb,identity,slot))?;
            let mut shown=None;
            loop {
                check(&mut guard)?;
                presenter.check_deadline(&mut self.flips,Instant::now())?;
                if !drm_readable(card)? {continue;}
                let expected_connector=self.survivor.connector;
                let expected_crtc=self.survivor.crtc;
                if let Some(done)=presenter.on_drm_readable_with(&mut self.flips,&mut self.scene,||check(&mut guard),|r|{
                    if r.connector!=expected_connector || r.crtc!=expected_crtc || r.framebuffer==old ||
                        r.generation!=identity.generation || shown.replace(*r).is_some() {
                        return Err("foreign post-withdrawal flip".to_string());
                    }
                    Ok(())
                })? {
                    if done!=ticket {return Err("foreign post-withdrawal scheduler ticket".into());}
                    break;
                }
            }
            let shown=shown.ok_or("original client damage did not reach the survivor")?;
            self.survivor.original_fb=shown.framebuffer;
            check(&mut guard)?;
            if !self.flips.verify_quiescent_topology()? {
                return Err("post-withdrawal framebuffer not confirmed".into());
            }
            println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_SURVIVOR_FRESH_FRAME sequence={} generation={} connector={} crtc={} fb={} role={slot}",
                identity.sequence,identity.generation,key.survivor,u32::from(shown.crtc),u32::from(shown.framebuffer));
            acknowledge(stream,identity)?;
            self.last=identity;
        }
        // The guest signals the compositor only after both client frame
        // callbacks. Keep the original stream and scene until clean EOF.
        let stop_deadline=Instant::now()+Duration::from_secs(12);
        match read_frame_event(stream,gpu,Some(self.last),||check(&mut guard).map_err(io::Error::other),
            ||Ok((Instant::now()>=stop_deadline).then_some(())))? {
            ReadEvent::Closed=>Ok(()),
            _=>Err("surviving fixture did not close at its guarded frame boundary".into()),
        }
    }
}

fn preflight_qemu_live_scene<'card>(
    card:&'card DrmDeviceFd,current:&crate::output_scale::ScaledDesktopLayout,
    live:&RecoverableLogicalScene,mut input:Option<PreviewInput<'_>>,lane:&QemuLiveModeLane,half:Option<SoftwareRotationHead>,
    mut repaint_survivor:Option<&mut RepaintPreviewSurvivor<'_,'card>>,
    continue_survivor:bool,shifted:Option<&ShiftedPreDetachScope>,mut guard:impl FnMut()->Result<(),String>,
)->Result<(LivePreviewEnd<'card>,(u16,u16)),Box<dyn Error>> {
    let roundtrip=input.is_some();
    use crate::native_mode_preview_ipc::LiveModeChoice;
    use crate::{native_atomic_output_test::{ActiveTarget,LiveModeRevert,LiveScanoutChange,test_proposed_modes},
        outputs::exact_mode_key};
    guard()?;
    let (topology,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    if topology.active.len()!=2 || live.windows().len()!=2 || live.windows().iter().any(|w|!w.visible) {
        return Err("live preflight requires two confirmed visible SHM windows and heads".into());
    }
    let FixtureModes{original:original_labels,supported,primary}=qemu_fixture_modes(card,&mut guard)?;
    let mut endpoint=None;
    let mut ack_pending=true;
    let target=if let Some(active)=input.as_mut() {
        let admitted=match active.admitted.take() {
            Some(admitted)=>{
                ack_pending=false;
                if !allowed_selection(&supported,admitted.target) {return Err("queued display timing disappeared before staging".into());}
                admitted
            },
            None=>require_live_preview_request(card,supported,lane,&mut guard)?,
        };
        endpoint=Some((admitted.endpoint,admitted.revision));
        admitted.target
    } else {
        let (connector,timing)=primary.ok_or("no exact 1024x768 preflight timing on Virtual-1")?;
        SelectedDisplay{connector,timing,delta:DisplayDelta::Timing}
    };
    if shifted.is_some_and(|scope|!roundtrip || continue_survivor || ack_pending ||
        !allowed_shifted_selection(scope.right,target)) {
        return Err("shifted preview requires the admitted no-detach right half-turn".into());
    }
    // Only the opted-in, exact 0→180 software preview of the known
    // departing right head can use the async continuation path.
    if continue_survivor && std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
        (!matches!(target.delta,DisplayDelta::SoftwareOrientation{from:Orientation::Normal,to:Orientation::Degrees180}) ||
         !half.is_some_and(|head|head.connector==target.connector &&
             matches!(head.rendered,RenderedOrientation::HalfTurnCapable{inverted:false})) ||
         current.outputs().iter().any(|head|head.scale.numerator()!=120)) {
        return Err("isolated rotated withdrawal requires the exact unscaled secondary half-turn candidate".into());
    }
    let candidate_half=match target.delta {
        DisplayDelta::Timing=>half,
        DisplayDelta::RefreshOnly=>return Err("refresh-only change reached the geometry preview worker".into()),
        DisplayDelta::SoftwareOrientation{from,to}=>{
            let mut active=half.filter(|head|head.connector==target.connector)
                .ok_or("live half-turn target is not the renderer's verified connector")?;
            if from!=active.rendered.current() || from==to || active.rendered.mask()&to.bit()==0 {
                return Err("stale or unsupported live software rotation".into());
            }
            active.rendered=match active.rendered {
                RenderedOrientation::HalfTurnCapable{..}=>
                    RenderedOrientation::HalfTurnCapable{inverted:to==Orientation::Degrees180},
                RenderedOrientation::PortraitCapable{..}=>RenderedOrientation::PortraitCapable{current:to},
                _=>return Err("live software orientation was not admitted by the renderer".into()),
            };
            Some(active)
        },
    };
    let desired=[(target.connector,target.timing)];
    let size=target.timing.size();
    let mut labels=original_labels.clone();
    let (_,label)=labels.iter_mut().find(|(id,_)|*id==u32::from(target.connector))
        .ok_or("selected mode does not target an acquired head")?;
    *label=exact_mode_key(&target.timing).ok_or("invalid exact live scene timing")?;
    let oriented=|keys:&[(u32,crate::outputs::ExactModeKey)],rotation|
        keys.iter().map(|&(id,key)|(id,key,render_orientation(rotation,id))).collect::<Vec<_>>();
    use crate::retained_gpu_layout::{stage_horizontal_oriented_mode_layout,
        stage_horizontal_oriented_mode_layout_anchored,HorizontalPreviewAnchor};
    let plan=|request:&[_]|if shifted.is_some() {
        stage_horizontal_oriented_mode_layout_anchored(current,request,HorizontalPreviewAnchor::Translated64)
    } else {stage_horizontal_oriented_mode_layout(current,request)};
    let (_,baseline,original_viewport)=plan(&oriented(&original_labels,half))?;
    if baseline.projections()!=current.projections() {
        return Err("original layout does not match the acquired rendering projection".into());
    }
    let (_,layout,viewport)=plan(&oriented(&labels,candidate_half))?;
    if shifted.is_some_and(|scope| scope.layouts.boot.projections()!=baseline.projections() ||
        scope.layouts.trial.projections()!=layout.projections() ||
        scope.layouts.viewport!=viewport || viewport!=original_viewport) {
        return Err("shifted preview changed the fixed tested logical cohort".into());
    }
    let candidate=live.stage_mode_layout(current,&layout,viewport)?;
    let check_opposite=move |id|candidate_half.is_some_and(|head|u32::from(head.connector)==id);
    let slots_per_head=if roundtrip {2} else {1};
    let bytes=labels.iter().map(|(_,key)|u64::from(key.width)*u64::from(key.height)*4*slots_per_head).sum::<u64>();
    if bytes>32*1024*1024 {return Err("candidate scanout exceeds its 32 MiB lower-bound budget".into());}
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let display=unsafe {EGLDisplay::new(gbm.clone())}?;
    let context=EGLContext::new(&display)?;
    let mut painter=QemuPreviewPainter{
        cache:PreviewTextureCache::empty(),renderer:unsafe {GlesRenderer::new(context)}?,
    };
    let mut initial_uploads=PreviewUploads::default();
    let mut resources=Vec::new();
    let mut targets=Vec::new();
    let mut candidate_slots=Vec::new();
    let mut scanout_change=LiveScanoutChange::Timing;
    for route in &topology.active {
        guard()?;
        let mapping=*layout.projections().iter().find(|mapping|mapping.native_head().id==u32::from(route.connector))
            .ok_or("missing candidate scanout projection")?;
        let out=mapping.native_head();
        let mut handles=Vec::new();
        for index in 0..slots_per_head {
            guard()?;
            let mut buffer=allocator.create_buffer(out.physical_width,out.physical_height,
                Fourcc::Argb8888,&[Modifier::Linear])?;
            let fb=framebuffer_from_dmabuf(card,&gbm,&buffer,true,true)?;
            let id=*fb.as_ref();
            if index==0 {
                initial_uploads.add(paint_qemu_mode_probe(&mut painter,&mut buffer,&candidate,mapping,check_opposite(out.id),true)?);
                if route.connector==target.connector && matches!(target.delta,DisplayDelta::SoftwareOrientation{..}) {
                    scanout_change=LiveScanoutChange::SoftwareOrientation{painted_connector:route.connector,painted_front:id};
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRONT connector={} fb={} orientation={:?}",
                        out.id,u32::from(id),render_orientation(candidate_half,out.id));
                }
            }
            handles.push(id);
            resources.push((id,buffer,fb));
        }
        let first=*handles.first().ok_or("no candidate front")?;
        targets.push(ActiveTarget{route:*route,owned_framebuffer:first});
        if roundtrip {
            let [one,two]=handles.as_slice() else { return Err("incomplete preview swapchain".into()); };
            candidate_slots.push((route.connector,[*one,*two]));
        }
    }
    if initial_uploads.textures!=candidate.windows().len() || initial_uploads.bytes!=candidate.used_bytes() {
        return Err("preflight texture receipts did not cover just the retained scene".into());
    }
    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_TEXTURES_INITIAL={} bytes={}",initial_uploads.textures,initial_uploads.bytes);
    if test_proposed_modes(card,&targets,&desired,&mut guard)?!=2 {
        return Err("kernel did not test both live candidate heads".into());
    }
    guard()?;
    let mut outcome=LivePreviewEnd::PreflightOnly;
    if let Some(input)=input.as_mut() {
        let (mut preview_socket,generation)=endpoint.take().ok_or("missing admitted live preview endpoint")?;
        let rearm_after_keep=input.rearm_after_keep;
        let (stream,gpu)=(&mut *input.stream,input.gpu);
        let mut last=input.presented;
        // Hold only the last *acknowledged* pixels, never the updated
        // staging buffer if a hotplug interrupted its scanout or ACK.
        let mut last_scene=candidate.clone();
        let mut handoff=None;
        if let Err(error)=crate::native_atomic_output_test::qemu_live_scene_roundtrip(
            card,&targets,&desired,&candidate_slots,
            scanout_change,
            &mut guard,|lease,verify_fronts,deadline,receipt|{
                lease()?;
                publish_live_mode(lane,generation,receipt,&layout,&labels,viewport,&candidate,candidate_half,false,false,false)?;
                lease()?;
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_CANDIDATE_COHORT=true");
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_SWAPCHAIN_SLOTS={slots_per_head}");
                if ack_pending {
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={} generation={}",last.sequence,last.generation);
                    acknowledge(stream,last)?;
                }
                let mut updated=candidate.clone();
                let mut fronts=targets.iter().map(|target|target.owned_framebuffer).collect::<Vec<_>>();
                let mut candidate_frames=0u32;
                let requested=std::cell::Cell::new(None);
                loop {
                    let Some((identity,(_,role,update)))=read_next_frame(stream,gpu,Some(last),Some(deadline),
                        ||requested.get().is_some(),|phase|{
                        lease().map_err(io::Error::other)?;
                        let boundary=phase==FrameReadPhase::Boundary;
                        verify_fronts(&fronts,boundary).map_err(|error|io::Error::other(error.to_string()))?;
                        if boundary {
                            preview_socket.pump_live_status(generation,deadline,candidate_frames>=2 && shifted.is_none(),&requested)?;
                        }
                        Ok(())
                    })? else {break;};
                    verify_fronts(&fronts,false)?;
                    let old=updated.get(role).ok_or("preview commit had no existing role")?;
                    let rect=old.rect;
                    let changed_bytes=inspect_fresh_preview_shm(&update,old,&layout)?.bytes().len();
                    if identity.sequence!=last.sequence+1 {
                        return Err("preview did not receive the next client commit".into());
                    }
                    let pixels=match update {
                        DirectGpuUpdate::Shm(source)|DirectGpuUpdate::ShmLogical{source,..}=>source,
                        _=>unreachable!("preview SHM already validated"),
                    };
                    let raster=pixels.dimensions();
                    updated.upsert(role,rect,pixels.into_owned_pixels())?;
                    // Reacquire the already scanned owned BO as the
                    // front. The renderer maps only the other BO, then
                    // the verified flip swaps roles on both CRTCs.
                    if fronts.len()!=candidate_slots.len() {return Err("incomplete preview fronts".into());}
                    let owned_fronts=candidate_slots.iter().zip(&fronts)
                        .map(|((id,_),front)|(*id,*front)).collect::<Vec<_>>();
                    let head=layout.surface_output_assignment(rect.x,rect.y,rect.width as u32,rect.height as u32,None)
                        .preferred.ok_or("preview role has no scanout head")?.0;
                    if layout.outputs().iter().any(|out|out.id==head && out.scale.numerator()==180) {
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_DENSE sequence={} scale120=180 source={}x{} logical={}x{}",
                            identity.sequence,raster.0,raster.1,rect.width,rect.height);
                    }
                    let mut uploads=PreviewUploads::default();
                    let verified=crate::native_atomic_output_test::present_updated_preview_heads(
                        card,&candidate_slots,Some(&owned_fronts),&layout,lease,identity.generation,
                        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_FRAME_FLIP",|connector,id|{
                            let mapping=*layout.projections().iter().find(|mapping|mapping.native_head().id==u32::from(connector))
                                .ok_or("lost candidate frame projection")?;
                            let out=mapping.native_head();
                            let (_,buffer,_)=resources.iter_mut().find(|(owned,_,_)|*owned==id)
                                .ok_or("lost candidate client back buffer")?;
                            uploads.add(paint_qemu_mode_probe(&mut painter,buffer,&updated,mapping,check_opposite(mapping.native_head().id),true)?);
                            if matches!(target.delta,DisplayDelta::SoftwareOrientation{..}) && out.id==u32::from(target.connector) {
                                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_FRAME sequence={} connector={} fb={} orientation={:?}",
                                    identity.sequence,out.id,u32::from(id),render_orientation(candidate_half,out.id));
                            }
                            if out.id==head {
                                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence={} connector={} fb={}",
                                    identity.sequence,out.id,u32::from(id));
                            }
                            Ok(())
                        })?;
                    let index=candidate_slots.iter().position(|(id,_)|u32::from(*id)==head).ok_or("lost verified client head")?;
                    if verified.len()!=2 {return Err("live client's preview frame was not presented on both heads".into());}
                    lease()?;
                    verify_fronts(&verified,false)?;
                    if uploads.textures!=1 || uploads.bytes!=changed_bytes {
                        return Err("paired preview uploaded more than the changed client buffer".into());
                    }
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_TEXTURES_FRESH={} uploads={} bytes={}",
                        identity.sequence,uploads.textures,uploads.bytes);
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_FRESH_FRAME={} crtcs=2",identity.sequence);
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={} generation={} connector={} crtc={} fb={}",
                        identity.sequence,identity.generation,head,u32::from(targets[index].route.crtc),u32::from(verified[index]));
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={} generation={}",identity.sequence,identity.generation);
                    acknowledge(stream,identity)?;
                    last_scene.clone_from(&updated);
                    candidate_frames+=1;
                    fronts=verified;
                    last=identity;
                }
                if candidate_frames<2 {return Err("preview elapsed without fresh frames from both clients".into());}
                if let Some(LiveModeChoice::Keep(accepted))=requested.get() {
                    lease()?;
                    verify_fronts(&fronts,false)?;
                    let owned_fronts=candidate_slots.iter().zip(&fronts)
                        .map(|((connector,_),fb)|(*connector,*fb)).collect::<Vec<_>>();
                    let mut adopted=NativeMultiOutputFlips::capture_qemu_preview_layout(
                        card,&candidate_slots,Some(&owned_fronts),&layout)?;
                    if !adopted.verify_quiescent_topology()? {
                        return Err("could not adopt the confirmed preview swapchain".into());
                    }
                    // A fresh dispatcher starts with full damage. Settle
                    // that initialization with a real flip of the kept
                    // scene on each head, not a synthetic damage ACK.
                    if adopted.render_projected_dirty_outputs(last.generation,Duration::from_secs(3),|mapping,id,_|{
                        lease()?;
                        let (_,buffer,_)=resources.iter_mut().find(|(fb,_,_)|*fb==id)
                            .ok_or("lost kept initialization back buffer".to_string())?;
                        let uploads=paint_qemu_mode_probe(&mut painter,buffer,&updated,mapping,check_opposite(mapping.native_head().id),true)
                            .map_err(|error|error.to_string())?;
                        if uploads!=PreviewUploads::default() {
                            return Err("confirmed scene was uploaded again while adopting the same renderer".into());
                        }
                        lease()
                    })?!=2 {return Err("keep did not initialize both owned fronts".into());}
                    let mut boot=std::collections::BTreeSet::new();
                    while boot.len()!=2 {
                        lease()?;
                        adopted.check_deadlines(Instant::now())?;
                        if !drm_readable(card)? {continue;}
                        for flip in adopted.receive_ready()? {
                            let index=candidate_slots.iter().position(|(id,_)|*id==flip.connector)
                                .ok_or("kept initialization reached a foreign connector")?;
                            if flip.generation!=last.generation || !boot.insert(u32::from(flip.connector)) {
                                return Err("unrelated kept initialization flip".into());
                            }
                            fronts[index]=flip.framebuffer;
                        }
                    }
                    verify_fronts(&fronts,false)?;
                    if !adopted.verify_quiescent_topology()? || !adopted.dirty_outputs().is_empty() {
                        return Err("kept dispatcher did not finish its initialization repaint".into());
                    }
                    publish_live_mode(lane,generation,receipt,&layout,&labels,viewport,&updated,candidate_half,false,true,rearm_after_keep)?;
                    lease()?;
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEXTURES_REUSED=2");
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_ADOPTED_CRTCS=2");
                    let state=KeptFrameState{
                        flips:adopted,scene:updated,last,fronts:fronts.clone(),
                        presenter:NativeShmMultiPresenter::default(),
                    };
                    handoff=Some((state,deadline,accepted));
                    return Ok((fronts,LiveModeRevert::Adopted(accepted)));
                }
                outcome=LivePreviewEnd::Restored(ExpiredLivePreview{scene:updated.restore_mode_geometry(live)?,last,rearm:None});
                let reason=match requested.get() {
                    None=>LiveModeRevert::Expired,
                    Some(LiveModeChoice::Revert(at))=>LiveModeRevert::Requested(at),
                    Some(LiveModeChoice::Keep(_))=>unreachable!("keep taken above"),
                };
                Ok((fronts,reason))
            },|receipt|{
                publish_live_mode(lane,generation,receipt,current,&original_labels,original_viewport,live,half,true,false,false)?;
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_RESTORE_COHORT=true");
                Ok(())
            }) {
            let mut presented_survivor=None;
            if let Some(withdrawal)=error.downcast_ref::<crate::native_atomic_output_test::LivePreviewWithdrawal>() {
                println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_TYPED_BOUNDARY survivor={} removed={} vblank={}",
                    u32::from(withdrawal.survivor.connector),u32::from(withdrawal.withdrawn.connector),
                    withdrawal.restored_vblank);
                let exact=if std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED").as_deref()
                    ==Ok("YES_DISPOSABLE_QEMU") && withdrawal.withdrawn.connector!=target.connector {
                    Err("the departed connector was not the selected half-turn head".into())
                } else {stage_preview_withdrawal(current,live,&last_scene,last,withdrawal)};
                match exact {
                    Ok(stage)=>{
                        println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SCENE_STAGED survivor={} sequence={} generation={} roles={}",
                            u32::from(withdrawal.survivor.connector),last.sequence,last.generation,
                            stage.plan.candidate().windows().len());
                        if let Some(repaint)=repaint_survivor.as_mut() {
                            match repaint(stage,withdrawal,&mut guard) {
                                Ok(mut presented)=>{
                                    presented.preview_revision=generation;
                                    presented_survivor=Some(presented);
                                }
                                Err(reason)=>eprintln!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_REPAINT_FAILED={reason}"),
                            }
                        }
                    },
                    Err(reason)=>eprintln!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_SCENE_STAGE_FAILED={reason}"),
                }
            }
            // Dropping a framebuffer still scanned out can issue RMFB
            // and disable that CRTC. On uncertain ownership, don't let
            // the disposable fixture remove its candidates while this
            // process is unwinding. The fatal fixture exit closes the
            // lease and releases its bounded GBM resources.
            let restored=guard().is_ok() &&
                crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)
                    .is_ok_and(|(current,current_timings)|
                        crate::native_output_topology::verify_unchanged_scanout_epoch(
                            &topology,&timings,&current,&current_timings).is_ok());
            let retired=error.downcast_ref::<crate::native_atomic_output_test::LivePreviewWithdrawal>()
                .is_some_and(|loss|{
                    let ids=resources.iter().map(|(fb,_,_)|*fb).collect::<Vec<_>>();
                    match crate::native_atomic_output_test::verify_preview_candidate_retirement(
                        card,loss,&ids,&mut guard) {
                        Ok(())=>true,
                        Err(reason)=>{
                            eprintln!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_RETIREMENT_REJECTED={reason}");
                            false
                        },
                    }
                });
            if retired {
                let count=resources.len();
                drop(resources);
                println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_CANDIDATES_RELEASED={count}");
                if continue_survivor {
                    if let Some(presented)=presented_survivor {
                        guard()?;
                        return Ok((LivePreviewEnd::Withdrawn(presented),size));
                    }
                }
            } else if !restored {
                std::mem::forget(resources);
            }
            return Err(error);
        }
        if let Some((state,deadline,accepted))=handoff {
            let draw:KeptDraw<'card>=Box::new(move |scene,mapping,id,sample|{
                let (_,buffer,_)=resources.iter_mut().find(|(fb,_,_)|*fb==id)
                    .ok_or("lost kept scanout back buffer".to_string())?;
                let out=mapping.native_head();
                let uploads=paint_qemu_mode_probe(&mut painter,buffer,scene,mapping,check_opposite(out.id),sample)
                    .map_err(|error|error.to_string())?;
                if sample && mapping.orientation()!=OutputOrientation::Normal {
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_HALF_TURN_KEPT_PIXELS connector={} fb={} orientation={:?}",
                        out.id,u32::from(id),mapping.orientation());
                }
                Ok(uploads)
            });
            return Ok((LivePreviewEnd::Adopted(KeptLivePreview{state,slots:candidate_slots,
                viewport,draw,endpoint:Some(preview_socket),half:candidate_half,revision:generation,deadline,accepted}),size));
        }
        if !ack_pending {
            if let LivePreviewEnd::Restored(restored)=&mut outcome {
                restored.rearm=Some((generation,preview_socket));
            }
        }
    }
    guard()?;
    drop(resources);
    Ok((outcome,size))
}

/// Only a disposable VM caller with an explicit dedicated seat may choose
/// this backend. The two heads must already be active; this function never
/// enables a connector or falls back to one. The existing native XDG shell
/// can use its normal direct transport, without QEMU frame-count ordinals.
pub fn run_qemu_multi_shm_worker(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    retirement:Option<QemuSleepRestoreProof>,
    retained_sleep:Option<crate::retained_gpu_layout::SharedShmRecovery>,
    startup_clock:Option<Instant>,
    live_lock:Option<std::sync::mpsc::Receiver<crate::session_lock::QemuLockReviewRequest>>,
    mut seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let vendor=std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    let disposable=["QEMU","Bochs","KVM"].iter().any(|name|vendor.contains(*name)||model.contains(*name));
    let dedicated=std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|path|path==std::path::Path::new("/dev/tty1"));
    if !disposable || !dedicated || std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD").as_deref()!=Ok("YES_DISPOSABLE_QEMU")
        || std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err("multihead SHM worker requires explicit isolated QEMU and a dedicated VT".into());
    }
    let bootstrap=std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP");
    if live_lock.is_some() && (retirement.is_some() || retained_sleep.is_some() ||
        bootstrap.as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
        std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref()!=Ok("YES_DISPOSABLE_QEMU")) {
        return Err("live lock hold requires the isolated dual-output QEMU worker".into());
    }
    validate_shifted_worker_opt_in(retirement.is_some() || retained_sleep.is_some())?;
    if retained_sleep.is_some() && retirement.is_none() {
        return Err("retained dual wake requires the verified retirement lane".into());
    }
    if retirement.is_some() && (bootstrap.as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
        std::env::var("MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT").as_deref()!=Ok("YES_DISPOSABLE_QEMU")) {
        return Err("multihead retirement receipt requires the isolated black-frame bootstrap".into());
    }
    match bootstrap.as_deref() {
        Err(std::env::VarError::NotPresent)=>run_active_multi_shm(stream,card,gpu,ready,mode_lane,retained_sleep,startup_clock,live_lock,None,None,ActiveScanoutProfile::DisposableQemu,None,None,seat_guard),
        Ok("YES_DISPOSABLE_QEMU")=>{
            crate::native_atomic_output_test::with_qemu_secondary_output(
                &card,&mut seat_guard,false,false,|guard|run_active_multi_shm(stream,card.clone(),gpu,ready,mode_lane,retained_sleep,startup_clock,live_lock,None,None,ActiveScanoutProfile::DisposableQemu,None,None,guard))?;
            if let Some(retirement)=retirement {
                // Both the inner renderer and the outer secondary plane
                // have restored their own baselines. Prove the original
                // console while this worker still holds DRM master.
                seat_guard()?;
                crate::native_drm_master::verify_drm_master(card.as_fd())?;
                let restored=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                crate::native_output_topology::verify_unchanged_scanout_epoch(
                    &retirement.original.0,&retirement.original.1,&restored.0,&restored.1)?;
                crate::native_drm_master::verify_drm_master(card.as_fd())?;
                seat_guard()?;
                retirement.receipt.try_send(restored).map_err(|_|"multihead retirement receipt lane unavailable")?;
            }
            Ok(())
        },
        _=>Err("invalid disposable QEMU secondary output opt-in".into()),
    }
}

// Only the disposable fixture owns the synthetic two-head layout.
// Installed scanout always uses the same-seat kernel routes.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum ActiveScanoutProfile {
    DisposableQemu,
    InstalledSeat,
}

impl ActiveScanoutProfile {
    fn check_route_count(self,count:usize)->Result<(),String> {
        use crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS;
        match self {
            Self::DisposableQemu if count==2=>Ok(()),
            Self::DisposableQemu=>Err("multihead native SHM fixture requires two independent heads".into()),
            Self::InstalledSeat if (1..=MAX_ACTIVE_DRM_OUTPUTS).contains(&count)=>Ok(()),
            Self::InstalledSeat=>Err("installed renderer has no supported active DRM route cohort".into()),
        }
    }

    fn max_buffer_bytes(self)->usize {
        match self {
            Self::DisposableQemu=>64*1024*1024,
            Self::InstalledSeat=>crate::native_output_probe_plan::MAX_TOTAL_PROBE_BYTES,
        }
    }
}

// Only the feature-built package preview on QEMU's kernel VirtIO
// driver can use the existing virtual counter rule. No stock build,
// physical DRM driver or inherited environment can select it.
// The dispatcher still requires a routed kernel flip and exact live FB_ID.
fn installed_preview_uses_vm_counter(card:&DrmDeviceFd)->bool {
    #[cfg(feature="installed-session-preview")]
    {
        use std::{ffi::OsStr,fs};
        let detected=fs::read_to_string("/sys/class/dmi/id/sys_vendor")
            .is_ok_and(|vendor|vendor.trim()=="QEMU");
        detected && drm::Device::get_driver(card)
            .is_ok_and(|driver|driver.name()==OsStr::new("virtio_gpu"))
    }
    #[cfg(not(feature="installed-session-preview"))]
    {
        let _=card;
        false
    }
}

fn installed_renderer_environment_isolated<'a>(
    names:impl IntoIterator<Item=&'a std::ffi::OsStr>,
)->bool {
    names.into_iter().all(|name|{
        let name=name.as_encoded_bytes();
        !name.starts_with(b"MELANIA_NATIVE_") && name!=b"DISPLAY" && name!=b"WAYLAND_DISPLAY"
    })
}

/// Internal renderer entry for an already admitted installed session.
/// No session policy or display manager invokes this until the package
/// login path is connected. The caller must pin a verified active seat
/// and retain ownership of the original libseat registration.
#[doc(hidden)]
pub fn run_verified_installed_shm_worker(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    run_installed_shm_with_lock(stream,card,gpu,ready,mode_lane,None,seat_guard)
}

#[doc(hidden)]
pub fn run_verified_installed_shm_with_lock_endpoint(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>>{
    run_installed_shm_with_lock(stream,card,gpu,ready,mode_lane,Some(endpoint.0),seat_guard)
}

pub(crate) fn run_installed_shm_with_lock(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    installed_lock:Option<std::sync::mpsc::Receiver<crate::session_lock::InstalledRendererRequest>>,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("installed renderer refuses inherited diagnostic or nested display settings".into());
    }
    // No synthetic output bootstrap, privileged fixture lock channel,
    // disposable display previews or QEMU wake transactions.
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,installed_lock,None,
        ActiveScanoutProfile::InstalledSeat,None,None,seat_guard)
}

/// Explicit, VM-only typed boot-scale proof. This does not expose a
/// user setting or permit a physical machine to select a test projection.
#[doc(hidden)]
pub fn run_verified_installed_mixed_scale_worker(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if !installed_preview_uses_vm_counter(&card) ||
        !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("installed mixed-scale proof requires the isolated QEMU kernel renderer".into());
    }
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,None,None,
        ActiveScanoutProfile::InstalledSeat,Some((true,requests,None,None)),None,seat_guard)
}

/// Display-control renderer using the ordinary actual acquired modes and
/// 100% initial scale. No QEMU-specific mode selection or artificial
/// startup scale roundtrip is required. The installed bridge must still
/// verify the original complete boot scanout before publishing globals.
/// This entry is initially exercised by a separately authenticated VM
/// package profile; it does not change stock session defaults.
#[doc(hidden)]
pub fn run_verified_installed_generic_display_worker(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_none() ||
        !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("installed display controller requires the original authenticated renderer".into());
    }
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,None,None,
        ActiveScanoutProfile::InstalledSeat,Some((false,requests,Some(connector_reprobe),None)),None,seat_guard)
}

/// Single-head real KMS test requires both an actual QEMU GPU (checked
/// in the worker) and this exact immutable root-owned disposable marker.
/// Never derive an ordinary product profile from client environment.
#[doc(hidden)]
pub fn installed_single_display_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    if !cfg!(feature="installed-session-preview") ||
        !fs::read_to_string("/sys/class/dmi/id/sys_vendor").is_ok_and(|vendor|vendor.trim()=="QEMU") {
        return false;
    }
    let root=Path::new("/run/melania-native-login");
    let payload=Path::new("/mnt/melania-native-package");
    let marker=payload.join("packaged-preview-mixed-scale");
    let directory=|path:&Path|fs::symlink_metadata(path).is_ok_and(|m|
        m.is_dir() && m.uid()==0 && m.mode()&0o022==0);
    directory(root) && directory(payload) &&
        fs::symlink_metadata(root.join("DISPOSABLE")).is_ok_and(|m|
            m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
        fs::symlink_metadata(&marker).is_ok_and(|m|
            m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        matches!(fs::read_to_string(marker).ok().as_deref(),Some("mixed-scale-generic-display-single-revert\n"|
            "mixed-scale-generic-display-single-orientation-revert\n"|"mixed-scale-generic-display-single-resolution-revert\n"|
            "mixed-scale-generic-display-single-refresh-revert\n"))
}

/// This is deliberately separate from unprotected one-head admission.
/// Protected tests require the original root-owned immutable output-count
/// marker, the exact lock/suspend profile, and the same ordinary PAM flag.
/// The caller still verifies the actual acquired DRM routes and driver.
#[doc(hidden)]
pub fn installed_single_display_protected_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let payload=Path::new("/mnt/melania-native-package");
    let mode=payload.join("packaged-preview-mixed-scale");
    let count=payload.join("packaged-preview-outputs");
    let immutable=|path:&Path|fs::symlink_metadata(path).is_ok_and(|m|
        m.is_file() && m.uid()==0 && m.mode()&0o777==0o444);
    cfg!(feature="installed-session-preview") &&
        fs::read_to_string("/sys/class/dmi/id/sys_vendor").is_ok_and(|v|v.trim()=="QEMU") &&
        installed_display_lock_vm_opt_in() && immutable(&mode) && immutable(&count) &&
        fs::read_to_string(&count).ok().as_deref()==Some("1\n") &&
        matches!(fs::read_to_string(&mode).ok().as_deref(),
            Some("mixed-scale-generic-display-single-lock-revert\n" |
                 "mixed-scale-generic-display-single-lock-active-revert\n" |
                 "mixed-scale-generic-display-single-lock-s3-revert\n"))
}

// The original count is set only by independently verified boot KMS receipts.
// A withdrawn two-output cohort must never masquerade as an original
// single-output cohort merely because exactly one output survives.
pub fn installed_original_protected_cohort_count(original:usize,current:usize)->bool {
        matches!(original,1|2) && current==original
}

#[cfg(test)]
#[test]
fn installed_fresh_output_cohort_protection_rejects_withdrawn_or_added_output() {
    assert!(installed_original_protected_cohort_count(1,1));
    assert!(installed_original_protected_cohort_count(2,2));
    for (original,current) in [(0,0),(0,1),(1,0),(1,2),(2,0),(2,1),(2,3),(3,3)] {
        assert!(!installed_original_protected_cohort_count(original,current));
    }
}

/// Only a root-controlled, disposable VM may combine these two currently
/// separately validated pathways. Physical and ordinary package entries
/// remain unchanged until the protected wake and collision gates pass.
#[doc(hidden)]
pub fn installed_display_lock_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let root=Path::new("/run/melania-native-login");
    let payload=Path::new("/mnt/melania-native-package");
    let marker=payload.join("packaged-preview-mixed-scale");
    let lock=payload.join("packaged-preview-lock");
    let directory=|path:&Path|fs::symlink_metadata(path).is_ok_and(|m|
        m.is_dir() && m.uid()==0 && m.mode()&0o022==0);
    let flag=|path:&Path,value:&str|fs::symlink_metadata(path).is_ok_and(|m|
        m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        fs::read_to_string(path).ok().as_deref()==Some(value);
    let single_count=cfg!(feature="installed-session-preview") &&
        fs::read_to_string("/sys/class/dmi/id/sys_vendor").is_ok_and(|v|v.trim()=="QEMU") &&
        flag(&payload.join("packaged-preview-outputs"),"1\n");
    directory(root) && directory(payload) &&
        fs::symlink_metadata(root.join("DISPOSABLE")).is_ok_and(|m|
            m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
        (flag(&marker,"mixed-scale-generic-display-lock-revert\n") ||
         flag(&marker,"mixed-scale-generic-display-lock-active-revert\n") ||
         single_count && (flag(&marker,"mixed-scale-generic-display-single-lock-revert\n") ||
             flag(&marker,"mixed-scale-generic-display-single-lock-active-revert\n")) ||
         (flag(&marker,"mixed-scale-generic-display-lock-s3-revert\n") ||
          flag(&marker,"mixed-scale-generic-display-kept-lock-s3-revert\n") ||
          flag(&marker,"mixed-scale-generic-display-kept-raw-lock-s3-revert\n") ||
          flag(&marker,"mixed-scale-generic-display-kept-raw-both-lock-s3-revert\n") ||
           single_count && flag(&marker,"mixed-scale-generic-display-single-lock-s3-revert\n") ||
          flag(&marker,"mixed-scale-generic-display-xwayland-lock-s3-revert\n")) &&
             flag(&payload.join("packaged-preview-s3"),"deep\n")) &&
        flag(&lock,"ordinary-lock\n")
}

#[doc(hidden)]
pub fn installed_display_active_lock_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    installed_display_lock_vm_opt_in() &&
        fs::symlink_metadata(path).is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        matches!(fs::read_to_string(path).ok().as_deref(),
            Some("mixed-scale-generic-display-lock-active-revert\n"|"mixed-scale-generic-display-single-lock-active-revert\n"))
}

#[doc(hidden)]
pub fn installed_display_sleep_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    installed_display_lock_vm_opt_in() &&
        fs::symlink_metadata(path).is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        matches!(fs::read_to_string(path).ok().as_deref(),
            Some("mixed-scale-generic-display-lock-s3-revert\n"|"mixed-scale-generic-display-kept-lock-s3-revert\n"|"mixed-scale-generic-display-xwayland-lock-s3-revert\n"|"mixed-scale-generic-display-single-lock-s3-revert\n"|
                "mixed-scale-generic-display-kept-raw-lock-s3-revert\n"|"mixed-scale-generic-display-kept-raw-both-lock-s3-revert\n"))
}

/// Scoped protected wake test from an already kept software projection.
#[doc(hidden)]
pub fn installed_display_kept_sleep_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    installed_display_sleep_vm_opt_in() &&
        fs::symlink_metadata(path).is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        fs::read_to_string(path).ok().as_deref()==Some("mixed-scale-generic-display-kept-lock-s3-revert\n")
}

/// Explicit raw-kept protected sleep experiment. No physical or
/// ordinary wake path may use this marker.
#[doc(hidden)]
pub fn installed_display_kept_raw_sleep_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    installed_display_sleep_vm_opt_in() &&
        fs::symlink_metadata(path).is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        matches!(fs::read_to_string(path).ok().as_deref(),
            Some("mixed-scale-generic-display-kept-raw-lock-s3-revert\n"|
                "mixed-scale-generic-display-kept-raw-both-lock-s3-revert\n"))
}

/// Initial, explicitly isolated X11 + protected-display sleep test.
#[doc(hidden)]
pub fn installed_display_x11_sleep_vm_opt_in()->bool {
    use std::{fs,os::unix::fs::MetadataExt,path::Path};
    let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
    installed_display_sleep_vm_opt_in() &&
        fs::symlink_metadata(path).is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
        fs::read_to_string(path).ok().as_deref()==Some("mixed-scale-generic-display-xwayland-lock-s3-revert\n")
}

#[doc(hidden)]
pub fn run_verified_installed_generic_display_worker_with_lock(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_none() ||
        !installed_preview_uses_vm_counter(&card) || !installed_display_lock_vm_opt_in() ||
        !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("display/lock composition requires the explicit authenticated disposable VM witness".into());
    }
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,Some(endpoint.0),None,
        ActiveScanoutProfile::InstalledSeat,Some((false,requests,Some(connector_reprobe),None)),None,seat_guard)
}

#[doc(hidden)]
pub fn run_verified_physical_generic_display_worker_with_lock(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    physical:PhysicalInstalledDisplayAuthority,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_none() ||
         !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("physical display/lock requires the authenticated normal epoch".into());
    }
    physical.recheck(&card)?;
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,Some(endpoint.0),None,
        ActiveScanoutProfile::InstalledSeat,Some((false,requests,Some(connector_reprobe),None)),Some(physical),seat_guard)
}

/// Physical installed display authority is separate from disposable VM
/// witnesses. It binds the actual installed package, local login, VT, card
/// identity and driver. Callers must also retain the original libseat owner.
#[doc(hidden)]
pub struct PhysicalInstalledDisplayAuthority {
    login:std::sync::Arc<crate::native_logind_session::NativeLoginSnapshot>,
    permit:crate::physical_preview_permit::PhysicalPreviewPermit,
    path:std::path::PathBuf,
    identity:crate::native_drm_node_identity::DrmNodeIdentity,
    driver:String,
    original_routes:Vec<(u32,u32)>,
}

// The physically admitted protected cohort is taken from the acquired
// DRM card, never from a CLI count, user environment or VM marker.
// Scope the first physical trial to the independently validated one-
// and two-output paths. Do not equate an unplugged two-head layout with
// a boot-time single-output cohort.
fn checked_physical_original_routes(mut routes:Vec<(u32,u32)>)->Option<Vec<(u32,u32)>> {
    if !matches!(routes.len(),1|2) || routes.iter().any(|&(connector,crtc)|connector==0 || crtc==0) {
        return None;
    }
    routes.sort_unstable();
    if routes.windows(2).any(|pair|pair[0].0==pair[1].0 || pair[0].1==pair[1].1) {
        return None;
    }
    Some(routes)
}
fn physical_route_cohort(card:&DrmDeviceFd)->Result<Vec<(u32,u32)>,Box<dyn Error>> {
    let (topology,_)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
    checked_physical_original_routes(topology.active.iter().map(|r|
        (u32::from(r.connector),u32::from(r.crtc))).collect())
        .ok_or("physical protected display requires one or two distinct actual active routes".into())
}

#[cfg(test)]
#[test]
fn installed_physical_cohort_bounds_require_original_distinct_routes() {
    assert_eq!(checked_physical_original_routes(vec![(43,42)]),Some(vec![(43,42)]));
    assert_eq!(checked_physical_original_routes(vec![(43,42),(36,35)]),Some(vec![(36,35),(43,42)]));
    for rejected in [vec![],vec![(0,42)],vec![(43,0)],vec![(43,35),(43,42)],
        vec![(36,42),(43,42)],vec![(36,35),(43,42),(44,48)]] {
        assert!(checked_physical_original_routes(rejected).is_none());
    }
}

fn physical_installed_driver(name:&str)->bool {
    let name=name.to_ascii_lowercase();
    !name.is_empty() && name.len()<=64 &&
        name.bytes().all(|c|c.is_ascii_alphanumeric() || c==b'_' || c==b'-') &&
        !matches!(name.as_str(),"vkms"|"virtio_gpu"|"virtio-gpu"|"qxl"|
            "vmwgfx"|"bochs"|"bochs-drm"|"vboxvideo"|"hyperv_drm"|
            "simpledrm"|"vgem"|"udl"|"evdi")
}

impl PhysicalInstalledDisplayAuthority {
    pub fn observe(login:std::sync::Arc<crate::native_logind_session::NativeLoginSnapshot>,
        acquired_seat:&str,path:&std::path::Path,
        identity:crate::native_drm_node_identity::DrmNodeIdentity,card:&DrmDeviceFd)
        ->Result<Self,Box<dyn Error>> {
        if !cfg!(feature="installed-session-preview") || login.identity().seat()!=acquired_seat {
            return Err("physical display authority requires the authenticated acquired seat".into());
        }
        let permit=crate::physical_preview_permit::PhysicalPreviewPermit::
            read_for_verified_installed_login(login.identity().uid(),acquired_seat,login.identity().session_id(),login.identity().vt())?;
        let info=drm::Device::get_driver(card)?;
        let driver=info.name().to_str().filter(|name|physical_installed_driver(name))
            .ok_or("physical display authority refuses virtual or non-rendering DRM")?.to_owned();
        let original_routes=physical_route_cohort(card)?;
        let authority=Self{login,permit,path:path.to_owned(),identity,driver,original_routes};
        authority.recheck(card)?;
        Ok(authority)
    }

    #[doc(hidden)]
    pub fn original_output_count(&self)->usize {self.original_routes.len()}
    #[doc(hidden)]
    pub fn original_connector_ids(&self)->Vec<u32> {
        self.original_routes.iter().map(|&(connector,_)|connector).collect()
    }
    fn recheck(&self,card:&DrmDeviceFd)->Result<(),Box<dyn Error>> {
        use std::{fs,sync::mpsc};
        if !cfg!(feature="installed-session-preview") ||
            std::env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") ||
            std::env::vars_os().any(|(name,_)|{
                let name=name.as_encoded_bytes();
                name.starts_with(b"MELANIA_NATIVE_") || name.starts_with(b"MELANIA_QEMU_") ||
                    name==b"DISPLAY" || name==b"WAYLAND_DISPLAY"
            }) || !crate::session_lock::InstalledSessionLockController::policy_ready() {
            return Err("physical protected display requires isolated installed login and PAM".into());
        }
        let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor")?.to_ascii_lowercase();
        let model=fs::read_to_string("/sys/class/dmi/id/product_name")?.to_ascii_lowercase();
        if vendor.trim().is_empty() || model.trim().is_empty() ||
            ["qemu","bochs","kvm","vmware","virtualbox","xen","hyper-v","virtual machine"]
                .iter().any(|name|vendor.contains(name)||model.contains(name)) {
            return Err("physical protected display refuses a recognized VM".into());
        }
        let check_console=||->Result<(),Box<dyn Error>>{
            if fs::read_to_string("/sys/class/tty/tty0/active")?.trim()!=
                format!("tty{}",self.login.identity().vt()) {
                return Err("physical protected display lost the original console VT".into());
            }
            Ok(())
        };
        let check_card=||->Result<(),Box<dyn Error>>{
            let fd=card.as_fd().try_clone_to_owned()?;
            crate::native_drm_node_identity::verify_libseat_drm_primary_card(
                &self.path,&fd,Some(self.identity))?;
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            if drm::Device::get_driver(card)?.name().to_str()!=Some(self.driver.as_str()) ||
                !physical_installed_driver(&self.driver) || installed_preview_uses_vm_counter(card) {
                return Err("physical protected display changed the acquired DRM driver".into());
            }
            if physical_route_cohort(card)?!=self.original_routes {
                return Err("physical protected display lost the original acquired route cohort".into());
            }
            Ok(())
        };
        self.permit.recheck_verified_installed_login()?;
        check_console()?;
        check_card()?;
        let login=self.login.clone();
        let (tx,rx)=mpsc::sync_channel(1);
        std::thread::Builder::new().name("melania-physical-authority".into()).spawn(move||{
            let _=tx.send(futures_lite::future::block_on(login.check_current()).is_ok());
        })?;
        if rx.recv_timeout(Duration::from_secs(2))!=Ok(true) {
            return Err("physical protected display lost authenticated logind identity".into());
        }
        self.permit.recheck_verified_installed_login()?;
        check_console()?;
        check_card()?;
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn physical_installed_driver_excludes_test_and_framebuffer_only_devices() {
    for name in ["virtio_gpu","VKMS","qxl","vmwgfx","bochs-drm","vboxvideo","hyperv_drm",
        "simpledrm","vgem","udl","evdi","","fake path"] {
        assert!(!physical_installed_driver(name));
    }
    for name in ["i915","xe","amdgpu","nouveau","nvidia-drm","msm","panfrost"] {
        assert!(physical_installed_driver(name));
    }
}

type InstalledWakeRoute=(
    crate::native_output_topology::NativeOutputTopology,
    Vec<crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
    u32,
    std::sync::mpsc::SyncSender<crate::session_lock::InstalledWakeCoverage>,
    std::sync::mpsc::Receiver<crate::session_lock::InstalledWakePromptCommand>,
);

/// Reacquire protected scanouts. The Unix connection cannot carry frames
/// until the exact authenticated publication has been consumed.
#[doc(hidden)]
pub fn run_installed_protected_wake(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,expected:InstalledWakeRoute,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_some() ||
        !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("installed protected wake requires an isolated protected epoch".into());
    }
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,Some(endpoint.0),Some(expected),
        ActiveScanoutProfile::InstalledSeat,None,None,seat_guard)
}

/// Only the exact settled original VM display cohort may be restored
/// with an unopened normal presentation lane. The proof mailbox cannot
/// carry ordinary catalog authority until PAM and replay are committed.
#[doc(hidden)]
pub struct InstalledDisplayWakePublication {
    pub proof:InstalledScaleScanoutProof,
    pub layout_revision:u64,
    pub next_generations:crate::output_scale::InstalledScaleGenerations,
}

#[doc(hidden)]
pub struct InstalledDisplayWakeLane {
    pub seed:crate::output_scale::InstalledDisplayResumeSeed,
    pub raw:Option<crate::native_output_topology::InstalledKeptRawResumeCohort<drm::control::Mode>>,
    pub published:std::sync::mpsc::SyncSender<InstalledDisplayWakePublication>,
}

#[doc(hidden)]
pub fn run_installed_protected_wake_with_display(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,expected:InstalledWakeRoute,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
    wake:InstalledDisplayWakeLane,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_some() ||
        !installed_preview_uses_vm_counter(&card) || !installed_display_sleep_vm_opt_in() ||
        wake.raw.is_some()!=installed_display_kept_raw_sleep_vm_opt_in() ||
        !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("display wake requires an authenticated isolated protected VM epoch".into());
    }
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,Some(endpoint.0),Some(expected),
        ActiveScanoutProfile::InstalledSeat,Some((false,requests,Some(connector_reprobe),Some(wake))),None,seat_guard)
}

#[doc(hidden)]
pub fn run_physical_protected_wake_with_display(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mode_lane:QemuLiveModeLane,expected:InstalledWakeRoute,
    endpoint:crate::session_lock::InstalledRendererLockEndpoint,
    requests:std::sync::mpsc::Receiver<InstalledScaleRequest>,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
    wake:InstalledDisplayWakeLane,
    physical:PhysicalInstalledDisplayAuthority,
    seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let names=std::env::vars_os().map(|(key,_)|key).collect::<Vec<_>>();
    if mode_lane.0.normal_generation().is_some() || mode_lane.0.protected_generation().is_none() ||
         !installed_renderer_environment_isolated(names.iter().map(|key|key.as_os_str())) {
        return Err("physical display wake requires authenticated protected-only epoch".into());
    }
    physical.recheck(&card)?;
    run_active_multi_shm(stream,card,gpu,ready,mode_lane,None,None,None,Some(endpoint.0),Some(expected),
        ActiveScanoutProfile::InstalledSeat,Some((false,requests,Some(connector_reprobe),Some(wake))),Some(physical),seat_guard)
}

/// One exact ordinary SHM repaint may rebuild only the lost GLES context,
/// not the DRM/GBM acquisition. This anchor is captured *before* drawing,
/// not from a new possibly foreign topology after the renderer failed.
#[derive(Clone)]
struct InstalledEglRetryAnchor {
    identity:FrameIdentity,
    connector:u32,
    back:framebuffer::Handle,
    routes:crate::native_output_topology::NativeOutputTopology,
    timings:Vec<crate::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
    roles:usize,
}
impl InstalledEglRetryAnchor {
    fn verify(&self,card:&DrmDeviceFd)->Result<(),Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(card)?;
        crate::native_output_topology::verify_unchanged_scanout_epoch(&self.routes,&self.timings,&live,&timings)?;
        if drm_readable(card)? || self.routes.active.iter().any(|route|route.original_fb==self.back) {
            return Err("EGL retry no longer has the original idle owned back-buffer boundary".into());
        }
        Ok(())
    }
}

// Do not mistake unrelated device/allocator failures for lost EGL state.
fn is_typed_egl_context_loss(mut error: &(dyn Error + 'static)) -> bool {
    for _ in 0..8 {
        if let Some(egl) = error.downcast_ref::<smithay::backend::egl::EGLError>() {
            return matches!(egl, smithay::backend::egl::EGLError::ContextLost);
        }
        let Some(cause) = error.source() else { return false };
        error = cause;
    }
    false
}

#[cfg(test)]
#[test]
fn installed_scale_plan_same_lease_retry_rejects_non_context_errors_and_string_lookalikes() {
    use smithay::backend::{egl::{EGLError, MakeCurrentError}, renderer::gles::GlesError};
    assert!(is_typed_egl_context_loss(&GlesError::ContextActivationError(
        MakeCurrentError::from(EGLError::ContextLost))));
    assert!(!is_typed_egl_context_loss(&GlesError::ContextActivationError(
        MakeCurrentError::from(EGLError::BadAlloc))));
    assert!(!is_typed_egl_context_loss(&io::Error::other("EGL_CONTEXT_LOST")));
}

const SHIFTED_PREDETACH_ENV:&str="MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH";

fn validate_shifted_worker_opt_in(protected_sleep:bool)->Result<(),&'static str> {
    match std::env::var(SHIFTED_PREDETACH_ENV).as_deref() {
        Err(std::env::VarError::NotPresent)=>Ok(()),
        Ok("YES_DISPOSABLE_QEMU") if !protected_sleep && [
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
            "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN",
        ].into_iter().all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU")) && [
            "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH","MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
            "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED","MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE",
            "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT",
            "MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP","MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT",
            "MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE","MELANIA_NATIVE_XWAYLAND",
        ].into_iter().all(|flag|std::env::var_os(flag).is_none())=>Ok(()),
        _=>Err("shifted preview requires the private QEMU no-detach half-turn worker"),
    }
}

fn run_active_multi_shm(
    mut stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mut mode_lane:QemuLiveModeLane,
    retained_sleep:Option<crate::retained_gpu_layout::SharedShmRecovery>,
    startup_clock:Option<Instant>,
    live_lock:Option<std::sync::mpsc::Receiver<crate::session_lock::QemuLockReviewRequest>>,
    installed_lock:Option<std::sync::mpsc::Receiver<crate::session_lock::InstalledRendererRequest>>,
    wake_route:Option<InstalledWakeRoute>,
    profile:ActiveScanoutProfile,
    installed_scale_control:Option<(bool,std::sync::mpsc::Receiver<InstalledScaleRequest>,
        Option<std::sync::Arc<std::sync::atomic::AtomicU64>>,Option<InstalledDisplayWakeLane>)>,
    physical:Option<PhysicalInstalledDisplayAuthority>,
    mut seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let (mixed_scale_fixture,installed_scale_requests,connector_reprobe,display_wake)=match installed_scale_control {
        Some((fixture,requests,reprobe,wake))=>(fixture,Some(requests),reprobe,wake),
        None=>(false,None,None,None),
    };
    let mut observed_connector_reprobe=0u64;
    let installed_mixed_scale=installed_scale_requests.is_some();
    // The packaged login explicitly refuses inherited MELANIA_QEMU_*
    // variables. Read only the fixed root-owned disposable VM witness
    // under the package mount; never accept an arbitrary caller path.
    let mut resolution_budget_reject_once=if installed_mixed_scale &&
        profile==ActiveScanoutProfile::InstalledSeat && installed_preview_uses_vm_counter(&card) {
        use std::{fs,os::unix::fs::MetadataExt,path::Path};
        let path=Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
        if fs::read_to_string(path).ok().as_deref()==Some("mixed-scale-resolution-right-reject-retry\n") {
            if !fs::symlink_metadata(path).is_ok_and(|meta|meta.is_file() && meta.uid()==0 && meta.mode()&0o777==0o444) ||
                !path.parent().and_then(|parent|fs::symlink_metadata(parent).ok()).is_some_and(|meta|
                    meta.is_dir() && meta.uid()==0 && meta.mode()&0o022==0) ||
                !fs::symlink_metadata("/run/melania-native-login/DISPOSABLE").is_ok_and(|meta|
                    meta.is_file() && meta.uid()==0 && meta.mode()&0o022==0) {
                return Err("untrusted isolated resolution-budget witness".into());
            }
            true
        } else {false}
    } else {false};
    let mut guard=||->Result<(),String>{
        seat_guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|error|error.to_string())
    };
    guard()?;
    if let Some(authority)=physical.as_ref() {
        if profile!=ActiveScanoutProfile::InstalledSeat || !installed_mixed_scale || mixed_scale_fixture || installed_lock.is_none() {
            return Err("physical display authority cannot share diagnostic or unprotected renderer".into());
        }
        authority.recheck(&card)?;
    }
    if installed_lock.is_some() && (profile!=ActiveScanoutProfile::InstalledSeat || live_lock.is_some()) {
        return Err("installed protection cannot share a diagnostic renderer".into());
    }
    let pre_sleep_dma=std::env::var("MELANIA_NATIVE_QEMU_S3_PRE_DMA").as_deref()==Ok("YES_DISPOSABLE_QEMU")
        && retained_sleep.is_some();
    let proof_pixels=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("invalid isolated native XDG pixel oracle opt-in".into()),
    };
    let black_boot_probe=match std::env::var("MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if proof_pixels=>true,
        _=>return Err("black boot requires the isolated two-output pixel oracle".into()),
    };
    let retained_shell_probe=std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL");
    let empty_shell_lock=retained_shell_probe.as_deref()==Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU");
    let graphical_mode=std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL");
    let graphical_lock_auth=graphical_mode.as_deref()==Ok("AUTH_DISPOSABLE_QEMU");
    let graphical_lock_probe=match graphical_mode.as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU" | "AUTH_DISPOSABLE_QEMU")
            if live_lock.is_some() && !black_boot_probe
                && std::env::var_os("MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS").is_none()
                && ((!empty_shell_lock && proof_pixels)
                    || (empty_shell_lock && !proof_pixels && graphical_lock_auth))=>true,
        _=>return Err("graphical lock requires the isolated keyboard-only QEMU fixture".into()),
    };
    let x11_identity=match std::env::var("MELANIA_NATIVE_QEMU_X11_SLEEP_IDENTITY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if proof_pixels && black_boot_probe=>true,
        _=>return Err("X11 identity requires the isolated black GPU boot oracle".into()),
    };
    let preview_preflight=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if proof_pixels=>true,
        _=>return Err("live preflight requires the isolated multihead pixel fixture".into()),
    };
    let preview_roundtrip=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if preview_preflight=>true,
        _=>return Err("live roundtrip requires the isolated multihead preflight".into()),
    };
    let asynchronous_preview=match std::env::var("MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if preview_roundtrip=>true,
        _=>return Err("asynchronous preview is an isolated multihead mode fixture".into()),
    };
    let rearm_after_keep=match std::env::var("MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if asynchronous_preview=>true,
        _=>return Err("rearm after Keep requires isolated asynchronous QEMU preview".into()),
    };
    let rotate_removed=match std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if asynchronous_preview && !rearm_after_keep &&
            std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").is_none()=>true,
        _=>return Err("rotated withdrawal requires the explicit asynchronous unscaled half-turn fixture".into()),
    };
    let continue_survivor=match std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if preview_roundtrip && (!asynchronous_preview || rotate_removed) && !rearm_after_keep &&
            std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP").as_deref()==Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("preview survivor requires the isolated synchronous detached-head fixture".into()),
    };
    let selected_refresh=match std::env::var("MELANIA_NATIVE_QEMU_OWNED_SELECTED_REFRESH").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if asynchronous_preview && !rearm_after_keep &&
            !continue_survivor && !black_boot_probe && retained_sleep.is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN").is_none()=>true,
        _=>return Err("selected refresh requires the isolated unrotated multihead Settings fixture".into()),
    };
    let refresh_attempted=std::sync::atomic::AtomicBool::new(false);
    let refresh_uncertain=std::sync::atomic::AtomicBool::new(false);
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    // A session that runs display previews must preserve its console
    // cohort independently from the per-preview rollback snapshot.
    let pinned_console=if preview_roundtrip {
        Some(crate::native_atomic_output_test::QemuPairedModeBaseline::pin(&card)?)
    } else {None};
    let (topology,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    profile.check_route_count(topology.active.len())?;
    // Explicit, disjoint unprotected and protected single-output VM paths;
    // no physical or withdrawn/reconnecting topology is admitted this way.
    let single_unprotected=installed_single_display_vm_opt_in() &&
        installed_lock.is_none() && wake_route.is_none();
    let single_protected=installed_single_display_protected_vm_opt_in() &&
        installed_lock.is_some() && (wake_route.is_none() || installed_display_sleep_vm_opt_in());
    let original_display_count=if let Some(authority)=physical.as_ref() {
        // Reobserve the exact real connector/CRTC identities independently
        // before any allocation. The physical entry is still private.
        let current=checked_physical_original_routes(topology.active.iter().map(|r|
            (u32::from(r.connector),u32::from(r.crtc))).collect())
            .ok_or("physical display lost its original route cohort")?;
        if current!=authority.original_routes {
            return Err("physical renderer observed different routes from typed authority".into());
        }
        authority.original_output_count()
    }else if installed_preview_uses_vm_counter(&card) && (single_unprotected || single_protected) {1}else{2};
    if installed_mixed_scale && !mixed_scale_fixture &&
        (profile!=ActiveScanoutProfile::InstalledSeat || topology.active.len()!=original_display_count ||
         wake_route.is_some()!=display_wake.is_some() || installed_lock.is_some() &&
            (physical.is_none() && (!installed_preview_uses_vm_counter(&card) || !installed_display_lock_vm_opt_in())) ||
         display_wake.is_some() && ((physical.is_none() && !installed_display_sleep_vm_opt_in()) || installed_lock.is_none())) {
        return Err("installed display controller requires the independently acquired original cohort and explicit protection policy".into());
    }
    if let Some((expected,expected_timings,_,_,_))=wake_route.as_ref() {
        crate::native_output_topology::verify_unchanged_scanout_epoch(
            expected,expected_timings,&topology,&timings)?;
    }
    let protected_wake=wake_route.is_some();
    let allocations=crate::native_output_probe_plan::plan_initial_page_flip_swapchains(
        &topology,&timings,|mode|crate::outputs::exact_mode_key(&mode),profile.max_buffer_bytes())?;
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let mut swapchains=Vec::new();
    let mut buffers=Vec::new();
    let mut rollback=Vec::new();
    for (route,allocation) in topology.active.iter().zip(allocations) {
        guard()?;
        if (route.connector,route.crtc)!=(allocation.connector,allocation.crtc) {
            return Err("startup allocation is not bound to the captured CRTC route".into());
        }
        let original=card.get_crtc(route.crtc)?;
        let timing=timings.iter().find(|t|t.crtc==route.crtc).ok_or("missing owned CRTC timing")?;
        if original.framebuffer()!=Some(route.original_fb) ||
            original.mode()!=Some(timing.mode) || original.position()!=timing.position {
            return Err("multihead CRTC changed during initial capture".into());
        }
        let mut ids=Vec::new();
        for _ in 0..2 {
            let buffer=allocator.create_buffer(allocation.width,allocation.height,
                Fourcc::Argb8888,&[Modifier::Linear])?;
            let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
            let id=*fb.as_ref();
            ids.push(id);
            buffers.push((id,buffer,fb));
        }
        let ids:[framebuffer::Handle;2]=ids.try_into().map_err(|_|"missing exact two-slot swapchain")?;
        swapchains.push((route.connector,ids));
        rollback.push(Restore{card:&card,original,connector:route.connector,original_encoder:route.original_encoder,
            submitted:false,restored:false,ownership_lost:false,persistent_master_fence:true,owned_fbs:ids});
    }
    if let Some(clock)=startup_clock {
        println!("MELANIA_NATIVE_QEMU_STARTUP_BUFFERS_ALLOCATED_MS={}",clock.elapsed().as_millis());
    }
    let display=unsafe {EGLDisplay::new(gbm.clone())}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    if let Some(clock)=startup_clock {
        println!("MELANIA_NATIVE_QEMU_STARTUP_RENDERER_CREATED_MS={}",clock.elapsed().as_millis());
    }
    let (current,current_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    crate::native_output_topology::verify_unchanged_scanout_epoch(&topology,&timings,&current,&current_timings)?;
    let targets=topology.active.iter().zip(&swapchains).map(|(route,(_,ids))|
        crate::native_atomic_output_test::ActiveTarget{route:*route,owned_framebuffer:ids[0]}).collect::<Vec<_>>();
    crate::native_atomic_output_test::test_active_targets(&card,&targets,&mut guard)?;
    let mut flips=match profile {
        ActiveScanoutProfile::DisposableQemu=>NativeMultiOutputFlips::capture_qemu(&card,&swapchains)?,
        ActiveScanoutProfile::InstalledSeat if installed_preview_uses_vm_counter(&card)=>{
            println!("MELANIA_NATIVE_INSTALLED_PREVIEW_VIRTIO_COUNTER=true");
            NativeMultiOutputFlips::capture_qemu(&card,&swapchains)?
        },
        ActiveScanoutProfile::InstalledSeat=>NativeMultiOutputFlips::capture(&card,&swapchains)?,
    };
    flips.require_startup_epoch(&topology,&timings)?;
    // Only the independently admitted physical hardware candidate
    // collects exact verified kernel monotonic presentation timestamps.
    if physical.is_some() {flips.enable_physical_measurement_trace();}
    if let Some(wake)=display_wake.as_ref() {
        // The freshly acquired real raw cohort has already been checked
        // against the original console. Transfer only the software
        // revision on the identical verified initial projection.
        // A kept raw fixture first has to independently restore the
        // physical timing while the ordinary presentation lane is closed.
        // Transfer its revision/software projection only after the actual
        // protected modeset and dispatcher adoption below.
        if wake.raw.is_none(){flips.adopt_verified_display_resume(&wake.seed)?;}
    }
    if let Some(clock)=startup_clock {
        println!("MELANIA_NATIVE_QEMU_STARTUP_SWAPCHAINS_READY_MS={}",clock.elapsed().as_millis());
    }
    if mixed_scale_fixture {
        use crate::output_scale::{InstalledScalePlacement,OutputScale120,PreparedInstalledScaleLayout};
        if profile!=ActiveScanoutProfile::InstalledSeat || wake_route.is_some() ||
            installed_lock.is_some() || !installed_preview_uses_vm_counter(&card) {
            return Err("mixed-scale boot requires the dedicated unprotected installed VM proof".into());
        }
        let current=flips.scaled_layout();
        let mut heads=current.outputs().to_vec();
        heads.sort_unstable_by_key(|head|(head.logical_x,head.id));
        let [left,right]=heads.as_slice() else {return Err("installed mixed scale requires two acquired heads".into());};
        if (left.logical_x,left.logical_y,left.physical_width,left.physical_height,left.scale.numerator())
            !=(0,0,1280,800,120) ||
            (right.logical_x,right.logical_y,right.physical_width,right.physical_height,right.scale.numerator())
            !=(1280,0,1024,768,120) {
            return Err("installed mixed scale requires the original verified QEMU geometry".into());
        }
        for (head,expected) in [(left,1),(right,2)] {
            let route=topology.active.iter().find(|r|u32::from(r.connector)==head.id)
                .ok_or("installed scale proof lost the acquired route")?;
            let info=card.get_connector(route.connector,false)?;
            if info.interface()!=connector::Interface::Virtual || info.interface_id()!=expected {
                return Err("installed scale proof refuses a foreign output".into());
            }
        }
        let plan=PreparedInstalledScaleLayout::prepare(current,current.logical().revision(),&[
            InstalledScalePlacement{connector:left.id,logical_x:0,logical_y:0,
                scale:OutputScale120::new(120).map_err(|_|"invalid original scale")?},
            InstalledScalePlacement{connector:right.id,logical_x:1280,logical_y:0,
                scale:OutputScale120::new(180).map_err(|_|"invalid trial scale")?},
        ]).map_err(|e|format!("installed scale preparation: {e:?}"))?;
        let candidate=plan.candidate_if_current(current)
            .map_err(|e|format!("installed scale revision: {e:?}"))?.to_vec();
        guard()?;
        flips.reconfigure_projected_layout(candidate)?;
        guard()?;
        println!("MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_PROJECTED=120,180");
    }
    match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>{},
        Ok("YES_DISPOSABLE_QEMU")=>{
            let mut heads=flips.scaled_layout().outputs().to_vec();
            heads.sort_unstable_by_key(|head|(head.logical_x,head.id));
            let [left,right]=heads.as_mut_slice() else {return Err("mixed fixture lost a head".into());};
            let dense=crate::output_scale::OutputScale120::new(180)
                .map_err(|_|"invalid disposable mixed-head scale")?;
            if std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
                left.scale=dense;
            } else {right.scale=dense;}
            right.logical_x=i32::try_from(left.logical_rect().ok_or("invalid left output extent")?.width)?;
            flips.reconfigure_scaled_layout(heads)?;
        }
        _=>return Err("invalid isolated native XDG mixed-scale opt-in".into()),
    }
    use crate::native_mode_preview::OutputOrientation::{Normal,Degrees90,Degrees180,Degrees270};
    let rotated_right=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok(angle @ ("YES_DISPOSABLE_QEMU"|"YES_DISPOSABLE_QEMU_90"|"YES_DISPOSABLE_QEMU_270"))
            if proof_pixels && !preview_preflight=>{
            let orientation=match angle {
                "YES_DISPOSABLE_QEMU_90"=>Degrees90,
                "YES_DISPOSABLE_QEMU_270"=>Degrees270,
                _=>Degrees180,
            };
            let right=flips.scaled_layout().outputs().iter().max_by_key(|head|head.logical_x)
                .ok_or("rotated fixture has no right head")?;
            let route=topology.active.iter().find(|route|u32::from(route.connector)==right.id)
                .ok_or("rotated fixture has no right connector")?;
            let descriptor=card.get_connector(route.connector,false)?;
            if descriptor.interface()!=connector::Interface::Virtual || descriptor.interface_id()!=2 ||
                right.scale.numerator()!=180 {
                return Err("isolated rotation requires Virtual-2 at 150%".into());
            }
            Some((right.id,orientation))
        },
        _=>return Err("non-normal output requires an isolated, non-preview QEMU worker".into()),
    };
    let half=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok(experiment @ ("YES_DISPOSABLE_QEMU"|"YES_DISPOSABLE_QEMU_PORTRAIT"))
            if asynchronous_preview && rotated_right.is_none()=>{
            let portrait=experiment=="YES_DISPOSABLE_QEMU_PORTRAIT";
            let heads=flips.scaled_layout().outputs();
            let right=heads.iter().max_by_key(|head|head.logical_x)
                .ok_or("live rotation has no right head")?;
            let route=topology.active.iter().find(|route|u32::from(route.connector)==right.id)
                .ok_or("live half-turn has no right connector")?;
            let descriptor=card.get_connector(route.connector,false)?;
            let fractional=right.scale.numerator()==180;
            if heads.len()!=2 || !matches!(right.scale.numerator(),120|180)
                || heads.iter().any(|head|head.id!=right.id && head.scale.numerator()!=120)
                || descriptor.interface()!=connector::Interface::Virtual || descriptor.interface_id()!=2 {
                return Err("live half-turn requires isolated Virtual-2 at 100% or 150% and a 100% left head".into());
            }
            if portrait && (!fractional || (right.physical_width,right.physical_height)!=(1024,768)) {
                return Err("live portrait is restricted to the verified raw 1024x768 mixed-density QEMU scene".into());
            }
            let rendered=if portrait {RenderedOrientation::PortraitCapable{current:Orientation::Normal}}
                else {RenderedOrientation::HalfTurnCapable{inverted:false}};
            Some(SoftwareRotationHead{connector:route.connector,rendered,fractional})
        },
        _=>return Err("live half-turn requires explicit isolated asynchronous preview".into()),
    };
    let shifted=if std::env::var(SHIFTED_PREDETACH_ENV).as_deref()==Ok("YES_DISPOSABLE_QEMU") {
        guard()?;
        let mut virtual_pair=[None,None];
        for route in &topology.active {
            let info=card.get_connector(route.connector,false)?;
            if info.interface()!=connector::Interface::Virtual || !matches!(info.interface_id(),1|2) ||
                info.state()!=connector::State::Connected || info.current_encoder()!=Some(route.original_encoder) {
                return Err("shifted preview requires the original Virtual-1/2 kernel routes".into());
            }
            if virtual_pair[(info.interface_id()-1) as usize].replace(*route).is_some() {
                return Err("shifted preview encountered duplicate virtual connectors".into());
            }
        }
        let [Some(left),Some(right)]=virtual_pair else {return Err("shifted preview lost its two virtual connectors".into());};
        if !half.is_some_and(|head|head.connector==right.connector && !head.fractional &&
            matches!(head.rendered,RenderedOrientation::HalfTurnCapable{inverted:false})) {
            return Err("shifted preview requires the original unrotated right target".into());
        }
        let routes=[left,right];
        let ids=routes.map(|route|u32::from(route.connector));
        let modes=flips.active_output_modes()?;
        let keys=[(ids[0],modes.get(ids[0]).ok_or("missing shifted left exact mode")?),
            (ids[1],modes.get(ids[1]).ok_or("missing shifted right exact mode")?)];
        let layouts=crate::retained_gpu_layout::stage_qemu_shifted_pre_detach_layouts(flips.scaled_layout(),ids,keys)?;
        let right_mode=timings.iter().find(|mode|mode.crtc==right.crtc)
            .ok_or("missing full shifted right CRTC timing")?.mode;
        // Only logical projections change. The same acquired dispatcher's
        // physical modes, CRTC positions and owned framebuffer IDs remain.
        flips.reconfigure_projected_layout(layouts.boot.projections().to_vec())?;
        if !flips.verify_quiescent_topology()? {
            return Err("shifted boot changed the original physical routes".into());
        }
        guard()?;
        Some(ShiftedPreDetachScope{layouts,right:(right.connector,right_mode)})
    } else {None};
    if let Some((rotated,orientation))=rotated_right {
        let mappings=flips.scaled_layout().outputs().iter().map(|&head|
            crate::output_scale::ScanoutProjection::new(head,if head.id==rotated {orientation}else{Normal})
                .ok_or("invalid isolated rotated output projection"))
            .collect::<Result<Vec<_>,_>>()?;
        flips.reconfigure_projected_layout(mappings)?;
    }
    let paint_failure_probe=match std::env::var("MELANIA_NATIVE_XDG_SHM_PAINT_FAILURE_PROOF").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if proof_pixels && preview_roundtrip &&
            half.as_ref().is_some_and(|head|matches!(head.rendered,RenderedOrientation::PortraitCapable{..}))=>true,
        _=>return Err("paint failure proof requires isolated mixed-density portrait preview".into()),
    };
    let egl_retry_probe=match std::env::var("MELANIA_NATIVE_XDG_SHM_EGL_RETRY_PROOF").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if paint_failure_probe=>true,
        _=>return Err("EGL retry proof requires isolated mixed-density portrait preview".into()),
    };
    let mut outputs=flips.scaled_layout().outputs().to_vec();
    let mut modes=flips.active_output_modes()?;
    let logical:Vec<_>=outputs.iter().map(|output|output.logical_rect().ok_or("invalid live logical extent"))
        .collect::<Result<_,_>>()?;
    if logical.iter().any(|head|head.x<0||head.y!=0) {
        return Err("initial native multihead SHM placement requires horizontal coordinates".into());
    }
    // The installed mixed desktop needs the full primary head's work
    // area. Other diagnostic lanes keep their original rectangular bounds.
    let mut viewport=if installed_mixed_scale {
        if mixed_scale_fixture {GpuViewport::for_installed_horizontal_heads(&logical)?}
        else {GpuViewport::for_verified_installed_horizontal_cohort(&logical)?}
    } else {
        let width=logical.iter().map(|head|i64::from(head.x)+i64::from(head.width)).max()
            .ok_or("no desktop extent")?;
        let height=logical.iter().map(|head|head.height).min().ok_or("no desktop height")?;
        GpuViewport::new(i32::try_from(width)?,i32::try_from(height)?)?
    };
    // A real renderer error is handled in production by the typed path
    // below. Inject one typed error ONLY for this authenticated disposable
    // virtio fixture, never on a physical GPU or in an ordinary login.
    let installed_egl_retry_probe=installed_mixed_scale && !mixed_scale_fixture &&
        profile==ActiveScanoutProfile::InstalledSeat && installed_lock.is_none() &&
        installed_preview_uses_vm_counter(&card) && {
            use std::{fs,os::unix::fs::MetadataExt};
            let root=std::path::Path::new("/run/melania-native-login");
            let marker=std::path::Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
            root.symlink_metadata().is_ok_and(|m|m.is_dir() && m.uid()==0 && m.mode()&0o022==0) &&
                root.join("DISPOSABLE").symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
                marker.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
                fs::read_to_string(marker).ok().as_deref()==Some("mixed-scale-generic-display-egl-retry\n")
        };
    let mut renderer=Some(renderer);
    let mut injected_egl=false;
    let mut rebuilt_egl=false;
    let egl_retry_head=std::cell::Cell::new(None::<u32>);
    let installed_egl_retry=std::cell::RefCell::new(None::<InstalledEglRetryAnchor>);
    let mut adopted_session=None;
    let mut withdrawn_session=None;
    let mut installed_withdrawn:Option<crate::native_atomic_output_test::InstalledWithdrawalReceipt>=None;
    let mut installed_returning_projection:Option<ScanoutProjection>=None;
    let installed_reconnect_uncertain=std::sync::atomic::AtomicBool::new(false);
    let mut installed_reconnect_completed=false;
    let installed_withdrawal_uncertain=std::sync::atomic::AtomicBool::new(false);
    let mut installed_withdrawal_attempted=false;
    let mut installed_withdrawal_published=false;
    // Keep an exact adopted timing witness ONLY after a successful
    // renderer-owned refresh Keep. The immutable console baseline is
    // still restored on native logout, including a sequence of Keeps.
    let mut installed_adopted_refresh=std::collections::BTreeMap::<u32,crtc::Info>::new();
    let resolution_uncertain=std::sync::atomic::AtomicBool::new(false);
    let work=(||->Result<(),Box<dyn Error>>{
        // Scope mutable access to the actual render pass. A raw-size
        // transaction can stage additional BOs between draws without
        // extending a mutable borrow across the whole presentation loop.
        // The owning vectors still outlive work and console cleanup.
        let buffers=std::cell::RefCell::new(&mut buffers);
        let rollback=std::cell::RefCell::new(&mut rollback);
        let staged_resolution_pair=std::cell::Cell::new(None::<(u32,[framebuffer::Handle;2])>);
        // A protected wake can restage both confirmed raw modes in one
        // bounded set. Never let this list authorize ordinary rendering.
        let staged_raw_wake_pairs=std::cell::RefCell::new(Vec::<(u32,[framebuffer::Handle;2])>::new());
        let mut scene=RecoverableLogicalScene::default();
        let mut textures=PreviewTextureCache::empty();
        // Correlate bounded render stages with the exact installed SHM job.
        let installed_scaled_trace=std::cell::Cell::new(None::<(u64,u64)>);
        let pre_sleep_source=std::cell::RefCell::new(None::<smithay::backend::allocator::dmabuf::Dmabuf>);
        enum RenderPass<'a> {
            Desktop(&'a RecoverableLogicalScene, Option<(u64, u64)>, bool),
            ProtectedOpaque,
            ProtectedPrompt(&'a crate::native_lock_prompt::PromptPaint),
        }
        let mut draw=|renderer:&mut Option<GlesRenderer>,pass:RenderPass<'_>,projection:crate::output_scale::ScanoutProjection,fb|
            ->Result<(),String>{
            let output=projection.native_head();
            let size=(output.physical_width as i32,output.physical_height as i32);
            let (candidate,oracle,retained_samples)=match pass {
                RenderPass::Desktop(candidate,oracle,retained_samples)=>(candidate,oracle,retained_samples),
                protected @ (RenderPass::ProtectedOpaque|RenderPass::ProtectedPrompt(_))=>return (||->Result<(),Box<dyn Error>>{
                    // No scene or client buffer is provided to a protected pass.
                    let renderer=renderer.as_mut().ok_or("no installed EGL renderer")?;
                    let mut owned_buffers=buffers.borrow_mut();
                    let (_,buffer,_)=owned_buffers.iter_mut().find(|(id,_,_)|*id==fb)
                        .ok_or("unknown multihead blackout buffer")?;
                    let raw_opaque_stage=matches!(&protected,RenderPass::ProtectedOpaque) &&
                        display_wake.as_ref().is_some_and(|wake|wake.raw.is_some()) &&
                        staged_raw_wake_pairs.borrow().iter().any(|(id,pair)|*id==output.id && pair.contains(&fb));
                    if let RenderPass::ProtectedPrompt(plan)=protected {
                        draw_verified_private_prompt(renderer,buffer,size,plan)?;
                    } else {
                        draw_verified_blackout(renderer,buffer,size)?;
                    }
                    // Once the callback succeeds, the dispatcher can queue
                    // this buffer. Keep protected and desktop frames on the
                    // same ownership-checked console restoration path.
                    rollback.borrow_mut().iter_mut().find(|item|
                        item.owned_fbs.contains(&fb) || raw_opaque_stage && u32::from(item.connector)==output.id)
                        .ok_or("missing multihead blackout rollback owner")?.submitted=true;
                    Ok(())
                })().map_err(|error|error.to_string()),
            };
            loop {
            let result=(||->Result<(),Box<dyn Error>>{
                if installed_egl_retry_probe && !injected_egl {
                    let anchor=installed_egl_retry.borrow().as_ref().filter(|a|
                        a.connector==output.id && a.back==fb).cloned();
                    if let Some(anchor)=anchor {
                        anchor.verify(&card)?;
                        injected_egl=true;
                        println!("MELANIA_NATIVE_INSTALLED_TYPED_EGL_TEST_INJECTED sequence={} generation={} connector={} back={} pinned_fronts={}",
                            anchor.identity.sequence,anchor.identity.generation,anchor.connector,u32::from(anchor.back),anchor.routes.active.len());
                        use smithay::backend::{egl::{EGLError,MakeCurrentError},renderer::gles::GlesError};
                        return Err(GlesError::ContextActivationError(
                            MakeCurrentError::from(EGLError::ContextLost)).into());
                    }
                }
                if egl_retry_probe && !injected_egl && oracle.is_some_and(|(sequence,_)|sequence==3) {
                    if egl_retry_head.get()!=Some(output.id) {
                        return Err("diagnostic lacks a confirmed single-output draw boundary".into());
                    }
                    injected_egl=true;
                    use smithay::backend::{egl::{EGLError,MakeCurrentError},renderer::gles::GlesError};
                    return Err(GlesError::ContextActivationError(
                        MakeCurrentError::from(EGLError::ContextLost)).into());
                }
                let renderer=renderer.as_mut().ok_or("no installed EGL renderer")?;
                if profile==ActiveScanoutProfile::InstalledSeat {
                    if let Some((seq,_))=installed_scaled_trace.get() {
                        println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_UPLOAD_BEGIN={seq}");
                    }
                    textures.synchronize_reusing(candidate,|window,spare|{
                        let image=window.pixels();
                        let extent=(i32::try_from(image.width)?,i32::try_from(image.height)?);
                        let reused=spare.is_some();
                        let tex=match spare {
                            Some(tex)=>{
                                renderer.update_memory(&tex,&image.data,
                                    Rectangle::from_size(extent.into()))?;
                                tex
                            },
                            None=>renderer.import_memory(&image.data,window.format(),extent.into(),false)?,
                        };
                        if let Some((seq,role))=installed_scaled_trace.get() {
                            if role==window.id {
                                println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_TEXTURE_UPDATE={seq} reused={reused}");
                            }
                        }
                        Ok::<_,Box<dyn Error>>(tex)
                    })?;
                    if let Some((seq,_))=installed_scaled_trace.get() {
                        println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_UPLOAD_DONE={seq}");
                    }
                } else {
                    textures.synchronize(candidate,|window|{
                        let image=window.pixels();
                        Ok::<_,Box<dyn Error>>(renderer.import_memory(&image.data,window.format(),
                            (i32::try_from(image.width)?,i32::try_from(image.height)?).into(),false)?)
                    })?;
                }
                let dma=pre_sleep_source.borrow();
                let override_texture=dma.as_ref().map(|source|
                    crate::native_client_dmabuf::import_client_dmabuf(renderer,source)).transpose()?;
                let windows=candidate.windows().iter().filter(|window|window.visible_on_output(output.id)).map(|window|{
                    let texture=if window.id==2 && override_texture.is_some() {
                        override_texture.as_ref().expect("checked right override")
                    } else {textures.texture(window.id).ok_or("missing persistent SHM texture")?};
                    let rect=window.rect;
                    Ok::<_,&str>(LogicalGpuWindow{texture,x:rect.x,y:rect.y,
                        width:rect.width as u32,height:rect.height as u32})
                }).collect::<Result<Vec<_>,_>>()?;
                let mut owned_buffers=buffers.borrow_mut();
                let (_,buffer,_)=owned_buffers.iter_mut().find(|(id,_,_)|*id==fb).ok_or("unknown multihead buffer")?;
                let mut target=renderer.bind(buffer)?;
                let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                frame.clear(live_multihead_background(),&[Rectangle::from_size(size.into())])?;
                draw_oriented_logical_output_scene(&mut frame,output,projection.orientation(),&windows)?;
                if let Some((seq,_))=installed_scaled_trace.get() {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_DRAW_DONE={seq}");
                }
                let finish_start=Instant::now();
                let sync=frame.finish()?;
                if let Some((seq,_))=installed_scaled_trace.get() {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_FINISH_DONE={seq} elapsed_ms={}",finish_start.elapsed().as_millis());
                }
                let wait_start=Instant::now();
                sync.wait()?;
                if let Some((seq,_))=installed_scaled_trace.get() {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_GPU_WAIT_DONE={seq} elapsed_ms={}",wait_start.elapsed().as_millis());
                }
                if retained_samples {
                    sample_preview_survivor_roles(renderer,candidate,projection)?;
                    println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_LOSS_BOTH_SOURCES_SAMPLED connector={} fb={}",
                        output.id,u32::from(fb));
                }
                if let Some((sequence,role))=oracle {
                    let window=candidate.get(role).ok_or("missing client role for real scanout pixel check")?;
                    let rect=window.rect;
                    if output.scale.numerator()==180 && sequence>=4 && role==2 {
                        let expect=(output.scale.physical_extent(rect.width as u32),
                            output.scale.physical_extent(rect.height as u32));
                        if expect!=(Some(u32::try_from(window.pixels().width)?),Some(u32::try_from(window.pixels().height)?)) {
                            return Err("native 150% output did not receive full-density client pixels".into());
                        }
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_DENSE sequence={sequence} scale120=180 source={}x{} logical={}x{}",
                            window.pixels().width,window.pixels().height,rect.width,rect.height);
                    }
                    let head=projection.desktop_head().logical_rect().ok_or("missing client pixel-check output")?;
                    let logical_x=rect.x+rect.width/2-head.x;
                    let logical_y=rect.y+rect.height/2-head.y;
                    let quarter=matches!(projection.orientation(),Degrees90|Degrees270);
                    let (x,y)=if projection.orientation()!=Normal {
                        let (x,y)=projection.desktop_to_scanout(f64::from(rect.x)+f64::from(rect.width)/2.0,
                            f64::from(rect.y)+f64::from(rect.height)/2.0)
                            .ok_or("rotated visible sample is outside the right output")?;
                        (x.floor() as i32,y.floor() as i32)
                    } else {
                        (output.scale.logical_to_physical(f64::from(logical_x))
                            .map_err(|_|"invalid client sample x")?,
                        output.scale.logical_to_physical(f64::from(logical_y))
                            .map_err(|_|"invalid client sample y")?)
                    };
                    if x<0 || y<0 || x>=size.0 || y>=size.1 {
                        return Err("target CRTC does not contain its client test pixel".into());
                    }
                    let expected=[(30+(sequence*17)%200) as u8,(40+(sequence*31)%190) as u8,
                        (25+(sequence*43)%210) as u8];
                    if quarter {
                        // Independent portrait oracle: never use the
                        // renderer's projection to choose the raw sample.
                        // Four client quadrants differ in red/green, so
                        // mirrored/inverse sampling cannot pass.
                        for (qx,qy) in [(0,0),(1,0),(0,1),(1,1)] {
                            let lx=rect.x-head.x+rect.width*(1+2*qx)/4;
                            let ly=rect.y-head.y+rect.height*(1+2*qy)/4;
                            let (w,h)=(i64::from(size.0),i64::from(size.1));
                            let (px,py)=(i64::from(lx)*h/i64::from(head.width),
                                i64::from(ly)*w/i64::from(head.height));
                            let (raw_x,raw_y)=if projection.orientation()==Degrees90 {
                                (w-1-py,px)
                            } else {(py,h-1-px)};
                            let actual=sample_direct_gpu_pixel(renderer,i32::try_from(raw_x)?,i32::try_from(raw_y)?)?;
                            let wanted=[expected[0].wrapping_add(qx as u8*79),
                                expected[1].wrapping_add(qy as u8*83),expected[2]];
                            if !actual.into_iter().zip(wanted).all(|(a,b)|a.abs_diff(b)<=4) {
                                return Err(format!("portrait scanout pixel {sequence} quad={qx},{qy} raw={raw_x},{raw_y}: {actual:?} expected {wanted:?}").into());
                            }
                        }
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PORTRAIT_QUADRANTS sequence={sequence} connector={} fb={} orientation={:?}",
                            output.id,u32::from(fb),projection.orientation());
                    } else {
                        let actual=sample_direct_gpu_pixel(renderer,x,y)?;
                        if !actual.into_iter().zip(expected).all(|(a,b)|a.abs_diff(b)<=4) {
                            return Err(format!("native XDG scanout pixel {sequence}: {actual:?} expected {expected:?}").into());
                        }
                    }
                    if projection.orientation()!=Normal {
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_VISIBLE sequence={sequence} connector={} fb={} x={x} y={y}",
                            output.id,u32::from(fb));
                    }
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence={sequence} connector={} fb={}",
                        output.id,u32::from(fb));
                }
                let mut owners=rollback.borrow_mut();
                if let Some(owner)=owners.iter_mut().find(|item|item.owned_fbs.contains(&fb)) {
                    owner.submitted=true;
                } else if !staged_resolution_pair.get().is_some_and(|(id,pair)|id==output.id && pair.contains(&fb)) {
                    return Err("missing multihead rollback owner or exact staged resolution pair".into());
                }
                Ok(())
            })();
            let installed_anchor=installed_egl_retry.borrow().as_ref().filter(|anchor|
                anchor.connector==output.id && anchor.back==fb).cloned();
            match result {
                Ok(()) => return Ok(()),
                Err(error) if !rebuilt_egl && is_typed_egl_context_loss(error.as_ref()) &&
                    (egl_retry_probe && egl_retry_head.get()==Some(output.id) || installed_anchor.is_some()) => {
                    let rebuild=(||->Result<(),Box<dyn Error>> {
                        let role_count=installed_anchor.as_ref().map(|anchor|anchor.roles).unwrap_or(2);
                        if candidate.windows().len()!=role_count || candidate.windows().iter().any(|w|!w.visible) {
                            return Err("EGL retry requires the complete original visible SHM cohort".into());
                        }
                        if let Some(anchor)=installed_anchor.as_ref() {anchor.verify(&card)?;}
                        crate::native_drm_master::verify_drm_master(card.as_fd())?;
                        let (before,before_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                        let expected_heads=installed_anchor.as_ref().map(|anchor|anchor.routes.active.len()).unwrap_or(2);
                        if before.active.len()!=expected_heads || drm_readable(&card)? {
                            return Err("EGL retry refused an unsettled scanout cohort".into());
                        }
                        textures.clear();
                        drop(renderer.take().ok_or("lost original EGL renderer")?);
                        *renderer=Some(unsafe {GlesRenderer::new(EGLContext::new(&display)?)}?);
                        crate::native_drm_master::verify_drm_master(card.as_fd())?;
                        let (after,after_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                        crate::native_output_topology::verify_unchanged_scanout_epoch(
                            &before,&before_timings,&after,&after_timings)?;
                        if drm_readable(&card)? {return Err("EGL retry observed an unexpected DRM event".into());}
                        if let Some(anchor)=installed_anchor.as_ref() {anchor.verify(&card)?;}
                        Ok(())
                    })();
                    rebuild.map_err(|error|error.to_string())?;
                    rebuilt_egl=true;
                    if let Some(anchor)=installed_anchor.as_ref() {
                        println!("MELANIA_NATIVE_INSTALLED_TYPED_EGL_CONTEXT_REBUILT sequence={} generation={} connector={} pinned_fronts={}",
                            anchor.identity.sequence,anchor.identity.generation,anchor.connector,anchor.routes.active.len());
                    } else {
                        println!("MELANIA_NATIVE_XDG_SHM_TYPED_EGL_RETRY sequence=3 pinned_fronts=2 injected={injected_egl}");
                    }
                    // Retry the same pending frame once; normal scanout still requires a KMS ACK.
                }
                Err(error) => return Err(error.to_string()),
            }
            }
        };
        // Present and retire the initial background on both heads before
        // exposing any wl_output or accepting an ordinary client commit.
        let mut black_fronts=if black_boot_probe || protected_wake {
            let (epoch,routes)=flips.prepare_protected_repaint()?;
            Some((epoch,crate::native_protected_scanout::ProtectedScanoutSet::new(1,routes)?))
        } else {
            for route in &topology.active {flips.invalidate_output(route.connector);}
            None
        };
        // Observe the actual cohort, not a fixture monitor count. Retain
        // the exact submitted framebuffer for each of its original CRTCs.
        let mut boot_targets=std::collections::BTreeMap::new();
        let boot_generation=1;
        if flips.render_projected_dirty_outputs(boot_generation,Duration::from_secs(3),|out,fb,_|{
            guard()?;
            let pass=if black_boot_probe || protected_wake {
                if pre_sleep_source.borrow().is_some() || scene.windows().iter().any(|window|window.visible) {
                    return Err("isolated black boot must not access client pixels".into());
                }
                RenderPass::ProtectedOpaque
            } else {
                RenderPass::Desktop(&scene,None,false)
            };
            draw(&mut renderer,pass,out,fb)?;
            let connector=out.native_head().id;
            let active=topology.active.iter().find(|route|u32::from(route.connector)==connector)
                .ok_or("startup framebuffer has no live output")?;
            if boot_targets.insert(connector,(u32::from(active.crtc),u32::from(fb))).is_some() {
                return Err("duplicate startup framebuffer submission".into());
            }
            if let Some((_,proof))=black_fronts.as_mut() {
                proof.stage(connector,active.crtc.into(),fb.into())?;
            }
            guard()
        })?!=topology.active.len() || boot_targets.len()!=topology.active.len() {
            return Err("not every live CRTC queued its initial frame".into());
        }
        if let Some(clock)=startup_clock {
            println!("MELANIA_NATIVE_QEMU_STARTUP_INITIAL_FLIPS_QUEUED_MS={}",clock.elapsed().as_millis());
        }
        let mut boot=std::collections::BTreeSet::new();
        let mut boot_receipts=Vec::new();
        while boot.len()!=boot_targets.len() {
            guard()?;
            flips.check_deadlines(Instant::now())?;
            if !drm_readable(&card)? {continue;}
            for receipt in flips.receive_ready()? {
                let connector=u32::from(receipt.connector);
                if receipt.generation!=boot_generation ||
                    boot_targets.get(&connector)!=Some(&(u32::from(receipt.crtc),u32::from(receipt.framebuffer))) ||
                    !boot.insert(connector) {
                    return Err("unexpected, duplicate or misordered startup CRTC receipt".into());
                }
                if let Some((_,proof))=black_fronts.as_mut() {proof.record(receipt)?;}
                if installed_mixed_scale && !mixed_scale_fixture && !protected_wake {boot_receipts.push(receipt);}
            }
        }
        guard()?;
        if !flips.dirty_outputs().is_empty() {
            return Err("initial native multihead scanout did not settle".into());
        }
        let (current,live_fronts)=flips.checked_current_fronts()?;
        if live_fronts.len()!=boot_targets.len() || live_fronts.iter().any(|&(connector,crtc,fb)|
            boot_targets.get(&connector)!=Some(&(crtc,fb))) {
            return Err("settled DRM startup fronts differ from their exact receipts".into());
        }
        guard()?;
        if let Some((epoch,proof))=black_fronts {
            let receipts=proof.finish()?;
            if current!=epoch {return Err("protected boot display epoch changed".into());}
            crate::native_protected_scanout::check_current_protected_fronts(&receipts,&live_fronts)?;
            guard()?;
            if protected_wake {
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_BLACK_FRONTS={}",receipts.len());
                crate::native_atomic_output_test::reactivate_protected_wake_cohort(&card,&live_fronts,&mut guard)?;
                let (reactivated_epoch,reactivated_fronts)=flips.checked_current_fronts()?;
                if reactivated_epoch!=current || reactivated_fronts!=live_fronts {
                    return Err("installed protected wake reactivation invalidated a black front".into());
                }
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_REACTIVATED={}",reactivated_fronts.len());
                if let Some((wake,raw))=display_wake.as_ref().and_then(|wake|wake.raw.as_ref().map(|raw|(wake,raw))) {
                    use smithay::backend::allocator::Buffer as _;
                    use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
                    use crate::native_atomic_output_test::{ActiveTarget,apply_installed_protected_raw_wake};
                    if (physical.is_none() && !installed_display_kept_raw_sleep_vm_opt_in()) ||
                        mode_lane.0.protected_generation().is_none() || mode_lane.0.normal_generation().is_some() {
                        return Err("kept raw wake requires typed physical authority or explicit protected disposable fixture".into());
                    }
                    // Verify the exact authenticated acquired real card,
                    // permit, master and original route set before the
                    // first protected raw write (never grant via a flag).
                    if let Some(authority)=physical.as_ref() {authority.recheck(&card)?;}
                    guard()?;
                    let (before,before_timings)=inspect_stable_active_outputs_with_timings(&card)?;
                    let wanted=raw.targets_after_verified_console(&before,&before_timings,
                        |mode|crate::outputs::exact_mode_key(&mode))?;
                    let mut next_pairs=swapchains.clone();
                    let mut retired_pairs=Vec::new();
                    if !staged_raw_wake_pairs.borrow().is_empty() {
                        return Err("protected raw wake retained a stale staged set".into());
                    }
                    // Allocate each changed extent independently, but
                    // retain all old pairs until the complete new black
                    // cohort has been presented and reverified.
                    for &(connector,mode) in &wanted {
                        let selected=u32::from(connector);
                        let route=before.active.iter().find(|route|route.connector==connector)
                            .ok_or("raw wake lost selected original connector")?;
                        if (route.width,route.height)==mode.size(){continue;}
                        let (width,height)=mode.size();
                        let bytes=buffers.borrow().iter().try_fold(0u64,|sum,(_,buffer,_)|{
                            let size=buffer.size();
                            sum.checked_add(u64::try_from(size.w).ok()?.checked_mul(u64::try_from(size.h).ok()?)?.checked_mul(4)?)
                        }).ok_or("protected raw wake allocation inventory overflow")?;
                        let extra=u64::from(width).checked_mul(u64::from(height))
                            .and_then(|p|p.checked_mul(8)).ok_or("protected raw wake pair overflow")?;
                        if bytes.checked_add(extra).is_none_or(|total|total>profile.max_buffer_bytes() as u64) {
                            return Err("protected raw wake retained and new pairs exceed allocation budget".into());
                        }
                        let mut staged=Vec::new();
                        for _ in 0..2 {
                            guard()?;
                            let buffer=allocator.create_buffer(u32::from(width),u32::from(height),Fourcc::Argb8888,&[Modifier::Linear])?;
                            let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
                            staged.push((*fb.as_ref(),buffer,fb));
                        }
                        let pair=[staged[0].0,staged[1].0];
                        if pair[0]==pair[1] || buffers.borrow().iter().any(|(fb,_,_)|pair.contains(fb)) {
                            return Err("protected raw wake allocated duplicate framebuffer".into());
                        }
                        let previous=next_pairs.iter_mut().find(|(head,_)|*head==connector)
                            .ok_or("protected raw wake lost original selected pair")?;
                        retired_pairs.push(previous.1);previous.1=pair;
                        buffers.borrow_mut().extend(staged);
                        staged_raw_wake_pairs.borrow_mut().push((selected,pair));
                    }
                    let mut targets=Vec::new();
                    for old in &before.active {
                        let id=u32::from(old.connector);
                        let pair=next_pairs.iter().find(|(head,_)|*head==old.connector)
                            .ok_or("protected raw wake lost a target swapchain")?.1;
                        let back=pair.into_iter().find(|fb|*fb!=old.original_fb)
                            .ok_or("protected raw wake no inactive owned target")?;
                        let original=flips.scaled_layout().projections().iter().find(|head|head.native_head().id==id)
                            .copied().ok_or("protected raw wake lost a projected connector")?;
                        let mapping=if let Some((_,mode))=wanted.iter().find(|(connector,_)|*connector==old.connector) {
                            let head=original.native_head();
                            let (w,h)=mode.size();
                            ScanoutProjection::new(crate::output_scale::ScaledOutput{
                                physical_width:u32::from(w),physical_height:u32::from(h),..head},
                                crate::native_mode_preview::OutputOrientation::Normal)
                                .ok_or("protected raw wake target has invalid raw extent")?
                        }else{original};
                        // Real renderer only paints opaque black, never
                        // the pinned desktop or any old client source.
                        draw(&mut renderer,RenderPass::ProtectedOpaque,mapping,back)?;
                        targets.push(ActiveTarget{route:*old,owned_framebuffer:back});
                    }
                    let raw_receipt=apply_installed_protected_raw_wake(&card,raw,mode_lane.0,current,
                        &receipts,&targets,&resolution_uncertain,&mut guard)?;
                    for (crtc,sequence) in &raw_receipt.events {
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_KMS crtc={} sequence={sequence}",u32::from(*crtc));
                    }
                    flips.adopt_installed_protected_raw_wake(&raw_receipt,mode_lane.0,&next_pairs,&wake.seed,&mut guard)?;
                    {
                        let mut owners=rollback.borrow_mut();
                        for &(connector,_) in &wanted {
                            let owner=owners.iter_mut().find(|owner|owner.connector==connector)
                                .ok_or("protected raw wake missing original console owner")?;
                            owner.owned_fbs=next_pairs.iter().find(|(head,_)|*head==connector)
                                .ok_or("protected raw wake missing adopted owned pair")?.1;
                            owner.submitted=true;
                        }
                    }
                    staged_raw_wake_pairs.borrow_mut().clear();
                    swapchains=next_pairs;
                    // Repaint the complete restored raw cohort black again,
                    // under its real protected-only epoch, before exposing
                    // the ready mailbox or any authentication prompt.
                    let repaint_generation=boot_generation+1;
                    let (epoch,routes)=flips.prepare_protected_repaint()?;
                    let mut proof=crate::native_protected_scanout::ProtectedScanoutSet::new(repaint_generation,routes)?;
                    if flips.render_projected_dirty_outputs(repaint_generation,Duration::from_secs(3),|out,fb,_|{
                        guard()?;
                        let id=out.native_head().id;
                        let active=raw_receipt.after.active.iter().find(|route|u32::from(route.connector)==id)
                            .ok_or("raw wake repaint lost an exact adopted CRTC")?;
                        draw(&mut renderer,RenderPass::ProtectedOpaque,out,fb)?;
                        proof.stage(id,u32::from(active.crtc),u32::from(fb))?;
                        guard()
                    })?!=raw_receipt.after.active.len() {
                        return Err("protected raw wake did not queue the complete new black cohort".into());
                    }
                    while !flips.pending_generations().is_empty(){
                        guard()?;
                        flips.check_deadlines(Instant::now())?;
                        if !drm_readable(&card)? {continue;}
                        for receipt in flips.receive_ready()?{proof.record(receipt)?;}
                    }
                    let black=proof.finish()?;
                    let (live_epoch,fronts)=flips.checked_current_fronts()?;
                    if live_epoch!=epoch || live_epoch!=current {
                        return Err("protected raw wake changed the original protected acquisition epoch".into());
                    }
                    crate::native_protected_scanout::check_current_protected_fronts(&black,&fronts)?;
                    let (live,live_timings)=inspect_stable_active_outputs_with_timings(&card)?;
                    raw.verify_restored_kept(&live,&live_timings,|mode|crate::outputs::exact_mode_key(&mode))?;
                    for &(connector,_) in &wanted {
                        let live_route=live.active.iter().find(|route|route.connector==connector)
                            .ok_or("protected raw wake lost adopted connector")?;
                        let crtc=card.get_crtc(live_route.crtc)?;
                        let current_pair=swapchains.iter().find(|(head,_)|*head==connector)
                            .ok_or("protected raw wake lost adopted pair for console rollback")?.1;
                        if !crate::native_kms_scanout::verify_rollback_route(&card,&crtc,connector,live_route.original_encoder,&current_pair)? {
                            return Err("protected raw wake cannot retain a verified original console rollback witness".into());
                        }
                        installed_adopted_refresh.insert(u32::from(connector),crtc);
                    }
                    if retired_pairs.iter().any(|retired|
                        fronts.iter().any(|(_,_,fb)|retired.iter().any(|old|u32::from(*old)==*fb)) ||
                        swapchains.iter().any(|(_,pair)|pair.iter().any(|fb|retired.contains(fb)))) {
                        return Err("protected raw wake cannot retire a potentially scanned old pair".into());
                    }
                    buffers.borrow_mut().retain(|(fb,_,_)|!retired_pairs.iter().any(|pair|pair.contains(fb)));
                    outputs=flips.scaled_layout().outputs().to_vec();
                    modes=flips.active_output_modes()?;
                    viewport=GpuViewport::for_verified_installed_horizontal_cohort(flips.scaled_layout().logical().outputs())?;
                    guard()?;
                    if let Some(authority)=physical.as_ref() {
                        // The complete new black repaint and exact kept
                        // readback are already proven. Recheck real seat
                        // and routes again before retiring uncertainty.
                        authority.recheck(&card)?;
                        println!("MELANIA_NATIVE_INSTALLED_PHYSICAL_SLEEP_RAW_AUTHORITY_REVERIFIED=true");
                    }
                    resolution_uncertain.store(false,std::sync::atomic::Ordering::Release);
                    for &(connector,mode) in &wanted {
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_BLACK_FRONTS={} connector={} width={} height={}",
                            black.len(),u32::from(connector),mode.size().0,mode.size().1);
                    }
                }
            } else {
            println!("MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_LIVE_FRONTS_VERIFIED=true");
            for receipt in receipts {
                println!("MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_ACK connector={} crtc={} fb={} generation={}",
                    u32::from(receipt.connector),u32::from(receipt.crtc),u32::from(receipt.framebuffer),receipt.generation);
            }
            println!("MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_PASS=true");
            }
        }
        if protected_wake {
            println!("MELANIA_NATIVE_INSTALLED_SLEEP_BOOT_SCANOUT outputs={} verified={}",outputs.len(),boot.len());
        } else {
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs={} verified={}",outputs.len(),boot.len());
        }
        // Only the explicit installed mixed-density VM proof exercises
        // a real scale-only repaint round trip before publishing globals.
        // This is renderer/readback verification, not the live dialog.
        let installed_scale_roundtrip=if mixed_scale_fixture {
            use crate::output_scale::{InstalledScalePlacement,OutputScale120,PreparedInstalledScaleLayout};
            let original=flips.scaled_layout().projections().to_vec();
            let desired=original.iter().map(|p|{
                let h=p.native_head();
                Ok::<_,Box<dyn Error>>(InstalledScalePlacement{connector:h.id,logical_x:h.logical_x,
                    logical_y:h.logical_y,scale:if h.scale.numerator()==180 {
                        OutputScale120::new(150).map_err(|_|"invalid trial scale")?
                    } else {h.scale}})
            }).collect::<Result<Vec<_>,_>>()?;
            let plan=PreparedInstalledScaleLayout::prepare(flips.scaled_layout(),
                flips.scaled_layout().logical().revision(),&desired)
                .map_err(|e|format!("scale roundtrip trial: {e:?}"))?;
            // Reserved diagnostic repaint generation, never a stream ACK.
            let shown=repaint_installed_scale_layout(&card,&mut flips,&swapchains,&plan,mode_lane.0,
                1u64<<63,|out,fb|draw(&mut renderer,RenderPass::Desktop(&scene,None,false),out,fb),&mut guard)?;
            shown.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
            if !shown.projections.iter().any(|p|p.native_head().scale.numerator()==150) {
                return Err("scale repaint did not present 125% on the selected head".into());
            }
            println!("MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_CANDIDATE=120,150 crtcs=2");
            let restore=original.iter().map(|p|{
                let h=p.native_head();
                InstalledScalePlacement{connector:h.id,logical_x:h.logical_x,logical_y:h.logical_y,scale:h.scale}
            }).collect::<Vec<_>>();
            let plan=PreparedInstalledScaleLayout::prepare(flips.scaled_layout(),
                flips.scaled_layout().logical().revision(),&restore)
                .map_err(|e|format!("scale roundtrip restore: {e:?}"))?;
            let settled=repaint_installed_scale_layout(&card,&mut flips,&swapchains,&plan,mode_lane.0,
                (1u64<<63)+1,|out,fb|draw(&mut renderer,RenderPass::Desktop(&scene,None,false),out,fb),&mut guard)?;
            if settled.epoch!=shown.epoch || settled.generation<=shown.generation ||
                settled.projections!=original {
                return Err("scale repaint restoration lost its original acquisition".into());
            }
            settled.verify_live_scanout(card.as_fd(),mode_lane.0,&original)?;
            println!("MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_RESTORED=120,180 crtcs=2");
            Some(settled)
        } else if installed_mixed_scale && !protected_wake {
            use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
            let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(&card)?;
            routes.active.sort_unstable_by_key(|route|u32::from(route.connector));
            timings.sort_unstable_by_key(|timing|u32::from(timing.crtc));
            if boot_receipts.len()!=routes.active.len() || routes.active.iter().any(|route|
                !boot_receipts.iter().any(|receipt|receipt.connector==route.connector && receipt.crtc==route.crtc &&
                    receipt.framebuffer==route.original_fb && receipt.generation==boot_generation)) {
                return Err("installed display control omitted an actual original startup receipt".into());
            }
            let proof=InstalledScaleScanoutProof{lease:mode_lane.0,epoch:current,generation:boot_generation,
                projections:flips.scaled_layout().projections().to_vec(),routes,timings,receipts:boot_receipts};
            proof.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
            println!("MELANIA_NATIVE_INSTALLED_GENERIC_DISPLAY_BOOT_VERIFIED=true");
            Some(proof)
        } else {None};
        if let Some(clock)=startup_clock {
            println!("MELANIA_NATIVE_QEMU_STARTUP_BOOT_PROOFS_MS={}",clock.elapsed().as_millis());
        }
        if live_lock.is_some() && (asynchronous_preview || selected_refresh || preview_preflight ||
            preview_roundtrip || black_boot_probe || retained_sleep.is_some()) {
            return Err("live lock hold cannot share ownership with a display or wake transaction".into());
        }
        let mut admission=if asynchronous_preview && !selected_refresh {
            let fixture=qemu_fixture_modes(&card,&mut guard)?;
            // The translated fixture accepts only the pinned right-hand
            // orientation, so none of its resolution modes are selectable.
            let supported=if shifted.is_some(){Vec::new()}else{fixture.supported};
            let mut session=LiveModeAdmission::open(&card,mode_lane.0,supported,half,&mut guard)?;
            session.shifted_right=shifted.as_ref().map(|scope|scope.right);
            Some(session)
        } else {None};
        let mut refresh=if selected_refresh {
            if half.is_some() || rotated_right.is_some() || shifted.is_some() {
                return Err("isolated selected refresh cannot alter geometry or rotation".into());
            }
            let epoch=crate::native_mode_preview::ModePreviewEpoch{
                presentation:mode_lane.0,routing_revision:ISOLATED_REFRESH_ROUTING,
            };
            let endpoint=PreviewSocket::open()?;
            let catalog=LiveRefresh::catalog(&card,epoch,&mut guard)?;
            endpoint.announce_live_timeout_fixture();
            Some(LiveRefresh{catalog,endpoint,epoch,transaction:None})
        } else {None};
        if let Some(clock)=startup_clock {
            println!("MELANIA_NATIVE_QEMU_STARTUP_MODE_ADMISSION_READY_MS={}",clock.elapsed().as_millis());
        }
        if let Some((id,orientation @ (Degrees90|Degrees270)))=rotated_right {
            let head=flips.scaled_layout().logical().get(id).ok_or("confirmed portrait head missing")?;
            let key=modes.get(id).ok_or("confirmed portrait mode missing")?;
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PORTRAIT_BOOT orientation={orientation:?} logical={}x{} mode={}x{} refresh_millihz={}",
                head.width,head.height,key.width,key.height,key.refresh_millihz);
        }
        let absolute_output_names=if std::env::var("MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE")
            .as_deref()==Ok("YES_DISPOSABLE_QEMU") {
            guard()?;
            let names=topology.active.iter().map(|route|->Result<_,Box<dyn Error>> {
                let info=card.get_connector(route.connector,false)?;
                if info.state()!=connector::State::Connected || info.current_encoder()!=Some(route.original_encoder) {
                    return Err("named input inventory changed before exposing outputs".into());
                }
                Ok((format!("{}-{}",info.interface().as_str(),info.interface_id()),u32::from(route.connector)))
            }).collect::<Result<Vec<_>,_>>()?;
            if !flips.verify_quiescent_topology()? {
                return Err("named input inventory does not match the boot scanout".into());
            }
            Some(crate::native_absolute_output::AbsoluteOutputNames::from_verified_connectors(names)?)
        } else {None};
        if let Some(clock)=startup_clock {
            println!("MELANIA_NATIVE_QEMU_STARTUP_READY_SEND_MS={}",clock.elapsed().as_millis());
        }
        // Shared protected scanout: adapt the prompt to a verified head
        // without ever handing the drawing path a desktop scene.
        let paint_protected_prompt=|flips:&mut NativeMultiOutputFlips<'_,_>,
            renderer:&mut Option<GlesRenderer>,
            protected_epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
            previous:&[(u32,u32,u32)],primary:u32,
            plan:&dyn Fn(ScanoutProjection)->Option<crate::native_lock_prompt::PromptPaint>,
            draw:&mut ProtectedDraw<'_>,guard:&mut dyn FnMut()->Result<(),String>|
            ->Result<(std::num::NonZeroU64,Vec<crate::native_output_dispatch::MultiOutputFlipReceipt>,
                Vec<(u32,u32,u32)>),Box<dyn Error>>{
            guard()?;
            let frame=crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_LOCK_FRAME)
                .ok_or("protected prompt generation exhausted")?;
            let generation=frame.get();
            let (epoch,routes)=flips.prepare_protected_repaint()?;
            if epoch!=protected_epoch || routes.len()!=previous.len() ||
                !routes.iter().any(|(connector,_)|*connector==primary) ||
                !routes.iter().all(|(connector,crtc)|previous.iter()
                    .filter(|(old_connector,old_crtc,_)|old_connector==connector && old_crtc==crtc).count()==1)
            {
                return Err("protected prompt lost its exact original routes".into());
            }
            let mut proof=crate::native_protected_scanout::ProtectedScanoutSet::new(
                generation,routes.iter().copied())?;
            let mut painted_primary=false;
            if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|out,fb,_|{
                guard()?;
                let head=out.native_head().id;
                if head==primary {
                    let prompt=plan(out).ok_or("protected prompt has no supported layout")?;
                    draw(renderer,RenderPass::ProtectedPrompt(&prompt),out,fb)?;
                    painted_primary=true;
                } else {
                    draw(renderer,RenderPass::ProtectedOpaque,out,fb)?;
                }
                let (_,crtc)=routes.iter().find(|(connector,_)|*connector==head)
                    .ok_or("protected prompt frame lost output route")?;
                proof.stage(head,*crtc,fb.into())?;
                guard()
            })?!=routes.len() || !painted_primary {
                return Err("protected prompt did not submit every owned head".into());
            }
            while !flips.pending_generations().is_empty(){
                guard()?;
                flips.check_deadlines(Instant::now())?;
                if !drm_readable(&card)? {continue;}
                for receipt in flips.receive_ready()? {proof.record(receipt)?;}
            }
            let receipts=proof.finish()?;
            let (epoch,fronts)=flips.checked_current_fronts()?;
            if epoch!=protected_epoch || fronts.iter().any(|front|previous.contains(front)) {
                return Err("protected prompt did not present fresh frames on all original heads".into());
            }
            crate::native_protected_scanout::check_current_protected_fronts(&receipts,&fronts)?;
            guard()?;
            Ok((frame,receipts,fronts))
        };
        let installed_prompt_plan=|out:ScanoutProjection,language,state|{
            use crate::native_lock_prompt::PromptPaint;
            let head=out.native_head();
            let width=i32::try_from(head.physical_width).ok()?;
            let height=i32::try_from(head.physical_height).ok()?;
            let scale=u32::from(head.scale.numerator()).checked_mul(1000)?.checked_add(60)?/120;
            let normal=out.orientation()==crate::native_mode_preview::OutputOrientation::Normal;
            PromptPaint::new((width,height),normal,scale,language,state)
        };
        let wake_protection=if let Some((_,_,primary,report,_))=wake_route.as_ref() {
            use crate::native_lock_prompt::{PromptLanguage,PromptState};
            let plan=|out|installed_prompt_plan(out,PromptLanguage::English,PromptState::Resuming);
            let (frame,receipts,_)=paint_protected_prompt(
                &mut flips,&mut renderer,current,&live_fronts,*primary,&plan,&mut draw,&mut guard)?;

            let proof=crate::session_lock::InstalledWakeProtection::capture(
                mode_lane.0,frame,*primary,&receipts,&mut flips)?;
            guard()?;
            println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_NOTICE={}",receipts.len());
            report.try_send(proof.report(*primary))
                .map_err(|_|"installed wake session abandoned its coverage receipt")?;
            println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_FRAME_BOUND=true");
            Some(proof)
        } else {None};
        ready.send(QemuMultiShmReady{projections:flips.scaled_layout().projections().to_vec(),
            absolute_output_names,modes,viewport,installed_scale_roundtrip,
            isolated_refresh_routing:refresh.as_ref().map(|lane|lane.epoch.routing_revision),
            live_half_turn_connector:half.map(|head|u32::from(head.connector)),
            live_portrait_connector:half.filter(|head|matches!(head.rendered,RenderedOrientation::PortraitCapable{..}))
                .map(|head|u32::from(head.connector))})
            .map_err(|_|"disconnected native Wayland startup mailbox")?;
        if let Some(mut wake_protection)=wake_protection {
            let (_,_,primary,_,verify)=wake_route.as_ref()
                .ok_or("installed wake coverage lost its verification channel")?;
            let mut wake_stage=0u8;
            let mut wake_replayed=None;
            let mut wake_display_receipts=Vec::new();
            let mut replayed_scene=None;
            let mut normal_offer=None;
            stream.set_read_timeout(Some(Duration::from_millis(100)))?;
            let mut stop=[0u8;1];
            loop {
                use std::io::Read;
                guard()?;
                if let Some(expected)=wake_replayed.as_ref() {
                    if &flips.checked_current_fronts()?!=expected {
                        return Err("installed authenticated replay lost its verified fronts".into());
                    }
                } else {
                    wake_protection.verify_live(mode_lane.0,&mut flips)?;
                }
                if let Ok(command)=verify.try_recv() {
                    use crate::native_lock_prompt::{PromptLanguage,PromptState};
                    use crate::session_lock::InstalledWakePromptCommand::*;
                    if let StageNormal(offer,reply)=command {
                        let after=wake_replayed.as_ref()
                            .filter(|_|wake_stage==4)
                            .ok_or("installed wake renderer has no verified replay for normal handoff")?;
                        guard()?;
                        if &flips.checked_current_fronts()?!=after {
                            return Err("installed normal handoff lost its restored fronts".into());
                        }
                        let ready=offer.confirm(mode_lane.0)?;
                        normal_offer=Some(ready.normal_ticket());
                        guard()?;
                        reply.try_send(ready).map_err(|_|"installed normal handoff was abandoned")?;
                        wake_stage=5;
                        continue;
                    }
                    if let PublishNormal(publication,committed)=command {
                        let after=wake_replayed.as_ref().filter(|_|wake_stage==5)
                            .ok_or("installed wake renderer was not staged for publication")?;
                        let normal=normal_offer.take()
                            .ok_or("installed wake renderer lost its proposed normal epoch")?;
                        guard()?;
                        if !publication.matches(mode_lane.0,normal) ||
                            &flips.checked_current_fronts()?!=after {
                            return Err("installed wake publication lost its lease or exact restored fronts".into());
                        }
                        scene=replayed_scene.take().ok_or("installed wake lost its retained desktop scene")?;
                        mode_lane.0=normal;
                        guard()?;
                        if let Some(wake)=display_wake.as_ref() {
                            use crate::native_output_topology::inspect_stable_active_outputs_with_timings;
                            let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(&card)?;
                            routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
                            timings.sort_unstable_by_key(|t|u32::from(t.crtc));
                            let generation=wake_display_receipts.first()
                                .map(|r:&crate::native_output_dispatch::MultiOutputFlipReceipt|r.generation)
                                .ok_or("missing authenticated desktop replay receipt")?;
                            if wake_display_receipts.len()!=routes.active.len() || routes.active.iter().any(|route|
                                wake_display_receipts.iter().filter(|r|r.connector==route.connector &&
                                    r.crtc==route.crtc && r.framebuffer==route.original_fb && r.generation==generation).count()!=1) {
                                return Err("display wake proof lost exact authenticated fresh fronts".into());
                            }
                            let proof=InstalledScaleScanoutProof{lease:normal,epoch:after.0,generation,
                                projections:flips.scaled_layout().projections().to_vec(),routes,timings,
                                receipts:std::mem::take(&mut wake_display_receipts)};
                            proof.verify_live_scanout(card.as_fd(),normal,flips.scaled_layout().projections())?;
                            wake.published.try_send(InstalledDisplayWakePublication{proof,
                                layout_revision:flips.scaled_layout().logical().revision(),
                                next_generations:wake.seed.next_generations()})
                                .map_err(|_|"display wake publication mailbox lost")?;
                        }
                        committed.try_send(()).map_err(|_|"installed bridge abandoned normal rendering")?;
                        break;
                    }
                    if let Replay(permit,scene,reply)=command {
                        if wake_stage!=2 || wake_replayed.is_some() || scene.windows().is_empty() {
                            return Err("installed wake replay has no current authorized scene".into());
                        }
                        let frame=crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_LOCK_FRAME)
                            .ok_or("installed wake replay generation exhausted")?;
                        let mut paint=permit.begin(&wake_protection,mode_lane.0,frame,&mut flips)?;
                        for route in &topology.active {
                            if !flips.invalidate_output(route.connector) {
                                return Err("installed wake replay lost damage ownership".into());
                            }
                        }
                        if flips.render_projected_dirty_outputs(frame.get(),Duration::from_secs(3),|out,fb,_|{
                            guard()?;
                            let connector=out.native_head().id;
                            let route=topology.active.iter().find(|r|u32::from(r.connector)==connector)
                                .ok_or("installed wake replay lost an output route")?;
                            draw(&mut renderer,RenderPass::Desktop(&scene,None,false),out,fb)?;
                            paint.stage(connector,route.crtc.into(),fb.into())?;
                            guard()
                        })?!=topology.active.len() {
                            return Err("installed wake replay did not queue every output".into());
                        }
                        while !flips.pending_generations().is_empty() {
                            guard()?;
                            flips.check_deadlines(Instant::now())?;
                            if !drm_readable(&card)? {continue;}
                            for receipt in flips.receive_ready()? {
                                paint.record(receipt)?;
                                if display_wake.is_some() {wake_display_receipts.push(receipt);}
                            }
                        }
                        guard()?;
                        let proof=paint.finish(&mut flips)?;
                        wake_replayed=Some(flips.checked_current_fronts()?);
                        replayed_scene=Some(scene);
                        guard()?;
                        reply.try_send(crate::session_lock::InstalledWakeReplayReceipt::from_verified(proof))
                            .map_err(|_|"installed wake replay receipt was abandoned")?;
                        wake_stage=4;
                        continue;
                    }
                    let (language,state)=match (&command,wake_stage) {
                        (Review(_),0)=>(PromptLanguage::English,PromptState::WakeLocked),
                        (Ready(it,_),1)|(Retry(it,_),3)=>(if *it {PromptLanguage::Italian} else {PromptLanguage::English},PromptState::Ready),
                        (Rejected(it,_),2)=>(if *it {PromptLanguage::Italian} else {PromptLanguage::English},PromptState::Rejected),
                        _=>return Err("installed wake prompt command out of order".into()),
                    };
                    let plan=|out|installed_prompt_plan(out,language,state);
                    let (frame,receipts,_)=paint_protected_prompt(
                        &mut flips,&mut renderer,current,wake_protection.fronts(),*primary,
                        &plan,&mut draw,&mut guard)?;
                    guard()?;
                    let retry=matches!(&command,Retry(..));
                    if let Ready(_,reply)|Retry(_,reply)=command {
                        let (proof,ready)=wake_protection.confirm_ready(frame,*primary,&receipts,&mut flips)?;
                        wake_protection=proof;
                        reply.try_send(ready).map_err(|_|"installed wake session lost Ready coverage")?;
                    } else {
                        wake_protection=crate::session_lock::InstalledWakeProtection::capture(
                            mode_lane.0,frame,*primary,&receipts,&mut flips)?;
                        match command {
                            Review(reply)=>{
                                reply.try_send(wake_protection.report(*primary))
                                    .map_err(|_|"installed wake session lost its final coverage receipt")?;
                                println!("MELANIA_NATIVE_INSTALLED_SLEEP_LOCKED_FRAME_REPAINTED=true");
                            },
                            Rejected(_,reply)=>reply.try_send(())
                                .map_err(|_|"installed wake session lost denial coverage")?,
                            Ready(..)|Retry(..)|Replay(..)|StageNormal(..)|PublishNormal(..)=>unreachable!(),
                        }
                    }
                    wake_stage=if retry {2} else {wake_stage+1};
                }
                match stream.read(&mut stop) {
                    Ok(0)=>return Ok(()),
                    Ok(_)=>return Err("installed protected wake received a frame".into()),
                    Err(error) if matches!(error.kind(),io::ErrorKind::WouldBlock|
                        io::ErrorKind::TimedOut|io::ErrorKind::Interrupted)=>{},
                    Err(error)=>return Err(error.into()),
                }
            }
        }
        // The unbound rotation buffer contributes no evidence to the live
        // KMS receipt. Keep the same fail-closed readback before the first
        // client frame, without putting its GPU waits on the boot deadline.
        if proof_pixels {
            guard()?;
            let mut spare=allocator.create_buffer(96,60,Fourcc::Argb8888,&[Modifier::Linear])?;
            let active_renderer=renderer.as_mut().ok_or("rotation oracle has no active GLES renderer")?;
            verify_qemu_oriented_spare(active_renderer,&mut spare)?;
            guard()?;
            if let Some(clock)=startup_clock {
                println!("MELANIA_NATIVE_QEMU_STARTUP_ROTATION_ORACLE_READY_MS={}",clock.elapsed().as_millis());
            }
        }
        let mut prior=None;
        let mut presenter=NativeShmMultiPresenter::default();
        let mut live_lock_completed=false;
        let panel_lock=retained_shell_probe.as_deref()==Ok("INSTALLED_LOCK_DISPOSABLE_QEMU");
        let desktop_lock=empty_shell_lock && std::env::var("MELANIA_NATIVE_QEMU_DESKTOP_BOOTSTRAP").as_deref()
            ==Ok("AUTH_DISPOSABLE_QEMU");
        // A Start overlay is admissible only in the explicitly authenticated
        // installed desktop lane, on the same scanout as its panel.
        let start_lock=std::env::var("MELANIA_NATIVE_QEMU_START").as_deref()==Ok("AUTH_DISPOSABLE_QEMU");
        if start_lock && (!desktop_lock || !graphical_lock_auth || !graphical_lock_probe) {
            return Err("retained Start lock worker requires its authenticated desktop profile".into());
        }
        let primary_panel_connector=if panel_lock || empty_shell_lock {
            if live_lock.is_none() || (panel_lock && !proof_pixels) || (empty_shell_lock && proof_pixels) {
                return Err("retained shell lock worker needs its protected channel and exact cohort".into());
            }
            Some(topology.active.iter().find_map(|route|{
                let c=card.get_connector(route.connector,false).ok()?;
                (c.interface()==connector::Interface::Virtual && c.interface_id()==1)
                    .then_some(u32::from(route.connector))
            }).ok_or("retained panel lock worker has no primary fixture connector")?)
        } else {None};
        type ProtectedDraw<'a>=dyn for<'p> FnMut(&mut Option<GlesRenderer>,RenderPass<'p>,
            ScanoutProjection,framebuffer::Handle)->Result<(),String>+'a;
        // Only this render-thread boundary may turn an isolated session's
        // typed intent into opaque scanout evidence. It does not publish a
        // lock, open the editor, or authorize restoring desktop pixels.
        let paint_opaque_lock=|intent:crate::session_lock::OrdinaryLockIntent,
            flips:&mut NativeMultiOutputFlips<'_,_>,renderer:&mut Option<GlesRenderer>,
            draw:&mut ProtectedDraw<'_>,guard:&mut dyn FnMut()->Result<(),String>|
            ->Result<(std::num::NonZeroU64,crate::session_lock::OrdinaryLockPresentation),Box<dyn Error>>{
            guard()?;
            let generation=crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_LOCK_FRAME)
                .ok_or("live lock generation exhausted")?;
            let mut frame=crate::session_lock::OrdinaryLockFrame::begin(intent,generation,flips)?;
            if flips.render_projected_dirty_outputs(generation.get(),Duration::from_secs(3),|out,fb,_|{
                guard()?;
                draw(renderer,RenderPass::ProtectedOpaque,out,fb)?;
                let connector=out.native_head().id;
                let route=topology.active.iter().find(|route|u32::from(route.connector)==connector)
                    .ok_or("protected frame has no active route")?;
                frame.stage(connector,route.crtc.into(),fb.into())?;
                guard()
            })?!=topology.active.len() {
                return Err("live lock failed to queue every active monitor".into());
            }
            while !flips.pending_generations().is_empty() {
                guard()?;
                flips.check_deadlines(Instant::now())?;
                if !drm_readable(&card)? {continue;}
                for receipt in flips.receive_ready()? {frame.record(receipt)?;}
            }
            guard()?;
            let presentation=frame.finish(flips)?;
            guard()?;
            Ok((generation,presentation))
        };
        // A private installed request, not the diagnostic keyboard lane.
        // The caller supplies the compositor-selected primary connector.
        // Both opaque coverage and a newer prompt require live KMS receipts.
        let paint_installed_lock=|lease:crate::native_presentation_guard::PresentationToken,
            request:crate::session_lock::InstalledProtectionRequest,primary:u32,
            language:crate::native_lock_prompt::PromptLanguage,
            flips:&mut NativeMultiOutputFlips<'_,_>,renderer:&mut Option<GlesRenderer>,
            draw:&mut ProtectedDraw<'_>,guard:&mut dyn FnMut()->Result<(),String>|
            ->Result<(crate::session_lock::InstalledPromptCoverage,
                crate::session_lock::InstalledPromptFronts),Box<dyn Error>>{
            let crate::session_lock::InstalledProtectionRequest{intent,proof,reviewed,verified}=request;
            if !matches!(profile,ActiveScanoutProfile::InstalledSeat) || !intent.matches_worker_lease(lease) {
                return Err("installed lock requires its admitted renderer".into());
            }
            let (generation,presentation)=paint_opaque_lock(intent,flips,renderer,draw,guard)?;
            let hold=crate::session_lock::review_installed_protection(
                presentation,generation,lease,proof,reviewed,verified,flips,&mut *guard)?;
            let plan=|out|installed_prompt_plan(out,language,crate::native_lock_prompt::PromptState::Ready);
            let (frame,receipts,_)=paint_protected_prompt(
                flips,renderer,hold.topology(),hold.fronts(),primary,&plan,draw,guard)?;
            guard()?;
            Ok(hold.confirm_prompt(frame,primary,&receipts,flips)?)
        };
        // Only a typed transaction, created against the current protected
        // fronts after authentication, can enter this rendering path.
        let paint_authenticated_desktop=|flips:&mut NativeMultiOutputFlips<'_,_>,
            renderer:&mut Option<GlesRenderer>,scene:&RecoverableLogicalScene,
            frame:std::num::NonZeroU64,mut paint:crate::session_lock::AuthenticatedDesktopRestore,
            verified:std::sync::mpsc::SyncSender<crate::session_lock::VerifiedDesktopRestore>,
            publication:std::sync::mpsc::Receiver<crate::session_lock::PublishedDesktopRestore>,
            lease:crate::native_presentation_guard::PresentationToken,
            draw:&mut ProtectedDraw<'_>,guard:&mut dyn FnMut()->Result<(),String>|
            ->Result<(),Box<dyn Error>>{
            guard()?;
            for route in &topology.active {
                if !flips.invalidate_output(route.connector) {
                    return Err("authenticated restore lost damage ownership".into());
                }
            }
            if flips.render_projected_dirty_outputs(frame.get(),Duration::from_secs(3),|out,fb,_|{
                guard()?;
                let connector=out.native_head().id;
                let route=topology.active.iter().find(|r|u32::from(r.connector)==connector)
                    .ok_or("authenticated restore lost a display route")?;
                draw(renderer,RenderPass::Desktop(scene,None,false),out,fb)?;
                paint.stage(connector,route.crtc.into(),fb.into())?;
                guard()
            })?!=topology.active.len() {
                return Err("authenticated restore did not queue every output".into());
            }
            while !flips.pending_generations().is_empty() {
                guard()?;
                flips.check_deadlines(Instant::now())?;
                if !drm_readable(&card)? {continue;}
                for receipt in flips.receive_ready()? {paint.record(receipt)?;}
            }
            guard()?;
            let proof=paint.finish(flips)?;
            let restored=flips.checked_current_fronts()?;
            guard()?;
            verified.try_send(proof)
                .map_err(|_|"authenticated restore verification was not received")?;
            let deadline=Instant::now()+Duration::from_secs(3);
            use std::sync::mpsc::RecvTimeoutError;
            loop {
                guard()?;
                if flips.checked_current_fronts()?!=restored {
                    return Err("authenticated restore fronts changed before publication".into());
                }
                let remaining=deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return Err("authenticated restore publication expired".into());
                }
                match publication.recv_timeout(remaining.min(Duration::from_millis(100))) {
                    Ok(receipt)=>{
                        if !receipt.is_for(lease) {
                            return Err("authenticated restore publication had a foreign lease".into());
                        }
                        break;
                    },
                    Err(RecvTimeoutError::Disconnected)=>return Err("authenticated restore publication canceled".into()),
                    Err(RecvTimeoutError::Timeout)=>{},
                }
            }
            Ok(())
        };
        let mut installed_scale_generations=display_wake.as_ref().map(|wake|wake.seed.next_generations())
            .unwrap_or_default();
        let mut installed_scale_admitted=None;
        let mut installed_scale_original:Option<(Vec<ScanoutProjection>,RecoverableLogicalScene,InstalledScaleScanoutProof,GpuViewport,InstalledGeometrySelection)>=None;
        let mut installed_resolution_original:Option<(crate::PreparedInstalledResolution,crate::output_scale::ScaledDesktopLayout,
            Vec<(connector::Handle,[framebuffer::Handle;2])>)>=None;
        let mut installed_refresh_original:Option<(InstalledGeometrySelection,
            crate::native_output_dispatch::PreparedSelectedRefresh,std::sync::Arc<crate::InstalledRefreshControl>,Instant)>=None;
        let mut active_viewport=viewport;
        'present: loop {
            // A complete four-role picture alone is insufficient: an
            // ordinary shell submission may already be queued on the
            // bridge. Enter only after the bridge fences that stream and
            // names its exact last accepted ordinary receipt.
            if let Some(request)=installed_scale_admitted.take() {
                let request:InstalledScaleRequest=request;
                let expected_generation=if request.restored {installed_scale_generations.restoration()} else {installed_scale_generations.candidate()};
                if !installed_mixed_scale || request.generation!=expected_generation ||
                    request.lease!=mode_lane.0 || prior!=Some(request.last) || scene.windows().len()<3 ||
                    (request.restored && request.kept) ||
                    (request.restored || request.kept)!=(installed_scale_original.is_some() || installed_refresh_original.is_some()) {
                    return Err("installed scale request does not match the settled ordinary frame".into());
                }
                println!("MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_ACCEPTED={} generation={}",
                    request.last.sequence,request.last.generation);
                if let InstalledGeometrySelection::Refresh{choice,catalog}=&request.choice {
                    use crate::native_selected_refresh_event::{SelectedRefreshEventScope,SelectedRefreshLeg};
                    use crate::native_output_dispatch::SelectedRefreshSettlement;
                    if installed_scale_original.is_some() || request.layer_reflow.is_some() {
                        return Err("same-size refresh unexpectedly requested a geometry or layer change".into());
                    }
                    let (scanout,_)=flips.checked_current_fronts()?;
                    let epoch=crate::native_mode_preview::ModePreviewEpoch{presentation:mode_lane.0,
                        routing_revision:scanout.generation().get()};
                    if let Some((original,plan,control,started))=installed_refresh_original.take() {
                        if !request.choice.same_transaction(&original) {
                            return Err("installed refresh decision belongs to a different catalog".into());
                        }
                        let settlement={
                            let mut txn=control.renderer_confirmation()?;
                            flips.settle_catalog_selected_refresh(&plan,&mut txn,&refresh_attempted,&refresh_uncertain,
                                Instant::now(),||{guard()?;Ok(Some(epoch))})?
                        };
                        match settlement {
                            SelectedRefreshSettlement::Kept if request.kept=>{
                                let selected=catalog.renderer_refresh_catalog(Some(epoch),flips.scaled_layout(),*choice)
                                    .and_then(|catalog|catalog.select_rendered(Some(epoch),*choice))
                                    .ok_or("kept refresh lost exact selected mode")?;
                                let (live_epoch,fronts)=flips.checked_current_fronts()?;
                                if live_epoch!=scanout {return Err("kept refresh changed its scanout acquisition".into());}
                                let route=topology.active.iter().find(|route|route.connector==selected.connector)
                                    .ok_or("kept refresh replaced original console connector")?;
                                let original=timings.iter().find(|mode|mode.crtc==route.crtc)
                                    .ok_or("kept refresh lost original console timing")?;
                                let expected=card.get_crtc(route.crtc)?;
                                let pair=swapchains.iter().find(|(connector,_)|*connector==route.connector)
                                    .ok_or("kept refresh lost owned swapchain")?.1;
                                if expected.mode()!=Some(selected.timing) ||
                                    expected.position()!=original.position ||
                                    expected.framebuffer().is_none_or(|fb|!pair.contains(&fb) ||
                                        !fronts.contains(&(u32::from(route.connector),u32::from(route.crtc),u32::from(fb)))) ||
                                    !crate::native_kms_scanout::verify_rollback_route(&card,&expected,
                                        route.connector,route.original_encoder,&pair)? {
                                    return Err("kept refresh cannot pin verified live console rollback witness".into());
                                }
                                installed_adopted_refresh.insert(u32::from(route.connector),expected);
                                println!("MELANIA_NATIVE_INSTALLED_REFRESH_CONSOLE_WITNESS connector={}",u32::from(route.connector));
                            },
                            SelectedRefreshSettlement::Restored(receipt) if request.restored=>{
                                let notice={
                                    let txn=control.renderer_confirmation()?;
                                    flips.catalog_refresh_notice(&plan,&txn,&receipt,||{guard()?;Ok(Some(epoch))})?
                                };
                                println!("MELANIA_NATIVE_INSTALLED_REFRESH_KMS generation={} restored=true crtc={} cookie={} sequence={}",request.generation,u32::from(receipt.crtc),receipt.cookie,receipt.sequence);
                                let ack=send_installed_refresh_notice(notice,&control,true,request.generation,&mode_lane,&mut guard)?;
                                let mut txn=control.renderer_confirmation()?;
                                if !flips.finish_catalog_refresh_restore(&plan,&mut txn,&receipt,ack,&refresh_uncertain,
                                    ||{guard()?;Ok(Some(epoch))})? {
                                    return Err("installed reverse refresh did not settle to original owned scanout".into());
                                }
                            },
                            SelectedRefreshSettlement::Reprobe=>return Err("installed refresh lost its original acquisition".into()),
                            _=>return Err("installed refresh decision did not match the confirmed renderer state".into()),
                        }
                        control.renderer_settled()?;
                        mode_lane.1.try_send(QemuLiveModeEvent::InstalledRefreshSettled{
                            control,generation:request.generation,restored:request.restored,
                        }).map_err(|_|"installed refresh bridge lost settlement")?;
                        installed_scale_generations.advance().ok_or("installed refresh generation exhausted")?;
                        println!("MELANIA_NATIVE_INSTALLED_REFRESH_SETTLED generation={} restored={}",request.generation,request.restored);
                        println!("MELANIA_NATIVE_INSTALLED_REFRESH_SETTLEMENT_MS generation={} restored={} elapsed_ms={}",request.generation,request.restored,started.elapsed().as_millis());
                    } else {
                        if request.restored || request.kept {return Err("installed refresh lacks original transaction".into());}
                        let qualified=catalog.renderer_refresh_catalog(Some(epoch),flips.scaled_layout(),*choice)
                            .ok_or("installed refresh stale renderer catalog/projection")?;
                        let scope=SelectedRefreshEventScope{preview:epoch,scanout,
                            operation:std::num::NonZeroU64::new(request.generation).ok_or("zero refresh generation")?,
                            leg:SelectedRefreshLeg::Apply};
                        let (plan,receipt,txn)=flips.apply_catalog_selected_refresh(
                            qualified,*choice,scope,&refresh_attempted,&refresh_uncertain,
                            ||{guard()?;Ok(Some(scope))})?;
                        let control=std::sync::Arc::new(crate::InstalledRefreshControl::new(txn));
                        let notice={
                            let txn=control.renderer_confirmation()?;
                            flips.catalog_refresh_notice(&plan,&txn,&receipt,||{guard()?;Ok(Some(epoch))})?
                        };
                        println!("MELANIA_NATIVE_INSTALLED_REFRESH_KMS generation={} restored=false crtc={} cookie={} sequence={}",request.generation,u32::from(receipt.crtc),receipt.cookie,receipt.sequence);
                        let ack=send_installed_refresh_notice(notice,&control,false,request.generation,&mode_lane,&mut guard)?;
                        {
                            let mut txn=control.renderer_confirmation()?;
                            flips.finish_catalog_refresh_apply(&plan,&mut txn,&receipt,ack,||{guard()?;Ok(Some(epoch))})?;
                        }
                        mode_lane.1.try_send(QemuLiveModeEvent::InstalledRefreshReady{
                            control:std::sync::Arc::clone(&control),generation:request.generation,
                        }).map_err(|_|"installed refresh bridge unavailable after publication")?;
                        println!("MELANIA_NATIVE_INSTALLED_REFRESH_READY generation={} connector={}",request.generation,choice.connector);
                        installed_refresh_original=Some((request.choice,plan,control,Instant::now()));
                    }
                    continue 'present;
                }
                if installed_refresh_original.is_some() {return Err("geometry request attempted during installed refresh".into());}
                use crate::{output_scale::{InstalledScalePlacement,PreparedInstalledScaleLayout,
                    ScaledDesktopLayout,installed_horizontal_scale_placements},retained_gpu_layout::NativeSceneBand};
                if let Some((original,original_scene,shown,original_viewport,original_choice))=installed_scale_original.take() {
                    if !request.choice.same_transaction(&original_choice) || shown.generation!=installed_scale_generations.candidate() {
                        return Err("installed scale decision does not match the live original transaction".into());
                    }
                    if request.kept {
                        // The candidate may already have redrawn many
                        // frames. Check its current owned fronts rather
                        // than treating the old candidate FB_ID as live.
                        guard()?;
                        let (epoch,fronts)=flips.checked_current_fronts()?;
                        if epoch!=shown.epoch || flips.scaled_layout().projections()!=shown.projections.as_slice() ||
                            !flips.dirty_outputs().is_empty() {
                            return Err("keep lost the originally verified candidate projection".into());
                        }
                        use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,
                            verify_unchanged_scanout_epoch};
                        let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(&card)?;
                        routes.active.sort_unstable_by_key(|r|u32::from(r.connector));
                        timings.sort_unstable_by_key(|t|u32::from(t.crtc));
                        let mut expected=shown.routes.clone();
                        if routes.active.len()!=fronts.len() || timings!=shown.timings {
                            return Err("keep changed the acquired raw output cohort".into());
                        }
                        for route in &mut expected.active {
                            let live=routes.active.iter().find(|r|r.connector==route.connector && r.crtc==route.crtc)
                                .ok_or("keep found a replaced output route")?;
                            if !fronts.contains(&(u32::from(live.connector),u32::from(live.crtc),u32::from(live.original_fb))) {
                                return Err("keep found a framebuffer outside the owned current cohort".into());
                            }
                            route.original_fb=live.original_fb;
                        }
                        verify_unchanged_scanout_epoch(&expected,&shown.timings,&routes,&timings)?;
                        let proof=InstalledScaleScanoutProof{lease:mode_lane.0,epoch,generation:shown.generation,
                            projections:shown.projections,routes,timings,receipts:Vec::new()};
                        proof.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
                        let heads=flips.scaled_layout().logical().outputs();
                        let kept_viewport=GpuViewport::for_verified_installed_horizontal_cohort(heads)?;
                        let proof=attest_installed_scale_scene(&mode_lane,proof,false,true,kept_viewport,&scene)?;
                        proof.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
                        guard()?;
                        if let Some((prepared,_,old_pairs))=installed_resolution_original.take() {
                            if !matches!(&original_choice,InstalledGeometrySelection::Resolution{..}) {
                                return Err("resolution Keep has a foreign transaction".into());
                            }
                            let route=proof.routes.active.iter().find(|r|u32::from(r.connector)==prepared.connector)
                                .ok_or("resolution Keep lost selected CRTC")?;
                            let live=card.get_crtc(route.crtc)?;
                            let current_pair=swapchains.iter().find(|(connector,_)|*connector==route.connector)
                                .ok_or("resolution Keep lost adopted owned pair")?.1;
                            let old_pair=old_pairs.iter().find(|(connector,_)|*connector==route.connector)
                                .ok_or("resolution Keep lost previous owned pair")?.1;
                            if live.mode()!=Some(prepared.candidate.0) || live.position()!=prepared.candidate.1 ||
                                live.framebuffer()!=Some(route.original_fb) || !current_pair.contains(&route.original_fb) ||
                                current_pair.iter().any(|fb|old_pair.contains(fb)) ||
                                !crate::native_kms_scanout::verify_rollback_route(&card,&live,route.connector,route.original_encoder,&current_pair)? {
                                return Err("resolution Keep lacks exact adopted live console witness".into());
                            }
                            installed_adopted_refresh.insert(prepared.connector,live);
                            buffers.borrow_mut().retain(|(fb,_,_)|!old_pair.contains(fb));
                            resolution_uncertain.store(false,std::sync::atomic::Ordering::Release);
                            println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_KEPT connector={} width={} height={}",
                                prepared.connector,prepared.candidate.0.size().0,prepared.candidate.0.size().1);
                        }
                        installed_scale_generations.advance().ok_or("installed scale generation exhausted")?;
                        println!("MELANIA_NATIVE_INSTALLED_SCALE_SCENE_KEPT={} roles={}",
                            flips.scaled_layout().outputs().iter().map(|h|h.scale.numerator().to_string()).collect::<Vec<_>>().join(","),
                            scene.windows().len());
                        continue 'present;
                    }
                    let current=flips.scaled_layout();
                    let layout_revision=current.logical().revision();
                    let plan=match &original_choice {
                        InstalledGeometrySelection::Scale(_)=>{
                            let restore=original.iter().map(|p|{
                                let h=p.native_head();
                                InstalledScalePlacement{connector:h.id,logical_x:h.logical_x,logical_y:h.logical_y,scale:h.scale}
                            }).collect::<Vec<_>>();
                            PreparedInstalledScaleLayout::prepare(current,layout_revision,&restore)
                        },
                        InstalledGeometrySelection::Orientation{choice,..}=>{
                            let old=original.iter().find(|p|p.native_head().id==choice.connector)
                                .ok_or("restore lost the original orientation connector")?;
                            PreparedInstalledScaleLayout::prepare_orientation(current,layout_revision,choice.connector,old.orientation())
                        },
                        InstalledGeometrySelection::Resolution{..}=>{
                            let (prepared,_,_)=installed_resolution_original.as_ref().ok_or("resolution restore lost original retained pair")?;
                            let source=prepared.proposed.iter().find(|mode|mode.connector==prepared.connector)
                                .ok_or("resolution restore lost selected live mode")?;
                            let target=prepared.acquired.iter().find(|mode|mode.connector==prepared.connector)
                                .ok_or("resolution restore lost selected baseline")?;
                            if source.timing.0.size()==target.timing.0.size() {return Err("resolution restore lost raw extent change".into());}
                            PreparedInstalledScaleLayout::prepare_display(current,layout_revision,&prepared.proposed,target,
                                |raw|crate::outputs::exact_mode_key(&raw.0))
                                .map(|(layout,_)|layout).map_err(|_|crate::output_layout::LayoutError::InvalidOutput)
                        },
                        InstalledGeometrySelection::Refresh{..}=>return Err("refresh cannot restore through geometry path".into()),
                    }.map_err(|e|format!("live display restoration: {e:?}"))?;
                    if plan.candidate_if_current(current).map_err(|_|"stale display restoration")?!=original.as_slice() {
                        return Err("display restoration did not independently reconstruct the entire original projection".into());
                    }
                    let primary=original.iter().min_by_key(|head|head.native_head().logical_x)
                        .ok_or("display restoration lost primary connector")?.native_head().id;
                    if request.layer_reflow.is_some()!=(original_choice.connector()==primary) {
                        return Err("display restoration lost the exact primary layer reflow".into());
                    }
                    let restored_scene=if let Some(roles)=request.layer_reflow.as_ref() {
                        let mut target=flips.scaled_layout().clone();
                        target.reconfigure_projected(plan.candidate_if_current(flips.scaled_layout())
                            .map_err(|e|format!("restore layer projection: {e:?}"))?.to_vec())
                            .map_err(|e|format!("restore layer geometry: {e:?}"))?;
                        let reflow=crate::layer_surface_layout::PreparedLayerReflow::prepare(flips.scaled_layout(),&target,roles)
                            .map_err(|e|format!("restore layer anchors: {e:?}"))?;
                        scene.restore_installed_layer_reflow(&original_scene,flips.scaled_layout(),&target,original_viewport,&reflow)?
                    } else {scene.restore_mode_geometry(&original_scene)?};
                    if restored_scene.windows().iter().zip(scene.windows()).any(|(new,live)|
                        new.id!=live.id || !std::ptr::eq(new.pixels(),live.pixels())) {
                        return Err("scale restoration would overwrite newer client pixels".into());
                    }
                    let mut retired_resolution_pair=None;
                    let settled=if let Some((prepared,baseline,old_pairs))=installed_resolution_original.take() {
                        if !matches!(&original_choice,InstalledGeometrySelection::Resolution{..}) {
                            return Err("resolution restoration has a foreign transaction".into());
                        }
                        let id=prepared.connector;
                        let connector=drm::control::from_u32(id).ok_or("invalid original resolution connector")?;
                        let retained=old_pairs.iter().find(|(head,_)|*head==connector)
                            .ok_or("resolution restoration lost retained original pair")?.1;
                        let retired=swapchains.iter().find(|(head,_)|*head==connector)
                            .ok_or("resolution restoration lost trial pair")?.1;
                        staged_resolution_pair.set(Some((id,retained)));
                        let settled=repaint_installed_resolution_layout(&card,&mut flips,&swapchains,&old_pairs,&prepared,
                            &baseline,&baseline,mode_lane.0,request.generation,true,&resolution_uncertain,
                            |out,fb|draw(&mut renderer,RenderPass::Desktop(&restored_scene,None,false),out,fb),||{
                                let mut owners=rollback.borrow_mut();
                                let owner=owners.iter_mut().find(|entry|entry.connector==connector)
                                    .ok_or("missing original resolution console owner")?;
                                owner.owned_fbs=retained;owner.submitted=true;
                                staged_resolution_pair.set(None);
                                Ok(())
                            },&mut guard)?;
                        swapchains=old_pairs;
                        retired_resolution_pair=Some(retired);
                        settled
                    } else {
                        repaint_installed_same_mode_layout(&card,&mut flips,&swapchains,&plan,mode_lane.0,
                            request.generation,original_choice.renderer_change()?,
                            |out,fb|draw(&mut renderer,RenderPass::Desktop(&restored_scene,None,false),out,fb),&mut guard)?
                    };
                    if settled.epoch!=shown.epoch || settled.generation<=shown.generation ||
                        settled.projections!=original {
                        return Err("live scale scene restoration lost its original acquisition".into());
                    }
                    settled.verify_live_scanout(card.as_fd(),mode_lane.0,&original)?;
                    let settled=attest_installed_scale_scene(&mode_lane,settled,true,false,original_viewport,&restored_scene)?;
                    settled.verify_live_scanout(card.as_fd(),mode_lane.0,&original)?;
                    if let Some(retired)=retired_resolution_pair {
                        guard()?;
                        let (_,fronts)=flips.checked_current_fronts()?;
                        if fronts.iter().any(|(_,_,fb)|retired.iter().any(|id|u32::from(*id)==*fb)) ||
                            swapchains.iter().any(|(_,pair)|pair.iter().any(|fb|retired.contains(fb))) {
                            return Err("resolution restoration cannot retire a live framebuffer".into());
                        }
                        buffers.borrow_mut().retain(|(fb,_,_)|!retired.contains(fb));
                        resolution_uncertain.store(false,std::sync::atomic::Ordering::Release);
                    }
                    scene=restored_scene;
                    active_viewport=original_viewport;
                    installed_scale_generations.advance().ok_or("installed scale generation exhausted")?;
                    println!("MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED={} roles={}",
                        flips.scaled_layout().outputs().iter().map(|h|h.scale.numerator().to_string()).collect::<Vec<_>>().join(","),
                        scene.windows().len());
                    continue 'present;
                }
                let original=flips.scaled_layout().projections().to_vec();
                let primary=original.iter().min_by_key(|p|p.native_head().logical_x)
                    .ok_or("scale repaint lacks primary layer output")?.native_head().id;
                if !scene.get(1).is_some_and(|role|role.visible && role.band()==NativeSceneBand::Top &&
                    role.layer_output()==Some(primary)) ||
                    !scene.get(2).is_some_and(|role|role.visible && role.band()==NativeSceneBand::Background &&
                    role.layer_output()==Some(primary)) ||
                    !scene.windows().iter().filter(|role|role.id>2).all(|role|
                        role.visible && role.band()==NativeSceneBand::Toplevel && role.layer_output().is_none()) ||
                    scene.windows().iter().any(|role|role.id==0) {
                    return Err("installed live scale repaint has an unexpected layer or window cohort".into());
                }
                let choice=request.choice;
                if request.layer_reflow.is_some()!=(choice.connector()==primary) {
                    return Err("selected display change lost the exact primary layer reflow".into());
                }
                let resolution_layout=flips.scaled_layout().clone();
                let mut prepared_resolution=None;
                let plan=match &choice {
                    InstalledGeometrySelection::Scale(choice)=>{
                        let current=flips.scaled_layout();
                        let requested=installed_horizontal_scale_placements(current,choice.connector,choice.scale120)
                            .map_err(|e|format!("unsupported or stale selected installed scale head: {e:?}"))?;
                        PreparedInstalledScaleLayout::prepare(current,current.logical().revision(),&requested)
                            .map_err(|e|format!("live scale staging: {e:?}"))?
                    },
                    InstalledGeometrySelection::Orientation{choice,catalog}=>{
                        let (epoch,_)=flips.checked_current_fronts()?;
                        let current=flips.scaled_layout();
                        let active=crate::native_mode_preview::ModePreviewEpoch{presentation:mode_lane.0,
                            routing_revision:epoch.generation().get()};
                        // Resolve the original typed choice a second time
                        // against the renderer's exact live kernel cohort.
                        // Only the bridge owns the confirmation policy.
                        catalog.prepare_renderer(card.as_fd(),Some(active),current,*choice,request.generation,Instant::now(),
                            &mut guard)?.layout
                    },
                    InstalledGeometrySelection::Resolution{choice,catalog}=>{
                        let (epoch,_)=flips.checked_current_fronts()?;
                        let active=crate::native_mode_preview::ModePreviewEpoch{presentation:mode_lane.0,
                            routing_revision:epoch.generation().get()};
                        let prepared=catalog.prepare_renderer_resolution(card.as_fd(),Some(active),&resolution_layout,
                            *choice,request.generation,Instant::now(),&mut guard)?;
                        let plan=prepared.layout.clone();
                        prepared_resolution=Some(prepared);
                        plan
                    },
                    InstalledGeometrySelection::Refresh{..}=>return Err("refresh cannot enter geometry path".into()),
                };
                let mut candidate=ScaledDesktopLayout::default();
                candidate.reconfigure_projected(plan.candidate_if_current(flips.scaled_layout())
                    .map_err(|e|format!("live scale candidate: {e:?}"))?.to_vec())
                    .map_err(|e|format!("live scale geometry: {e:?}"))?;
                let heads=candidate.logical().outputs();
                let candidate_viewport=GpuViewport::for_verified_installed_horizontal_cohort(heads)?;
                let trial=if let Some(roles)=request.layer_reflow.as_ref() {
                    let plan=crate::layer_surface_layout::PreparedLayerReflow::prepare(flips.scaled_layout(),&candidate,roles)
                        .map_err(|e|format!("live reflow anchors: {e:?}"))?;
                    scene.stage_installed_layer_reflow(flips.scaled_layout(),&candidate,candidate_viewport,&plan)?
                } else {scene.stage_installed_scale_layout(flips.scaled_layout(),&candidate,candidate_viewport)?};
                if trial.windows().iter().zip(scene.windows()).any(|(new,old)|
                    new.id!=old.id || new.band()!=old.band() || new.layer_output()!=old.layer_output() ||
                    !std::ptr::eq(new.pixels(),old.pixels())) {
                    return Err("live scale repaint staged a different retained scene".into());
                }
                let shown=if let Some(prepared)=prepared_resolution {
                    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
                    guard()?;
                    let (original_epoch,original_fronts)=flips.checked_current_fronts()?;
                    let (mut original_routes,mut original_timings)=inspect_stable_active_outputs_with_timings(&card)?;
                    original_routes.active.sort_unstable_by_key(|route|u32::from(route.connector));
                    original_timings.sort_unstable_by_key(|timing|u32::from(timing.crtc));
                    let old_buffers=buffers.borrow().iter().map(|(fb,_,_)|u32::from(*fb)).collect::<std::collections::BTreeSet<_>>();
                    let attempt=(||->Result<_,Box<dyn Error>>{
                    use smithay::backend::allocator::Buffer as _;
                    let id=prepared.connector;
                    let raw=candidate.projections().iter().find(|p|p.native_head().id==id)
                        .ok_or("resolution allocation lost selected head")?.native_head();
                    let connector=drm::control::from_u32(id).ok_or("invalid resolution connector")?;
                    let bytes=buffers.borrow().iter().try_fold(0u64,|sum,(_,buffer,_)|{
                        let size=buffer.size();
                        sum.checked_add(u64::try_from(size.w).ok()?.checked_mul(u64::try_from(size.h).ok()?)?.checked_mul(4)?)
                    }).ok_or("resolution allocation inventory overflow")?;
                    let extra=u64::from(raw.physical_width).checked_mul(u64::from(raw.physical_height))
                        .and_then(|pixels|pixels.checked_mul(8)).ok_or("resolution allocation overflow")?;
                    let budget=if std::mem::take(&mut resolution_budget_reject_once) {0}else{profile.max_buffer_bytes() as u64};
                    if bytes.checked_add(extra).is_none_or(|total|total>budget) {
                        return Err("resolution retained and trial swapchains exceed allocation budget".into());
                    }
                    let mut staged=Vec::new();
                    for _ in 0..2 {
                        guard()?;
                        let buffer=allocator.create_buffer(raw.physical_width,raw.physical_height,
                            Fourcc::Argb8888,&[Modifier::Linear])?;
                        let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
                        staged.push((*fb.as_ref(),buffer,fb));
                    }
                    let pair=[staged[0].0,staged[1].0];
                    let mut next=swapchains.clone();
                    let old=next.iter_mut().find(|(head,_)|*head==connector)
                        .ok_or("selected resolution has no original owned swapchain")?;
                    if pair[0]==pair[1] || buffers.borrow().iter().any(|(fb,_,_)|pair.contains(fb)) {
                        return Err("selected resolution allocated a duplicate framebuffer".into());
                    }
                    old.1=pair;
                    buffers.borrow_mut().extend(staged);
                    staged_resolution_pair.set(Some((id,pair)));
                    let shown=repaint_installed_resolution_layout(&card,&mut flips,&swapchains,&next,&prepared,
                        &resolution_layout,&candidate,mode_lane.0,request.generation,false,&resolution_uncertain,
                        |out,fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),out,fb),||{
                            let mut owners=rollback.borrow_mut();
                            let owner=owners.iter_mut().find(|entry|entry.connector==connector)
                                .ok_or("missing selected resolution console owner")?;
                            owner.owned_fbs=pair;owner.submitted=true;
                            staged_resolution_pair.set(None);
                            Ok(())
                        },&mut guard)?;
                        Ok((shown,next))
                    })();
                    match attempt {
                        Ok((shown,next))=>{
                            let old=std::mem::replace(&mut swapchains,next);
                            installed_resolution_original=Some((prepared,resolution_layout,old));
                            shown
                        },
                        Err(error) if !resolution_uncertain.load(std::sync::atomic::Ordering::Acquire)=>{
                            // A failed allocation, painting or TEST_ONLY can
                            // be recoverable only if the independent original
                            // lease, full modes, routes and every owned front
                            // still match. No uncertain write is downgraded.
                            guard()?;
                            let (live_epoch,live_fronts)=flips.checked_current_fronts()?;
                            let (mut routes,mut timings)=inspect_stable_active_outputs_with_timings(&card)?;
                            routes.active.sort_unstable_by_key(|route|u32::from(route.connector));
                            timings.sort_unstable_by_key(|timing|u32::from(timing.crtc));
                            if live_epoch!=original_epoch || live_fronts!=original_fronts ||
                                !flips.dirty_outputs().is_empty() || flips.scaled_layout().projections()!=original.as_slice() ||
                                routes.active.iter().any(|route|!old_buffers.contains(&u32::from(route.original_fb))) {
                                return Err("resolution rejection lost the original owned presentation".into());
                            }
                            verify_unchanged_scanout_epoch(&original_routes,&original_timings,&routes,&timings)?;
                            staged_resolution_pair.set(None);
                            buffers.borrow_mut().retain(|(fb,_,_)|old_buffers.contains(&u32::from(*fb)));
                            let proof=InstalledScaleScanoutProof{lease:mode_lane.0,epoch:live_epoch,
                                generation:request.generation,projections:original,routes,timings,receipts:Vec::new()};
                            proof.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
                            let proof=attest_installed_resolution_rejection(&mode_lane,proof,active_viewport,&scene)?;
                            proof.verify_live_scanout(card.as_fd(),mode_lane.0,flips.scaled_layout().projections())?;
                            guard()?;
                            installed_scale_generations.advance().ok_or("rejected resolution generation exhausted")?;
                            eprintln!("MELANIA_NATIVE_INSTALLED_RESOLUTION_REJECTED_BEFORE_WRITE generation={} reason={error}",request.generation);
                            continue 'present;
                        },
                        Err(error)=>return Err(error),
                    }
                } else {
                    repaint_installed_same_mode_layout(&card,&mut flips,&swapchains,&plan,mode_lane.0,
                    request.generation,choice.renderer_change()?,
                    |out,fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),out,fb),&mut guard)?
                };
                shown.verify_live_scanout(card.as_fd(),mode_lane.0,candidate.projections())?;
                let shown=attest_installed_scale_scene(&mode_lane,shown,false,false,candidate_viewport,&trial)?;
                shown.verify_live_scanout(card.as_fd(),mode_lane.0,candidate.projections())?;
                println!("MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE={} roles={}",
                    candidate.outputs().iter().map(|h|h.scale.numerator().to_string()).collect::<Vec<_>>().join(","),
                    scene.windows().len());
                let original_scene=std::mem::replace(&mut scene,trial);
                let original_viewport=std::mem::replace(&mut active_viewport,candidate_viewport);
                installed_scale_original=Some((original,original_scene,shown,original_viewport,choice));
            }
            let eligible=prior.is_some() && scene.windows().len()==2 &&
                scene.windows().iter().all(|role|role.visible);
            let lock_eligible=if let Some(connector)=primary_panel_connector {
                use crate::retained_gpu_layout::NativeSceneBand;
                let panel_slot=if empty_shell_lock {1} else {3};
                let expected=if start_lock {3} else if desktop_lock {2} else if empty_shell_lock {1} else {3};
                prior.is_some() && scene.windows().len()==expected &&
                    (!start_lock || scene.get(3).is_some_and(|role|
                        role.visible && role.band()==NativeSceneBand::Overlay && role.layer_output()==Some(connector))) &&
                    (!desktop_lock || scene.get(2).is_some_and(|role|
                        role.visible && role.band()==NativeSceneBand::Background && role.layer_output()==Some(connector))) &&
                    (empty_shell_lock || [1,2].into_iter().all(|id|scene.get(id).is_some_and(|role|
                        role.visible && role.band()==NativeSceneBand::Toplevel && role.layer_output().is_none()))) &&
                    scene.get(panel_slot).is_some_and(|role|
                        role.visible && role.band()==NativeSceneBand::Top && role.layer_output()==Some(connector))
            } else {eligible};
            let withdrawal=std::cell::RefCell::new(None::<crate::native_output_dispatch::InstalledIdleWithdrawal>);
            let withdrawal_suspected=std::cell::Cell::new(false);
            let reconnect_suspected=std::cell::Cell::new(false);
            let reconnect=std::cell::RefCell::new(None::<crate::native_atomic_output_test::InstalledReconnectPlan>);
            // An active preview is admissible only on the disappearing
            // head, with the original surviving projection and raw timing
            // unchanged. A raw-resolution preview additionally keeps the
            // verified original mode and separately retires the old pair.
            // Protected, refresh-only and selected-survivor rollback are
            // not authorized by this admission.
            let can_withdraw=installed_mixed_scale && !mixed_scale_fixture && prior.is_some() &&
                installed_withdrawn.is_none() && installed_refresh_original.is_none() &&
                match (installed_scale_original.as_ref(),installed_resolution_original.as_ref()) {
                    (None,None)=>true,
                    (Some((_,_,_,_,InstalledGeometrySelection::Scale(_)|InstalledGeometrySelection::Orientation{..})),None)=>true,
                    (Some((_,_,_,_,InstalledGeometrySelection::Resolution{..})),Some(_))=>true,
                    _=>false,
                };
            let event=read_frame_event_parkable(&mut stream,&gpu,prior,|phase| {
                guard().map_err(io::Error::other)?;
                if installed_mixed_scale && !mixed_scale_fixture && phase==FrameReadPhase::Boundary {
                    if let Some(withdrawn)=installed_withdrawn.as_ref() {
                        if !installed_withdrawal_published || installed_returning_projection.is_none() ||
                            installed_scale_original.is_some() || installed_refresh_original.is_some() ||
                            installed_resolution_original.is_some() {
                            return Err(io::Error::other("reconnect has no verified settled single-head desktop"));
                        }
                        let reprobe=connector_reprobe.as_ref().map(|signal|signal.load(std::sync::atomic::Ordering::Acquire)).unwrap_or(0);
                        let force=reprobe>observed_connector_reprobe;
                        if force {
                            observed_connector_reprobe=reprobe;
                            reconnect_suspected.set(true);
                        }
                        let info=card.get_connector(withdrawn.removed.connector,force).map_err(io::Error::other)?;
                        if force {
                            guard().map_err(io::Error::other)?;
                            println!("MELANIA_NATIVE_INSTALLED_RECONNECT_WORKER_REPROBED sequence={reprobe} connector={} state={:?}",u32::from(withdrawn.removed.connector),info.state());
                        }
                        match info.state() {
                            connector::State::Connected=>{
                                // A cached connector read may observe the return before the
                                // bridge services its udev notification. Do not publish a
                                // dual-head layout ahead of that independently fenced event:
                                // a late notification would otherwise be mistaken for a new
                                // withdrawal on the just-restored topology.
                                if !reconnect_suspected.get() {
                                    return Ok(FrameAdmission::Parked);
                                }
                                let (epoch,fronts)=flips.checked_current_fronts().map_err(io::Error::other)?;
                                let [(id,crtc,fb)]=fronts.as_slice() else {
                                    return Err(io::Error::other("reconnect lost exact single surviving front"));
                                };
                                if *id!=u32::from(withdrawn.survivor.connector) || *crtc!=u32::from(withdrawn.survivor.crtc) {
                                    return Err(io::Error::other("reconnect lost original surviving CRTC"));
                                }
                                let scope=crate::native_mode_preview::ModePreviewEpoch{
                                    presentation:mode_lane.0,routing_revision:epoch.generation().get()};
                                let front=drm::control::from_u32(*fb).ok_or_else(||io::Error::other("invalid reconnect original front"))?;
                                let candidate=crate::native_atomic_output_test::prepare_installed_reconnect(
                                    &card,withdrawn,front,scope,&mut guard).map_err(|error|io::Error::other(error.to_string()))?;
                                let mut pinned=reconnect.borrow_mut();
                                if pinned.as_ref().is_some_and(|before|before!=&candidate) {
                                    return Err(io::Error::other("reconnect candidate changed during admission"));
                                }
                                *pinned=Some(candidate);
                                return Ok(FrameAdmission::Parked);
                            },
                            connector::State::Disconnected if reconnect.borrow().is_none() && reconnect_suspected.get()=>return Ok(FrameAdmission::Parked),
                            connector::State::Disconnected if reconnect.borrow().is_none()=>{},
                            _=>return Err(io::Error::other("returning connector state changed before admission")),
                        }
                    }
                }
                if can_withdraw && phase==FrameReadPhase::Boundary {
                    let reprobe=connector_reprobe.as_ref().map(|signal|signal.load(std::sync::atomic::Ordering::Acquire)).unwrap_or(0);
                    if reprobe>observed_connector_reprobe {
                        observed_connector_reprobe=reprobe;
                        withdrawal_suspected.set(true);
                        flips.probe_installed_original_connectors().map_err(io::Error::other)?;
                        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_WORKER_REPROBED sequence={reprobe}");
                    }
                    match flips.installed_idle_withdrawal() {
                        Ok(Some(candidate))=>{
                            if !withdrawal_suspected.replace(true) {
                                println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_WORKER_OBSERVED=true");
                            }
                            let mut pinned=withdrawal.borrow_mut();
                            if pinned.as_ref().is_some_and(|before|before!=&candidate) {
                                return Err(io::Error::other("withdrawal candidate changed during admission"));
                            }
                            *pinned=Some(candidate);
                            return Ok(FrameAdmission::Parked);
                        },
                        Ok(None) if withdrawal.borrow().is_some()=>
                            return Err(io::Error::other("withdrawal disappeared before admission")),
                        Ok(None) if withdrawal_suspected.get()=>return Ok(FrameAdmission::Parked),
                        Ok(None)=>return Ok(FrameAdmission::Ready),
                        Err(error)=>{
                            if withdrawal.borrow().is_some() {
                                return Err(io::Error::other(format!("pinned withdrawal changed during admission: {error}")));
                            }
                            if !withdrawal_suspected.replace(true) {
                                eprintln!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BOUNDARY_UNCERTAIN={error}");
                            }
                            return Ok(FrameAdmission::Parked);
                        },
                    }
                }
                if !flips.verify_quiescent_topology().map_err(io::Error::other)? {
                    return Err(io::Error::other("direct read attempted with pending multihead flip"));
                }
                Ok(FrameAdmission::Ready)
            },|admission_state| {
                if admission_state==FrameAdmission::Parked {
                    return Ok(if reconnect.borrow().is_some(){Some(LiveBoundary::InstalledReconnect)}
                        else if withdrawal.borrow().is_some(){Some(LiveBoundary::InstalledWithdrawal)}else{None});
                }
                if let Some(lock)=installed_lock.as_ref() {
                    use std::sync::mpsc::TryRecvError;
                    match lock.try_recv() {
                        Ok(request)=>return Ok(Some(LiveBoundary::Installed(request))),
                        Err(TryRecvError::Empty)=>{},
                        Err(TryRecvError::Disconnected)=>return Err(io::Error::other("installed protection channel closed")),
                    }
                }
                if let Some(lock)=live_lock.as_ref().filter(|_|!live_lock_completed) {
                    use std::sync::mpsc::TryRecvError;
                    match lock.try_recv() {
                        Ok(intent)=>return Ok(Some(LiveBoundary::Protect(intent))),
                        Err(TryRecvError::Empty)=>{},
                        Err(TryRecvError::Disconnected)=>return Err(io::Error::other("live lock request channel lost")),
                    }
                }
                if let Some(requests)=installed_scale_requests.as_ref() {
                    use std::sync::mpsc::TryRecvError;
                    match requests.try_recv() {
                        Ok(request)=>return Ok(Some(LiveBoundary::InstalledScale(request))),
                        Err(TryRecvError::Empty)=>{},
                        Err(TryRecvError::Disconnected) if installed_scale_original.is_some() || installed_refresh_original.is_some()=>return Err(io::Error::other("installed display request channel closed during preview")),
                        Err(TryRecvError::Disconnected)=>{},
                    }
                }
                if let Some(lane)=refresh.as_mut() {return lane.poll(eligible);}
                match admission.as_mut() {
                    Some(endpoint)=>endpoint.poll(eligible).map(|choice|choice.map(LiveBoundary::Geometry)),
                    None=>Ok(None),
                }
            });
            if event.is_err() && (withdrawal_suspected.get() || reconnect_suspected.get()) {
                // No legacy two-head restore after uncertain connector loss.
                installed_withdrawal_attempted=true;
            }
            let event=event?;
            let (identity,job,admitted)=match event {
                ReadEvent::Closed if live_lock.is_some() && !live_lock_completed=>
                    return Err("isolated renderer stopped before verified live lock hold".into()),
                ReadEvent::Closed if installed_scale_original.is_some() || installed_refresh_original.is_some()=>
                    return Err("installed scale renderer stopped before verified restore".into()),
                ReadEvent::Closed=>break,
                ReadEvent::Frame(identity,job)=>(identity,Some(job),None),
                ReadEvent::Control(LiveBoundary::InstalledWithdrawal)=>{
                    use crate::native_presentation_guard::InstalledTopologyKey;
                    use crate::native_mode_preview::ModePreviewEpoch;
                    use crate::layer_surface_layout::PreparedLayerWithdrawal;
                    let original=withdrawal.into_inner().ok_or("withdrawal lost exact idle cohort")?;
                    installed_withdrawal_attempted=true;
                    installed_reconnect_completed=false;
                    let last=prior.ok_or("withdrawal has no original ordinary frame")?;
                    let mut restore_survivor=None;
                    let mut restore_survivor_raw=false;
                    let discarded_trial=if let Some((before,_,shown,_,choice))=installed_scale_original.as_ref() {
                        let survivor=u32::from(original.survivor);
                        let old=before.iter().find(|projection|projection.native_head().id==survivor).copied()
                            .ok_or("withdrawal lost original surviving preview projection")?;
                        let current=flips.scaled_layout().projections().iter().find(|projection|projection.native_head().id==survivor).copied()
                            .ok_or("withdrawal lost actual surviving trial projection")?;
                        if shown.generation!=installed_scale_generations.candidate() || shown.epoch!=original.epoch {
                            return Err("withdrawal lost the current verified preview epoch".into());
                        }
                        if choice.connector()==u32::from(original.removed) {
                            if old!=current {
                                return Err("withdrawal disappearing-head trial changed surviving projection".into());
                            }
                        } else if choice.connector()==survivor {
                            let desired=ScanoutProjection::new(crate::output_scale::ScaledOutput{
                                logical_x:0,logical_y:0,..old.native_head()},old.orientation())
                                .ok_or("withdrawal cannot normalize original selected survivor")?;
                            if matches!(choice,InstalledGeometrySelection::Resolution{..}) {
                                if installed_resolution_original.is_none() ||
                                    !crate::output_scale::installed_withdrawal_survivor_raw_restore_matches(current,desired,old) {
                                    return Err("withdrawal cannot restore original exact surviving raw-mode preview".into());
                                }
                                restore_survivor_raw=true;
                            } else if !matches!(choice,InstalledGeometrySelection::Scale(_)|InstalledGeometrySelection::Orientation{..}) ||
                                !crate::output_scale::installed_withdrawal_survivor_projection_matches(current,desired,Some(old)) {
                                return Err("withdrawal cannot restore original surviving geometry-only preview".into());
                            }
                            restore_survivor=Some(old);
                        } else {
                            return Err("unsupported preview on foreign surviving connector".into());
                        }
                        Some(shown.generation)
                    } else {None};
                    let key=InstalledTopologyKey{previous_routing:original.epoch.generation().get(),
                        generation:if discarded_trial.is_some(){installed_scale_generations.restoration()}else{installed_scale_generations.candidate()},
                        survivor:u32::from(original.survivor),removed:u32::from(original.removed)};
                    let scope=ModePreviewEpoch{presentation:mode_lane.0,routing_revision:key.previous_routing};
                    let (observed,ack)=std::sync::mpsc::sync_channel(1);
                    mode_lane.1.try_send(QemuLiveModeEvent::InstalledWithdrawalAdmission{
                        before:mode_lane.0,key,discarded_trial,last,observed,
                    }).map_err(|_|"withdrawal bridge admission unavailable")?;
                    let admitted=Instant::now()+Duration::from_secs(5);
                    let roles=loop {
                        guard()?;
                        if Instant::now()>=admitted {return Err("withdrawal bridge did not authorize quarantined original scene".into());}
                        match ack.recv_timeout(Duration::from_millis(100)) {
                            Ok(roles)=>break roles,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>return Err("withdrawal bridge admission abandoned".into()),
                        }
                    };
                    let observed=flips.installed_idle_withdrawal()?.ok_or("withdrawal disappeared after bridge admission")?;
                    if observed!=original {return Err("withdrawal observed cohort changed after bridge admission".into());}
                    let from=flips.scaled_layout().clone();
                    let returning_template=installed_scale_original.as_ref().map(|(before,_,_,_,_)|before.as_slice())
                        .unwrap_or_else(||from.projections()).iter().find(|projection|projection.native_head().id==key.removed)
                        .copied().ok_or("withdrawal lost original reconnect template")?;
                    let old=from.projections().iter().find(|projection|projection.native_head().id==key.survivor)
                        .copied().ok_or("withdrawal lost surviving projection")?;
                    let target=restore_survivor.unwrap_or(old);
                    let projection=ScanoutProjection::new(crate::output_scale::ScaledOutput{
                        logical_x:0,logical_y:0,..target.native_head()},target.orientation())
                        .ok_or("withdrawal cannot normalize surviving head")?;
                    let candidate_viewport=GpuViewport::for_single_origin_projection(projection,key.survivor)?;
                    let mut to=from.clone();
                    to.reconfigure_projected(vec![projection]).map_err(|e|format!("withdrawal projection: {e:?}"))?;
                    let layer_plan=match restore_survivor {
                        Some(old) if restore_survivor_raw=>PreparedLayerWithdrawal::prepare_restoring_raw_survivor(&from,&to,key.removed,old,&roles),
                        Some(old)=>PreparedLayerWithdrawal::prepare_restoring_survivor(&from,&to,key.removed,old,&roles),
                        None=>PreparedLayerWithdrawal::prepare(&from,&to,key.removed,&roles),
                    }.map_err(|e|format!("withdrawal layer plan: {e:?}"))?;
                    let trial=scene.stage_installed_withdrawal(&from,&to,candidate_viewport,&layer_plan)?;
                    let mut receipt=crate::native_atomic_output_test::detach_installed_withdrawn_scanout(
                        &card,&original.previous,&original.timings,&original.pairs,scope,key.generation,
                        &installed_withdrawal_uncertain,&mut guard)?;
                    let mut raw_restoration=None;
                    let retired_resolution_pair=if let Some((prepared,_,old_pairs))=installed_resolution_original.as_ref() {
                        if restore_survivor_raw {
                            let original_pair=old_pairs.iter().find(|(connector,_)|*connector==receipt.survivor.connector)
                                .ok_or("raw withdrawal rollback lost original survivor pair")?.1;
                            staged_resolution_pair.set(Some((key.survivor,original_pair)));
                            let raw=crate::native_atomic_output_test::restore_installed_withdrawn_survivor_resolution(
                                &card,&receipt,prepared,old_pairs,&installed_withdrawal_uncertain,
                                |fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),projection,fb),&mut guard)?;
                            {
                                let mut owners=rollback.borrow_mut();
                                let owner=owners.iter_mut().find(|entry|entry.connector==receipt.survivor.connector)
                                    .ok_or("raw withdrawal rollback lost surviving console owner")?;
                                owner.owned_fbs=original_pair;owner.submitted=true;
                            }
                            staged_resolution_pair.set(None);
                            let retained=swapchains.iter_mut().find(|(connector,_)|*connector==receipt.survivor.connector)
                                .ok_or("raw withdrawal rollback lost current selected pair")?;
                            if retained.1!=raw.retired_candidate {return Err("raw withdrawal rollback replaced unrelated current pair".into());}
                            retained.1=original_pair;
                            let retired=raw.retired_candidate;
                            receipt=raw.restored.clone();
                            raw_restoration=Some(raw);
                            Some(retired)
                        } else {
                            Some(receipt.retain_original_resolution_for_reconnect(&card,prepared,old_pairs,&mut guard)?)
                        }
                    } else {None};
                    // Once the detach has happened retain the receipt until
                    // cleanup; a failed repaint/publication cannot resume
                    // a predecessor two-head restore or release live BOs.
                    installed_withdrawn=Some(receipt);
                    let receipt=installed_withdrawn.as_ref().expect("pinned actual detached scanout");
                    let (scanout,proof)=repaint_installed_withdrawal(&card,&mut flips,receipt,&to,restore_survivor,raw_restoration.as_ref(),mode_lane.0,
                        |out,fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),out,fb),&mut guard)?;
                    let (observed,ack)=std::sync::mpsc::sync_channel(1);
                    let mut rects=trial.windows().iter().map(|role|(role.id,role.rect)).collect::<Vec<_>>();
                    rects.sort_unstable_by_key(|(slot,_)|*slot);
                    mode_lane.1.try_send(QemuLiveModeEvent::InstalledWithdrawalScene(InstalledWithdrawalSceneNotice{
                        key,discarded_trial,before:mode_lane.0,proof,scanout,viewport:candidate_viewport,rects,observed,
                        receipt:receipt.clone(),raw_restore:raw_restoration.clone(),
                    })).map_err(|_|"withdrawal publication unavailable")?;
                    // Keep the original private receipt until independent
                    // bridge publication and actual surviving route agree.
                    let token=ack.recv_timeout(Duration::from_secs(5))
                        .map_err(|_|"withdrawal survivor publication was not acknowledged")?;
                    guard()?;
                    if token==mode_lane.0 || token.normal_generation().is_none() {
                        return Err("withdrawal received a stale or protected presentation token".into());
                    }
                    let (_,fronts)=flips.checked_current_fronts()?;
                    let actual=fronts.first().filter(|(id,_,_)|*id==key.survivor)
                        .ok_or("withdrawal lost actual survivor front after publication")?.2;
                    receipt.verify_survivor_front(&card,drm::control::from_u32(actual)
                        .ok_or("withdrawal survivor has invalid final FB")?,&mut guard)?;
                    installed_withdrawal_published=true;
                    installed_returning_projection=Some(returning_template);
                    if let Some(discarded)=discarded_trial {
                        if restore_survivor.is_some() {
                            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_GEOMETRY_RESTORED generation={discarded} connector={}",key.survivor);
                        }
                        if let Some(retired)=retired_resolution_pair {
                            guard()?;
                            crate::native_atomic_output_test::verify_installed_removed_scanout(&card,receipt.removed,retired)?;
                            if swapchains.iter().any(|(_,pair)|pair.iter().any(|fb|retired.contains(fb))) {
                                return Err("withdrawal raw preview cannot retire still-current predecessor pair".into());
                            }
                            buffers.borrow_mut().retain(|(fb,_,_)|!retired.contains(fb));
                            installed_resolution_original.take().ok_or("withdrawal lost original resolution plan")?;
                            resolution_uncertain.store(false,std::sync::atomic::Ordering::Release);
                            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RESOLUTION_PAIR_RETIRED generation={discarded}");
                        }
                        installed_scale_original.take().ok_or("withdrawal lost retired preview")?;
                        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_PREVIEW_RETIRED generation={discarded}");
                    }
                    installed_withdrawal_uncertain.store(false,std::sync::atomic::Ordering::Release);
                    mode_lane.0=token;
                    scene=trial;
                    active_viewport=candidate_viewport;
                    swapchains.retain(|(id,_)|*id==original.survivor);
                    installed_scale_generations.advance().ok_or("withdrawal generation exhausted")?;
                    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RENDERER_REJOINED survivor={} removed={}",key.survivor,key.removed);
                    continue 'present;
                },
                ReadEvent::Control(LiveBoundary::InstalledReconnect)=>{
                    use crate::native_presentation_guard::InstalledReconnectKey;
                    use smithay::backend::allocator::Buffer as _;
                    let plan=reconnect.into_inner().ok_or("reconnect lost independently prepared actual route")?;
                    let last=prior.ok_or("reconnect lacks original ordinary frame")?;
                    let withdrawn=installed_withdrawn.as_ref().ok_or("reconnect lacks actual original withdrawal receipt")?;
                    let returning_template=installed_returning_projection.ok_or("reconnect lacks original returning projection")?;
                    let key=InstalledReconnectKey{previous_routing:plan.scope.routing_revision,
                        generation:installed_scale_generations.candidate(),
                        survivor:u32::from(plan.survivor.connector),returning:u32::from(plan.returning.connector)};
                    if plan.scope.presentation!=mode_lane.0 || returning_template.native_head().id!=key.returning ||
                        installed_reconnect_uncertain.load(std::sync::atomic::Ordering::Acquire) {
                        return Err("reconnect rejected an unrelated or uncertain original lease".into());
                    }
                    // If any subsequent stage fails, do not pretend the
                    // disconnected one-head console can still be restored.
                    installed_withdrawal_published=false;
                    let (observed,ack)=std::sync::mpsc::sync_channel(1);
                    mode_lane.1.try_send(QemuLiveModeEvent::InstalledReconnectAdmission{
                        before:mode_lane.0,key,last,returning:returning_template,observed,
                    }).map_err(|_|"reconnect bridge admission unavailable")?;
                    let admitted=Instant::now()+Duration::from_secs(5);
                    loop {
                        guard()?;
                        if Instant::now()>=admitted {return Err("reconnect bridge did not quarantine original one-head scene".into());}
                        match ack.recv_timeout(Duration::from_millis(100)) {
                            Ok(())=>break,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>return Err("reconnect bridge admission abandoned".into()),
                        }
                    }
                    let from=flips.scaled_layout().clone();
                    let (to,candidate_viewport)=crate::retained_gpu_layout::stage_installed_reconnect_layout(&from,returning_template)?;
                    let trial=scene.stage_installed_reconnect(&from,&to,candidate_viewport)?;
                    let raw=returning_template.native_head();
                    if (raw.physical_width,raw.physical_height)!=(u32::from(plan.returning.width),u32::from(plan.returning.height)) {
                        return Err("reconnect retained projection differs from actual advertised timing".into());
                    }
                    let bytes=buffers.borrow().iter().try_fold(0u64,|sum,(_,buffer,_)|{
                        let size=buffer.size();
                        sum.checked_add(u64::try_from(size.w).ok()?.checked_mul(u64::try_from(size.h).ok()?)?.checked_mul(4)?)
                    }).ok_or("reconnect allocation inventory overflow")?;
                    let extra=u64::from(raw.physical_width).checked_mul(u64::from(raw.physical_height))
                        .and_then(|pixels|pixels.checked_mul(8)).ok_or("reconnect allocation overflow")?;
                    if bytes.checked_add(extra).is_none_or(|total|total>profile.max_buffer_bytes() as u64) {
                        return Err("reconnect retained and new pairs exceed allocation budget".into());
                    }
                    let mut staged=Vec::new();
                    for _ in 0..2 {
                        guard()?;
                        let buffer=allocator.create_buffer(raw.physical_width,raw.physical_height,
                            Fourcc::Argb8888,&[Modifier::Linear])?;
                        let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
                        staged.push((*fb.as_ref(),buffer,fb));
                    }
                    let pair=[staged[0].0,staged[1].0];
                    if pair[0]==pair[1] || buffers.borrow().iter().any(|(fb,_,_)|pair.contains(fb)) {
                        return Err("reconnect allocated a duplicate framebuffer".into());
                    }
                    buffers.borrow_mut().extend(staged);
                    staged_resolution_pair.set(Some((key.returning,pair)));
                    let projection=to.projections().iter().find(|projection|projection.native_head().id==key.returning)
                        .copied().ok_or("reconnect lost new projected head")?;
                    let receipt=crate::native_atomic_output_test::activate_installed_reconnect(
                        &card,withdrawn,&plan,pair,&installed_reconnect_uncertain,
                        |fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),projection,fb),&mut guard)?;
                    {
                        let mut owners=rollback.borrow_mut();
                        let owner=owners.iter_mut().find(|entry|entry.connector==plan.returning.connector)
                            .ok_or("reconnect lost original returning console rollback owner")?;
                        owner.owned_fbs=pair;owner.submitted=true;
                    }
                    staged_resolution_pair.set(None);
                    let (scanout,proof)=repaint_installed_reconnect(&card,&mut flips,&receipt,&to,mode_lane.0,key.generation,
                        |out,fb|draw(&mut renderer,RenderPass::Desktop(&trial,None,false),out,fb),&mut guard)?;
                    let (observed,ack)=std::sync::mpsc::sync_channel(1);
                    let mut rects=trial.windows().iter().map(|role|(role.id,role.rect)).collect::<Vec<_>>();
                    rects.sort_unstable_by_key(|(slot,_)|*slot);
                    mode_lane.1.try_send(QemuLiveModeEvent::InstalledReconnectScene(InstalledReconnectSceneNotice{
                        key,before:mode_lane.0,proof,scanout,viewport:candidate_viewport,rects,observed,receipt:receipt.clone(),
                    })).map_err(|_|"reconnect publication unavailable")?;
                    let token=ack.recv_timeout(Duration::from_secs(5)).map_err(|_|"reconnect new presentation token was not acknowledged")?;
                    guard()?;
                    if token==mode_lane.0 || token.normal_generation().is_none() {
                        return Err("reconnect received a stale or protected presentation token".into());
                    }
                    let (_,fronts)=flips.checked_current_fronts()?;
                    let owned_fronts=fronts.iter().map(|(id,_,fb)|Ok((
                        drm::control::from_u32(*id).ok_or("invalid reconnect current connector")?,
                        drm::control::from_u32(*fb).ok_or("invalid reconnect current framebuffer")?
                    ))).collect::<Result<Vec<_>,&str>>()?;
                    receipt.verify_repaint_fronts(&card,&owned_fronts,&mut guard)?;
                    // Old detached pair has no plane binding; retire it
                    // only after independent actual successor publication.
                    let retired=withdrawn.removed_owned;
                    buffers.borrow_mut().retain(|(fb,_,_)|!retired.contains(fb));
                    swapchains.push((plan.returning.connector,pair));
                    installed_withdrawn=None;
                    installed_returning_projection=None;
                    installed_withdrawal_attempted=false;
                    installed_reconnect_completed=true;
                    installed_reconnect_uncertain.store(false,std::sync::atomic::Ordering::Release);
                    mode_lane.0=token;
                    scene=trial;
                    active_viewport=candidate_viewport;
                    installed_scale_generations.advance().ok_or("reconnect generation exhausted")?;
                    println!("MELANIA_NATIVE_INSTALLED_RECONNECT_RENDERER_REJOINED survivor={} returning={}",key.survivor,key.returning);
                    continue 'present;
                },
                ReadEvent::Control(LiveBoundary::InstalledScale(request))=>{
                    installed_scale_admitted=Some(request);
                    continue 'present;
                },
                ReadEvent::Control(LiveBoundary::Installed(
                    crate::session_lock::InstalledRendererRequest::RetireAwake{lease,primary,snapshot}
                ))=>{
                    if installed_mixed_scale && ((physical.is_none() && !installed_display_sleep_vm_opt_in()) ||
                        installed_scale_original.is_some() || installed_refresh_original.is_some() ||
                        installed_resolution_original.is_some() || installed_scale_admitted.is_some() ||
                        installed_withdrawn.is_some()) ||
                        profile!=ActiveScanoutProfile::InstalledSeat || lease!=mode_lane.0 ||
                        lease.normal_generation().is_none() || scene.windows().is_empty() {
                        return Err("awake sleep retirement has no confirmed installed desktop".into());
                    }
                    if let Some(authority)=physical.as_ref() {authority.recheck(&card)?;}
                    guard()?;
                    let (epoch,fronts)=flips.checked_current_fronts()?;
                    use crate::native_lock_prompt::{PromptLanguage,PromptState};
                    let plan=|out|installed_prompt_plan(out,PromptLanguage::English,PromptState::Resuming);
                    // The bridge already fenced input. Do not retain or
                    // release any old GPU object as a wake-time credential.
                    paint_protected_prompt(
                        &mut flips,&mut renderer,epoch,&fronts,primary,&plan,&mut draw,&mut guard)?;
                    guard()?;
                    snapshot.try_send(
                        crate::retained_gpu_layout::ConfirmedShmRecovery::from_confirmed_multihead_shm(&scene))
                        .map_err(|_|"awake sleep snapshot was not received")?;
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_AWAKE_PROTECTED_RETIREMENT=true");
                    break 'present;
                },
                ReadEvent::Control(LiveBoundary::Installed(
                    crate::session_lock::InstalledRendererRequest::Lock(request)
                ))=>{
                    if prior.is_none() && !protected_wake {
                        return Err("installed lock requires a presented desktop".into());
                    }
                    // First combined proof admits a settled, original
                    // two-head cohort only. No protected transaction may
                    // silently keep an unconfirmed trial or enter a
                    // withdrawn/reconnecting topology.
                    if installed_mixed_scale &&
                        (installed_scale_original.is_some() || installed_refresh_original.is_some() ||
                         installed_resolution_original.is_some() || installed_scale_admitted.is_some() ||
                         installed_withdrawn.is_some()) {
                        return Err("combined installed lock requires a completely settled display transaction".into());
                    }
                    if let Some(authority)=physical.as_ref() {authority.recheck(&card)?;}
                    let crate::session_lock::InstalledRenderLock{
                        protection,primary,language,prompt,commands,
                    }=request;
                    let (coverage,mut fronts)=paint_installed_lock(
                        mode_lane.0,protection,primary,language,&mut flips,&mut renderer,&mut draw,&mut guard)?;
                    prompt.try_send(coverage).map_err(|_|"installed prompt was not received")?;
                    let request=loop {
                        use std::sync::mpsc::RecvTimeoutError;
                        guard()?;
                        fronts.check_live(&mut flips)?;
                        use crate::session_lock::InstalledProtectedCommand;
                        match commands.recv_timeout(Duration::from_millis(100)) {
                            Ok(InstalledProtectedCommand::Restore(request))=>break request,
                            Ok(InstalledProtectedCommand::RetireForSleep(snapshot))=>{
                                if installed_mixed_scale && ((physical.is_none() && !installed_display_sleep_vm_opt_in()) ||
                                    installed_scale_original.is_some() || installed_refresh_original.is_some() ||
                                    installed_resolution_original.is_some() || installed_scale_admitted.is_some() ||
                                    installed_withdrawn.is_some()) {
                                    return Err("combined installed protected sleep requires a settled original cohort".into());
                                }
                                if let Some(authority)=physical.as_ref() {authority.recheck(&card)?;}
                                 // Only copy the immutable CPU scene from the
                                // last confirmed desktop, not lock pixels,
                                // old GBM/EGL objects or a restore permit.
                                guard()?;
                                if scene.windows().is_empty() {
                                    return Err("installed sleep could not retain a confirmed desktop".into());
                                }
                                snapshot.try_send(
                                    crate::retained_gpu_layout::ConfirmedShmRecovery::from_confirmed_multihead_shm(&scene))
                                    .map_err(|_|"installed sleep snapshot was not received")?;
                                // The bridge may consume the snapshot only
                                // after checked rollback and renderer join.
                                break 'present;
                            },
                            Ok(InstalledProtectedCommand::Retry(permit,reply))=>{
                                fronts.check_retry_permit(&permit)?;
                                let plan=|out|installed_prompt_plan(
                                    out,language,crate::native_lock_prompt::PromptState::Rejected);
                                let (frame,receipts,_)=paint_protected_prompt(
                                    &mut flips,&mut renderer,fronts.topology(),fronts.fronts(),
                                    primary,&plan,&mut draw,&mut guard)?;
                                let proof=fronts.confirm_retry(permit,frame,&receipts,&mut flips)?;
                                guard()?;
                                reply.try_send(proof).map_err(|_|"installed bridge abandoned rejection proof")?;
                            },
                            Err(RecvTimeoutError::Timeout)=>{},
                            Err(RecvTimeoutError::Disconnected)=>return Err("installed bridge abandoned protected desktop".into()),
                        }
                    };
                    guard()?;
                    let lease=mode_lane.0;
                    let frame=crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_LOCK_FRAME)
                        .ok_or("installed restore frame generation exhausted")?;
                    let (paint,verified,publication)=fronts.begin_restore(request,lease,frame,&mut flips)?;
                    paint_authenticated_desktop(
                        &mut flips,&mut renderer,&scene,frame,paint,
                        verified,publication,lease,&mut draw,&mut guard)?;
                    continue;
                }
                ReadEvent::Control(LiveBoundary::Protect(request))=>{
                    let crate::session_lock::QemuLockReviewRequest{intent,proof,reviewed,verified,restore,graphical,prompt_presented}=request;
                    if !lock_eligible || !intent.matches_worker_lease(mode_lane.0) {
                        return Err("live lock hold requires a confirmed desktop and its existing lease".into());
                    }
                    let (generation,presentation)=paint_opaque_lock(
                        intent,&mut flips,&mut renderer,&mut draw,&mut guard)?;
                    proof.try_send(presentation)
                        .map_err(|_|"isolated bridge did not receive the protected presentation")?;
                    let review_deadline=Instant::now()+Duration::from_secs(3);
                    let accepted=loop {
                        guard()?;
                        let remaining=review_deadline.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {return Err("isolated bridge lock review expired".into());}
                        match reviewed.recv_timeout(remaining.min(Duration::from_millis(100))) {
                            Ok(accepted)=>break accepted,
                            Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                            Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>
                                return Err("isolated bridge revoked protected lock review".into()),
                        }
                    };
                    guard()?;
                    let receipt=accepted.verify_live(generation,mode_lane.0,&mut flips)?;
                    guard()?;
                    println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_CURRENT_FRONTS_RECHECKED=true");
                    let (protected_epoch,opaque)=flips.checked_current_fronts()?;
                    guard()?;
                    // Exercise the palette on a wholly private buffer in
                    // this disposable QEMU lock lane only. Neither display
                    // can point to it; no DRM framebuffer ID is allocated.
                    {
                        use crate::native_lock_prompt::{PromptLanguage,PromptPaint,PromptState};
                        let mut spare=allocator.create_buffer(480,240,Fourcc::Argb8888,&[Modifier::Linear])?;
                        let renderer=renderer.as_mut().ok_or("no EGL renderer for private lock prompt")?;
                        for (language,state,scale) in [
                            (PromptLanguage::Italian,PromptState::Ready,1_000),
                            (PromptLanguage::English,PromptState::Checking,1_500),
                            (PromptLanguage::Italian,PromptState::Rejected,1_000),
                        ] {
                            guard()?;
                            let plan=PromptPaint::new((480,240),true,scale,language,state)
                                .ok_or("missing private lock prompt geometry")?;
                            draw_verified_private_prompt(renderer,&mut spare,(480,240),&plan)?;
                        }
                    }
                    guard()?;
                    let (after_probe_epoch,after_probe_fronts)=flips.checked_current_fronts()?;
                    if after_probe_epoch!=protected_epoch || after_probe_fronts!=opaque {
                        return Err("display changed during private prompt probe".into());
                    }
                    println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_PRIVATE_PROMPT_RGBA=3");
                    verified.try_send(receipt)
                        .map_err(|_|"isolated bridge abandoned verified lock publication")?;
                    // This is no Wayland lock ACK and does not authorize
                    // authentication or ordinary paint. Only a separate,
                    // typed authenticated restore request can end the hold.
                    println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD_VERIFIED=true");
                    let paint_prompt=|flips:&mut NativeMultiOutputFlips<'_,_>,renderer:&mut Option<GlesRenderer>,
                                      previous:&[(u32,u32,u32)],permit:crate::session_lock::QemuPromptPermit,
                                      draw:&mut ProtectedDraw<'_>,guard:&mut dyn FnMut()->Result<(),String>|
                                      ->Result<Vec<(u32,u32,u32)>,Box<dyn Error>>{
                        if permit.lease!=mode_lane.0 || permit.topology!=protected_epoch.generation() {
                            return Err("protected prompt permit belongs to a different display scope".into());
                        }
                        let primary=topology.active.iter().find_map(|route|{
                            let c=card.get_connector(route.connector,false).ok()?;
                            (c.interface()==connector::Interface::Virtual && c.interface_id()==1)
                                .then_some(u32::from(route.connector))
                        }).ok_or("missing fixture primary connector")?;
                        if previous.len()!=2 {return Err("diagnostic prompt requires both original routes".into());}
                        let plan=|out:ScanoutProjection|{
                            use crate::native_lock_prompt::{PromptLanguage,PromptPaint,PromptState};
                            let head=out.native_head();
                            if (head.physical_width,head.physical_height,head.scale.numerator())!=(1280,800,120) {
                                return None;
                            }
                            let normal=out.orientation()==crate::native_mode_preview::OutputOrientation::Normal;
                            PromptPaint::new((1280,800),normal,1_000,PromptLanguage::Italian,
                                if permit.rejected {PromptState::Rejected} else {PromptState::Ready})
                        };
                        let (prompt_generation,_receipts,fronts)=paint_protected_prompt(
                            flips,renderer,protected_epoch,previous,primary,&plan,draw,guard)?;
                        prompt_presented.try_send(crate::session_lock::QemuPromptPresented{
                            lease:mode_lane.0,topology:protected_epoch,frame:prompt_generation,primary,rejected:permit.rejected,
                            outputs:fronts.iter().map(|(connector,_,_)|*connector).collect(),
                        }).map_err(|_|"protected prompt bridge abandoned the display receipt")?;
                        if permit.rejected {
                            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_REJECTED_FRONTS=true");
                        } else {
                            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_FRONTS=true");
                        }
                        Ok(fronts)
                    };
                    let mut opaque=if graphical_lock_probe {
                        use std::sync::mpsc::RecvTimeoutError;
                        let deadline=Instant::now()+Duration::from_secs(3);
                        let permit=loop {
                            guard()?;
                            let (epoch,fronts)=flips.checked_current_fronts()?;
                            if epoch!=protected_epoch || fronts!=opaque {
                                return Err("black protection changed before the prompt repaint".into());
                            }
                            let remaining=deadline.saturating_duration_since(Instant::now());
                            if remaining.is_zero() {return Err("protected prompt permit expired".into());}
                            match graphical.recv_timeout(remaining.min(Duration::from_millis(100))) {
                                Ok(permit)=>break permit,
                                Err(RecvTimeoutError::Timeout)=>{},
                                Err(RecvTimeoutError::Disconnected)=>return Err("protected prompt permit lost".into()),
                            }
                        };
                        if permit.rejected {return Err("initial lock prompt must not be a rejection".into());}
                        paint_prompt(&mut flips,&mut renderer,&opaque,permit,&mut draw,&mut guard)?
                    } else {opaque};
                    use std::io::Read;
                    let mut byte=[0u8;1];
                    stream.set_read_timeout(Some(Duration::from_millis(100)))?;
                    let mut rejected_painted=false;
                    let resumed=loop {
                        guard()?;
                        let (current_epoch,current_fronts)=flips.checked_current_fronts()?;
                        if current_epoch!=protected_epoch || current_fronts!=opaque {
                            return Err("protected hold lost its verified opaque fronts".into());
                        }
                        if graphical_lock_auth {
                            match graphical.try_recv() {
                                Ok(permit) if permit.rejected && !rejected_painted=>{
                                    opaque=paint_prompt(&mut flips,&mut renderer,&opaque,permit,&mut draw,&mut guard)?;
                                    rejected_painted=true;
                                },
                                Ok(_)=>return Err("unexpected protected prompt update".into()),
                                Err(std::sync::mpsc::TryRecvError::Empty)=>{},
                                Err(std::sync::mpsc::TryRecvError::Disconnected)=>
                                    return Err("protected prompt update channel lost".into()),
                            }
                        }
                        match restore.try_recv() {
                            Ok(request)=>{
                                if graphical_lock_probe && !graphical_lock_auth {
                                    return Err("graphical hold diagnostic cannot accept a desktop restore".into());
                                }
                                if graphical_lock_auth && !rejected_painted {
                                    return Err("graphical fixture restore preceded its protected rejection".into());
                                }
                                let crate::session_lock::QemuDesktopRestoreRequest{
                                    intent,verified,publication,
                                }=request;
                                let frame=crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_LOCK_FRAME)
                                    .ok_or("restore frame generation exhausted")?;
                                let paint=crate::session_lock::AuthenticatedDesktopRestore::begin(
                                    intent,mode_lane.0,protected_epoch,&opaque,frame,&mut flips)?;
                                paint_authenticated_desktop(
                                    &mut flips,&mut renderer,&scene,frame,paint,
                                    verified,publication,mode_lane.0,&mut draw,&mut guard)?;
                                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_DESKTOP_RESTORED=true");
                                break true;
                            },
                            Err(std::sync::mpsc::TryRecvError::Empty)=>{},
                            Err(std::sync::mpsc::TryRecvError::Disconnected)=>
                                return Err("bridge abandoned the protected desktop".into()),
                        }
                        match stream.read(&mut byte) {
                            Ok(0)=>break false,
                            Ok(_)=>return Err("unexpected desktop submission during protected hold".into()),
                            Err(e) if matches!(e.kind(),io::ErrorKind::WouldBlock|io::ErrorKind::TimedOut|io::ErrorKind::Interrupted)=>{},
                            Err(e)=>return Err(e.into()),
                        }
                    };
                    if resumed {
                        live_lock_completed=true;
                        continue;
                    }
                    break;
                }
                ReadEvent::Control(LiveBoundary::RefreshBegin(choice))=>{
                    use crate::native_selected_refresh_event::{SelectedRefreshEventScope,SelectedRefreshLeg};
                    let lane=refresh.as_mut().ok_or("lost selected refresh controller")?;
                    let epoch=lane.epoch;
                    let scope=SelectedRefreshEventScope{
                        preview:epoch,scanout:flips.presentation_epoch().ok_or("refresh owner has expired")?,
                        operation:crate::native_presentation_guard::fresh_generation(&NEXT_LIVE_REFRESH)
                            .ok_or("refresh operation generation exhausted")?,
                        leg:SelectedRefreshLeg::Apply,
                    };
                    let (plan,receipt,mut txn)=flips.apply_catalog_selected_refresh(
                        &lane.catalog,choice,scope,&refresh_attempted,&refresh_uncertain,
                        ||{guard()?;Ok(Some(scope))})?;
                    let notice=flips.catalog_refresh_notice(&plan,&txn,&receipt,
                        ||{guard()?;Ok(Some(epoch))})?;
                    let ack=send_live_refresh_notice(notice,&mode_lane,&mut guard)?;
                    flips.finish_catalog_refresh_apply(&plan,&mut txn,&receipt,ack,
                        ||{guard()?;Ok(Some(epoch))})?;
                    lane.transaction=Some((plan,txn,Instant::now()));
                    println!("MELANIA_NATIVE_SELECTED_LIVE_REFRESH_APPLY={} after_frame={}",
                        scope.operation,prior.ok_or("refresh began before any confirmed frame")?.sequence);
                    continue;
                }
                ReadEvent::Control(LiveBoundary::RefreshDecide)=>{
                    use crate::native_output_dispatch::SelectedRefreshSettlement;
                    let lane=refresh.as_mut().ok_or("lost selected refresh controller")?;
                    let epoch=lane.epoch;
                    let (plan,txn,started)=lane.transaction.as_mut().ok_or("missing active refresh preview")?;
                    match flips.settle_catalog_selected_refresh(plan,txn,&refresh_attempted,&refresh_uncertain,
                        Instant::now(),||{guard()?;Ok(Some(epoch))})? {
                        SelectedRefreshSettlement::Pending=>return Err("refresh decision reached an unsettled frame boundary".into()),
                        SelectedRefreshSettlement::Reprobe=>return Err("refresh ownership changed; reprobe required".into()),
                        SelectedRefreshSettlement::Kept=>println!("MELANIA_NATIVE_SELECTED_LIVE_REFRESH_KEEP=true"),
                        SelectedRefreshSettlement::Restored(receipt)=>{
                            let notice=flips.catalog_refresh_notice(plan,txn,&receipt,
                                ||{guard()?;Ok(Some(epoch))})?;
                            let ack=send_live_refresh_notice(notice,&mode_lane,&mut guard)?;
                            if !flips.finish_catalog_refresh_restore(plan,txn,&receipt,ack,&refresh_uncertain,
                                ||{guard()?;Ok(Some(epoch))})? {
                                return Err("refresh reverse never rejoined the owned frame boundary".into());
                            }
                            println!("MELANIA_NATIVE_SELECTED_LIVE_REFRESH_RESTORE_MS={}",started.elapsed().as_millis());
                        }
                    }
                    lane.transaction=None;
                    lane.catalog=LiveRefresh::catalog(&card,epoch,&mut guard)?;
                    continue;
                }
                ReadEvent::Control(LiveBoundary::Geometry(choice))=>{
                    let identity=prior.ok_or("cannot apply a mode before any confirmed frame")?;
                    let request=admission.take().ok_or("missing live mode admission")?.admit(&card,choice,&mut guard)?;
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOUNDARY_PREVIEW_AFTER={}",identity.sequence);
                    (identity,None,Some(request))
                }
            };
            let boundary_only=admitted.is_some();
            if let Some(job)=job {
                if paint_failure_probe && identity.sequence==3 {
                    if scene.windows().len()!=2 || scene.windows().iter().any(|window|!window.visible) {
                        return Err("diagnostic requires two already visible client windows".into());
                    }
                    guard()?;
                    let (before,before_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                    let fronts=before.active.iter().map(|route|(route.connector,route.original_fb)).collect::<Vec<_>>();
                    // Use the same real GBM back buffers and dispatcher code.
                    // This disposable dispatcher owns no presentation receipts
                    // and must never submit a flip in the failing cohort.
                    let mut trial=NativeMultiOutputFlips::capture_qemu_preview_layout(
                        &card,&swapchains,Some(&fronts),flips.scaled_layout())?;
                    const INJECTED:&str="diagnostic second-head paint failed";
                    let mut first=None;
                    let mut failing=None;
                    let result=trial.render_projected_dirty_outputs(identity.generation,Duration::from_secs(3),|out,fb,_|{
                        guard()?;
                        let id=out.native_head().id;
                        if first.is_some() {
                            failing=Some(id);
                            return Err(INJECTED.to_owned());
                        }
                        draw(&mut renderer,RenderPass::Desktop(&scene,None,false),out,fb)?;
                        first=Some(id);
                        Ok(())
                    });
                    let (Some(first),Some(failing))=(first,failing) else {
                        return Err("second-head paint boundary was not reached".into());
                    };
                    if first==failing || result.as_ref().err().map(String::as_str)!=Some(INJECTED) || !trial.revoked() {
                        return Err("failed paint did not invalidate its distinct two-head cohort".into());
                    }
                    let observe_until=Instant::now()+Duration::from_millis(130);
                    while Instant::now()<observe_until {
                        guard()?;
                        if drm_readable(&card)? {
                            return Err("a display emitted a DRM event after the rejected paint cohort".into());
                        }
                    }
                    let (after,after_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                    crate::native_output_topology::verify_unchanged_scanout_epoch(
                        &before,&before_timings,&after,&after_timings)?;
                    guard()?;
                    println!("MELANIA_NATIVE_XDG_SHM_REJECTED_PAINT_PINNED_FRONTS=2 first={first} failing={failing}");
                }
                if let DirectGpuUpdate::Buffer(source)=&job.2 {
                    use smithay::backend::allocator::Buffer as _;
                    if !pre_sleep_dma || identity.sequence!=3 || job.1!=2 ||
                        scene.windows().len()!=2 || scene.windows().iter().any(|w|!w.visible) ||
                        !flips.verify_quiescent_topology()? {
                        return Err("unscoped DMA-BUF refused by retained SHM worker".into());
                    }
                    let right=scene.get(2).ok_or("missing right SHM recovery backing")?.rect;
                    let head=flips.scaled_layout().outputs().iter().max_by_key(|head|head.logical_x)
                        .ok_or("missing right DMA-BUF output")?.id;
                    let assignment=flips.scaled_layout().surface_output_assignment(
                        right.x,right.y,right.width as u32,right.height as u32,None);
                    let size=source.size();
                    if assignment.entered.as_slice()!=[head] || (size.w,size.h)!=(right.width,right.height) {
                        return Err("pre-S3 DMA-BUF must fit only in its original right surface".into());
                    }
                    let (before,before_modes)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                    let route=before.active.iter().find(|r|u32::from(r.connector)==head)
                        .ok_or("lost right DMA-BUF DRM route")?;
                    let mut present_right=|preserve:bool|->Result<(),Box<dyn Error>>{
                        guard()?;
                        flips.invalidate_output(route.connector);
                        if flips.render_projected_dirty_outputs(identity.generation,Duration::from_secs(3),|mapping,fb,_|{
                            if mapping.native_head().id!=head {return Err("unexpected left DMA-BUF damage".into());}
                            guard()?;
                            draw(&mut renderer,RenderPass::Desktop(&scene,None,false),mapping,fb)
                        })?!=1 {return Err("pre-S3 DMA-BUF must queue exactly one right flip".into());}
                        let receipt=loop {
                            guard()?;
                            flips.check_deadlines(Instant::now())?;
                            if !drm_readable(&card)? {continue;}
                            let received=flips.receive_ready()?;
                            if received.is_empty() {continue;}
                            let [receipt]=received.as_slice() else {return Err("multiple pre-S3 output receipts".into());};
                            if receipt.connector!=route.connector || receipt.crtc!=route.crtc ||
                                receipt.generation!=identity.generation {
                                return Err("unrelated KMS receipt during pre-S3 right present".into());
                            }
                            break *receipt;
                        };
                        let mut expected=before.clone();
                        let new=expected.active.iter_mut().find(|r|r.connector==route.connector)
                            .ok_or("lost retained right DRM route")?;
                        if (receipt.framebuffer==new.original_fb)!=preserve {
                            return Err("unexpected framebuffer in pre-S3 right flip".into());
                        }
                        new.original_fb=receipt.framebuffer;
                        let verify=||->Result<(),Box<dyn Error>>{
                            let (live,modes)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                            crate::native_output_topology::verify_unchanged_scanout_epoch(&expected,&before_modes,&live,&modes)?;
                            Ok(())
                        };
                        if !flips.verify_quiescent_topology()? {return Err("pre-S3 right front is not settled".into());}
                        verify()?;
                        if !preserve {
                            println!("MELANIA_NATIVE_S3_PRE_DMA_KMS_FRONT_VERIFIED connector={} crtc={} old_fb={} fb={} generation={}",
                                head,u32::from(route.crtc),u32::from(route.original_fb),u32::from(receipt.framebuffer),receipt.generation);
                            super::qemu_sleep_capture_barrier(b'P',"PRE_DMA")?;
                            guard()?;
                            verify()?;
                        }
                        Ok(())
                    };
                    *pre_sleep_source.borrow_mut()=Some(source.clone());
                    let result=present_right(false);
                    pre_sleep_source.borrow_mut().take();
                    result?;
                    // Deliberately restore verified SHM backing; neither a
                    // client GPU object nor an EGL import crosses S3.
                    present_right(true)?;
                    guard()?;
                    println!("MELANIA_NATIVE_S3_PRE_DMA_SHM_FRONT_RESTORED=true");
                    // Preserve the original protected recovery snapshot.
                    acknowledge(&mut stream,identity)?;
                    prior=Some(identity);
                    continue;
                }
                let ticket=job.0;
                let scaled_installed=profile==ActiveScanoutProfile::InstalledSeat &&
                    matches!(&job.2,DirectGpuUpdate::ShmLogical{source,rect,..}
                        if source.dimensions()!=(rect.width,rect.height));
                if scaled_installed {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_WORKER_RECEIVED={} generation={}",identity.sequence,identity.generation);
                }
                let placement=match &job.2 {
                    DirectGpuUpdate::Shm(pixels) if scene.get(job.1).is_none()=>{
                        let (width,height)=pixels.dimensions();
                        let mut layout=RetainedGpuLayout::with_viewport(active_viewport);
                        Some(layout.place_multihead_buffer(job.1,width,height,flips.scaled_layout().outputs())?)
                    }
                    DirectGpuUpdate::ShmLogical{rect,initial_output,..} if scene.get(job.1).is_none()=>{
                        let mut layout=RetainedGpuLayout::with_viewport(active_viewport);
                        let expected=layout.place_multihead_buffer_on(job.1,rect.width,rect.height,
                            flips.scaled_layout().outputs(),*initial_output)?;
                        if expected!=*rect {return Err("initial logical SHM placement does not match the acquired outputs".into());}
                        None
                    }
                    DirectGpuUpdate::ShmLogical{initial_output:Some(_),..}=>{
                        return Err("mapped logical SHM role submitted a new initial output".into());
                    }
                    _=>None,
                };
                if egl_retry_probe && identity.sequence==3 {
                    let window=scene.get(job.1).filter(|window|window.visible)
                        .ok_or("EGL diagnostic window does not have confirmed placement")?;
                    let exact=match &job.2 {
                        DirectGpuUpdate::ShmLogical{rect,..}=>*rect==window.rect,
                        DirectGpuUpdate::Shm(pixels)=>pixels.dimensions()==(window.rect.width,window.rect.height),
                        _=>false,
                    };
                    let rect=window.rect;
                    let assignment=flips.scaled_layout().surface_output_assignment(
                        rect.x,rect.y,rect.width as u32,rect.height as u32,None);
                    let [head]=assignment.entered.as_slice() else {
                        return Err("EGL diagnostic cannot retry a cross-output frame".into());
                    };
                    if !exact || !flips.verify_quiescent_topology()? {
                        return Err("EGL diagnostic requires a content-only update on a quiescent topology".into());
                    }
                    egl_retry_head.set(Some(*head));
                }
                let oracle=(proof_pixels && !x11_identity && (1..=12).contains(&identity.sequence))
                    .then_some((identity.sequence,job.1));
                installed_scaled_trace.set(scaled_installed.then_some((identity.sequence,job.1)));
                // The generic installed controller may recover from a
                // real typed EGL_CONTEXT_LOST before any KMS submit, for
                // an existing single-output content-only SHM update.
                // All other failures retain the normal fail-closed path.
                let can_retry=installed_mixed_scale && !mixed_scale_fixture &&
                    installed_scale_original.is_none() && installed_refresh_original.is_none() &&
                    installed_resolution_original.is_none() && scene.windows().len()>=3 &&
                    scene.windows().iter().all(|role|role.visible) &&
                    scene.get(job.1).is_some_and(|window|
                        window.visible && window.band()==crate::retained_gpu_layout::NativeSceneBand::Toplevel &&
                        window.layer_output().is_none() && match &job.2 {
                            DirectGpuUpdate::ShmLogical{rect,initial_output,..}=>*rect==window.rect && initial_output.is_none(),
                            DirectGpuUpdate::Shm(pixels)=>pixels.dimensions()==(window.rect.width,window.rect.height),
                            _=>false,
                        });
                let submission=if can_retry {
                    let ticket=job.0;
                    let epoch=flips.presentation_epoch().ok_or("lost ordinary retry epoch")?;
                    let update=crate::native_shm_output_scene::PreparedShmOutputUpdate::stage_direct(
                        epoch,flips.scaled_layout(),&scene,job,placement)?;
                    if update.outputs().len()==1 {
                        let head=*update.outputs().iter().next().expect("single retry output");
                        guard()?;
                        let (observed,fronts)=flips.checked_current_fronts()?;
                        let (routes,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                        if observed!=epoch || routes.active.len()!=fronts.len() ||
                            routes.active.iter().any(|route|!fronts.contains(&(u32::from(route.connector),u32::from(route.crtc),u32::from(route.original_fb)))) {
                            return Err("ordinary EGL retry lost original front cohort".into());
                        }
                        let active=routes.active.iter().find(|route|u32::from(route.connector)==head)
                            .ok_or("ordinary EGL retry lost its selected actual CRTC")?;
                        let pair=swapchains.iter().find(|(id,_)|*id==active.connector)
                            .ok_or("ordinary EGL retry lost its owned pair")?.1;
                        if !pair.contains(&active.original_fb) {
                            return Err("ordinary EGL retry front is not in the original owned pair".into());
                        }
                        let back=pair.into_iter().find(|fb|*fb!=active.original_fb)
                            .ok_or("ordinary EGL retry lacks the original owned back")?;
                        let anchor=InstalledEglRetryAnchor{identity,connector:head,back,routes,timings,roles:scene.windows().len()};
                        anchor.verify(&card)?;
                        *installed_egl_retry.borrow_mut()=Some(anchor);
                    }
                    presenter.submit_prepared_projected(&mut flips,ticket,update,Duration::from_secs(3),
                        &mut guard,|candidate,out,fb,_|draw(&mut renderer,RenderPass::Desktop(candidate,oracle,false),out,fb))
                } else {
                    presenter.submit_projected(&mut flips,&scene,job,placement,Duration::from_secs(3),
                        &mut guard,|candidate,out,fb,_|draw(&mut renderer,RenderPass::Desktop(candidate,oracle,false),out,fb))
                };
                installed_egl_retry.borrow_mut().take();
                installed_scaled_trace.set(None);
                submission?;
                egl_retry_head.set(None);
                let detail=physical.is_none() || identity.sequence<=4 || identity.sequence%120==0;
                if scaled_installed && detail {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_WORKER_SUBMITTED={} generation={}",identity.sequence,identity.generation);
                }
                loop {
                    guard()?;
                    presenter.check_deadline(&mut flips,Instant::now())?;
                    if !drm_readable(&card)? {continue;}
                    if let Some(confirmed)=presenter.on_drm_readable_with(&mut flips,&mut scene,&mut guard,|receipt|{
                        if detail {
                            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={} generation={} connector={} crtc={} fb={}",
                                identity.sequence,receipt.generation,u32::from(receipt.connector),u32::from(receipt.crtc),
                                u32::from(receipt.framebuffer));
                            if profile==ActiveScanoutProfile::InstalledSeat {
                                println!("MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET={} {} {}",
                                    identity.epoch,identity.sequence,identity.generation);
                            }
                        }
                        Ok(())
                    })? {
                        if confirmed!=ticket {return Err("multihead presenter returned a foreign scheduler ticket".into());}
                        break;
                    }
                }
            }
            guard()?;
            if boundary_only || (!asynchronous_preview && preview_preflight && identity.sequence==2) {
                if !flips.verify_quiescent_topology()? {
                    return Err("SHM scene preflight found outstanding client scanout".into());
                }
                let (expired,(trial_width,trial_height))=preflight_qemu_live_scene(&card,flips.scaled_layout(),&scene,
                    preview_roundtrip.then_some(PreviewInput{stream:&mut stream,gpu:&gpu,presented:identity,admitted,rearm_after_keep}),
                    &mode_lane,half,Some(&mut |stage,loss,check|repaint_preview_survivor(
                        &card,stage,loss,&swapchains,check,|scene,mapping,fb|
                            draw(&mut renderer,RenderPass::Desktop(scene,None,true),mapping,fb))),continue_survivor,shifted.as_ref(),&mut guard)?;
                if let LivePreviewEnd::Withdrawn(mut survivor)=expired {
                    flips.revoke();
                    let work=survivor.continue_original_pair(&card,&mut stream,&gpu,&mode_lane,&mut guard,
                        |scene,projection,fb,identity,slot|draw(&mut renderer,RenderPass::Desktop(scene,Some((identity.sequence,slot)),false),projection,fb));
                    withdrawn_session=Some(survivor);
                    return work;
                }
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT={trial_width}x{trial_height} outputs=2 test_only=1 fronts_preserved=1");
                if let LivePreviewEnd::Adopted(kept)=expired {
                    adopted_session=Some(kept);
                    // The preceding dispatcher no longer owns scanout.
                    // It may be revoked only after the adopted one has front receipts.
                    flips.revoke();
                    break;
                }
                if !flips.verify_quiescent_topology()? {
                    return Err("SHM scene preflight did not preserve the active scanouts".into());
                }
                if let LivePreviewEnd::Restored(expired)=expired {
                    scene=expired.scene;
                    // The pinned original fronts still show pre-preview
                    // content. Repaint both with the latest same-role pixels
                    // before accepting another ordinary frame or client ACK.
                    for route in &topology.active {flips.invalidate_output(route.connector);}
                    if flips.render_projected_dirty_outputs(expired.last.generation,Duration::from_secs(3),|out,fb,_|{
                        guard()?;
                        draw(&mut renderer,RenderPass::Desktop(&scene,None,false),out,fb)?;
                        guard()
                    })?!=2 {return Err("both heads did not queue the restored client scene".into());}
                    let mut restored_heads=std::collections::BTreeSet::new();
                    while restored_heads.len()!=2 {
                        guard()?;
                        flips.check_deadlines(Instant::now())?;
                        if !drm_readable(&card)? {continue;}
                        for receipt in flips.receive_ready()? {
                            if receipt.generation!=expired.last.generation ||
                                !restored_heads.insert(u32::from(receipt.connector)) {
                                return Err("foreign restored live scene receipt".into());
                            }
                        }
                    }
                    if !flips.verify_quiescent_topology()? {
                        return Err("restored live scene never settled".into());
                    }
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SCENE_REPAINTED_CRTCS=2");
                    if let Some((old_revision,endpoint))=expired.rearm {
                        let fixture=qemu_fixture_modes(&card,&mut guard)?;
                        let next=LiveModeAdmission::with_endpoint(&card,mode_lane.0,
                            fixture.supported,half,endpoint,&mut guard)?;
                        if next.revision<=old_revision {
                            return Err("display catalog revision was reused after restore".into());
                        }
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_CATALOG_REARMED old={} new={}",
                            old_revision,next.revision);
                        admission=Some(next);
                    }
                    prior=Some(expired.last);
                    continue;
                }
            }
            if !boundary_only {
                if let Some(cache)=retained_sleep.as_ref() {
                    if !flips.verify_quiescent_topology()? {
                        return Err("retained dual scene has an unsettled flip".into());
                    }
                    guard()?;
                    *cache.lock().map_err(|_|"retained dual SHM scene poisoned")?=
                        crate::retained_gpu_layout::ConfirmedShmRecovery::from_confirmed_multihead_shm(&scene);
                }
                if physical.is_none() || identity.sequence<=4 || identity.sequence%120==0 {
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={} generation={}",identity.sequence,identity.generation);
                }
                acknowledge(&mut stream,identity)?;
                prior=Some(identity);
            }
        }
        Ok(())
    })();
    let work=work.and_then(|()|{
        let Some(kept)=adopted_session.as_mut() else {return Ok(());};
        use crate::native_mode_preview_ipc::LiveModeChoice;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true");
        // Ownership stays with this session while a new catalog is
        // offered on the same socket. It is not nested inside the
        // transaction that just committed.
        let mut admission=None;
        loop {
            let choice=std::cell::Cell::new(Some(LiveModeChoice::Keep(kept.accepted)));
            if rearm_after_keep && admission.is_none() {
                let endpoint=kept.endpoint.take().ok_or("lost kept display endpoint")?;
                admission=Some(rearm_kept_admission(&card,mode_lane.0,kept.revision,endpoint,kept.half,&mut guard)?);
            }
            let eligible=kept.state.scene.windows().len()==2 &&
                kept.state.scene.windows().iter().all(|role|role.visible);
            let stopped=kept.state.run_until_boundary(
                &card,&mut stream,&gpu,kept.viewport,&kept.slots,kept.deadline,&mut guard,||{
                    if let Some(admission)=admission.as_mut() {return admission.poll(eligible);}
                    kept.endpoint.as_mut().ok_or_else(||io::Error::other("missing kept endpoint"))?
                        .pump_live_status(kept.revision,kept.deadline,false,&choice)?;
                    Ok(None)
                },&mut kept.draw)?;
            let KeptFrameBoundary::Control(command)=stopped else {break;};
            let request=admission.take().ok_or("missing kept display admission")?
                .admit(&card,command,&mut guard)?;
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEPT_PREVIEW_AFTER={}",kept.state.last.sequence);
            let (outcome,_)=preflight_qemu_live_scene(&card,kept.state.flips.scaled_layout(),&kept.state.scene,
                Some(PreviewInput{stream:&mut stream,gpu:&gpu,presented:kept.state.last,
                    admitted:Some(request),rearm_after_keep}),&mode_lane,kept.half,None,false,None,&mut guard)?;
            match outcome {
                LivePreviewEnd::Restored(restored)=>{
                    kept.repaint_restored(&card,restored.scene,restored.last,&mut guard)?;
                    let (revision,endpoint)=restored.rearm.ok_or("second restore lost its display endpoint")?;
                    kept.revision=revision;
                    kept.endpoint=Some(endpoint);
                },
                LivePreviewEnd::Adopted(mut next)=>{
                    let safe=(||->Result<bool,String>{
                        guard()?;
                        Ok(next.state.flips.verify_quiescent_topology()? &&
                            !next.state.fronts.iter().any(|front|
                                kept.slots.iter().any(|(_,ids)|ids.contains(front))))
                    })();
                    if !matches!(safe,Ok(true)) {
                        // This set was verified by preflight, but could still
                        // be the active one; do not remove it on an error.
                        std::mem::forget(next.draw);
                        return Err(format!("next kept presenter did not safely retire the previous fronts: {safe:?}").into());
                    }
                    kept.state.flips.revoke();
                    *kept=next;
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_SESSION_HANDOFF=true");
                },
                LivePreviewEnd::PreflightOnly|LivePreviewEnd::Withdrawn(_)=>
                    return Err("an unsupported kept-mode continuation was attempted".into()),
            }
        }
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KEEP_TEARDOWN_CRTCS=2");
        Ok(())
    });
    if let Err(error)=&work {
        eprintln!("MELANIA_NATIVE_MULTIHEAD_WORKER_FAILURE={error}");
    }
    // On a clean exit from the isolated preview session, return
    // both heads to the independently pinned console atomically.
    // The usual non-preview path retains its existing per-CRTC rollback.
    let atomic=!installed_withdrawal_attempted && withdrawn_session.is_none() && pinned_console.is_some() &&
        (work.is_ok() || adopted_session.is_some());
    let mut cleanup=None;
    let mut retain_owned_buffers=false;
    if atomic {
        let settled=(||->Result<(),Box<dyn Error>>{
            guard()?;
            let (current,owned)=match adopted_session.as_mut() {
                Some(kept)=>(&mut kept.state.flips,&kept.slots),
                None=>(&mut flips,&swapchains),
            };
            if !current.verify_quiescent_topology()? {
                return Err("cannot release owned front buffers with a pending CRTC flip".into());
            }
            pinned_console.as_ref().expect("checked console pin")
                .restore_owned_cohort(&card,owned,&mut guard)?;
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ATOMIC_CONSOLE_RESTORE_CRTCS=2");
            Ok(())
        })();
        if let Err(error)=settled {
            for entry in &mut rollback {entry.ownership_lost=true;}
            // The currently scanned GBM set is uncertain after an error.
            // Avoid implicit RMFB on drop; the process owns a bounded set.
            retain_owned_buffers=true;
            if let Some(kept)=adopted_session.take() {std::mem::forget(kept.draw);}
            cleanup=Some(error);
        } else {
            for entry in &mut rollback {entry.restored=true;}
        }
    }
    if installed_withdrawal_attempted {
        let settled=(||->Result<(),Box<dyn Error>>{
            if work.is_err() || !installed_withdrawal_published ||
                installed_withdrawal_uncertain.load(std::sync::atomic::Ordering::Acquire) {
                return Err("unpublished or uncertain installed withdrawal; retire unproven scanout ownership".into());
            }
            let receipt=installed_withdrawn.as_ref().ok_or("installed withdrawal lost cleanup receipt")?;
            guard()?;
            let (_,fronts)=flips.checked_current_fronts()?;
            let [(id,crtc,fb)]=fronts.as_slice() else {return Err("withdrawal cleanup has foreign CRTC".into());};
            if *id!=u32::from(receipt.survivor.connector) || *crtc!=u32::from(receipt.survivor.crtc) {
                return Err("withdrawal cleanup lost survivor route".into());
            }
            receipt.verify_survivor_front(&card,drm::control::from_u32(*fb)
                .ok_or("invalid survivor cleanup FB")?,&mut guard)?;
            let index=rollback.iter().position(|entry|entry.connector==receipt.survivor.connector)
                .ok_or("withdrawal survivor lacks original console owner")?;
            match installed_adopted_refresh.get(id) {
                Some(expected)=>rollback[index].restore_adopted_mode(*expected)?,
                None=>rollback[index].restore()?,
            };
            crate::native_atomic_output_test::verify_installed_removed_scanout(&card,receipt.removed,receipt.removed_owned)?;
            guard()?;
            for entry in &mut rollback {entry.restored=true;}
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_CONSOLE_SURVIVOR_RESTORED=true");
            Ok(())
        })();
        if let Err(error)=settled {
            for entry in &mut rollback {entry.ownership_lost=true;}
            retain_owned_buffers=true;
            cleanup=Some(error);
        }
    }
    flips.revoke();
    drop(flips);
    let withdrawn=withdrawn_session.is_some() || installed_withdrawal_attempted;
    if let Some(mut survivor)=withdrawn_session.take() {
        let settled=(||->Result<(),Box<dyn Error>>{
            guard()?;
            verify_departed_route(&card,survivor.removed)?;
            if !survivor.flips.verify_quiescent_topology()? {
                return Err("single-screen fixture cannot drop a pending scanout".into());
            }
            // The original owner of the surviving two-slot swapchain
            // restores only its own console. Never try to reattach the
            // vanished output or carry an earlier two-head proof forward.
            let index=rollback.iter().position(|entry|entry.connector==survivor.survivor.connector)
                .ok_or("survivor console lacks its original rollback owner")?;
            if rollback.len()!=2 || !rollback.iter().any(|entry|entry.connector==survivor.removed.connector) {
                return Err("survivor console cleanup lost the departed owner identity".into());
            }
            rollback[index].restore()?;
            verify_departed_route(&card,survivor.removed)?;
            guard()?;
            for entry in &mut rollback {entry.restored=true;}
            survivor.flips.revoke();
            Ok(())
        })();
        if let Err(error)=settled {
            for entry in &mut rollback {entry.ownership_lost=true;}
            retain_owned_buffers=true;
            cleanup=Some(error);
        }
    }
    if !atomic && !withdrawn {
        if (selected_refresh || installed_mixed_scale) && (refresh_attempted.load(std::sync::atomic::Ordering::Acquire) ||
            refresh_uncertain.load(std::sync::atomic::Ordering::Acquire) || resolution_uncertain.load(std::sync::atomic::Ordering::Acquire)) {
            // An unproved modeset/lease must not fall through to a legacy
            // write based on pre-preview output IDs.
            for entry in &mut rollback {entry.ownership_lost=true;}
            retain_owned_buffers=true;
            cleanup=Some("selected display left an uncertain scanout; lease must retire".into());
        }
        if let Err(error)=guard() {
            for entry in &mut rollback {entry.ownership_lost=true;}
            cleanup=Some(Box::<dyn Error>::from(error));
        }
        // Each legacy Restore checks master, framebuffer, mode, encoder
        // and position; never issue a restore on a foreign route.
        for entry in &mut rollback {
            if entry.ownership_lost {continue;}
            let restored=match installed_adopted_refresh.get(&u32::from(entry.connector)) {
                Some(expected)=>entry.restore_adopted_mode(*expected),
                None=>entry.restore(),
            };
            if let Err(error)=restored {
                if cleanup.is_none() {cleanup=Some(error);}
            }
        }
    }
    if cleanup.is_none() && !withdrawn {
        if let Some(pinned)=pinned_console {
            let settled=(||->Result<(),Box<dyn Error>>{
                guard()?;
                pinned.verify(&card)?;
                println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true");
                Ok(())
            })();
            cleanup=settled.err();
        }
    }
    if installed_reconnect_completed && work.is_ok() && cleanup.is_none() {
        if rollback.len()!=2 || rollback.iter().any(|entry|!entry.restored) ||
            installed_reconnect_uncertain.load(std::sync::atomic::Ordering::Acquire) {
            cleanup=Some("reconnected console cohort did not completely restore".into());
            retain_owned_buffers=true;
        } else {
            println!("MELANIA_NATIVE_INSTALLED_RECONNECT_CONSOLE_COHORT_RESTORED=true");
        }
    }
    if retain_owned_buffers {std::mem::forget(buffers);}
    if let Some(clock)=startup_clock {
        if cleanup.is_none() {
            println!("MELANIA_NATIVE_QEMU_STARTUP_CONSOLE_CLEANUP_MS={}",clock.elapsed().as_millis());
        }
    }
    match (work,cleanup) {
        (Ok(()),None)=>Ok(()),
        (Err(error),None)|(Ok(()),Some(error))=>Err(error),
        (Err(error),Some(cleanup))=>Err(format!("{error}; native multihead rollback: {cleanup}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_fresh_output_cohort_requires_exact_independent_receipts() {
        use crate::native_output_dispatch::MultiOutputFlipReceipt;
        let receipt=|id:u32,generation:u64|MultiOutputFlipReceipt{
            connector:drm::control::from_u32(id).unwrap(),
            crtc:drm::control::from_u32(id+100).unwrap(),
            framebuffer:drm::control::from_u32(id+200).unwrap(),
            generation,vblank:0,
        };
        let single=[(5,105,205)];
        let pair=[(5,105,205),(8,108,208)];
        let triple=[(5,105,205),(8,108,208),(12,112,212)];
        let a=receipt(5,9);let b=receipt(8,9);let c=receipt(12,9);
        assert!(verify_fresh_installed_output_receipts(9,&single,&[a]).is_ok());
        assert!(verify_fresh_installed_output_receipts(9,&pair,&[b,a]).is_ok());
        assert!(verify_fresh_installed_output_receipts(9,&triple,&[c,a,b]).is_ok());
        assert!(verify_fresh_installed_output_receipts(0,&single,&[a]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&pair,&[a]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&pair,&[a,a]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&pair,&[a,c]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&pair,&[a,receipt(8,8)]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&[(5,105,205),(8,105,208)],&[a,b]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&[(5,105,205),(8,108,205)],&[a,b]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&[(5,105,205),(5,108,208)],&[a,b]).is_err());
        assert!(verify_fresh_installed_output_receipts(9,&[],&[]).is_err());
    }

    #[test]
    fn installed_scanout_uses_actual_route_count_and_rejects_fixture_controls() {
        use std::{ffi::OsStr,os::unix::ffi::OsStrExt};
        use crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS;
        let installed=ActiveScanoutProfile::InstalledSeat;
        let guest=ActiveScanoutProfile::DisposableQemu;
        assert!(guest.check_route_count(2).is_ok());
        assert!(guest.check_route_count(1).is_err());
        assert!(guest.check_route_count(3).is_err());
        for n in 1..=MAX_ACTIVE_DRM_OUTPUTS {
            assert!(installed.check_route_count(n).is_ok());
        }
        assert!(installed.check_route_count(0).is_err());
        assert!(installed.check_route_count(MAX_ACTIVE_DRM_OUTPUTS+1).is_err());
        assert!(guest.max_buffer_bytes()<installed.max_buffer_bytes());
        assert!(installed_renderer_environment_isolated(
            ["HOME","XDG_RUNTIME_DIR","DBUS_SESSION_BUS_ADDRESS"].map(OsStr::new)));
        for bad in [b"DISPLAY".as_slice(),b"WAYLAND_DISPLAY",b"MELANIA_NATIVE_XDG_SHM_MULTIHEAD",
                    b"MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS",b"MELANIA_NATIVE_UNKNOWN_\xff"] {
            assert!(!installed_renderer_environment_isolated([OsStr::from_bytes(bad)]));
        }
    }

    #[test]
    fn preview_texture_reuse_is_per_pixel_allocation_not_head_or_geometry() {
        use crate::owned_shm::{AlphaType,OwnedClientPixels};
        use crate::retained_gpu_layout::GpuRect;
        let pixels=|bytes|OwnedClientPixels{width:3,height:2,alpha:AlphaType::Opaque,data:vec![bytes;24]};
        let rect=GpuRect{x:0,y:0,width:3,height:2};
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,rect,pixels(3)).unwrap();
        scene.upsert(2,rect,pixels(7)).unwrap();
        let mut cache=PreviewTextureCache::empty();
        let load=|window:&RecoverableLogicalWindow|Ok::<u8,&str>(window.pixels().data[0]);
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads{textures:2,bytes:48}));
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads::default()));
        scene.move_to(1,100,100).unwrap();
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads::default()));
        scene.upsert(2,rect,pixels(9)).unwrap();
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads{textures:1,bytes:24}));
        assert_eq!(cache.texture(1),Some(&3));
        assert_eq!(cache.texture(2),Some(&9));
        let next=scene.clone();
        assert_eq!(cache.synchronize(&next,load),Ok(PreviewUploads::default()));
        assert!(scene.remove(1));
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads::default()));
        assert!(cache.texture(1).is_none());
    }

    #[test]
    fn installed_texture_spares_are_bounded_and_transactional() {
        use crate::owned_shm::{AlphaType,OwnedClientPixels};
        use crate::retained_gpu_layout::GpuRect;
        let pixels=|bytes|OwnedClientPixels{width:3,height:2,alpha:AlphaType::Opaque,data:vec![bytes;24]};
        let rect=GpuRect{x:0,y:0,width:3,height:2};
        let mut scene=RecoverableLogicalScene::default();
        let mut cache=PreviewTextureCache::empty();
        let allocations=std::cell::Cell::new(0u32);
        let load=|window:&RecoverableLogicalWindow,spare:Option<(u32,u8)>|{
            let id=spare.map(|(id,_)|id).unwrap_or_else(||{
                let next=allocations.get()+1;allocations.set(next);next
            });
            Ok::<_,&str>((id,window.pixels().data[0]))
        };
        for frame in 1..=16 {
            scene.upsert(1,rect,pixels(frame)).unwrap();
            assert_eq!(cache.synchronize_reusing(&scene,load),Ok(PreviewUploads{textures:1,bytes:24}));
            assert_eq!(cache.texture(1),Some(&(if frame%2==1 {1}else{2},frame)));
            assert!(cache.spares.len()<=1);
        }
        assert_eq!(allocations.get(),2);
        // A failed mutation of a spare cannot replace the active owner.
        let baseline=scene.clone();
        scene.upsert(1,rect,pixels(17)).unwrap();
        assert_eq!(cache.synchronize_reusing(&scene,|_,spare|{
            assert_eq!(spare,Some((1,15)));Err("upload failure")
        }),Err("upload failure"));
        assert_eq!(cache.texture(1),Some(&(2,16)));
        assert!(cache.spares.is_empty());
        assert_eq!(cache.synchronize_reusing(&baseline,load),Ok(PreviewUploads::default()));
        cache.synchronize_reusing(&scene,load).unwrap();
        assert_eq!(allocations.get(),3);
        scene.set_visible(1,false).unwrap();
        cache.synchronize_reusing(&scene,load).unwrap();
        assert!(cache.texture(1).is_none());
        assert!(cache.spares.is_empty());
    }

    #[test]
    fn installed_texture_spare_never_crosses_shape_or_alpha() {
        use crate::owned_shm::{AlphaType,OwnedClientPixels};
        use crate::retained_gpu_layout::GpuRect;
        let rect=GpuRect{x:0,y:0,width:3,height:2};
        let mut scene=RecoverableLogicalScene::default();
        let mut cache=PreviewTextureCache::empty();
        let pixels=|bytes,alpha|OwnedClientPixels{width:3,height:2,alpha,data:vec![bytes;24]};
        let load=|w:&RecoverableLogicalWindow,spare:Option<u8>|{
            assert!(spare.is_none());
            Ok::<_,&str>(w.pixels().data[0])
        };
        for b in 1..=2 {
            scene.upsert(1,rect,pixels(b,AlphaType::Opaque)).unwrap();
            cache.synchronize_reusing(&scene,load).unwrap();
        }
        assert_eq!(cache.spares.len(),1);
        scene.upsert(1,rect,pixels(3,AlphaType::Premultiplied)).unwrap();
        cache.synchronize_reusing(&scene,load).unwrap();
        assert_eq!(cache.texture(1),Some(&3));
        assert!(cache.spares.is_empty());
        cache.clear();
        assert!(cache.entries.is_empty() && cache.spares.is_empty());
    }

    #[test]
    fn hidden_shm_releases_texture_then_reveals_latest_owned_pixels() {
        use crate::owned_shm::{AlphaType,OwnedClientPixels};
        use crate::retained_gpu_layout::GpuRect;
        use std::rc::Rc;
        let pixels=|bytes|OwnedClientPixels{width:3,height:2,alpha:AlphaType::Opaque,data:vec![bytes;24]};
        let rect=GpuRect{x:0,y:0,width:3,height:2};
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,rect,pixels(3)).unwrap();
        scene.upsert(2,rect,pixels(7)).unwrap();
        let mut cache=PreviewTextureCache::empty();
        let load=|window:&RecoverableLogicalWindow|Ok::<_,&str>(Rc::new(window.pixels().data[0]));
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads{textures:2,bytes:48}));
        let removed=Rc::downgrade(cache.texture(1).unwrap());
        let surviving=Rc::downgrade(cache.texture(2).unwrap());
        scene.set_visible(1,false).unwrap();
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads::default()));
        assert!(removed.upgrade().is_none());
        assert_eq!(scene.used_bytes(),48);
        assert!(cache.texture(1).is_none());
        scene.upsert(1,rect,pixels(9)).unwrap();
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads::default()));
        assert_eq!(scene.get(1).unwrap().pixels().data[0],9);
        assert!(cache.texture(1).is_none());
        scene.set_visible(1,true).unwrap();
        assert_eq!(cache.synchronize(&scene,load),Ok(PreviewUploads{textures:1,bytes:24}));
        assert_eq!(**cache.texture(1).unwrap(),9);
        assert!(Rc::ptr_eq(cache.texture(2).unwrap(),&surviving.upgrade().unwrap()));
    }

    #[test]
    fn a_failed_preview_import_does_not_change_any_retained_texture_owner() {
        use crate::owned_shm::{AlphaType,OwnedClientPixels};
        use crate::retained_gpu_layout::GpuRect;
        let pixels=|bytes|OwnedClientPixels{width:2,height:2,alpha:AlphaType::Opaque,data:vec![bytes;16]};
        let rect=GpuRect{x:0,y:0,width:2,height:2};
        let mut baseline=RecoverableLogicalScene::default();
        baseline.upsert(1,rect,pixels(1)).unwrap();
        baseline.upsert(2,rect,pixels(2)).unwrap();
        let mut cache=PreviewTextureCache::empty();
        let load=|window:&RecoverableLogicalWindow|Ok::<u8,&str>(window.pixels().data[0]);
        cache.synchronize(&baseline,load).unwrap();
        let mut proposed=baseline.clone();
        proposed.upsert(1,rect,pixels(3)).unwrap();
        proposed.upsert(2,rect,pixels(4)).unwrap();
        let failed=|window:&RecoverableLogicalWindow| if window.id==2 {Err("import failure")}else{load(window)};
        assert_eq!(cache.synchronize(&proposed,failed),Err("import failure"));
        assert_eq!(cache.texture(1),Some(&1));
        assert_eq!(cache.texture(2),Some(&2));
        assert_eq!(cache.synchronize(&baseline,load),Ok(PreviewUploads::default()));
        assert_eq!(cache.synchronize(&proposed,load),Ok(PreviewUploads{textures:2,bytes:32}));
    }

    #[test]
    fn preview_shm_distinguishes_confirmed_logical_size_from_hidpi_raster() {
        use crate::{output_scale::OutputScale120,retained_gpu_layout::GpuRect};
        let rect=GpuRect{x:1310,y:44,width:361,height:223};
        let left=ScaledOutput{id:36,logical_x:0,logical_y:0,
            physical_width:1280,physical_height:800,scale:OutputScale120::new(120).unwrap()};
        let right=ScaledOutput{id:43,logical_x:1280,scale:OutputScale120::new(180).unwrap(),..left};
        assert_eq!(verify_preview_geometry((361,223),None,rect,left),Ok(()));
        assert_eq!(verify_preview_geometry((361,223),Some(rect),rect,left),Ok(()));
        assert_eq!(verify_preview_geometry((542,335),Some(rect),rect,right),Ok(()));
        assert!(verify_preview_geometry((542,335),None,rect,right).is_err());
        assert!(verify_preview_geometry((361,223),Some(rect),rect,right).is_err());
        assert!(verify_preview_geometry((541,334),Some(rect),rect,right).is_err());
        assert!(verify_preview_geometry((542,335),Some(GpuRect{x:rect.x-1,..rect}),rect,right).is_err());
        assert!(verify_preview_geometry((542,335),Some(GpuRect{width:360,..rect}),rect,right).is_err());
        let invalid=GpuRect{width:0,..rect};
        assert!(verify_preview_geometry((0,223),Some(invalid),invalid,left).is_err());
    }

    #[test]
    fn multihead_direct_wire_rejects_stale_or_non_direct_tickets() {
        let header=|epoch:u64,sequence:u64,generation:u64| {
            let mut p=[0u8;32];
            p[..4].copy_from_slice(b"MLG1");
            p[4..12].copy_from_slice(&epoch.to_le_bytes());
            p[12..20].copy_from_slice(&sequence.to_le_bytes());
            p[20..28].copy_from_slice(&generation.to_le_bytes());
            p
        };
        let one=frame_identity(&header(2,1,7),None).unwrap();
        assert!(frame_identity(&header(2,2,7),Some(one)).is_ok());
        assert!(frame_identity(&header(2,1,7),Some(one)).is_err());
        assert!(frame_identity(&header(3,2,8),Some(one)).is_err());
        assert!(frame_identity(&header(2,2,0),Some(one)).is_err());
        let mut cpu=header(2,2,8);
        cpu[0..4].copy_from_slice(b"MLF1");
        assert!(frame_identity(&cpu,Some(one)).is_err());
        cpu[0..4].copy_from_slice(b"MLG1");
        cpu[28]=1;
        assert!(frame_identity(&cpu,Some(one)).is_err());
    }
}
