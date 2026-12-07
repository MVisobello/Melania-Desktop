//! Atomic monitor-topology updates. A failed refresh leaves prior routing
//! intact, avoiding half-applied hotplug configurations.
use crate::output_layout::{OutputLayout,DisplayRect,LayoutError};
use std::collections::BTreeSet;

#[derive(Debug,Default)]
pub struct OutputTopology {
    layout:OutputLayout,
    epoch:u64,
}
impl OutputTopology {
    pub fn epoch(&self)->u64 {self.epoch}
    pub fn layout(&self)->&OutputLayout {&self.layout}
    /// Apply a completed asynchronous connector scan only if the layout
    /// has not changed since the probe began. A late hotplug/udev worker
    /// must not resurrect an unplugged output or restore obsolete routing.
    /// A rejected scan leaves both epoch and current layout untouched.
    /// The caller still needs real libseat/DRM ownership and re-probing.
    pub fn replace_all_if_epoch(
        &mut self, expected_epoch:u64, proposed:&[DisplayRect]
    )->Result<bool,LayoutError>{
        if self.epoch!=expected_epoch {return Err(LayoutError::StaleRevision);}
        self.replace_all(proposed)
    }
    /// Empty list represents unplugged displays; duplicate connector IDs,
    /// overlap or invalid geometry reject the ENTIRE proposed topology.
    pub fn replace_all(&mut self,proposed:&[DisplayRect])->Result<bool,LayoutError>{
        let mut fresh=OutputLayout::default();
        let mut ids=BTreeSet::new();
        for output in proposed {
            if !ids.insert(output.id) {return Err(LayoutError::InvalidOutput);}
            fresh.set(*output)?;
        }
        let mut before=self.layout.outputs().to_vec();
        let mut after=fresh.outputs().to_vec();
        before.sort_by_key(|d|d.id);
        after.sort_by_key(|d|d.id);
        if before==after {return Ok(false);}
        self.layout=fresh;
        self.epoch=self.epoch.wrapping_add(1);
        Ok(true)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn d(id:u32,x:i32)->DisplayRect {DisplayRect{id,x,y:0,width:400,height:300}}
    #[test]
    fn bad_hotplug_never_partially_changes_active_routing() {
        let mut t=OutputTopology::default();
        assert_eq!(t.replace_all(&[d(1,0),d(2,400)]),Ok(true));
        let old=t.epoch();
        assert_eq!(t.replace_all(&[d(1,0),d(2,300)]),
                   Err(LayoutError::OverlappingOutputs));
        assert_eq!(t.epoch(),old);
        assert_eq!(t.layout().route(450.0,0.0),Some((2,50.0,0.0)));
        assert_eq!(t.replace_all(&[d(1,0),d(1,400)]),Err(LayoutError::InvalidOutput));
        assert_eq!(t.epoch(),old);
    }
    #[test]
    fn stale_hotplug_probe_cannot_restore_a_disconnected_output() {
        let mut t=OutputTopology::default();
        let first=t.epoch();
        assert_eq!(t.replace_all_if_epoch(first,&[d(1,0),d(2,400)]),Ok(true));
        let before_unplug=t.epoch();
        assert_eq!(t.replace_all_if_epoch(before_unplug,&[]),Ok(true));
        let after_unplug=t.epoch();
        assert_eq!(t.replace_all_if_epoch(before_unplug,&[d(1,0),d(2,400)]),
                   Err(LayoutError::StaleRevision));
        assert_eq!(t.epoch(),after_unplug);
        assert!(t.layout().outputs().is_empty());
        assert_eq!(t.replace_all_if_epoch(after_unplug,&[]),Ok(false));
        assert_eq!(t.epoch(),after_unplug);
    }
    #[test]
    fn reordered_identical_displays_do_not_invalidate_frames() {
        let mut t=OutputTopology::default();
        t.replace_all(&[d(1,0),d(2,400)]).unwrap();
        let old=t.epoch();
        assert_eq!(t.replace_all(&[d(2,400),d(1,0)]),Ok(false));
        assert_eq!(t.epoch(),old);
        assert_eq!(t.replace_all(&[]),Ok(true));
        assert!(t.layout().outputs().is_empty());
    }
}

/// A retained toplevel's logical extent. Its identity is compositor-owned,
/// not an output ID. Never derive these coordinates from DRM FB offsets.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct RecoveringWindow {
    pub id:u64,
    pub x:i32,
    pub y:i32,
    pub width:u32,
    pub height:u32,
}

