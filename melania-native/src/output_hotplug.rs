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