/// Parking means no output is drawable. Preserve the existing geometry
/// and role for a later re-probe rather than inventing a fallback screen.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum WindowRecovery {
    Retain(RecoveringWindow),
    Relocate { window:RecoveringWindow, output:u32 },
    Park(RecoveringWindow),
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum PlacementRecoveryError {
    Topology(LayoutError),
    StaleScene,
    InvalidWindow,
    TooManyWindows,
    InvalidScanoutProof,
    UnverifiedScanout,
}

/// Prepared whole-layout transition. It can be inspected without changing
/// the current routing. The renderer must independently acquire/verify its
/// KMS routes before publishing this plan; this is logical placement only.
#[derive(Debug)]
pub struct PlacementRecoveryPlan {
    topology_epoch:u64,
    scene_generation:u64,
    outputs:Vec<DisplayRect>,
    placements:Vec<WindowRecovery>,
}

impl PlacementRecoveryPlan {
    pub fn placements(&self)->&[WindowRecovery] {&self.placements}
}

impl OutputTopology {
    /// Stage window recovery against the whole proposed layout. Use logical
    /// rectangles (already accounting for each connector's fractional
    /// scale). Deliberately leave usable spanning windows where they are.
    pub fn stage_placement_recovery(
        &self,observed_topology:u64,scene_generation:u64,
        outputs:&[DisplayRect],windows:&[RecoveringWindow],
    )->Result<PlacementRecoveryPlan,PlacementRecoveryError> {
        use PlacementRecoveryError as Error;
        if self.epoch!=observed_topology {
            return Err(Error::Topology(LayoutError::StaleRevision));
        }
        let mut next=OutputLayout::default();
        next.reconfigure(outputs.iter().copied()).map_err(Error::Topology)?;
        if windows.len()>crate::window_placement::MAX_PLACED_WINDOWS as usize {
            return Err(Error::TooManyWindows);
        }
        let mut seen=BTreeSet::new();
        let mut placements=Vec::with_capacity(windows.len());
        for &window in windows {
            if window.id==0 || !seen.insert(window.id) ||
               !(DisplayRect{id:1,x:window.x,y:window.y,width:window.width,height:window.height}).valid() {
                return Err(Error::InvalidWindow);
            }
            placements.push(place_after_output_change(next.outputs(),window));
        }
        Ok(PlacementRecoveryPlan{topology_epoch:observed_topology,scene_generation,
            outputs:next.outputs().to_vec(),placements})
    }

    /// Reject changes made by newer hotplug events or by an application
    /// moving/resizing while rendering was staged. The caller publishes
    /// the returned window placements in the same compositor turn as
    /// this route change. No DRM/seat activation is inferred here.
    pub fn apply_placement_recovery(
        &mut self,plan:PlacementRecoveryPlan,live_scene_generation:u64,
    )->Result<Vec<WindowRecovery>,PlacementRecoveryError> {
        if live_scene_generation!=plan.scene_generation {
            return Err(PlacementRecoveryError::StaleScene);
        }
        self.replace_all_if_epoch(plan.topology_epoch,&plan.outputs)
            .map_err(PlacementRecoveryError::Topology)?;
        Ok(plan.placements)
    }
}

fn place_after_output_change(outputs:&[DisplayRect],window:RecoveringWindow)->WindowRecovery {
    let x=i64::from(window.x);
    let y=i64::from(window.y);
    let w=i64::from(window.width);
    let h=i64::from(window.height);
    let width_needed=w.min(48);
    let height_needed=h.min(32);
    let has_usable_grip=outputs.iter().any(|d|{
        let dx=i64::from(d.x);
        let dy=i64::from(d.y);
        let need_w=width_needed.min(i64::from(d.width));
        let need_h=height_needed.min(i64::from(d.height));
        // A visible bottom sliver alone does not let the user move the
        // window. Check a bounded top strip, not the framebuffer extent.
        let overlap_w=(x+w).min(dx+i64::from(d.width))-x.max(dx);
        let overlap_h=(y+height_needed).min(dy+i64::from(d.height))-y.max(dy);
        overlap_w>=need_w && overlap_h>=need_h
    });
    if has_usable_grip {return WindowRecovery::Retain(window);}
    // Measure against the window center in doubled logical coordinates.
    // Wide integer arithmetic is important for sparse/negative layouts.
    let cx=2*x+w;
    let cy=2*y+h;
    let Some(target)=outputs.iter().min_by_key(|d|{
        let dx=i64::from(d.x)*2;
        let dy=i64::from(d.y)*2;
        let near_x=cx.clamp(dx,dx+2*i64::from(d.width));
        let near_y=cy.clamp(dy,dy+2*i64::from(d.height));
        let ex=i128::from(cx-near_x);
        let ey=i128::from(cy-near_y);
        (ex*ex+ey*ey,d.id)
    }) else {return WindowRecovery::Park(window);};
    let axis=|old:i64,origin:i32,extent:u32,window_extent:i64| {
        let start=i64::from(origin);
        let end=(start+i64::from(extent)-window_extent)
            .max(start).min(i64::from(i32::MAX)-window_extent);
        old.clamp(start.min(end),end) as i32
    };
    WindowRecovery::Relocate {window:RecoveringWindow {
        x:axis(x,target.x,target.width,w),y:axis(y,target.y,target.height,h),..window
    },output:target.id}
}

#[cfg(test)]
mod placement_tests {
    use super::*;
    fn screen(id:u32,x:i32,y:i32,width:u32,height:u32)->DisplayRect {
        DisplayRect{id,x,y,width,height}
    }
    fn window(id:u64,x:i32,y:i32,width:u32,height:u32)->RecoveringWindow {
        RecoveringWindow{id,x,y,width,height}
    }
    #[test]
    fn unplug_moves_only_unreachable_windows_without_resizing_or_reordering() {
        let left=screen(7,-960,0,960,640);
        let right=screen(9,0,0,1280,800);
        let first=window(11,-740,120,360,240);
        let spanning=window(12,-100,130,320,250);
        let second=window(13,290,300,460,260);
        let mut t=OutputTopology::default();
        t.replace_all(&[left,right]).unwrap();
        let old=t.epoch();
        let plan=t.stage_placement_recovery(old,20,&[right],&[first,spanning,second]).unwrap();
        assert_eq!(t.layout().outputs().len(),2);
        let result=t.apply_placement_recovery(plan,20).unwrap();
        assert_eq!(result,vec![
            WindowRecovery::Relocate{window:window(11,0,120,360,240),output:9},
            WindowRecovery::Retain(spanning),WindowRecovery::Retain(second),
        ]);
        assert_eq!(t.layout().outputs(),&[right]);
    }
    #[test]
    fn when_last_output_disappears_park_without_losing_geometry() {
        let display=screen(1,0,0,700,400);
        let w=window(1,30,40,400,300);
        let mut t=OutputTopology::default();
        t.replace_all(&[display]).unwrap();
        let plan=t.stage_placement_recovery(t.epoch(),1,&[],&[w]).unwrap();
        assert_eq!(t.apply_placement_recovery(plan,1).unwrap(),vec![WindowRecovery::Park(w)]);
        assert!(t.layout().outputs().is_empty());
        let next=screen(2,-1200,0,800,400);
        let plan=t.stage_placement_recovery(t.epoch(),2,&[next],&[w]).unwrap();
        assert_eq!(t.apply_placement_recovery(plan,2).unwrap(),vec![
            WindowRecovery::Relocate{window:window(1,-800,40,400,300),output:2},
        ]);
    }
    #[test]
    fn reject_a_stale_scene_or_monitor_scan_without_changing_live_routing() {
        let a=screen(1,0,0,640,480);
        let b=screen(2,640,0,960,640);
        let mut t=OutputTopology::default();
        t.replace_all(&[a,b]).unwrap();
        let before=t.epoch();
        let plan=t.stage_placement_recovery(before,10,&[a],&[]).unwrap();
        assert_eq!(t.apply_placement_recovery(plan,11),Err(PlacementRecoveryError::StaleScene));
        assert_eq!(t.epoch(),before);
        let obsolete=t.stage_placement_recovery(before,10,&[a],&[]).unwrap();
        t.replace_all(&[b]).unwrap();
        assert_eq!(t.apply_placement_recovery(obsolete,10),
            Err(PlacementRecoveryError::Topology(LayoutError::StaleRevision)));
        assert_eq!(t.layout().outputs(),&[b]);
    }
    #[test]
    fn an_extreme_sparse_layout_preserves_extent_and_rejects_duplicate_roles() {
        let left=screen(5,i32::MIN,0,160,100);
        let right=screen(7,i32::MAX-1000,0,100,100);
        let w=window(5,i32::MAX-12000,-1000,10000,800);
        let t=OutputTopology::default();
        let plan=t.stage_placement_recovery(0,0,&[left,right],&[w]).unwrap();
        assert_eq!(plan.placements(),&[WindowRecovery::Relocate {
            window:window(5,i32::MAX-10000,0,10000,800),output:7,
        }]);
        assert!(matches!(t.stage_placement_recovery(0,0,&[left,right],&[w,w]),
            Err(PlacementRecoveryError::InvalidWindow)));
    }
}

/// A retained scene staged without changing the live route or any source
/// pixels. The caller first renders `candidate()` on authorized outputs
/// and verifies the actual display receipts before calling `publish`.
pub struct RetainedPlacementRecovery {
    placement:PlacementRecoveryPlan,
    original:crate::retained_gpu_layout::RecoverableLogicalScene,
    candidate:crate::retained_gpu_layout::RecoverableLogicalScene,
}

impl RetainedPlacementRecovery {
    pub fn stage(
        topology:&OutputTopology,scene_generation:u64,outputs:&[DisplayRect],
        live:&crate::retained_gpu_layout::RecoverableLogicalScene,
    )->Result<Self,PlacementRecoveryError> {
        use PlacementRecoveryError as Error;
        let windows=live.windows().iter().map(|w|Ok(RecoveringWindow{
            id:w.id,x:w.rect.x,y:w.rect.y,
            width:u32::try_from(w.rect.width).map_err(|_|Error::InvalidWindow)?,
            height:u32::try_from(w.rect.height).map_err(|_|Error::InvalidWindow)?,
        })).collect::<Result<Vec<_>,Error>>()?;
        let placement=topology.stage_placement_recovery(topology.epoch(),scene_generation,outputs,&windows)?;
        let mut candidate=live.clone();
        for change in placement.placements() {
            if let WindowRecovery::Relocate{window,..}=change {
                candidate.move_to(window.id,window.x,window.y).map_err(|_|Error::InvalidWindow)?;
            }
        }
        Ok(Self{placement,original:live.clone(),candidate})
    }

    pub fn candidate(&self)->&crate::retained_gpu_layout::RecoverableLogicalScene { &self.candidate }

    /// Bind one candidate to the buffers actually sampled before being
    /// submitted. Require a real receipt from every surviving head, and
    /// include any still-active withdrawn head that was explicitly blanked.
    pub(crate) fn require_scanout(
        self,epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
        generation:u64,fronts:impl IntoIterator<Item=(u32,drm::control::crtc::Handle,drm::control::framebuffer::Handle)>,
    )->Result<RetainedPlacementAwaitingScanout,PlacementRecoveryError> {
        use PlacementRecoveryError as Error;
        if self.placement.scene_generation.checked_add(1)!=Some(generation) ||
            self.placement.outputs.is_empty() {
            return Err(Error::InvalidScanoutProof);
        }
        let mut pending=std::collections::BTreeMap::new();
        let mut buffers=std::collections::BTreeSet::new();
        let mut crtcs=std::collections::BTreeSet::new();
        for (connector,crtc,fb) in fronts {
            if connector==0 || pending.len()>=crate::output_layout::MAX_LAYOUT_OUTPUTS ||
                !buffers.insert(u32::from(fb)) || !crtcs.insert(u32::from(crtc)) ||
                pending.insert(connector,(crtc,fb)).is_some() {
                return Err(Error::InvalidScanoutProof);
            }
        }
        if self.placement.outputs.iter().any(|head|!pending.contains_key(&head.id)) {
            return Err(Error::InvalidScanoutProof);
        }
        Ok(RetainedPlacementAwaitingScanout{plan:self,epoch,generation,pending})
    }

    /// The verified receipt gate is the only production caller of this
    /// atomic logical-state update. It does not own the hardware itself.
    fn publish(
        self,topology:&mut OutputTopology,scene_generation:u64,
        live:&mut crate::retained_gpu_layout::RecoverableLogicalScene,
    )->Result<Vec<WindowRecovery>,PlacementRecoveryError> {
        if live.windows().len()!=self.original.windows().len() ||
            !live.windows().iter().zip(self.original.windows()).all(|(now,old)|
                now.id==old.id && now.rect==old.rect && now.visible==old.visible &&
                std::ptr::eq(now.pixels(),old.pixels())) {
            return Err(PlacementRecoveryError::StaleScene);
        }
        let changes=topology.apply_placement_recovery(self.placement,scene_generation)?;
        *live=self.candidate;
        Ok(changes)
    }
}

/// A scene may not publish on an old lease, wrong framebuffer, or only
/// a subset of its owned outputs. The dispatcher that produces these
/// receipts has already verified the full kernel route and CRTC timing.
pub(crate) struct RetainedPlacementAwaitingScanout {
    plan:RetainedPlacementRecovery,
    epoch:crate::native_output_dispatch::MultiOutputScanoutEpoch,
    generation:u64,
    pending:std::collections::BTreeMap<u32,(drm::control::crtc::Handle,drm::control::framebuffer::Handle)>,
}

impl RetainedPlacementAwaitingScanout {
    pub(crate) fn ready(&self)->bool {self.pending.is_empty()}

    pub(crate) fn observe(
        &mut self,active:Option<crate::native_output_dispatch::MultiOutputScanoutEpoch>,
        receipt:&crate::native_output_dispatch::MultiOutputFlipReceipt,
    )->Result<(),PlacementRecoveryError> {
        let connector=u32::from(receipt.connector);
        if active!=Some(self.epoch) || receipt.generation!=self.generation ||
            self.pending.get(&connector)!=Some(&(receipt.crtc,receipt.framebuffer)) {
            return Err(PlacementRecoveryError::InvalidScanoutProof);
        }
        self.pending.remove(&connector);
        Ok(())
    }

    pub(crate) fn publish(
        self,active:Option<crate::native_output_dispatch::MultiOutputScanoutEpoch>,
        topology:&mut OutputTopology,scene_generation:u64,
        live:&mut crate::retained_gpu_layout::RecoverableLogicalScene,
    )->Result<Vec<WindowRecovery>,PlacementRecoveryError> {
        if active!=Some(self.epoch) || !self.ready() {
            return Err(PlacementRecoveryError::UnverifiedScanout);
        }
        self.plan.publish(topology,scene_generation,live)
    }
}

#[cfg(test)]
mod retained_placement_tests {
    use super::*;
    use crate::{owned_shm::{OwnedClientPixels,AlphaType},
        retained_gpu_layout::{GpuRect,RecoverableLogicalScene}};
    fn output(id:u32,x:i32)->DisplayRect{DisplayRect{id,x,y:0,width:400,height:300}}
    fn backing(pixel:u8)->OwnedClientPixels {
        OwnedClientPixels{width:120,height:80,alpha:AlphaType::Opaque,data:vec![pixel;120*80*4]}
    }
    fn fixtures()->(OutputTopology,RecoverableLogicalScene,GpuRect) {
        let mut topology=OutputTopology::default();
        topology.replace_all(&[output(1,-400),output(2,0)]).unwrap();
        let mut scene=RecoverableLogicalScene::default();
        let old=GpuRect{x:120,y:20,width:120,height:80};
        scene.upsert(1,old,backing(4)).unwrap();
        scene.upsert(2,GpuRect{x:-300,..old},backing(6)).unwrap();
        scene.set_visible(2,false).unwrap();
        (topology,scene,old)
    }
    #[test]
    fn retained_hotplug_scene_requires_exact_fresh_generation_and_all_owned_fronts() {
        use crate::native_output_dispatch::{MultiOutputFlipReceipt,MultiOutputScanoutEpoch};
        let (mut topology,mut scene,old)=fixtures();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let stale=MultiOutputScanoutEpoch::allocate().unwrap();
        let fb=|id|drm::control::from_u32(id).unwrap();
        let crtc=|id|drm::control::from_u32(id).unwrap();
        let make=|topology:&OutputTopology,scene:&RecoverableLogicalScene|
            RetainedPlacementRecovery::stage(topology,16,&[output(1,-400)],scene).unwrap();
        assert!(make(&topology,&scene).require_scanout(epoch,17,[(2,crtc(12),fb(52))]).is_err());
        assert!(make(&topology,&scene).require_scanout(epoch,17,[(1,crtc(11),fb(51)),(2,crtc(12),fb(51))]).is_err());
        assert!(make(&topology,&scene).require_scanout(epoch,17,[(1,crtc(11),fb(51)),(2,crtc(11),fb(52))]).is_err());
        assert!(make(&topology,&scene).require_scanout(epoch,16,[(1,crtc(11),fb(51))]).is_err());
        let receipt=|connector,generation,buffer|MultiOutputFlipReceipt {
            connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(connector+10).unwrap(),
            framebuffer:fb(buffer),generation,vblank:1,
        };
        let mut awaited=make(&topology,&scene).require_scanout(epoch,17,[(1,crtc(11),fb(51)),(2,crtc(12),fb(52))]).unwrap();
        assert!(awaited.observe(Some(stale),&receipt(1,17,51)).is_err());
        assert!(awaited.observe(Some(epoch),&receipt(1,16,51)).is_err());
        assert!(awaited.observe(Some(epoch),&receipt(1,17,99)).is_err());
        assert!(awaited.observe(Some(epoch),&MultiOutputFlipReceipt{crtc:crtc(12),..receipt(1,17,51)}).is_err());
        awaited.observe(Some(epoch),&receipt(1,17,51)).unwrap();
        assert!(awaited.observe(Some(epoch),&receipt(1,17,51)).is_err());
        assert!(!awaited.ready());
        assert_eq!(awaited.publish(Some(epoch),&mut topology,16,&mut scene),
            Err(PlacementRecoveryError::UnverifiedScanout));
        assert_eq!(scene.get(1).unwrap().rect,old);
        let mut awaited=make(&topology,&scene).require_scanout(epoch,17,[(1,crtc(11),fb(51)),(2,crtc(12),fb(52))]).unwrap();
        awaited.observe(Some(epoch),&receipt(2,17,52)).unwrap();
        awaited.observe(Some(epoch),&receipt(1,17,51)).unwrap();
        assert_eq!(awaited.publish(None,&mut topology,16,&mut scene),
            Err(PlacementRecoveryError::UnverifiedScanout));
        assert_eq!(scene.get(1).unwrap().rect,old);
        let mut awaited=make(&topology,&scene).require_scanout(epoch,17,[(1,crtc(11),fb(51)),(2,crtc(12),fb(52))]).unwrap();
        awaited.observe(Some(epoch),&receipt(2,17,52)).unwrap();
        awaited.observe(Some(epoch),&receipt(1,17,51)).unwrap();
        assert!(awaited.publish(Some(epoch),&mut topology,16,&mut scene).is_ok());
        assert_eq!(scene.get(1).unwrap().rect,GpuRect{x:-120,..old});
    }

    #[test]
    fn retained_window_move_keeps_pixel_ownership_visibility_and_order() {
        let (mut topology,mut scene,old)=fixtures();
        let plan=RetainedPlacementRecovery::stage(&topology,16,&[output(1,-400)],&scene).unwrap();
        assert_eq!(scene.get(1).unwrap().rect,old);
        assert!(std::ptr::eq(plan.candidate().get(1).unwrap().pixels(),scene.get(1).unwrap().pixels()));
        let changes=plan.publish(&mut topology,16,&mut scene).unwrap();
        assert!(matches!(changes[0],WindowRecovery::Relocate{output:1,..}));
        assert_eq!(scene.get(1).unwrap().rect,GpuRect{x:-120,..old});
        assert!(!scene.get(2).unwrap().visible);
        assert_eq!(scene.windows().iter().map(|w|w.id).collect::<Vec<_>>(),vec![1,2]);
        assert_eq!(topology.layout().outputs(),&[output(1,-400)]);
    }
    #[test]
    fn newer_backing_for_same_geometry_prevents_replaying_stale_pixels() {
        let (mut topology,mut scene,old)=fixtures();
        let prior=topology.epoch();
        let plan=RetainedPlacementRecovery::stage(&topology,16,&[output(1,-400)],&scene).unwrap();
        scene.upsert(1,old,backing(7)).unwrap();
        assert_eq!(plan.publish(&mut topology,16,&mut scene),Err(PlacementRecoveryError::StaleScene));
        assert_eq!(scene.get(1).unwrap().pixels().data[0],7);
        assert_eq!(topology.epoch(),prior);
    }
}
