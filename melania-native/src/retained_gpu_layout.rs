//! Retained GPU scene geometry, separate from the underlying GPU texture.
//! Coordinates are physical pixels within a validated KMS viewport.
//! Slot IDs come from the Wayland registry, not the client.
use std::collections::{BTreeMap,BTreeSet};
use crate::window_placement::{retained_gpu_position, MAX_PLACED_WINDOWS};
use crate::window_interaction::{ResizeDirection,WindowRect};

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct GpuRect { pub x:i32, pub y:i32, pub width:i32, pub height:i32 }

const DECORATION_MARGIN:i32=6;

#[derive(Debug,Clone,Copy,PartialEq,Eq)]
pub struct GpuViewport { width:i32,height:i32 }
impl Default for GpuViewport {
    fn default()->Self {Self{width:1280,height:800}}
}
impl GpuViewport {
    pub fn new(width:i32,height:i32)->Result<Self,&'static str> {
        if !(108..=16384).contains(&width) || !(84..=16384).contains(&height) {
            return Err("unsupported retained GPU viewport size");
        }
        Ok(Self{width,height})
    }
    /// Workspace and input are in desktop coordinates; the DRM mode stays
    /// in physical pixels. A single projected head must already be reanchored
    /// to the desktop origin before a retained-scene transaction can use it.
    pub fn for_single_origin_projection(
        projection:crate::output_scale::ScanoutProjection,connector:u32,
    )->Result<Self,&'static str> {
        let desktop=projection.desktop_head();
        if connector==0 || desktop.id!=connector || (desktop.logical_x,desktop.logical_y)!=(0,0) {
            return Err("single-output desktop is foreign or not at the origin");
        }
        let rect=desktop.logical_rect().ok_or("invalid single-output desktop viewport")?;
        Self::new(i32::try_from(rect.width).map_err(|_|"invalid projection width")?,
            i32::try_from(rect.height).map_err(|_|"invalid projection height")?)
    }
    /// Bounding workspace for the verified installed horizontal desktop.
    /// Its bounding box is not a new output: placement and input must
    /// separately consult each real logical rectangle. Do not truncate a
    /// tall primary head just because a neighboring head has higher DPI.
    pub fn for_installed_horizontal_heads(
        heads:&[crate::output_layout::DisplayRect],
    )->Result<Self,&'static str> {
        if heads.len()!=2 {return Err("installed horizontal desktop requires two heads");}
        Self::for_verified_installed_horizontal_cohort(heads)
    }

    /// Recompute bounds from the independently read, complete actual
    /// output cohort. This geometry helper accepts a single panel and
    /// multiple physical heads without assuming the QEMU pair. It admits
    /// geometry only, not a DRM lease, physical session or input authority.
    /// The existing two-head display/lock/wake gates stay unchanged.
    pub fn for_verified_installed_horizontal_cohort(
        heads:&[crate::output_layout::DisplayRect],
    )->Result<Self,&'static str> {
        use crate::output_layout::MAX_LAYOUT_OUTPUTS;
        if !(1..=MAX_LAYOUT_OUTPUTS).contains(&heads.len()) {
            return Err("unsupported installed output cohort");
        }
        let mut ordered=heads.to_vec();
        ordered.sort_unstable_by_key(|head|head.x);
        let mut seen=BTreeSet::new();
        let mut right=0i64;
        let mut height=0u32;
        for head in ordered {
            if !head.valid() || !seen.insert(head.id) || head.y!=0 ||
                i64::from(head.x)!=right {
                return Err("invalid installed horizontal desktop topology");
            }
            right=right.checked_add(i64::from(head.width)).ok_or("desktop width overflow")?;
            height=height.max(head.height);
        }
        let width=i32::try_from(right).map_err(|_|"desktop width overflow")?;
        let height=i32::try_from(height).map_err(|_|"desktop height overflow")?;
        Self::new(width,height)
    }
    pub fn size(self)->(i32,i32) {(self.width,self.height)}
    pub fn clamp_pointer(self,x:f64,y:f64)->(f64,f64) {
        (x.clamp(0.0,f64::from(self.width-1)),y.clamp(0.0,f64::from(self.height-1)))
    }
    fn holds_entire_rect(self,rect:GpuRect)->bool {
        rect.x>=0 && rect.y>=0 && rect.width>0 && rect.height>0 &&
            rect.x.checked_add(rect.width).is_some_and(|x|x<=self.width) &&
            rect.y.checked_add(rect.height).is_some_and(|y|y<=self.height)
    }
    fn fit(self,x:i32,y:i32,width:i32,height:i32)->Option<GpuRect> {
        let inset=DECORATION_MARGIN;
        if !(1..=self.width-2*inset).contains(&width) ||
            !(1..=self.height-2*inset).contains(&height) {return None;}
        Some(GpuRect{x:x.clamp(inset,self.width-inset-width),
            y:y.clamp(inset,self.height-inset-height),width,height})
    }
    fn stage_mode_rect(self, rect:GpuRect,
        from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,
    )->Result<GpuRect,&'static str> {
        let width=u32::try_from(rect.width).map_err(|_|"invalid retained width")?;
        let height=u32::try_from(rect.height).map_err(|_|"invalid retained height")?;
        let assignment=from.surface_output_assignment(rect.x,rect.y,width,height,None);
        let (id,_)=assignment.preferred.ok_or("original window has no mode-preview anchor")?;
        let old=from.logical().get(id).ok_or("lost original window output")?;
        let destination=to.logical().get(id).ok_or("lost window output in mode proposal")?;
        let translated=|origin:i32,new:i32,old:i32|->Result<i32,&'static str>{
            i32::try_from(i64::from(origin)+i64::from(new)-i64::from(old))
                .map_err(|_|"window origin overflow in candidate desktop")
        };
        let (mut x,mut y)=(translated(rect.x,destination.x,old.x)?,
            translated(rect.y,destination.y,old.y)?);
        if assignment.entered.len()==1 {
            // Keep a formerly single-head window wholly on that head
            // if its buffer fits without being resized by the compositor.
            let a=DECORATION_MARGIN;
            let min_x=destination.x+a;
            let min_y=destination.y+a;
            let right=(destination.x+destination.width as i32).min(self.width);
            let bottom=(destination.y+destination.height as i32).min(self.height);
            let max_x=right-a-rect.width;
            let max_y=bottom-a-rect.height;
            if min_x<=max_x {x=x.clamp(min_x,max_x);}
            if min_y<=max_y {y=y.clamp(min_y,max_y);}
        }
        let placed=self.fit(x,y,rect.width,rect.height)
            .ok_or("candidate output modes cannot fit all retained windows")?;
        let remaining=to.surface_output_assignment(placed.x,placed.y,width,height,Some(id));
        if !remaining.entered.contains(&id) {return Err("candidate loses the window's anchored output");}
        Ok(placed)
    }
    /// Map an unchanged existing application extent into a surviving
    /// normalized viewport. Preserve oversized client pixels with an
    /// accessible top/left edge instead of inventing a resize.
    fn stage_withdrawal_rect(self,rect:GpuRect,
        from:&crate::output_scale::ScaledDesktopLayout,visible:bool,
    )->Result<GpuRect,&'static str>{
        let w=u32::try_from(rect.width).map_err(|_|"invalid original withdrawal window width")?;
        let h=u32::try_from(rect.height).map_err(|_|"invalid original withdrawal window height")?;
        let assignment=from.surface_output_assignment(rect.x,rect.y,w,h,None);
        let anchor=assignment.preferred.and_then(|(id,_)|from.logical().get(id));
        if visible && anchor.is_none() {return Err("withdrawal lost a visible original application anchor");}
        let (x,y)=anchor.map(|head|{
            (i32::try_from(i64::from(rect.x)-i64::from(head.x)).unwrap_or(0),
             i32::try_from(i64::from(rect.y)-i64::from(head.y)).unwrap_or(0))
        }).unwrap_or((DECORATION_MARGIN,DECORATION_MARGIN));
        let margin=DECORATION_MARGIN;
        let axis=|pos:i32,size:i32,extent:i32|->Result<i32,&'static str>{
            if size<=0 || extent<=0 {return Err("invalid surviving window geometry");}
            let max=extent.checked_sub(size).and_then(|n|n.checked_sub(margin))
                .ok_or("withdrawal window extent overflow")?;
            Ok(if max<margin {margin.min(extent-1).max(0)}else{pos.clamp(margin,max)})
        };
        Ok(GpuRect{x:axis(x,rect.width,self.width)?,y:axis(y,rect.height,self.height)?,..rect})
    }

    fn managed_target(self,zone:Option<crate::snap_layout::SnapZone>)->Option<GpuRect> {
        let inset=DECORATION_MARGIN;
        let work=WindowRect{x:inset,y:inset,width:self.width-2*inset,height:self.height-2*inset};
        let rect=match zone {
            Some(zone)=>crate::snap_layout::snap_rect(zone,work,self.width,self.height)?,
            None=>work,
        };
        self.fit(rect.x,rect.y,rect.width,rect.height)
    }
}

/// Append the original known returning head on the right of the
/// normalized survivor. Use the retained pre-withdrawal raw projection
/// for orientation/scale; its former origin is not an output identity.
pub fn stage_installed_reconnect_layout(
    current:&crate::output_scale::ScaledDesktopLayout,
    returning:crate::output_scale::ScanoutProjection,
)->Result<(crate::output_scale::ScaledDesktopLayout,GpuViewport),&'static str> {
    use crate::output_scale::{ScanoutProjection,ScaledOutput};
    let [survivor]=current.projections() else {return Err("reconnect requires exactly one original survivor");};
    if survivor.native_head().id==returning.native_head().id {
        return Err("reconnect returning output aliases survivor");
    }
    let old=GpuViewport::for_single_origin_projection(*survivor,survivor.native_head().id)?;
    let next_head=ScanoutProjection::new(ScaledOutput{logical_x:old.width,logical_y:0,..returning.native_head()},
        returning.orientation()).ok_or("reconnect invalid retained returning projection")?;
    let mut next=current.clone();
    next.reconfigure_projected(vec![*survivor,next_head]).map_err(|_|"reconnect invalid two-head layout")?;
    let viewport=GpuViewport::for_installed_horizontal_heads(next.logical().outputs())?;
    Ok((next,viewport))
}

fn verify_installed_reconnect_layout(
    from:&crate::output_scale::ScaledDesktopLayout,
    to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
)->Result<(u32,GpuViewport),&'static str> {
    let [survivor]=from.projections() else {return Err("reconnect lost one-head baseline");};
    let id=survivor.native_head().id;
    let original=GpuViewport::for_single_origin_projection(*survivor,id)?;
    let returning=to.projections().iter().find(|projection|projection.native_head().id!=id)
        .ok_or("reconnect omitted new projection")?;
    let (expected,expected_viewport)=stage_installed_reconnect_layout(from,*returning)?;
    if to.projections()!=expected.projections() || to.logical().revision()!=expected.logical().revision() ||
        viewport!=expected_viewport {
        return Err("reconnect changed original surviving geometry or revision");
    }
    Ok((id,original))
}

/// Layout used by the existing unrotated live mode transaction.
pub(crate) fn stage_horizontal_mode_layout(
    current:&crate::output_scale::ScaledDesktopLayout,
    modes:&[(u32,crate::outputs::ExactModeKey)],
)->Result<(crate::output_scale::ScaledDesktopLayout,GpuViewport),&'static str> {
    use crate::native_mode_preview::OutputOrientation::Normal;
    let requests=modes.iter().map(|&(id,mode)|(id,mode,Normal)).collect::<Vec<_>>();
    let (_,desktop,viewport)=stage_horizontal_oriented_mode_layout(current,&requests)?;
    Ok((desktop,viewport))
}

type ProjectedMode=(u32,crate::outputs::ExactModeKey,crate::output_scale::ScanoutProjection);

/// The translated case only stages bounded diagnostic geometry. It
/// grants no DRM authority and does not activate a live fixture.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum HorizontalPreviewAnchor { Origin, Translated64 }

/// Stage a two-head desktop in upright logical coordinates independently
/// of each connector's actual scanout coordinates. Hand the raw timing
/// label and its projection back together; transposed desktop dimensions
/// must never be treated as DRM timing or framebuffer dimensions.
/// This is a geometry plan only. The caller must pin complete kernel
/// timings and check atomic TEST_ONLY and readback before publishing.
pub(crate) fn stage_horizontal_oriented_mode_layout(
    current:&crate::output_scale::ScaledDesktopLayout,
    modes:&[(u32,crate::outputs::ExactModeKey,crate::native_mode_preview::OutputOrientation)],
)->Result<(Vec<ProjectedMode>,crate::output_scale::ScaledDesktopLayout,GpuViewport),&'static str> {
    stage_horizontal_oriented_mode_layout_anchored(current,modes,HorizontalPreviewAnchor::Origin)
}

pub(crate) fn stage_horizontal_oriented_mode_layout_anchored(
    current:&crate::output_scale::ScaledDesktopLayout,
    modes:&[(u32,crate::outputs::ExactModeKey,crate::native_mode_preview::OutputOrientation)],
    anchor:HorizontalPreviewAnchor,
)->Result<(Vec<ProjectedMode>,crate::output_scale::ScaledDesktopLayout,GpuViewport),&'static str> {
    use crate::output_scale::{ScaledDesktopLayout,ScanoutProjection};
    use crate::native_mode_preview::OutputOrientation::{Normal,Degrees180};
    let mut previous=current.outputs().to_vec();
    if previous.len()!=2 || modes.len()!=previous.len() {return Err("mode plan requires both active heads");}
    previous.sort_unstable_by_key(|head|(head.logical_x,head.id));
    let origin=match anchor {
        HorizontalPreviewAnchor::Origin=>0,
        HorizontalPreviewAnchor::Translated64=>{
            let left=previous[0];
            let right=previous[1];
            let exact=|id,width,height,refresh,right:bool| modes.iter().any(|(connector,key,orientation)|
                (*connector,key.width,key.height,key.refresh_millihz)==(id,width,height,refresh) &&
                    (*orientation==Normal || (right && *orientation==Degrees180)));
            if (left.logical_x,left.logical_y,left.physical_width,left.physical_height,left.scale.numerator())
                    !=(64,0,1280,800,120) ||
                (right.logical_x,right.logical_y,right.physical_width,right.physical_height,right.scale.numerator())
                    !=(1344,0,1024,768,120) ||
                !exact(left.id,1280,800,74994,false) || !exact(right.id,1024,768,60004,true) ||
                current.projections().iter().any(|mapping|
                    mapping.orientation()!=Normal &&
                    (mapping.native_head().id!=right.id || mapping.orientation()!=Degrees180)) {
                return Err("translated preview must retain the exact two-head timing and layout");
            }
            64
        },
    };
    let mut old_edge=origin;
    let mut new_edge=origin;
    let mut height=i32::MAX;
    let mut mappings=Vec::with_capacity(previous.len());
    for mut head in previous {
        let old=head.logical_rect().ok_or("invalid original logical output")?;
        if (old.x,old.y)!=(old_edge,0) {return Err("mode plan requires contiguous horizontal heads");}
        old_edge=old_edge.checked_add(i32::try_from(old.width).map_err(|_|"old width overflow")?)
            .ok_or("old desktop width overflow")?;
        let mut requested=modes.iter().filter(|(id,_,_)|*id==head.id);
        let &(_,mode,orientation)=requested.next().ok_or("missing requested connector mode")?;
        if requested.next().is_some() || mode.refresh_millihz==0 {
            return Err("unavailable or ambiguous requested connector mode");
        }
        // The current layout can already be rotated. Reload dimensions
        // from the exact raw mode instead of rotating the old desktop
        // extent a second time.
        head.physical_width=u32::from(mode.width);
        head.physical_height=u32::from(mode.height);
        head.logical_x=new_edge;
        let mapping=ScanoutProjection::new(head,orientation)
            .ok_or("invalid output scanout projection in mode plan")?;
        let upright=mapping.desktop_head();
        let rect=upright.logical_rect().ok_or("invalid candidate logical output")?;
        new_edge=new_edge.checked_add(i32::try_from(rect.width).map_err(|_|"new width overflow")?)
            .ok_or("new desktop width overflow")?;
        height=height.min(i32::try_from(rect.height).map_err(|_|"new height overflow")?);
        mappings.push((head.id,mode,mapping));
    }
    let mut candidate=ScaledDesktopLayout::default();
    candidate.reconfigure_projected(mappings.iter().map(|(_,_,mapping)|*mapping).collect())
        .map_err(|_|"candidate output layout is invalid")?;
    Ok((mappings,candidate,GpuViewport::new(new_edge,height)?))
}

/// Prospective boot and software-half-turn trial for the fixed 100% QEMU
/// pre-detach fixture. Pure geometry only: the worker must separately prove
/// disposable QEMU/DMI, dedicated tty1, live DRM master and exact Virtual-1/2
/// connector/full KMS modes before passing those original connector IDs.
/// The translated probe may use these projections for its isolated Revert roundtrip.
/// This planner does not publish outputs, change KMS modes, or authorize detach.
pub(crate) struct QemuShiftedPreDetachLayouts {
    pub boot:crate::output_scale::ScaledDesktopLayout,
    pub trial:crate::output_scale::ScaledDesktopLayout,
    pub viewport:GpuViewport,
}

pub(crate) fn stage_qemu_shifted_pre_detach_layouts(
    acquired:&crate::output_scale::ScaledDesktopLayout,
    virtual_pair:[u32;2],
    exact_modes:[(u32,crate::outputs::ExactModeKey);2],
)->Result<QemuShiftedPreDetachLayouts,&'static str> {
    use crate::native_mode_preview::OutputOrientation::{Degrees180,Normal};
    use crate::output_scale::{ScaledDesktopLayout,ScanoutProjection,ScaledOutput};
    use crate::outputs::ExactModeKey;
    let [left,right]=virtual_pair;
    if left==0 || right==0 || left==right || acquired.projections().len()!=2 {
        return Err("translated boot requires the exact original Virtual-1/2 pair");
    }
    let stock=|id,x,w,h,hz|->Result<(ScaledOutput,ExactModeKey),&'static str>{
        let p=acquired.projections().iter().find(|p|p.native_head().id==id)
            .ok_or("translated boot connector is not active")?;
        let head=p.native_head();
        if p.orientation()!=Normal ||
            (head.logical_x,head.logical_y,head.physical_width,head.physical_height,head.scale.numerator())
                !=(x,0,u32::from(w),u32::from(h),120) {
            return Err("translated boot is not the fixed stock unrotated output geometry");
        }
        let mut keys=exact_modes.iter().filter(|(connector,_)|*connector==id);
        let mode=ExactModeKey{width:w,height:h,refresh_millihz:hz};
        if keys.next()!=Some(&(id,mode)) || keys.next().is_some() {
            return Err("translated boot no longer has the exact physical mode");
        }
        Ok((head,mode))
    };
    let (a,mode_a)=stock(left,0,1280,800,74994)?;
    let (b,mode_b)=stock(right,1280,1024,768,60004)?;
    let project=|head,logical_x|ScanoutProjection::new(ScaledOutput{logical_x,..head},Normal)
        .ok_or("invalid translated initial projection");
    let mut translated=ScaledDesktopLayout::default();
    translated.reconfigure_projected(vec![project(a,64)?,project(b,1344)?])
        .map_err(|_|"invalid translated boot layout")?;
    let (_,boot,viewport)=stage_horizontal_oriented_mode_layout_anchored(
        &translated,&[(left,mode_a,Normal),(right,mode_b,Normal)],HorizontalPreviewAnchor::Translated64)?;
    let (_,trial,trial_viewport)=stage_horizontal_oriented_mode_layout_anchored(
        &boot,&[(left,mode_a,Normal),(right,mode_b,Degrees180)],HorizontalPreviewAnchor::Translated64)?;
    if boot.projections()!=translated.projections() || viewport.size()!=(2368,768) || viewport!=trial_viewport {
        return Err("translated trial must retain the exact verified boot geometry and viewport");
    }
    Ok(QemuShiftedPreDetachLayouts{boot,trial,viewport})
}

#[test]
fn translated_pre_detach_prospect_preserves_stock_timing_and_only_turns_named_right() {
    use crate::{native_mode_preview::OutputOrientation::{Degrees180,Normal},
        output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,ScanoutProjection},
        outputs::ExactModeKey};
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let right=ScaledOutput{id:43,logical_x:1280,physical_width:1024,physical_height:768,..left};
    let modes=[(36,ExactModeKey{width:1280,height:800,refresh_millihz:74994}),
        (43,ExactModeKey{width:1024,height:768,refresh_millihz:60004})];
    let mut stock=ScaledDesktopLayout::default();
    stock.reconfigure_projected(vec![ScanoutProjection::new(left,Normal).unwrap(),
        ScanoutProjection::new(right,Normal).unwrap()]).unwrap();
    let plan=stage_qemu_shifted_pre_detach_layouts(&stock,[36,43],modes).unwrap();
    assert_eq!(plan.viewport.size(),(2368,768));
    assert_eq!(stock.projections()[0].native_head(),left);
    assert_eq!(stock.projections()[1].native_head(),right);
    let boot=&plan.boot.projections();
    let trial=&plan.trial.projections();
    assert_eq!(boot[0].native_head(),ScaledOutput{logical_x:64,..left});
    assert_eq!(boot[1].native_head(),ScaledOutput{logical_x:1344,..right});
    assert_eq!(trial[0],boot[0]);
    assert_eq!(trial[1].native_head(),boot[1].native_head());
    assert_eq!(trial[1].orientation(),Degrees180);
    let (_,restored,viewport)=stage_horizontal_oriented_mode_layout_anchored(&plan.trial,
        &[(36,modes[0].1,Normal),(43,modes[1].1,Normal)],HorizontalPreviewAnchor::Translated64).unwrap();
    assert_eq!(restored.projections(),*boot);
    assert_eq!(viewport,plan.viewport);
    assert!(stage_qemu_shifted_pre_detach_layouts(&stock,[43,36],modes).is_err());
    assert!(stage_qemu_shifted_pre_detach_layouts(&stock,[36,44],modes).is_err());
    assert!(stage_qemu_shifted_pre_detach_layouts(&stock,[36,43],[modes[0],modes[0]]).is_err());
    assert!(stage_qemu_shifted_pre_detach_layouts(&stock,[36,43],
        [modes[0],(43,ExactModeKey{refresh_millihz:60000,..modes[1].1})]).is_err());
    let mut foreign=ScaledDesktopLayout::default();
    for other in [ScanoutProjection::new(ScaledOutput{logical_x:1281,..right},Normal).unwrap(),
        ScanoutProjection::new(ScaledOutput{scale:OutputScale120::new(180).unwrap(),..right},Normal).unwrap(),
        ScanoutProjection::new(right,Degrees180).unwrap()] {
        foreign.reconfigure_projected(vec![ScanoutProjection::new(left,Normal).unwrap(),other]).unwrap();
        assert!(stage_qemu_shifted_pre_detach_layouts(&foreign,[36,43],modes).is_err());
    }
}

impl GpuRect {
    fn contains(self,x:f64,y:f64)->bool {
        x>=f64::from(self.x) && y>=f64::from(self.y) &&
        x<f64::from(self.x+self.width) && y<f64::from(self.y+self.height)
    }
}
/// The isolated GPU output reserves six pixels for window decorations.
/// Use the same snap policy as the software compositor; never ask clients
/// to allocate a buffer larger than the retained GPU scene permits.
pub fn gpu_managed_target(zone:Option<crate::snap_layout::SnapZone>)->Option<GpuRect> {
    GpuViewport::default().managed_target(zone)
}

#[derive(Debug,Default,Clone,PartialEq,Eq)]
pub struct RetainedGpuLayout {
    viewport:GpuViewport,
    rects:BTreeMap<u64,GpuRect>,
    hidden:BTreeSet<u64>,
    // Bottom to top. Buffer replacement never changes this order.
    stack:Vec<u64>,
}
impl RetainedGpuLayout {
    pub fn with_viewport(viewport:GpuViewport)->Self {Self{viewport,..Self::default()}}
    pub fn viewport(&self)->GpuViewport {self.viewport}

    pub fn managed_target(&self,zone:Option<crate::snap_layout::SnapZone>)->Option<GpuRect> {
        self.viewport.managed_target(zone)
    }

    /// Build a separate layout for a candidate KMS viewport. Origins can
    /// move, but no retained buffer is resized, cropped, or substituted.
    /// If one live (including hidden) buffer cannot fit, the candidate
    /// fails without mutating the active layout or its exact rollback copy.
    pub fn stage_viewport(&self,viewport:GpuViewport)->Result<Self,&'static str> {
        let mut candidate=self.clone();
        candidate.viewport=viewport;
        for rect in candidate.rects.values_mut() {
            *rect=viewport.fit(rect.x,rect.y,rect.width,rect.height)
                .ok_or("candidate GPU viewport cannot fit all retained buffers")?;
        }
        Ok(candidate)
    }

    /// Stage geometry for both monitor modes without changing live
    /// stacking, visibility, window size or retained buffer ownership.
    pub fn stage_mode_viewport(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
    )->Result<Self,&'static str> {
        let mut next=self.clone();
        next.viewport=viewport;
        for rect in next.rects.values_mut() {
            *rect=viewport.stage_mode_rect(*rect,from,to)?;
        }
        Ok(next)
    }

    /// Independently stage the bridge's original app-only layout for a
    /// normalized surviving monitor. The renderer separately retains
    /// latest pixel Arcs and layer targets; no app role is added or
    /// removed here and no client geometry is inferred from a KMS event.
    pub fn stage_installed_withdrawal(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,removed:u32,
    )->Result<Self,&'static str>{
        let [survivor]=to.logical().outputs() else {return Err("withdrawal requires a sole actual surviving output");};
        if from.logical().outputs().len()!=2 || from.logical().get(removed).is_none() ||
            survivor.id==removed || from.logical().get(survivor.id).is_none() ||
            (survivor.x,survivor.y)!=(0,0) ||
            GpuViewport::new(i32::try_from(survivor.width).map_err(|_|"survivor width overflow")?,
                i32::try_from(survivor.height).map_err(|_|"survivor height overflow")?)?!=viewport {
            return Err("withdrawal bridge geometry lost exact surviving cohort");
        }
        let mut next=self.clone();
        next.viewport=viewport;
        for (slot,rect) in &mut next.rects {
            *rect=viewport.stage_withdrawal_rect(*rect,from,!self.hidden.contains(slot))?;
        }
        Ok(next)
    }

    /// A returned display expands the workspace. Do not silently move
    /// already relocated original applications back; the user may have
    /// arranged them while the monitor was disconnected. Oversized
    /// hidden or visible windows remain exact same logical geometry.
    pub fn stage_installed_reconnect(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
    )->Result<Self,&'static str> {
        let (survivor,original)=verify_installed_reconnect_layout(from,to,viewport)?;
        if self.viewport!=original {return Err("reconnect app layout lost original single-head viewport");}
        for (slot,rect) in &self.rects {
            let w=u32::try_from(rect.width).map_err(|_|"reconnect invalid application width")?;
            let h=u32::try_from(rect.height).map_err(|_|"reconnect invalid application height")?;
            if !self.hidden.contains(slot) && !from.surface_output_assignment(rect.x,rect.y,w,h,Some(survivor)).entered.contains(&survivor) {
                return Err("reconnect original visible app had no surviving anchor");
            }
        }
        let mut next=self.clone();
        next.viewport=viewport;
        Ok(next)
    }

    /// Reuse exact original slot identities after a KMS-proved removal.
    /// No new/reordered role, visibility change or client resize is part
    /// of this bounded transition. The verified pixels may legitimately
    /// reach the edge of the sole surviving viewport.
    pub fn stage_qemu_single_output(
        &self,viewport:GpuViewport,rects:&[(u64,GpuRect)],
    )->Result<Self,&'static str> {
        if rects.len()!=2 || self.rects.len()!=rects.len() || !self.hidden.is_empty() {
            return Err("single-output recovery requires the exact two visible original roles");
        }
        let mut next=self.clone();
        next.viewport=viewport;
        for ((old_id,old),(id,new)) in self.bottom_to_top().zip(rects) {
            if old_id!=*id || (old.width,old.height)!=(new.width,new.height) ||
                !viewport.holds_entire_rect(*new) {
                return Err("single-output recovery changed a role, order, extent or viewport");
            }
            next.rects.insert(*id,*new);
        }
        Ok(next)
    }

    pub fn update_buffer(&mut self,slot:u64,width:i32,height:i32)->Result<GpuRect,&'static str> {
        if !(1..=MAX_PLACED_WINDOWS).contains(&slot) {return Err("invalid GPU surface slot");}
        let prior=self.rects.get(&slot).copied();
        let (x,y)=prior.map(|r|(r.x,r.y)).or_else(||retained_gpu_position(slot))
            .ok_or("missing GPU initial placement")?;
        let rect=self.viewport.fit(x,y,width,height).or_else(||
            prior.filter(|old|(old.width,old.height)==(width,height) &&
                old.x>=0 && old.y>=0 && old.x<self.viewport.width && old.y<self.viewport.height))
            .ok_or("invalid GPU buffer geometry")?;
        if prior.is_none() {
            // Preserve the established stable slot ordering for newly
            // mapped clients, without changing the order of existing ones.
            self.stack.push(slot);
        }
        self.rects.insert(slot,rect);
        Ok(rect)
    }
    /// Initial placement on one or two confirmed SHM heads. Alternate
    /// new roles west to east with two heads; keep committed placement
    /// for later resizes and drags.
    pub fn place_multihead_buffer(&mut self,slot:u64,width:i32,height:i32,
        outputs:&[crate::output_scale::ScaledOutput])->Result<GpuRect,&'static str> {
        self.place_multihead_buffer_on(slot,width,height,outputs,None)
    }

    /// The caller may pin a confirmed launch output. Role identity is never
    /// changed to influence placement; the existing fit checks still apply.
    pub fn place_multihead_buffer_on(&mut self,slot:u64,width:i32,height:i32,
        outputs:&[crate::output_scale::ScaledOutput],preferred:Option<u32>)->Result<GpuRect,&'static str> {
        if let Some(old)=self.geometry(slot) {
            if outputs.len()==1 && (old.width,old.height)==(width,height) &&
                self.viewport.holds_entire_rect(old) {
                return Ok(old);
            }
            return self.update_buffer(slot,width,height);
        }
        if slot==0 {return Err("invalid SHM placement slot");}
        let (first,second)=match outputs {
            [single]=>(single,None),
            [a,b] if (a.logical_x,a.id)<=(b.logical_x,b.id)=>(a,Some(b)),
            [a,b]=>(b,Some(a)),
            _=>return Err("invalid SHM placement inventory"),
        };
        let chosen=match preferred {
            Some(id) if first.id==id=>first,
            Some(id)=>second.filter(|head|head.id==id).ok_or("preferred SHM output is not active")?,
            None if slot%2==0=>second.unwrap_or(first),
            None=>first,
        };
        let head=chosen.logical_rect().ok_or("invalid SHM placement head")?;
        let (x,y)=retained_gpu_position(slot).ok_or("unallocated SHM placement role")?;
        // A shorter adjacent head can bound the acquired desktop viewport
        // below this connector's mode. Place against their intersection,
        // never clamp the client buffer extent or move it to another head.
        let bounds=|origin:i32,extent:u32,viewport:i32,window:i32|
            ->Result<(i32,i32),&'static str> {
            let span=i32::try_from(extent).map_err(|_|"invalid SHM head extent")?;
            let end=origin.checked_add(span).ok_or("SHM output extent overflow")?.min(viewport);
            let low=origin.max(0).checked_add(DECORATION_MARGIN).ok_or("SHM origin overflow")?;
            let high=end.checked_sub(DECORATION_MARGIN).and_then(|edge|edge.checked_sub(window))
                .ok_or("SHM window extent overflow")?;
            if window<=0 || low>high {return Err("new XDG window does not fit its target SHM viewport");}
            Ok((low,high))
        };
        let placement_bounds=(||{
            Ok::<_,&'static str>((
                bounds(head.x,head.width,self.viewport.width,width)?,
                bounds(head.y,head.height,self.viewport.height,height)?,
            ))
        })();
        let ((left,right),(top,bottom))=placement_bounds.map_err(|error|{
            // A failed ordinary placement is as important to diagnose as
            // a pinned launch output. Log geometry only, not client data.
            let marker=if preferred.is_some() {"MELANIA_NATIVE_PREFERRED_SHM_PLACEMENT_REJECTED"}else{"MELANIA_NATIVE_SHM_PLACEMENT_REJECTED"};
            eprintln!("{marker} slot={slot} connector={} buffer={width}x{height} head={},{}:{}x{} viewport={}x{} reason={error}",
                chosen.id,head.x,head.y,head.width,head.height,
                self.viewport.width,self.viewport.height);
            error
        })?;
        let x=head.x.checked_add(x).ok_or("SHM output x overflow")?.clamp(left,right);
        let y=head.y.checked_add(y).ok_or("SHM output y overflow")?.clamp(top,bottom);
        let expected=GpuRect{x,y,width,height};
        if self.viewport.fit(x,y,width,height)!=Some(expected) {
            return Err("initial SHM window exceeds the acquired desktop viewport");
        }
        self.update_buffer(slot,width,height)?;
        self.move_to(slot,x,y)?;
        Ok(expected)
    }
    pub fn geometry(&self,slot:u64)->Option<GpuRect> {self.rects.get(&slot).copied()}
    pub fn move_to(&mut self,slot:u64,x:i32,y:i32)->Result<bool,&'static str> {
        let old=self.geometry(slot).ok_or("unknown GPU surface")?;
        let next=self.viewport.fit(x,y,old.width,old.height).ok_or("invalid GPU move")?;
        if old==next {return Ok(false);}
        self.rects.insert(slot,next);
        Ok(true)
    }
    /// Clamp only the edge being dragged, reserving the existing six-pixel
    /// decoration margin. Opposite edges must remain anchored on all eight
    /// XDG directions. This is a preview, not a published GPU geometry.
    pub fn resize_target(&self,slot:u64,requested:WindowRect,direction:ResizeDirection)
        ->Option<GpuRect> {
        if self.is_visible(slot)!=Some(true) {return None;}
        let old=self.geometry(slot)?;
        let right_edge=self.viewport.width-DECORATION_MARGIN;
        let bottom_edge=self.viewport.height-DECORATION_MARGIN;
        let (mut left,mut top)=(old.x,old.y);
        let (mut right,mut bottom)=(old.x+old.width,old.y+old.height);
        if direction.left() {
            if right-96<6 {return None;}
            left=requested.x.clamp(6,right-96);
        } else if direction.right() {
            if left+96>right_edge {return None;}
            right=requested.x.checked_add(requested.width)?.clamp(left+96,right_edge);
        }
        if direction.top() {
            if bottom-72<6 {return None;}
            top=requested.y.clamp(6,bottom-72);
        } else if direction.bottom() {
            if top+72>bottom_edge {return None;}
            bottom=requested.y.checked_add(requested.height)?.clamp(top+72,bottom_edge);
        }
        let next=GpuRect{x:left,y:top,width:right-left,height:bottom-top};
        (next!=old && self.viewport.fit(next.x,next.y,next.width,next.height)==Some(next))
            .then_some(next)
    }

    /// Commit the configured origin and size together. A wrong-sized buffer,
    /// hidden/missing role or off-screen geometry never alters the scene.
    /// Both Smithay and the retained GLES presenter use the same rule.
    pub fn commit_resize(&mut self,slot:u64,target:GpuRect,width:i32,height:i32)
        ->Result<(),&'static str> {
        if self.is_visible(slot)!=Some(true) || (target.width,target.height)!=(width,height) ||
            width<96 || height<72 || self.viewport.fit(target.x,target.y,width,height)!=Some(target) {
            return Err("invalid configured GPU resize");
        }
        self.rects.insert(slot,target);
        Ok(())
    }

    pub fn raise(&mut self,slot:u64)->Result<bool,&'static str> {
        if self.is_visible(slot)!=Some(true) {return Err("cannot raise hidden or unknown GPU surface");}
        let index=self.stack.iter().position(|id|*id==slot).ok_or("unknown GPU surface")?;
        if index+1==self.stack.len() {return Ok(false);}
        self.stack.remove(index);
        self.stack.push(slot);
        Ok(true)
    }
    pub fn is_visible(&self,slot:u64)->Option<bool> {
        self.rects.contains_key(&slot).then(||!self.hidden.contains(&slot))
    }
    pub fn set_visible(&mut self,slot:u64,visible:bool)->Result<bool,&'static str> {
        if !self.rects.contains_key(&slot) {return Err("unknown GPU surface");}
        Ok(if visible {self.hidden.remove(&slot)} else {self.hidden.insert(slot)})
    }
    pub fn hit_test(&self,x:f64,y:f64)->Option<u64> {
        if !x.is_finite() || !y.is_finite() {return None;}
        self.stack.iter().rev().copied().find(|slot|!self.hidden.contains(slot) && self.rects.get(slot).is_some_and(|r|r.contains(x,y)))
    }
    /// Use the same visible stack for selection and surface-local input origin.
    pub fn target_at(&self,x:f64,y:f64)->Option<(u64,GpuRect)> {
        let slot=self.hit_test(x,y)?;
        Some((slot,self.geometry(slot)?))
    }
    pub fn remove(&mut self,slot:u64)->bool {
        if self.rects.remove(&slot).is_none(){return false;}
        self.hidden.remove(&slot);
        self.stack.retain(|id|*id!=slot);
        true
    }
    pub fn bottom_to_top(&self)->impl Iterator<Item=(u64,GpuRect)>+'_ {
        self.stack.iter().map(|slot|(*slot,self.rects[slot]))
    }
}
/// Keep input tied to the last verified scene in the current topology.
/// A real mode receipt can arrive on a different channel before the ACK
/// of the last ordinary frame of the old topology. That ACK can still
/// complete its client buffer, but it cannot revive the old hit map.
#[derive(Debug,Default)]
pub struct ConfirmedPointerScene {
    revision:u64,
    layout:Option<RetainedGpuLayout>,
    revoked:bool,
}

pub struct PendingPointerScene {
    revision:u64,
    layout:RetainedGpuLayout,
}

impl ConfirmedPointerScene {
    pub fn current(&self)->Option<&RetainedGpuLayout> {self.layout.as_ref()}

    pub fn stage(&self,layout:&RetainedGpuLayout)->PendingPointerScene {
        PendingPointerScene{revision:self.revision,layout:layout.clone()}
    }

    /// A repaint in the current topology can receive a press before its
    /// ACK only if it preserves the exact last visible hit. Even matching
    /// rectangles from a previous mode/seat revision are not eligible.
    pub fn stable_target_while_pending(&self,frame:&PendingPointerScene,x:f64,y:f64)->bool {
        !self.revoked && frame.revision==self.revision &&
            self.current().is_some_and(|confirmed|
                unchanged_pointer_target(confirmed,&frame.layout,x,y))
    }

    pub fn confirm_frame(&mut self,frame:PendingPointerScene)->bool {
        if self.revoked || frame.revision!=self.revision {return false;}
        self.layout=Some(frame.layout);
        true
    }

    /// The caller supplies scene geometry checked against the real
    /// scanout of a newly applied or restored display mode.
    pub fn confirm_mode(&mut self,layout:RetainedGpuLayout)->Result<(),&'static str> {
        if self.revoked {return Err("pointer scene belongs to a revoked display lease");}
        self.revision=self.revision.checked_add(1).ok_or("pointer topology revision exhausted")?;
        self.layout=Some(layout);
        Ok(())
    }

    /// Only call after a fresh renderer proves the original scene on all
    /// active outputs. Keep the old lease revoked and never reuse its
    /// revision, including when scene geometry happens to be identical.
    pub fn stage_verified_seat_successor(
        &self,layout:RetainedGpuLayout,
    )->Result<Self,&'static str>{
        if !self.revoked || self.layout.is_some() {
            return Err("pointer seat successor requires a revoked scene");
        }
        let revision=self.revision.checked_add(1).ok_or("pointer seat revision exhausted")?;
        Ok(Self{revision,layout:Some(layout),revoked:false})
    }

    pub fn revoke(&mut self) {
        self.revoked=true;
        self.layout=None;
    }
}

#[cfg(test)]
mod confirmed_pointer_scene_tests {
    use super::*;
    fn right_window(viewport:GpuViewport, x:i32) -> RetainedGpuLayout {
        let mut scene=RetainedGpuLayout::with_viewport(viewport);
        scene.update_buffer(2,180,120).unwrap();
        scene.move_to(2,x,70).unwrap();
        scene
    }

    #[test]
    fn confirmed_pointer_scene_does_not_restore_stale_hit_maps_after_real_modes() {
        let mut pointer=ConfirmedPointerScene::default();
        let normal=right_window(GpuViewport::new(1963,512).unwrap(),1460);
        let candidate=right_window(GpuViewport::new(1792,683).unwrap(),1340);
        assert!(pointer.current().is_none());
        assert!(pointer.confirm_frame(pointer.stage(&normal)));
        let before_mode=pointer.stage(&normal);
        assert!(pointer.stable_target_while_pending(&before_mode,1600.0,100.0));
        pointer.confirm_mode(normal.clone()).unwrap();
        assert!(!pointer.stable_target_while_pending(&before_mode,1600.0,100.0));
        let old_ack=pointer.stage(&normal);
        pointer.confirm_mode(candidate.clone()).unwrap();
        assert!(!pointer.confirm_frame(old_ack));
        assert_eq!(pointer.current().unwrap().geometry(2),candidate.geometry(2));
        assert_eq!(pointer.current().unwrap().hit_test(1380.0,100.0),Some(2));
        assert_eq!(pointer.current().unwrap().hit_test(1600.0,100.0),None);

        let pending_candidate=pointer.stage(&candidate);
        pointer.confirm_mode(normal.clone()).unwrap();
        assert!(!pointer.confirm_frame(pending_candidate));
        assert_eq!(pointer.current().unwrap().hit_test(1600.0,100.0),Some(2));
        let next=right_window(normal.viewport(),1490);
        assert!(pointer.confirm_frame(pointer.stage(&next)));
        assert_eq!(pointer.current().unwrap().geometry(2),next.geometry(2));
        let after_pause=pointer.stage(&next);
        pointer.revoke();
        assert!(!pointer.stable_target_while_pending(&after_pause,1600.0,100.0));
        assert!(!pointer.confirm_frame(pointer.stage(&next)));
        assert!(pointer.current().is_none());
        assert!(pointer.confirm_mode(normal.clone()).is_err());
        let mut successor=pointer.stage_verified_seat_successor(normal.clone()).unwrap();
        assert_eq!(successor.current().unwrap().geometry(2),normal.geometry(2));
        assert!(!successor.confirm_frame(after_pause));
        assert!(successor.current().is_some());
        assert!(successor.stage_verified_seat_successor(next).is_err());
        let fresh=successor.stage(&normal);
        assert!(successor.confirm_frame(fresh));
        assert!(pointer.current().is_none());
    }
}

/// A queued SHM repaint may replace pixels without changing what the
/// pointer can select. Only that stable, visible role may receive a press
/// before the pending kernel frame ACK, never a speculative geometry.
pub fn unchanged_pointer_target(confirmed:&RetainedGpuLayout,pending:&RetainedGpuLayout,
    x:f64,y:f64)->bool {
    confirmed.target_at(x,y).is_some_and(|target|pending.target_at(x,y)==Some(target))
}

#[cfg(test)]
#[test]
fn unchanged_pointer_target_accepts_repaint_not_move_hide_or_raise() {
    let mut before=RetainedGpuLayout::default();
    before.update_buffer(1,280,180).unwrap();
    let mut after=before.clone();
    after.update_buffer(1,280,180).unwrap();
    assert!(unchanged_pointer_target(&before,&after,225.0,175.0));
    assert!(!unchanged_pointer_target(&before,&after,10.0,10.0));
    after.move_to(1,163,120).unwrap();
    assert!(!unchanged_pointer_target(&before,&after,225.0,175.0));
    let mut hidden=before.clone();
    hidden.set_visible(1,false).unwrap();
    assert!(!unchanged_pointer_target(&before,&hidden,225.0,175.0));
    let mut covered=before.clone();
    covered.update_buffer(2,280,180).unwrap();
    covered.move_to(2,160,120).unwrap();
    assert!(!unchanged_pointer_target(&before,&covered,225.0,175.0));
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::output_layout::DisplayRect;

    #[test]
    fn installed_physical_cohort_bounds_accept_single_and_unsorted_multihead() {
        let a=DisplayRect{id:4,x:0,y:0,width:1200,height:1920};
        let b=DisplayRect{id:8,x:1200,y:0,width:1920,height:1080};
        let c=DisplayRect{id:19,x:3120,y:0,width:1024,height:768};
        assert_eq!(GpuViewport::for_verified_installed_horizontal_cohort(&[a]).unwrap().size(),(1200,1920));
        assert_eq!(GpuViewport::for_verified_installed_horizontal_cohort(&[c,a,b]).unwrap().size(),(4144,1920));
        assert_eq!(GpuViewport::for_installed_horizontal_heads(&[b,a]).unwrap().size(),(3120,1920));
        // Geometry is not physical session admission: existing VM wrapper
        // still rejects both the single and three-head cases.
        assert!(GpuViewport::for_installed_horizontal_heads(&[a]).is_err());
        assert!(GpuViewport::for_installed_horizontal_heads(&[a,b,c]).is_err());
    }

    #[test]
    fn installed_physical_cohort_bounds_reject_ambiguous_or_excessive_geometry() {
        let a=DisplayRect{id:4,x:0,y:0,width:1200,height:1920};
        let b=DisplayRect{id:8,x:1200,y:0,width:1920,height:1080};
        for invalid in [
            vec![],vec![DisplayRect{x:1,..a}],vec![a,DisplayRect{x:1199,..b}],
            vec![a,DisplayRect{x:1201,..b}],vec![a,DisplayRect{id:4,..b}],
            vec![a,DisplayRect{y:1,..b}],vec![DisplayRect{id:0,..a}],
            vec![DisplayRect{width:0,..a}],vec![a,DisplayRect{width:16384,..b}],
            vec![a;crate::output_layout::MAX_LAYOUT_OUTPUTS+1],
        ] {
            assert!(GpuViewport::for_verified_installed_horizontal_cohort(&invalid).is_err());
        }
    }

    #[test]
    fn candidate_pointer_stays_inside_exact_crtc_extent() {
        let baseline=GpuViewport::default();
        let candidate=GpuViewport::new(1024,768).unwrap();
        assert_eq!(candidate.size(),(1024,768));
        assert_eq!(candidate.clamp_pointer(1279.0,799.0),(1023.0,767.0));
        assert_eq!(candidate.clamp_pointer(-1.0,370.0),(0.0,370.0));
        assert_eq!(baseline.clamp_pointer(1279.0,799.0),(1279.0,799.0));
    }

    #[test]
    fn smaller_viewport_stages_origins_without_replacing_active_or_hidden_buffers() {
        let mut live=RetainedGpuLayout::default();
        live.update_buffer(1,360,240).unwrap();
        live.update_buffer(2,450,300).unwrap();
        live.move_to(1,1200,750).unwrap();
        live.move_to(2,500,700).unwrap();
        live.set_visible(2,false).unwrap();
        let rollback:Vec<_>=live.bottom_to_top().collect();
        let small=GpuViewport::new(1024,768).unwrap();
        let next=live.stage_viewport(small).unwrap();
        assert_eq!(next.geometry(1),Some(GpuRect{x:658,y:522,width:360,height:240}));
        assert_eq!(next.is_visible(2),Some(false));
        assert_eq!(next.bottom_to_top().map(|(slot,_)|slot).collect::<Vec<_>>(),vec![1,2]);
        assert_eq!(next.managed_target(None).unwrap().width,1012);
        assert!(live.bottom_to_top().eq(rollback));
        // A hidden buffer still needs an exact rollback-safe backing.
        assert!(live.stage_viewport(GpuViewport::new(440,768).unwrap()).is_err());
        assert_eq!(live.geometry(2).unwrap().width,450);
    }

    #[test]
    fn mode_preview_reflows_monitor_origins_without_reparenting_retained_windows() {
        use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
        use crate::outputs::ExactModeKey;
        let mut original_outputs=ScaledDesktopLayout::default();
        original_outputs.reconfigure(vec![
            ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
                scale:OutputScale120::new(120).unwrap()},
            ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
                scale:OutputScale120::new(180).unwrap()},
        ]).unwrap();
        let same=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
        let (candidate,viewport)=stage_horizontal_mode_layout(&original_outputs,&[(43,same),(36,same)]).unwrap();
        assert_eq!(viewport.size(),(1707,512));
        let second=candidate.outputs().iter().find(|head|head.id==43).unwrap();
        assert_eq!((second.logical_x,second.scale.numerator()),(1024,180));
        assert_eq!(candidate.route_pointer(1024.0,170.0).map(|(id,_,_)|id),Some(43));
        let mut scene=RetainedGpuLayout::with_viewport(GpuViewport::new(1963,512).unwrap());
        scene.update_buffer(1,300,200).unwrap();
        scene.move_to(1,930,120).unwrap();
        scene.update_buffer(2,280,180).unwrap();
        scene.move_to(2,1480,160).unwrap();
        scene.set_visible(2,false).unwrap();
        let original_scene=scene.clone();
        let staged=scene.stage_mode_viewport(&original_outputs,&candidate,viewport).unwrap();
        assert_eq!(scene,original_scene);
        assert_eq!(staged.geometry(1),Some(GpuRect{x:718,y:120,width:300,height:200}));
        assert_eq!(staged.geometry(2),Some(GpuRect{x:1224,y:160,width:280,height:180}));
        assert_eq!(staged.is_visible(2),Some(false));
        assert_eq!(staged.bottom_to_top().map(|(id,_)|id).collect::<Vec<_>>(),[1,2]);
        assert!(stage_horizontal_mode_layout(&original_outputs,&[(43,same),(43,same)]).is_err());
        assert!(stage_horizontal_mode_layout(&original_outputs,&[(42,same),(36,same)]).is_err());
    }

    #[test]
    fn new_shm_roles_fit_the_only_confirmed_output() {
        use crate::output_scale::{OutputScale120,ScaledOutput};
        let heads=[ScaledOutput{id:36,logical_x:0,logical_y:0,
            physical_width:1280,physical_height:800,scale:OutputScale120::new(120).unwrap()}];
        let mut scene=RetainedGpuLayout::with_viewport(GpuViewport::new(1280,800).unwrap());
        assert!(scene.place_multihead_buffer(1,320,192,&[]).is_err());
        assert!(scene.place_multihead_buffer_on(1,320,192,&heads,Some(43)).is_err());
        assert!(scene.place_multihead_buffer(1,1270,192,&heads).is_err());
        assert!(scene.geometry(1).is_none());
        for (slot,preferred) in [(1,None),(2,Some(36))] {
            let rect=scene.place_multihead_buffer_on(slot,320,192,&heads,preferred).unwrap();
            assert_eq!(scene.geometry(slot),Some(rect));
            assert_eq!((rect.width,rect.height),(320,192));
            assert!(rect.x>=6 && rect.x+rect.width<=1274 && rect.y>=6 && rect.y+rect.height<=794);
        }
        assert_eq!(scene.bottom_to_top().map(|(slot,_)|slot).collect::<Vec<_>>(),[1,2]);
    }

    #[test]
    fn explicit_launch_output_keeps_large_window_on_the_launching_head() {
        use crate::output_scale::{OutputScale120,ScaledOutput};
        let scale=OutputScale120::new(120).unwrap();
        let heads=[
            ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,scale},
            ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,scale},
        ];
        let mut scene=RetainedGpuLayout::with_viewport(GpuViewport::new(2304,800).unwrap());
        assert!(scene.place_multihead_buffer(4,1020,690,&heads).is_err());
        assert!(scene.place_multihead_buffer_on(4,1020,690,&heads,Some(99)).is_err());
        assert!(scene.geometry(4).is_none());
        let rect=scene.place_multihead_buffer_on(4,1020,690,&heads,Some(36)).unwrap();
        assert_eq!((rect.width,rect.height),(1020,690));
        assert!(rect.x>=6 && rect.x+rect.width<=1274 && rect.y>=6 && rect.y+rect.height<=794);
        assert!(scene.place_multihead_buffer(2,400,300,&heads).unwrap().x>=1286);

        // A 1280x800 primary has more vertical scanout than the common
        // interaction viewport when the adjacent head is 1024x768.
        let mut common=RetainedGpuLayout::with_viewport(GpuViewport::new(2304,768).unwrap());
        let rect=common.place_multihead_buffer_on(4,1020,690,&heads,Some(36)).unwrap();
        assert_eq!((rect.width,rect.height),(1020,690));
        assert!(rect.x>=6 && rect.x+rect.width<=1274 && rect.y>=6 && rect.y+rect.height<=762);
        assert!(common.place_multihead_buffer_on(6,1020,760,&heads,Some(36)).is_err());
        assert!(common.geometry(6).is_none());
    }

    #[test]
    fn managed_targets_fit_gpu_bounds_and_restore_original_geometry() {
        use crate::snap_layout::SnapZone::*;
        let mut scene=RetainedGpuLayout::default();
        let original=scene.update_buffer(1,360,224).unwrap();
        let max=gpu_managed_target(None).unwrap();
        assert_eq!(max,GpuRect{x:6,y:6,width:1268,height:788});
        for zone in [LeftHalf,RightHalf,TopLeft,TopRight,BottomLeft,BottomRight,
                     LeftThird,MiddleThird,RightThird] {
            let target=gpu_managed_target(Some(zone)).unwrap();
            assert_eq!(GpuViewport::default().fit(target.x,target.y,target.width,target.height),Some(target));
            assert!(scene.commit_resize(1,target,target.width-1,target.height).is_err());
            scene.commit_resize(1,target,target.width,target.height).unwrap();
            assert_eq!(scene.geometry(1),Some(target));
        }
        scene.commit_resize(1,max,max.width,max.height).unwrap();
        scene.commit_resize(1,original,original.width,original.height).unwrap();
        assert_eq!(scene.geometry(1),Some(original));
    }

    #[test]
    fn moves_survive_real_buffer_dimension_changes_and_clamp_to_output() {
        let mut scene=RetainedGpuLayout::default();
        scene.update_buffer(1,360,224).unwrap();
        assert_eq!(scene.move_to(1,440,300),Ok(true));
        assert_eq!(scene.move_to(1,440,300),Ok(false));
        assert_eq!(scene.update_buffer(1,400,240).unwrap(),GpuRect{x:440,y:300,width:400,height:240});
        assert_eq!(scene.move_to(1,i32::MAX,i32::MIN),Ok(true));
        assert_eq!(scene.geometry(1).unwrap(),GpuRect{x:874,y:6,width:400,height:240});
        assert_eq!(scene.update_buffer(1,500,250).unwrap().x,774);
        assert!(scene.update_buffer(1,i32::MAX,250).is_err());
        assert_eq!(scene.geometry(1).unwrap().width,500);
    }
    #[test]
    fn overlap_raise_buffer_replacement_and_close_keep_consistent_hit_test() {
        let mut scene=RetainedGpuLayout::default();
        scene.update_buffer(1,300,200).unwrap();
        scene.update_buffer(2,300,200).unwrap();
        scene.move_to(2,160,120).unwrap();
        assert_eq!(scene.hit_test(200.0,150.0),Some(2));
        assert_eq!(scene.raise(1),Ok(true));
        scene.update_buffer(2,320,220).unwrap();
        assert_eq!(scene.hit_test(200.0,150.0),Some(1));
        assert_eq!(scene.bottom_to_top().map(|(id,_)|id).collect::<Vec<_>>(),vec![2,1]);
        assert!(scene.remove(1));
        assert!(!scene.remove(1));
        assert_eq!(scene.hit_test(200.0,150.0),Some(2));
        assert_eq!(scene.hit_test(f64::NAN,150.0),None);
        assert!(scene.move_to(1,0,0).is_err());
        assert!(scene.raise(1).is_err());
        assert!(scene.update_buffer(17,10,10).is_err());
    }
    #[test]
    fn hidden_texture_keeps_geometry_and_stack_but_cannot_receive_pointer() {
        let mut scene=RetainedGpuLayout::default();
        scene.update_buffer(1,360,224).unwrap();
        scene.update_buffer(2,320,200).unwrap();
        scene.move_to(2,160,120).unwrap();
        assert_eq!(scene.hit_test(200.0,150.0),Some(2));
        assert_eq!(scene.set_visible(2,false),Ok(true));
        assert_eq!(scene.set_visible(2,false),Ok(false));
        assert_eq!(scene.hit_test(200.0,150.0),Some(1));
        assert!(scene.raise(2).is_err());
        let rect=scene.update_buffer(2,340,210).unwrap();
        assert_eq!(scene.is_visible(2),Some(false));
        assert_eq!(scene.geometry(2),Some(rect));
        assert_eq!(scene.bottom_to_top().count(),2);
        assert_eq!(scene.set_visible(2,true),Ok(true));
        assert_eq!(scene.hit_test(200.0,150.0),Some(2));
        scene.set_visible(2,false).unwrap();
        assert!(scene.remove(2));
        assert_eq!(scene.is_visible(2),None);
        scene.update_buffer(2,320,200).unwrap();
        assert_eq!(scene.is_visible(2),Some(true));
        assert!(scene.set_visible(99,false).is_err());
    }
    #[test]
    fn input_target_tracks_moved_raised_and_hidden_geometry() {
        let mut scene=RetainedGpuLayout::default();
        scene.update_buffer(1,360,224).unwrap();
        scene.update_buffer(2,320,200).unwrap();
        scene.move_to(1,600,300).unwrap();
        scene.move_to(2,650,330).unwrap();
        let point=(700.0,400.0);
        let (slot,rect)=scene.target_at(point.0,point.1).unwrap();
        assert_eq!((slot,point.0-f64::from(rect.x),point.1-f64::from(rect.y)),(2,50.0,70.0));
        scene.raise(1).unwrap();
        let (slot,rect)=scene.target_at(point.0,point.1).unwrap();
        assert_eq!((slot,point.0-f64::from(rect.x),point.1-f64::from(rect.y)),(1,100.0,100.0));
        scene.set_visible(1,false).unwrap();
        assert_eq!(scene.target_at(point.0,point.1).unwrap().0,2);
        scene.remove(2);
        assert!(scene.target_at(point.0,point.1).is_none());
        assert!(scene.target_at(f64::NAN,0.0).is_none());
    }
    #[test]
    fn all_eight_resize_edges_anchor_opposite_edges_and_commit_exact_buffer() {
        use crate::window_interaction::{WindowInteraction,InteractionKind};
        for edge in [ResizeDirection::Top,ResizeDirection::Bottom,
            ResizeDirection::Left,ResizeDirection::Right,ResizeDirection::TopLeft,
            ResizeDirection::TopRight,ResizeDirection::BottomLeft,ResizeDirection::BottomRight] {
            let mut scene=RetainedGpuLayout::default();
            let old=scene.update_buffer(1,360,224).unwrap();
            scene.update_buffer(2,320,200).unwrap();
            scene.raise(1).unwrap();
            let mut drag=WindowInteraction::default();
            let start=WindowRect{x:old.x,y:old.y,width:old.width,height:old.height};
            assert!(drag.begin(1,start,200.0,150.0,InteractionKind::Resize(edge)));
            let (_,request)=drag.motion(240.0,180.0).unwrap();
            let next=scene.resize_target(1,request,edge).unwrap();
            assert_eq!(scene.geometry(1),Some(old));
            assert_eq!(next.x,old.x+if edge.left(){40}else{0});
            assert_eq!(next.y,old.y+if edge.top(){30}else{0});
            assert_eq!(next.width,old.width+if edge.right(){40}else if edge.left(){-40}else{0});
            assert_eq!(next.height,old.height+if edge.bottom(){30}else if edge.top(){-30}else{0});
            assert!(scene.commit_resize(1,next,next.width-1,next.height).is_err());
            assert_eq!(scene.geometry(1),Some(old));
            scene.commit_resize(1,next,next.width,next.height).unwrap();
            assert_eq!(scene.geometry(1),Some(next));
            assert_eq!(scene.bottom_to_top().map(|(id,_)|id).collect::<Vec<_>>(),vec![2,1]);
        }
    }
    #[test]
    fn resize_clamps_moving_edges_to_margin_and_rejects_stale_roles() {
        let mut scene=RetainedGpuLayout::default();
        let old=scene.update_buffer(1,360,224).unwrap();
        let requested=WindowRect{x:0,y:0,width:old.x+old.width,height:old.y+old.height};
        let next=scene.resize_target(1,requested,ResizeDirection::TopLeft).unwrap();
        assert_eq!(next.x,6);
        assert_eq!(next.y,6);
        assert_eq!(next.x+next.width,old.x+old.width);
        assert_eq!(next.y+next.height,old.y+old.height);
        assert!(scene.commit_resize(1,GpuRect{x:0,..next},next.width,next.height).is_err());
        scene.set_visible(1,false).unwrap();
        assert!(scene.resize_target(1,requested,ResizeDirection::TopLeft).is_none());
        assert!(scene.commit_resize(1,next,next.width,next.height).is_err());
        scene.remove(1);
        assert!(scene.commit_resize(1,next,next.width,next.height).is_err());
    }
    #[test]
    fn invalid_update_does_not_mutate_existing_window_or_order() {
        let mut scene=RetainedGpuLayout::default();
        let original=scene.update_buffer(1,360,224).unwrap();
        assert!(scene.update_buffer(1,0,224).is_err());
        assert_eq!(scene.geometry(1),Some(original));
        assert_eq!(scene.bottom_to_top().count(),1);
    }
}


/// Order of the retained scene from background through shell overlays.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum NativeSceneBand {
    Background, Bottom, Toplevel, Top, Overlay,
}

impl From<crate::layer_surface_layout::ShellLayer> for NativeSceneBand {
    fn from(layer:crate::layer_surface_layout::ShellLayer)->Self {
        use crate::layer_surface_layout::ShellLayer;
        match layer {
            ShellLayer::Background=>Self::Background,
            ShellLayer::Bottom=>Self::Bottom,
            ShellLayer::Top=>Self::Top,
            ShellLayer::Overlay=>Self::Overlay,
        }
    }
}

/// Renderer-independent backing for logical windows. A GPU texture is
/// disposable; these owned pixels and window properties survive the
/// destruction of an EGL context. No DRM handles or client buffer IDs
/// are retained. DMA-BUF-only clients still need a separately verified
/// copy or fresh commit after GPU loss.
#[derive(Debug,Clone)]
pub struct RecoverableLogicalWindow {
    pub id:u64,
    pub rect:GpuRect,
    pub visible:bool,
    band:NativeSceneBand,
    layer_output:Option<u32>,
    pixels:std::sync::Arc<crate::owned_shm::OwnedClientPixels>,
}
impl RecoverableLogicalWindow {
    pub fn band(&self)->NativeSceneBand {self.band}
    pub fn layer_output(&self)->Option<u32> {self.layer_output}
    /// Application windows can span outputs. Shell roles must never spill
    /// into a neighboring output, even during overlapping repaint/recovery.
    pub(crate) fn visible_on_output(&self,id:u32)->bool {
        self.visible && self.layer_output.is_none_or(|output|output==id)
    }
    pub fn pixels(&self)->&crate::owned_shm::OwnedClientPixels {&self.pixels}
    pub fn format(&self)->smithay::backend::allocator::Fourcc {
        use smithay::backend::allocator::Fourcc;
        match self.pixels.alpha {
            crate::owned_shm::AlphaType::Opaque=>Fourcc::Xrgb8888,
            crate::owned_shm::AlphaType::Premultiplied=>Fourcc::Argb8888,
        }
    }
}

/// Bounded in-memory scene, ordered back to front. Replacing a pixel
/// source preserves geometry, visibility and stacking. It never grants
/// permission to release a live Wayland buffer or restore an input grab.
#[derive(Debug,Default,Clone)]
pub struct RecoverableLogicalScene {
    windows:Vec<RecoverableLogicalWindow>,
    bytes:usize,
}
impl RecoverableLogicalScene {
    pub const MAX_BYTES:usize=64*1024*1024;
    pub fn windows(&self)->&[RecoverableLogicalWindow] {&self.windows}
    pub fn get(&self,id:u64)->Option<&RecoverableLogicalWindow> {
        self.windows.iter().find(|window|window.id==id)
    }
    pub fn used_bytes(&self)->usize {self.bytes}

    /// Build the renderer-side candidate from the last confirmed scene.
    /// Both outcomes can retain the original pixels without re-uploading
    /// textures or exposing unconfirmed geometry to the Wayland bridge.
    pub(crate) fn stage_mode_layout(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
    )->Result<Self,&'static str> {
        if self.windows.iter().any(|w|w.band!=NativeSceneBand::Toplevel) {
            // Layers are anchored to their outputs, not movable windows.
            // Changing mode needs a separate layer reflow/configure receipt.
            return Err("display preview requires output-bound layer reflow");
        }
        let mut next=self.clone();
        for window in &mut next.windows {
            window.rect=viewport.stage_mode_rect(window.rect,from,to)?;
        }
        Ok(next)
    }
    /// First installed scale-only lane: unchanged output-bound shell
    /// layers stay exactly anchored, while toplevels stage against the
    /// new logical desktop. A layer on a changed output requires a real
    /// layer configure/reflow transaction and is deliberately refused.
    pub(crate) fn stage_installed_scale_layout(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
    )->Result<Self,&'static str> {
        let mut next=self.clone();
        for window in &mut next.windows {
            if window.band==NativeSceneBand::Toplevel && window.layer_output.is_none() {
                window.rect=viewport.stage_mode_rect(window.rect,from,to)?;
                continue;
            }
            let connector=window.layer_output.ok_or("scale preview layer lacks output binding")?;
            let old=from.projections().iter().find(|p|p.native_head().id==connector)
                .ok_or("scale preview lost the original layer output")?;
            let new=to.projections().iter().find(|p|p.native_head().id==connector)
                .ok_or("scale preview removed an anchored layer output")?;
            if old!=new {
                return Err("scale preview requires configure and reflow for a changed layer output");
            }
        }
        Ok(next)
    }
    /// Stage a changed output-bound shell geometry using complete,
    /// independently prepared anchors. Pixels are the latest retained
    /// Arc only; a subsequent actual configure/ACK and newly submitted
    /// buffer still needs an ordinary KMS receipt. No callbacks here.
    pub(crate) fn stage_installed_layer_reflow(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
        plan:&crate::layer_surface_layout::PreparedLayerReflow,
    )->Result<Self,&'static str>{
        let geometry=plan.geometry_if_current(from,to).map_err(|_|"stale retained layer reflow plan")?;
        if GpuViewport::for_verified_installed_horizontal_cohort(to.logical().outputs())?!=viewport {
            return Err("retained reflow viewport does not match the candidate");
        }
        let mut next=self.clone();
        let mut layers=0usize;
        for window in &mut next.windows {
            if window.band==NativeSceneBand::Toplevel && window.layer_output.is_none() {
                window.rect=viewport.stage_mode_rect(window.rect,from,to)?;
                continue;
            }
            let staged=geometry.iter().find(|entry|entry.role.slot==window.id)
                .ok_or("retained reflow lost a layer role")?;
            if !window.visible || window.layer_output!=Some(staged.role.connector) ||
                window.band!=NativeSceneBand::from(staged.role.request.layer) ||
                window.rect!=staged.role.original {
                return Err("retained reflow changed original layer identity or geometry");
            }
            window.rect=staged.target;
            layers+=1;
        }
        if layers!=geometry.len() {return Err("retained reflow contains an unknown layer");}
        Ok(next)
    }

    /// Reflow genuinely retained application pixels and independently
    /// anchored shell roles onto a surviving normalized head. Oversized
    /// windows remain intact and clipped rather than silently resized or
    /// discarded. A layer explicitly bound to a removed global must be
    /// closed by the bridge instead of being silently migrated.
    #[allow(dead_code)]
    pub(crate) fn stage_installed_withdrawal(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
        plan:&crate::layer_surface_layout::PreparedLayerWithdrawal,
    )->Result<Self,&'static str>{
        let geometry=plan.geometry_if_current(from,to).map_err(|_|"stale retained withdrawal layer plan")?;
        let output=to.logical().get(plan.survivor()).ok_or("withdrawal lost normalized survivor")?;
        if (output.x,output.y)!=(0,0) || to.logical().outputs().len()!=1 ||
            GpuViewport::new(i32::try_from(output.width).map_err(|_|"survivor width overflow")?,
                i32::try_from(output.height).map_err(|_|"survivor height overflow")?)?!=viewport {
            return Err("retained withdrawal viewport does not match survivor");
        }
        let mut next=self.clone();
        let mut layers=0usize;
        for window in &mut next.windows {
            if window.band==NativeSceneBand::Toplevel && window.layer_output.is_none() {
                window.rect=viewport.stage_withdrawal_rect(window.rect,from,window.visible)?;
                continue;
            }
            let staged=geometry.iter().find(|entry|entry.role.slot==window.id)
                .ok_or("withdrawal found an unqualified retained layer")?;
            if !window.visible || window.layer_output!=Some(staged.role.connector) ||
                window.band!=NativeSceneBand::from(staged.role.request.layer) ||
                window.rect!=staged.role.original || staged.target_connector!=plan.survivor() {
                return Err("withdrawal changed original layer identity or geometry");
            }
            window.rect=staged.target;
            window.layer_output=Some(staged.target_connector);
            layers+=1;
        }
        if layers!=geometry.len() {return Err("withdrawal contains a missing original shell role");}
        Ok(next)
    }

    /// Repaint the exact current scene after a returning head appears.
    /// Automatic shell roles stay on the already normalized survivor;
    /// actual returned background is rendered by the normal scene path.
    /// The bridge separately publishes newly intersected output membership.
    #[allow(dead_code)]
    pub(crate) fn stage_installed_reconnect(
        &self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
    )->Result<Self,&'static str> {
        let (survivor,_)=verify_installed_reconnect_layout(from,to,viewport)?;
        for role in &self.windows {
            if let Some(output)=role.layer_output {
                if output!=survivor || !role.visible {
                    return Err("reconnect cannot relocate or replace an original layer");
                }
            } else {
                if role.band!=NativeSceneBand::Toplevel {
                    return Err("reconnect encountered a foreign unbound shell role");
                }
                let rect=role.rect;
                let w=u32::try_from(rect.width).map_err(|_|"reconnect invalid retained width")?;
                let h=u32::try_from(rect.height).map_err(|_|"reconnect invalid retained height")?;
                if role.visible && !from.surface_output_assignment(rect.x,rect.y,w,h,Some(survivor)).entered.contains(&survivor) {
                    return Err("reconnect original visible pixel role had no surviving anchor");
                }
            }
        }
        Ok(self.clone())
    }

    /// Restore the previous placement of original toplevels and layers
    /// after a fresh layer anchor plan has been derived from the
    /// candidate, while retaining the latest pixels of each original role.
    pub(crate) fn restore_installed_layer_reflow(
        &self,original:&Self,from:&crate::output_scale::ScaledDesktopLayout,
        to:&crate::output_scale::ScaledDesktopLayout,viewport:GpuViewport,
        plan:&crate::layer_surface_layout::PreparedLayerReflow,
    )->Result<Self,&'static str>{
        let mut staged=self.stage_installed_layer_reflow(from,to,viewport,plan)?;
        if staged.windows.len()!=original.windows.len() {return Err("reflow rollback changed the role cohort");}
        for (next,before) in staged.windows.iter_mut().zip(&original.windows) {
            if next.id!=before.id || next.visible!=before.visible || next.band!=before.band ||
                next.layer_output!=before.layer_output {
                return Err("reflow rollback changed the role identity");
            }
            if next.layer_output.is_none() {
                if (next.rect.width,next.rect.height)!=(before.rect.width,before.rect.height) {
                    return Err("reflow rollback changed application extent");
                }
                next.rect=before.rect;
            } else if next.rect!=before.rect {
                return Err("reflow rollback did not reproduce original shell anchors");
            }
        }
        Ok(staged)
    }

    /// Reposition preview content on the original geometry after expiry.
    /// This first preview path accepts only same-sized redraws of the
    /// existing roles. Carry the confirmed Arc pixels, not old content.
    pub(crate) fn restore_mode_geometry(&self,original:&Self)->Result<Self,&'static str> {
        if self.windows.len()!=original.windows.len() {return Err("preview changed its role inventory");}
        let mut restored=self.clone();
        for (next,before) in restored.windows.iter_mut().zip(&original.windows) {
            if next.id!=before.id || next.visible!=before.visible || next.band!=before.band || next.layer_output!=before.layer_output ||
                (next.rect.width,next.rect.height)!=(before.rect.width,before.rect.height) {
                return Err("preview cannot restore changed role geometry");
            }
            next.rect=before.rect;
        }
        Ok(restored)
    }

    pub fn upsert(&mut self,id:u64,rect:GpuRect,pixels:crate::owned_shm::OwnedClientPixels)
        ->Result<(),&'static str> {
        self.upsert_in_band(id,rect,pixels,NativeSceneBand::Toplevel,None)
    }

    /// The caller must supply a server-admitted layer role, never infer
    /// ownership from a string supplied with a buffer.
    pub(crate) fn upsert_layer(&mut self,id:u64,rect:GpuRect,
        pixels:crate::owned_shm::OwnedClientPixels,output:u32,layer:crate::layer_surface_layout::ShellLayer)
        ->Result<(),&'static str> {
        if output==0 {return Err("invalid layer output");}
        self.upsert_in_band(id,rect,pixels,layer.into(),Some(output))
    }

    fn upsert_in_band(&mut self,id:u64,rect:GpuRect,pixels:crate::owned_shm::OwnedClientPixels,
        band:NativeSceneBand,layer_output:Option<u32>)->Result<(),&'static str> {
        let valid_rect=|r:GpuRect|r.width>0 && r.height>0 &&
            r.width<=16384 && r.height<=16384 &&
            r.x.checked_add(r.width).is_some() && r.y.checked_add(r.height).is_some();
        let size=pixels.width.checked_mul(pixels.height).and_then(|n|n.checked_mul(4))
            .ok_or("recovery pixel size overflow")?;
        if id==0 || !valid_rect(rect) || pixels.width==0 || pixels.height==0 ||
            pixels.width>crate::owned_shm::MAX_CLIENT_DIMENSION ||
            pixels.height>crate::owned_shm::MAX_CLIENT_DIMENSION ||
            pixels.data.len()!=size {
            return Err("invalid recoverable window");
        }
        let existing=self.windows.iter().position(|window|window.id==id);
        if existing.is_some_and(|i|self.windows[i].band!=band || self.windows[i].layer_output!=layer_output) {
            return Err("retained role cannot change scene band or output");
        }
        if existing.is_none() && self.windows.len()>=MAX_PLACED_WINDOWS as usize {
            return Err("recoverable window capacity reached");
        }
        let old=existing.map(|i|self.windows[i].pixels.data.len()).unwrap_or(0);
        let next=self.bytes.checked_sub(old).and_then(|n|n.checked_add(size))
            .ok_or("recovery scene budget overflow")?;
        if next>Self::MAX_BYTES {return Err("recovery scene budget exceeded");}
        if let Some(i)=existing {
            self.windows[i].pixels=std::sync::Arc::new(pixels);
            self.windows[i].rect=rect;
        } else {
            let first_above=self.windows.partition_point(|w|w.band<=band);
            self.windows.insert(first_above,RecoverableLogicalWindow{
                id,rect,visible:true,band,layer_output,pixels:std::sync::Arc::new(pixels),
            });
        }
        self.bytes=next;
        Ok(())
    }
    pub fn move_to(&mut self,id:u64,x:i32,y:i32)->Result<(),&'static str> {
        let window=self.windows.iter_mut().find(|w|w.id==id).ok_or("unknown recovery window")?;
        if x.checked_add(window.rect.width).is_none() || y.checked_add(window.rect.height).is_none() {
            return Err("recovery window position overflow");
        }
        window.rect.x=x;
        window.rect.y=y;
        Ok(())
    }
    pub fn set_visible(&mut self,id:u64,visible:bool)->Result<(),&'static str> {
        self.windows.iter_mut().find(|w|w.id==id).ok_or("unknown recovery window")?.visible=visible;
        Ok(())
    }
    pub fn raise(&mut self,id:u64)->Result<(),&'static str> {
        let index=self.windows.iter().position(|w|w.id==id && w.visible && w.band==NativeSceneBand::Toplevel)
            .ok_or("unknown, hidden, or non-toplevel recovery window")?;
        let window=self.windows.remove(index);
        let first_above=self.windows.partition_point(|w|w.band<=NativeSceneBand::Toplevel);
        self.windows.insert(first_above,window);
        Ok(())
    }
    pub fn remove(&mut self,id:u64)->bool {
        let Some(index)=self.windows.iter().position(|w|w.id==id) else{return false;};
        self.bytes-=self.windows.remove(index).pixels.data.len();
        true
    }
}

#[cfg(test)]
mod recoverable_scene_tests {
    use super::*;
    use crate::owned_shm::{OwnedClientPixels,AlphaType};
    fn pixels(value:u8)->OwnedClientPixels {
        OwnedClientPixels{width:2,height:2,alpha:AlphaType::Opaque,data:vec![value;16]}
    }
    #[test]
    fn persistent_shell_bands_surround_toplevels_without_restacking_on_repaint() {
        use crate::layer_surface_layout::ShellLayer::*;
        let mut scene=RecoverableLogicalScene::default();
        let rect=GpuRect{x:0,y:0,width:40,height:30};
        scene.upsert_layer(5,rect,pixels(5),9,Overlay).unwrap();
        scene.upsert_layer(4,rect,pixels(4),9,Top).unwrap();
        scene.upsert(2,rect,pixels(2)).unwrap();
        scene.upsert_layer(1,rect,pixels(1),9,Background).unwrap();
        scene.upsert(3,rect,pixels(3)).unwrap();
        scene.raise(2).unwrap();
        scene.upsert_layer(4,rect,pixels(8),9,Top).unwrap();
        assert_eq!(scene.windows().iter().map(|w|w.id).collect::<Vec<_>>(),[1,3,2,4,5]);
        assert_eq!(scene.used_bytes(),5*16);
        assert!(scene.raise(1).is_err());
        assert!(scene.upsert(4,rect,pixels(0)).is_err());
        assert!(scene.upsert_layer(3,rect,pixels(0),9,Overlay).is_err());
        assert_eq!(scene.get(4).unwrap().pixels().data,vec![8;16]);
        assert!(scene.remove(4));
        assert_eq!(scene.used_bytes(),4*16);
    }

    #[test]
    fn installed_scale_plan_retains_unchanged_shell_layers_and_toplevel_pixels() {
        use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
        use crate::layer_surface_layout::ShellLayer::{Background,Top};
        let one=OutputScale120::new(120).unwrap();
        let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,scale:one};
        let right=ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
            scale:OutputScale120::new(180).unwrap()};
        let mut baseline=ScaledDesktopLayout::default();
        baseline.reconfigure(vec![left,right]).unwrap();
        let mut candidate=ScaledDesktopLayout::default();
        candidate.reconfigure(vec![left,ScaledOutput{scale:OutputScale120::new(150).unwrap(),..right}]).unwrap();
        let mut scene=RecoverableLogicalScene::default();
        let panel=GpuRect{x:0,y:0,width:1280,height:60};
        let desktop=GpuRect{x:0,y:0,width:1280,height:800};
        let a=GpuRect{x:20,y:80,width:360,height:224};
        let b=GpuRect{x:1300,y:100,width:360,height:224};
        scene.upsert_layer(1,panel,pixels(1),36,Top).unwrap();
        scene.upsert_layer(2,desktop,pixels(2),36,Background).unwrap();
        scene.upsert(3,a,pixels(3)).unwrap();
        scene.upsert(4,b,pixels(4)).unwrap();
        let trial=scene.stage_installed_scale_layout(&baseline,&candidate,GpuViewport::new(2100,615).unwrap()).unwrap();
        for (old,new) in scene.windows().iter().zip(trial.windows()) {
            assert_eq!(old.id,new.id);
            assert_eq!(old.band(),new.band());
            assert_eq!(old.layer_output(),new.layer_output());
            assert_eq!(old.rect,new.rect);
            assert!(std::ptr::eq(old.pixels(),new.pixels()));
        }
        let restored=trial.restore_mode_geometry(&scene).unwrap();
        assert_eq!(restored.get(2).unwrap().rect,desktop);
        assert_eq!(restored.get(4).unwrap().rect,b);
        // A layer anchored to the changed output needs actual configure.
        scene.upsert_layer(5,GpuRect{x:1280,..panel},pixels(5),43,Top).unwrap();
        assert!(scene.stage_installed_scale_layout(&baseline,&candidate,GpuViewport::new(2100,615).unwrap()).is_err());
    }

    #[test]
    fn installed_scale_plan_primary_reflows_panel_and_desktop_and_restores_latest_pixels() {
        use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,
            installed_horizontal_scale_placements,PreparedInstalledScaleLayout};
        use crate::layer_surface_layout::{Anchors,Insets,LayerRequest,LayerReflowRole,
            PreparedLayerReflow,ShellLayer::{Background,Top,Overlay}};
        let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
            scale:OutputScale120::new(120).unwrap()};
        let right=ScaledOutput{id:43,logical_x:1280,physical_width:1024,physical_height:768,
            scale:OutputScale120::new(180).unwrap(),..left};
        let mut original=ScaledDesktopLayout::default();
        original.reconfigure(vec![left,right]).unwrap();
        let prepared=PreparedInstalledScaleLayout::prepare(&original,original.logical().revision(),
            &installed_horizontal_scale_placements(&original,36,150).unwrap()).unwrap();
        let mut candidate=original.clone();
        candidate.reconfigure_projected(prepared.candidate_if_current(&original).unwrap().to_vec()).unwrap();
        let panel_req=LayerRequest{layer:Top,anchors:Anchors{bottom:true,left:true,right:true,top:false},
            width:0,height:52,margins:Insets::default(),exclusive_zone:52};
        let desktop_req=LayerRequest{layer:Background,anchors:Anchors{bottom:true,left:true,right:true,top:true},
            width:0,height:0,margins:Insets::default(),exclusive_zone:-1};
        let panel=GpuRect{x:0,y:748,width:1280,height:52};
        let desktop=GpuRect{x:0,y:0,width:1280,height:800};
        let roles=[LayerReflowRole{slot:1,connector:36,request:panel_req,original:panel},
            LayerReflowRole{slot:2,connector:36,request:desktop_req,original:desktop}];
        let plan=PreparedLayerReflow::prepare(&original,&candidate,&roles).unwrap();
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert_layer(1,panel,pixels(1),36,Top).unwrap();
        scene.upsert_layer(2,desktop,pixels(2),36,Background).unwrap();
        scene.upsert(3,GpuRect{x:20,y:80,width:360,height:224},pixels(3)).unwrap();
        scene.upsert(4,GpuRect{x:1300,y:100,width:360,height:224},pixels(4)).unwrap();
        let bounds=GpuViewport::for_installed_horizontal_heads(candidate.logical().outputs()).unwrap();
        let mut trial=scene.stage_installed_layer_reflow(&original,&candidate,bounds,&plan).unwrap();
        assert_eq!(trial.get(1).unwrap().rect,GpuRect{x:0,y:588,width:1024,height:52});
        assert_eq!(trial.get(2).unwrap().rect,GpuRect{x:0,y:0,width:1024,height:640});
        assert!(trial.get(4).unwrap().rect.x>=1024);
        for (old,new) in scene.windows().iter().zip(trial.windows()) {
            assert_eq!(old.id,new.id);
            assert!(std::ptr::eq(old.pixels(),new.pixels()));
        }
        let new_panel=trial.get(1).unwrap().rect;
        let new_desktop=trial.get(2).unwrap().rect;
        trial.upsert_layer(1,new_panel,pixels(9),36,Top).unwrap();
        trial.upsert_layer(2,new_desktop,pixels(8),36,Background).unwrap();
        let restore=[LayerReflowRole{original:new_panel,..roles[0]},LayerReflowRole{original:new_desktop,..roles[1]}];
        let mut target=candidate.clone();
        target.reconfigure_projected(original.projections().to_vec()).unwrap();
        let reverse=PreparedLayerReflow::prepare(&candidate,&target,&restore).unwrap();
        let viewport=GpuViewport::for_installed_horizontal_heads(target.logical().outputs()).unwrap();
        let restored=trial.restore_installed_layer_reflow(&scene,&candidate,&target,viewport,&reverse).unwrap();
        assert_eq!(restored.get(1).unwrap().rect,panel);
        assert_eq!(restored.get(2).unwrap().rect,desktop);
        assert!(std::ptr::eq(trial.get(1).unwrap().pixels(),restored.get(1).unwrap().pixels()));
        assert!(std::ptr::eq(trial.get(2).unwrap().pixels(),restored.get(2).unwrap().pixels()));
        assert!(scene.stage_installed_layer_reflow(&original,&candidate,bounds,
            &PreparedLayerReflow::prepare(&original,&candidate,&roles[..1]).unwrap()).is_err());
        let bad=LayerReflowRole{request:LayerRequest{layer:Overlay,..panel_req},..roles[0]};
        assert!(PreparedLayerReflow::prepare(&original,&candidate,&[bad]).is_err());
        assert!(plan.geometry_if_current(&target,&candidate).is_err());
    }

    #[test]
    fn installed_scale_plan_full_primary_height_and_gap_routing() {
        use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
        let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
            scale:OutputScale120::new(120).unwrap()};
        let right=ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
            scale:OutputScale120::new(180).unwrap()};
        let mut baseline=ScaledDesktopLayout::default();
        baseline.reconfigure(vec![left,right]).unwrap();
        let original=GpuViewport::for_installed_horizontal_heads(baseline.logical().outputs()).unwrap();
        assert_eq!(original.size(),(1963,800));
        let mut scene=RetainedGpuLayout::with_viewport(original);
        let a=scene.place_multihead_buffer(3,360,224,baseline.outputs()).unwrap();
        let b=scene.place_multihead_buffer(4,360,224,baseline.outputs()).unwrap();
        let settings=scene.place_multihead_buffer(5,1020,690,baseline.outputs()).unwrap();
        assert!(settings.x+settings.width<=1280 && settings.y+settings.height<=800);
        assert!(scene.place_multihead_buffer(6,1020,690,baseline.outputs()).is_err());
        let mut candidate=ScaledDesktopLayout::default();
        candidate.reconfigure(vec![left,ScaledOutput{scale:OutputScale120::new(150).unwrap(),..right}]).unwrap();
        let bounds=GpuViewport::for_installed_horizontal_heads(candidate.logical().outputs()).unwrap();
        assert_eq!(bounds.size(),(2100,800));
        let trial=scene.stage_mode_viewport(&baseline,&candidate,bounds).unwrap();
        assert_eq!(trial.geometry(3),Some(a));
        assert_eq!(trial.geometry(4),Some(b));
        assert_eq!(trial.geometry(5),Some(settings));
        let restored=trial.stage_mode_viewport(&candidate,&baseline,original).unwrap();
        assert_eq!(restored,scene);
        let logical=baseline.logical();
        assert_eq!(logical.nearest_drawable_point(500.25,699.25),Some((500.25,699.25)));
        assert!(logical.route(1800.0,720.0).is_none());
        let (x,y)=logical.nearest_drawable_point(1800.0,720.0).unwrap();
        assert_eq!(logical.route(x,y).map(|p|p.0),Some(43));
        assert_eq!(y,511.0);
        let (x,y)=logical.nearest_drawable_point(1281.0,720.0).unwrap();
        assert_eq!(logical.route(x,y).map(|p|p.0),Some(36));
        assert!(logical.nearest_drawable_point(f64::NAN,0.0).is_none());
    }

    #[test]
    fn retained_geometry_stack_visibility_and_pixel_budget_survive_replacement() {
        let mut scene=RecoverableLogicalScene::default();
        let rect=GpuRect{x:-20,y:10,width:100,height:80};
        scene.upsert(1,rect,pixels(1)).unwrap();
        scene.upsert(2,rect,pixels(2)).unwrap();
        scene.raise(1).unwrap();
        scene.move_to(1,1600,200).unwrap();
        scene.set_visible(2,false).unwrap();
        scene.upsert(2,rect,pixels(3)).unwrap();
        assert_eq!(scene.windows().iter().map(|w|w.id).collect::<Vec<_>>(),[2,1]);
        assert!(!scene.get(2).unwrap().visible);
        assert_eq!(scene.get(2).unwrap().pixels().data,vec![3;16]);
        assert_eq!(scene.get(1).unwrap().rect.x,1600);
        assert_eq!(scene.used_bytes(),32);
        assert!(scene.remove(2));
        assert_eq!(scene.used_bytes(),16);
    }
    #[test]
    fn trial_geometry_pins_exact_gpu_source_and_rollback_scene() {
        use crate::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput};
        use crate::outputs::ExactModeKey;
        let mut current=ScaledDesktopLayout::default();
        current.reconfigure(vec![
            ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
                scale:OutputScale120::new(120).unwrap()},
            ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
                scale:OutputScale120::new(180).unwrap()},
        ]).unwrap();
        let mode=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
        let (candidate,viewport)=stage_horizontal_mode_layout(&current,&[(36,mode),(43,mode)]).unwrap();
        let left=GpuRect{x:930,y:120,width:300,height:200};
        let right=GpuRect{x:1480,y:160,width:280,height:180};
        let mut live=RecoverableLogicalScene::default();
        live.upsert(1,left,pixels(1)).unwrap();
        live.upsert(2,right,pixels(2)).unwrap();
        live.set_visible(2,false).unwrap();
        live.raise(1).unwrap();
        let trial=live.stage_mode_layout(&current,&candidate,viewport).unwrap();
        assert_eq!(trial.get(1).unwrap().rect,GpuRect{x:718,..left});
        assert_eq!(trial.get(2).unwrap().rect,GpuRect{x:1224,..right});
        assert_eq!(trial.windows().iter().map(|w|w.id).collect::<Vec<_>>(),[2,1]);
        assert!(!trial.get(2).unwrap().visible);
        assert_eq!(trial.used_bytes(),live.used_bytes());
        for (next,prior) in trial.windows().iter().zip(live.windows()) {
            assert!(std::ptr::eq(next.pixels(),prior.pixels()));
        }
        assert_eq!(live.get(1).unwrap().rect,left);
        assert_eq!(live.get(2).unwrap().rect,right);
        assert!(live.stage_mode_layout(&current,&candidate,GpuViewport::new(1707,170).unwrap()).is_err());
        assert_eq!(live.get(2).unwrap().rect,right);
    }

    #[test]
    fn quarter_turn_keeps_raw_modes_distinct_from_the_mixed_dpi_desktop() {
        use crate::{damage_regions::DamageRect,native_mode_preview::OutputOrientation::*,
            output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput},outputs::ExactModeKey};
        let m=(ExactModeKey{width:1280,height:800,refresh_millihz:74994},
            ExactModeKey{width:1051,height:701,refresh_millihz:60017});
        let mut current=ScaledDesktopLayout::default();
        current.reconfigure(vec![
            ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
                scale:OutputScale120::new(120).unwrap()},
            ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1051,physical_height:701,
                scale:OutputScale120::new(180).unwrap()},
        ]).unwrap();
        let (raw,portrait,viewport)=stage_horizontal_oriented_mode_layout(
            &current,&[(43,m.1,Degrees270),(36,m.0,Degrees90)]).unwrap();
        assert_eq!(viewport.size(),(1268,701));
        assert_eq!(raw.iter().map(|(id,mode,_)|(*id,*mode)).collect::<Vec<_>>(),[(36,m.0),(43,m.1)]);
        let right=portrait.logical().get(43).unwrap();
        assert_eq!((right.x,right.y,right.width,right.height),(800,0,468,701));
        assert_eq!(raw[1].2.damage(right.x,right.y,right.width,right.height),
            Some(DamageRect{x:0,y:0,width:1051,height:701}));
        assert_eq!(portrait.damage(right.x,right.y,right.width,right.height),
            [(43,DamageRect{x:0,y:0,width:1051,height:701})]);
        assert_eq!(portrait.projections()[1],raw[1].2);
        let restore=[(36,m.0,Normal),(43,m.1,Normal)];
        let (_,roundtrip,original)=stage_horizontal_oriented_mode_layout(&portrait,&restore).unwrap();
        assert_eq!(roundtrip.outputs(),current.outputs());
        assert_eq!(original.size(),(1981,468));
        assert!(stage_horizontal_oriented_mode_layout(&current,&[(36,m.0,Degrees90),(36,m.1,Degrees270)]).is_err());
    }

    #[test]
    fn expired_mode_reuses_new_pixels_at_the_exact_original_geometry() {
        let old=GpuRect{x:1300,y:190,width:20,height:30};
        let trial=GpuRect{x:1050,..old};
        let mut baseline=RecoverableLogicalScene::default();
        baseline.upsert(1,old,pixels(1)).unwrap();
        let mut candidate=baseline.clone();
        candidate.upsert(1,trial,pixels(8)).unwrap();
        let restored=candidate.restore_mode_geometry(&baseline).unwrap();
        assert_eq!(restored.get(1).unwrap().rect,old);
        assert!(std::ptr::eq(restored.get(1).unwrap().pixels(),candidate.get(1).unwrap().pixels()));
        assert_ne!(restored.get(1).unwrap().pixels(),baseline.get(1).unwrap().pixels());
        candidate.set_visible(1,false).unwrap();
        assert!(candidate.restore_mode_geometry(&baseline).is_err());
    }

    #[test]
    fn invalid_source_or_position_leaves_previous_window_intact() {
        let mut scene=RecoverableLogicalScene::default();
        let rect=GpuRect{x:0,y:0,width:20,height:20};
        scene.upsert(1,rect,pixels(7)).unwrap();
        let mut bad=pixels(8);
        bad.data.pop();
        assert!(scene.upsert(1,rect,bad).is_err());
        assert!(scene.move_to(1,i32::MAX,0).is_err());
        assert_eq!(scene.get(1).unwrap().rect,rect);
        assert_eq!(scene.get(1).unwrap().pixels().data,vec![7;16]);
    }
}


/// Confirmed SHM backing for a real retained GPU scene. A DMA-BUF update
/// explicitly removes stale CPU pixels. This store never claims that an
/// unbacked DMA-BUF window can be restored from its previous SHM commit.
#[derive(Debug,Default)]
pub struct ConfirmedShmRecovery {
    scene:RecoverableLogicalScene,
    unbacked:BTreeSet<u64>,
}
/// Owned by the Wayland session rather than the EGL/KMS worker. The
/// renderer locks it only after verified scanout, never during a GPU wait.
/// A future worker must validate live surface identities before replay;
/// possession of this cache alone is not a scanout or buffer-release permit.
pub type SharedShmRecovery=std::sync::Arc<std::sync::Mutex<ConfirmedShmRecovery>>;

/// An independently staged renderer scene: exact geometry, visibility and
/// stacking plus immutable owned SHM pixels. Neither the old GPU layout nor
/// its EGL objects are needed to consume this plan. A plan does not grant
/// presentation authority; the bridge still has to revalidate its live roles,
/// device lease and first KMS receipt.
pub struct ConfirmedShmReplay {
    snapshot:RecoverableLogicalScene,
    layout:RetainedGpuLayout,
}

impl std::fmt::Debug for ConfirmedShmReplay {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.debug_struct("ConfirmedShmReplay")
            .field("window_count",&self.snapshot.windows().len())
            .finish_non_exhaustive()
    }
}

impl ConfirmedShmReplay {
    pub fn into_parts(self)->(RecoverableLogicalScene,RetainedGpuLayout) {
        (self.snapshot,self.layout)
    }
}

/// Paired first frames for a one-output mode preview. The candidate only
/// translates window origins; the exact previous frame remains pinned for
/// rollback. This does not publish output geometry, release client buffers,
/// or authorize a DRM commit. The compositor must validate the live roles,
/// take a new presentation lease proof, and wait for actual KMS readback.
pub struct ConfirmedShmModeScenes {
    before:ConfirmedShmReplay,
    candidate:ConfirmedShmReplay,
}
impl ConfirmedShmModeScenes {
    pub fn into_parts(self)->(ConfirmedShmReplay,ConfirmedShmReplay) {
        (self.before,self.candidate)
    }
}

impl ConfirmedShmRecovery {
    /// Transfer the multihead presenter's immutable scene only after
    /// its real confirmation. Replay still checks the live role layout.
    pub(crate) fn from_confirmed_multihead_shm(scene:&RecoverableLogicalScene)->Self {
        Self{scene:scene.clone(),unbacked:BTreeSet::new()}
    }

    pub fn scene(&self)->&RecoverableLogicalScene {&self.scene}
    pub fn unbacked(&self)->&BTreeSet<u64> {&self.unbacked}

    /// Plan an all-SHM rebuild at a verified frame boundary. The caller
    /// provides the current authoritative renderer layout and separately
    /// owns its live role and seat guards. Never silently omit a DMA-BUF
    /// window or replay a retired/reused slot. Arc-backed immutable pixels
    /// let the new renderer upload without holding the session mutex.
    pub fn replay_snapshot(&self,layout:&RetainedGpuLayout)
        ->Result<RecoverableLogicalScene,&'static str> {
        if !self.unbacked.is_empty() || self.scene.windows().is_empty() {
            return Err("recovery requires a nonempty fully backed SHM scene");
        }
        let mut live=layout.bottom_to_top();
        for window in self.scene.windows() {
            if live.next()!=Some((window.id,window.rect)) ||
                layout.is_visible(window.id)!=Some(window.visible) ||
                (window.pixels().width,window.pixels().height)!=
                    (window.rect.width as usize,window.rect.height as usize) {
                return Err("recovery backing does not match confirmed live layout");
            }
        }
        if live.next().is_some() {return Err("recovery omitted a live window");}
        Ok(self.scene.clone())
    }
    /// Stage a new layout from the verified snapshot; no stale hidden/stack
    /// entries from the old renderer can leak into the replacement. Treat
    /// clamping or geometry substitution as failure, not a way to make a
    /// corrupted snapshot renderable.
    pub fn prepare_renderer_replay(&self,live:&RetainedGpuLayout)
        ->Result<ConfirmedShmReplay,&'static str> {
        let snapshot=self.replay_snapshot(live)?;
        let mut layout=RetainedGpuLayout::with_viewport(live.viewport());
        for window in snapshot.windows() {
            if layout.geometry(window.id).is_some() {
                return Err("duplicate slot in confirmed SHM replay");
            }
            let rect=window.rect;
            layout.update_buffer(window.id,rect.width,rect.height)?;
            layout.move_to(window.id,rect.x,rect.y)?;
            layout.set_visible(window.id,window.visible)?;
            if layout.geometry(window.id)!=Some(rect) {
                return Err("confirmed SHM replay would change window geometry");
            }
        }
        if layout.bottom_to_top().ne(live.bottom_to_top()) ||
           layout.bottom_to_top().any(|(slot,_)|layout.is_visible(slot)!=live.is_visible(slot)) {
            return Err("confirmed SHM replay inventory differs from the original");
        }
        Ok(ConfirmedShmReplay{snapshot,layout})
    }

    /// A replay handed to a replacement worker must still refer to the
    /// exact immutable confirmed pixels, not just matching slot geometry.
    /// This also rejects a plan prepared before a same-size buffer update.
    pub fn validate_renderer_replay(&self,plan:&ConfirmedShmReplay)
        ->Result<(),&'static str> {
        let confirmed=self.replay_snapshot(&plan.layout)?;
        let planned=plan.snapshot.windows();
        if confirmed.windows().len()!=planned.len() ||
           confirmed.windows().iter().zip(planned.iter()).any(|(live,staged)|{
               live.id!=staged.id || live.rect!=staged.rect || live.visible!=staged.visible ||
                   !std::ptr::eq(live.pixels(),staged.pixels())
           }) {
            return Err("stale confirmed SHM replay plan");
        }
        Ok(())
    }

    /// Recheck both the Wayland-owned layout and the immutable backing at
    /// the handoff boundary. Matching cached pixels alone cannot establish
    /// that the current live windows are still in the same scene.
    pub fn validate_live_renderer_replay(
        &self,live:&RetainedGpuLayout,plan:&ConfirmedShmReplay,
    )->Result<(),&'static str> {
        if live.viewport()!=plan.layout.viewport() ||
           live.bottom_to_top().ne(plan.layout.bottom_to_top()) ||
           live.bottom_to_top().any(|(slot,_)|live.is_visible(slot)!=plan.layout.is_visible(slot)) {
            return Err("live layout changed since confirmed SHM replay was staged");
        }
        self.validate_renderer_replay(plan)
    }

    /// Prepare reversible geometry from a fully confirmed SHM scene.
    /// No pixel data is copied; both layouts retain the same immutable
    /// sources, including hidden windows. Do not start a preview if an
    /// independently backed GPU buffer or an oversized window is present.
    pub fn prepare_mode_scenes(&self,live:&RetainedGpuLayout,viewport:GpuViewport)
        ->Result<ConfirmedShmModeScenes,&'static str> {
        let before=self.prepare_renderer_replay(live)?;
        let layout=before.layout.stage_viewport(viewport)?;
        let mut snapshot=before.snapshot.clone();
        for window in &mut snapshot.windows {
            window.rect=layout.geometry(window.id).ok_or("missing staged preview role")?;
        }
        Ok(ConfirmedShmModeScenes{before,candidate:ConfirmedShmReplay{snapshot,layout}})
    }

    /// Recheck immediately before the first modeset. The same geometry
    /// with newer pixels, a different viewport, or a stale visibility or
    /// stack order invalidates the plan. Callers must also recheck role
    /// identity and serialize it against pending client presentations.
    pub fn validate_mode_scenes(&self,live:&RetainedGpuLayout,plan:&ConfirmedShmModeScenes)
        ->Result<(),&'static str> {
        let before=&plan.before.layout;
        if live.viewport()!=before.viewport() || live.bottom_to_top().ne(before.bottom_to_top()) ||
            live.bottom_to_top().any(|(slot,_)|live.is_visible(slot)!=before.is_visible(slot)) {
            return Err("live layout changed after mode preview was staged");
        }
        self.validate_renderer_replay(&plan.before)
    }

    /// Verify the exact partition of the current scene into SHM and
    /// independently backed GPU windows. The GPU caller must additionally
    /// check the actual allocation formats/dimensions and DRM epoch.
    /// No missing or duplicate source is allowed, including hidden windows.
    pub fn replay_mixed_snapshot(&self,layout:&RetainedGpuLayout,
        dma_slots:&BTreeSet<u64>)->Result<RecoverableLogicalScene,&'static str> {
        if dma_slots.is_empty() || self.scene.windows().is_empty() ||
            &self.unbacked!=dma_slots {
            return Err("mixed replay requires complete SHM and DMA backing");
        }
        let mut shm=self.scene.windows().iter();
        let mut seen_dma=BTreeSet::new();
        for (slot,rect) in layout.bottom_to_top() {
            if dma_slots.contains(&slot) {
                if self.scene.get(slot).is_some() || !seen_dma.insert(slot) {
                    return Err("duplicate mixed recovery source");
                }
            } else {
                let window=shm.next().ok_or("missing SHM replay source")?;
                if (window.id,window.rect)!=(slot,rect) ||
                    layout.is_visible(slot)!=Some(window.visible) ||
                    (window.pixels().width,window.pixels().height)!=
                        (rect.width as usize,rect.height as usize) {
                    return Err("mixed recovery backing differs from live layout");
                }
            }
        }
        if shm.next().is_some() || &seen_dma!=dma_slots {
            return Err("mixed recovery includes stale windows");
        }
        Ok(self.scene.clone())
    }
    /// A role destroyed while no renderer is running must not be replayed.
    pub fn forget(&mut self,slot:u64) {
        self.scene.remove(slot);
        self.unbacked.remove(&slot);
    }
    /// Only call after a matching real renderer/KMS receipt. New pixels
    /// are transferred from the already owned SHM upload, without copying.
    pub fn confirm_shm(&mut self,slot:u64,layout:&RetainedGpuLayout,
        source:crate::owned_shm::RetainedShmPixels)->Result<(),&'static str> {
        let rect=layout.geometry(slot).ok_or("missing confirmed SHM geometry")?;
        self.scene.upsert(slot,rect,source.into_owned_pixels())?;
        self.unbacked.remove(&slot);
        self.sync_layout(layout)
    }
    pub fn confirm_dmabuf(&mut self,slot:u64,layout:&RetainedGpuLayout)->Result<(),&'static str> {
        self.scene.remove(slot);
        self.unbacked.insert(slot);
        self.sync_layout(layout)
    }
    /// Reconcile confirmed position, visibility, stack and removals from
    /// the compositor's authoritative layout, not untrusted client IDs.
    pub fn sync_layout(&mut self,layout:&RetainedGpuLayout)->Result<(),&'static str> {
        let order=layout.bottom_to_top().map(|(slot,_)|slot).collect::<Vec<_>>();
        let retired=self.scene.windows().iter().filter(|w|!order.contains(&w.id))
            .map(|w|w.id).collect::<Vec<_>>();
        for slot in retired {self.scene.remove(slot);}
        self.unbacked.retain(|slot|order.contains(slot));
        for (slot,rect) in layout.bottom_to_top() {
            if let Some(window)=self.scene.windows.iter_mut().find(|w|w.id==slot) {
                window.rect=rect;
                window.visible=layout.is_visible(slot).ok_or("missing recovery visibility")?;
            } else {
                self.unbacked.insert(slot);
            }
        }
        self.scene.windows.sort_by_key(|w|order.iter().position(|id|*id==w.id)
            .expect("retired recovery slots removed"));
        Ok(())
    }
}

#[cfg(test)]
mod confirmed_shm_tests {
    use super::*;
    use smithay::{reexports::wayland_server::protocol::wl_shm,
        wayland::shm::BufferData};
    #[test]
    fn session_backing_survives_worker_exit_and_can_forget_retired_roles() {
        let session:SharedShmRecovery=Default::default();
        let worker=session.clone();
        std::thread::spawn(move || {
            let mut layout=RetainedGpuLayout::default();
            layout.update_buffer(1,2,2).unwrap();
            let bytes=[23u8;16];
            let source=crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap();
            worker.lock().unwrap().confirm_shm(1,&layout,source).unwrap();
        }).join().unwrap();
        assert_eq!(std::sync::Arc::strong_count(&session),1);
        let mut cache=session.lock().unwrap();
        assert_eq!(cache.scene().get(1).unwrap().pixels().data[0],23);
        cache.forget(1);
        assert!(cache.scene().windows().is_empty());
        assert_eq!(cache.scene().used_bytes(),0);
    }
    #[test]
    fn stage_a_fresh_layout_with_hidden_moved_and_noncontiguous_roles() {
        let mut live=RetainedGpuLayout::default();
        let mut cache=ConfirmedShmRecovery::default();
        for slot in [1u64,5,7] {
            live.update_buffer(slot,2,2).unwrap();
            let bytes=[slot as u8;16];
            let source=crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap();
            cache.confirm_shm(slot,&live,source).unwrap();
        }
        live.move_to(1,604,380).unwrap();
        live.raise(1).unwrap();
        live.set_visible(5,false).unwrap();
        // Confirming pixels does not authorize an unsynchronized new layout.
        assert!(cache.prepare_renderer_replay(&live).is_err());
        cache.sync_layout(&live).unwrap();
        let plan=cache.prepare_renderer_replay(&live).unwrap();
        cache.validate_live_renderer_replay(&live,&plan).unwrap();
        let mut moved=live.clone();
        moved.move_to(1,604,440).unwrap();
        assert_eq!(cache.validate_live_renderer_replay(&moved,&plan),
            Err("live layout changed since confirmed SHM replay was staged"));
        cache.validate_renderer_replay(&plan).unwrap();
        let (snapshot,rebuilt)=plan.into_parts();
        assert_eq!(rebuilt.bottom_to_top().map(|(slot,_)|slot).collect::<Vec<_>>(),[5,7,1]);
        assert_eq!(rebuilt.is_visible(5),Some(false));
        assert_eq!(rebuilt.geometry(1),live.geometry(1));
        assert_eq!(rebuilt.hit_test(604.0,380.0),Some(1));
        for id in [1u64,5,7] {
            assert!(std::ptr::eq(snapshot.get(id).unwrap().pixels(),
                cache.scene().get(id).unwrap().pixels()));
        }
        cache.confirm_dmabuf(7,&live).unwrap();
        assert!(cache.prepare_renderer_replay(&live).is_err());
        cache.forget(7);
        // No backing marker left, but the live role still has no owned pixels.
        assert!(cache.prepare_renderer_replay(&live).is_err());
    }

    #[test]
    fn replay_rejects_replaced_pixels_in_the_same_geometry() {
        let mut layout=RetainedGpuLayout::default();
        layout.update_buffer(1,2,2).unwrap();
        let mut cache=ConfirmedShmRecovery::default();
        let source=|value| {
            let bytes=[value;16];
            crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap()
        };
        cache.confirm_shm(1,&layout,source(23)).unwrap();
        let plan=cache.prepare_renderer_replay(&layout).unwrap();
        cache.validate_renderer_replay(&plan).unwrap();
        cache.confirm_shm(1,&layout,source(37)).unwrap();
        assert_eq!(cache.validate_renderer_replay(&plan),Err("stale confirmed SHM replay plan"));
        cache.validate_renderer_replay(&cache.prepare_renderer_replay(&layout).unwrap()).unwrap();
        cache.confirm_dmabuf(1,&layout).unwrap();
        assert!(cache.validate_renderer_replay(&plan).is_err());
    }

    #[test]
    fn mode_preview_pins_both_geometries_and_shares_owned_pixels() {
        let mut live=RetainedGpuLayout::default();
        let mut cache=ConfirmedShmRecovery::default();
        for slot in [1u64,5] {
            live.update_buffer(slot,2,2).unwrap();
            let bytes=[slot as u8;16];
            let source=crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap();
            cache.confirm_shm(slot,&live,source).unwrap();
        }
        live.move_to(5,1250,785).unwrap();
        live.raise(1).unwrap();
        live.set_visible(5,false).unwrap();
        cache.sync_layout(&live).unwrap();
        let viewport=GpuViewport::new(1024,768).unwrap();
        let plan=cache.prepare_mode_scenes(&live,viewport).unwrap();
        cache.validate_mode_scenes(&live,&plan).unwrap();
        let (before,candidate)=plan.into_parts();
        let (rollback,original)=before.into_parts();
        let (preview,reflow)=candidate.into_parts();
        assert_eq!(original.geometry(5),Some(GpuRect{x:1250,y:785,width:2,height:2}));
        assert_eq!(reflow.geometry(5),Some(GpuRect{x:1016,y:760,width:2,height:2}));
        assert_eq!(reflow.viewport(),viewport);
        assert_eq!(reflow.is_visible(5),Some(false));
        assert_eq!(preview.windows().iter().map(|w|w.id).collect::<Vec<_>>(),[5,1]);
        for id in [1,5] {
            assert!(std::ptr::eq(rollback.get(id).unwrap().pixels(),preview.get(id).unwrap().pixels()));
            assert_eq!(preview.get(id).unwrap().rect,reflow.geometry(id).unwrap());
            assert_eq!(rollback.get(id).unwrap().rect,live.geometry(id).unwrap());
        }
        assert_eq!(preview.used_bytes(),rollback.used_bytes());
    }

    #[test]
    fn mode_preview_rejects_stale_backing_or_geometry_and_missing_contents() {
        let mut live=RetainedGpuLayout::default();
        live.update_buffer(1,2,2).unwrap();
        let mut cache=ConfirmedShmRecovery::default();
        let source=|value| {
            let bytes=[value;16];
            crate::owned_shm::copy_retained_gpu_client_shm(bytes.as_ptr(),bytes.len(),
                BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap()
        };
        let viewport=GpuViewport::new(1024,768).unwrap();
        assert!(cache.prepare_mode_scenes(&live,viewport).is_err());
        cache.confirm_shm(1,&live,source(12)).unwrap();
        let plan=cache.prepare_mode_scenes(&live,viewport).unwrap();
        let other_viewport=live.stage_viewport(GpuViewport::new(1280,900).unwrap()).unwrap();
        assert!(cache.validate_mode_scenes(&other_viewport,&plan).is_err());
        cache.confirm_shm(1,&live,source(13)).unwrap();
        assert!(cache.validate_mode_scenes(&live,&plan).is_err());
        let next=cache.prepare_mode_scenes(&live,viewport).unwrap();
        live.set_visible(1,false).unwrap();
        assert!(cache.validate_mode_scenes(&live,&next).is_err());
        cache.confirm_dmabuf(1,&live).unwrap();
        assert!(cache.prepare_mode_scenes(&live,viewport).is_err());
    }

    #[test]
    fn confirmed_shm_to_dmabuf_transition_never_restores_stale_pixels() {
        let mut layout=RetainedGpuLayout::default();
        layout.update_buffer(1,2,2).unwrap();
        layout.update_buffer(2,2,2).unwrap();
        let data=[11u8;16];
        let source=||crate::owned_shm::copy_retained_gpu_client_shm(data.as_ptr(),data.len(),
            BufferData{width:2,height:2,stride:8,offset:0,format:wl_shm::Format::Xrgb8888}).unwrap();
        let mut cache=ConfirmedShmRecovery::default();
        cache.confirm_shm(1,&layout,source()).unwrap();
        assert_eq!(cache.scene().windows().len(),1);
        assert!(cache.unbacked().contains(&2));
        cache.confirm_shm(2,&layout,source()).unwrap();
        let snapshot=cache.replay_snapshot(&layout).unwrap();
        assert!(std::ptr::eq(snapshot.get(1).unwrap().pixels(),
            cache.scene().get(1).unwrap().pixels()));
        layout.raise(1).unwrap();
        assert!(cache.replay_snapshot(&layout).is_err());
        layout.set_visible(2,false).unwrap();
        cache.sync_layout(&layout).unwrap();
        assert_eq!(cache.scene().windows().iter().map(|w|w.id).collect::<Vec<_>>(),[2,1]);
        assert!(!cache.scene().get(2).unwrap().visible);
        cache.confirm_dmabuf(1,&layout).unwrap();
        assert!(cache.replay_snapshot(&layout).is_err());
        assert!(cache.scene().get(1).is_none());
        assert!(cache.unbacked().contains(&1));
        assert!(cache.replay_mixed_snapshot(&layout,&[1].into_iter().collect()).is_ok());
        assert!(cache.replay_mixed_snapshot(&layout,&[2].into_iter().collect()).is_err());
        assert!(cache.replay_mixed_snapshot(&layout,&[1,2].into_iter().collect()).is_err());
        layout.move_to(2,400,300).unwrap();
        assert!(cache.replay_mixed_snapshot(&layout,&[1].into_iter().collect()).is_err());
        cache.sync_layout(&layout).unwrap();
        assert!(cache.replay_mixed_snapshot(&layout,&[1].into_iter().collect()).is_ok());
        layout.remove(1);
        cache.sync_layout(&layout).unwrap();
        assert!(cache.unbacked().is_empty());
    }
}

#[cfg(test)]
#[test]
fn surviving_projection_keeps_physical_mode_separate_from_logical_window_and_pointer_bounds() {
    use crate::{native_mode_preview::OutputOrientation::{Normal,Degrees90},
        output_scale::{OutputScale120,ScaledOutput,ScanoutProjection}};
    let native=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let viewport=|head,orientation,connector|GpuViewport::for_single_origin_projection(
        ScanoutProjection::new(head,orientation).unwrap(),connector);
    assert_eq!(viewport(native,Normal,36).unwrap().size(),(1280,800));
    let fractional=ScaledOutput{scale:OutputScale120::new(180).unwrap(),..native};
    let upright=viewport(fractional,Normal,36).unwrap();
    assert_eq!(upright.size(),(854,534));
    assert_eq!(upright.clamp_pointer(1279.0,799.0),(853.0,533.0));
    let rotated=ScanoutProjection::new(fractional,Degrees90).unwrap();
    assert_eq!(rotated.native_head(),fractional);
    assert_eq!(GpuViewport::for_single_origin_projection(rotated,36).unwrap().size(),(534,854));
    assert!(viewport(fractional,Normal,43).is_err());
    assert!(viewport(ScaledOutput{logical_x:-1200,..fractional},Normal,36).is_err());
}

#[cfg(test)]
#[test]
fn translated_diagnostic_keeps_raw_timings_and_rotates_only_the_right_projection() {
    use crate::{native_mode_preview::OutputOrientation::{Normal,Degrees90,Degrees180},
        output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput},outputs::ExactModeKey};
    let scale=OutputScale120::new(120).unwrap();
    let left=ScaledOutput{id:36,logical_x:64,logical_y:0,physical_width:1280,physical_height:800,scale};
    let right=ScaledOutput{id:43,logical_x:1344,physical_width:1024,physical_height:768,..left};
    let a=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
    let b=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
    let modes=[(36,a,Normal),(43,b,Degrees180)];
    let stage=|current:&ScaledDesktopLayout,modes:&[(u32,ExactModeKey,crate::native_mode_preview::OutputOrientation)]|
        stage_horizontal_oriented_mode_layout_anchored(
        current,modes,HorizontalPreviewAnchor::Translated64);
    let mut current=ScaledDesktopLayout::default();
    current.reconfigure(vec![right,left]).unwrap();
    assert!(stage_horizontal_oriented_mode_layout(&current,&modes).is_err());
    let (outputs,changed,viewport)=stage(&current,&modes).unwrap();
    assert_eq!((outputs[0].0,outputs[0].1,outputs[0].2.native_head()),(36,a,left));
    assert_eq!((outputs[1].0,outputs[1].1,outputs[1].2.native_head()),(43,b,right));
    assert_eq!(outputs[0].2.orientation(),Normal);
    assert_eq!(outputs[1].2.orientation(),Degrees180);
    assert_eq!(viewport.size(),(2368,768));
    assert_eq!(current.logical().outputs(),changed.logical().outputs());
    assert_eq!(current.projections()[1].orientation(),Normal);
    let (_,restored,_)=stage(&changed,&[(36,a,Normal),(43,b,Normal)]).unwrap();
    assert_eq!(restored.projections(),current.projections());
    for bad in [[(36,a,Degrees180),(43,b,Normal)],[(36,a,Normal),(43,b,Degrees90)],
        [(36,a,Normal),(43,ExactModeKey{refresh_millihz:60000,..b},Degrees180)]] {
        assert!(stage(&current,&bad).is_err());
    }
    current.reconfigure(vec![left,ScaledOutput{logical_x:1345,..right}]).unwrap();
    assert!(stage(&current,&modes).is_err());
}

#[cfg(test)]
#[test]
fn installed_scale_plan_withdrawal_preserves_oversized_and_hidden_original_pixels() {
    use crate::{layer_surface_layout::{Anchors,Insets,LayerRequest,LayerReflowRole,PreparedLayerWithdrawal,ShellLayer},
        native_mode_preview::OutputOrientation::Normal,
        output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,ScanoutProjection},
        owned_shm::{OwnedClientPixels,AlphaType}};
    let projection=|id,x,w,h,scale|ScanoutProjection::new(ScaledOutput{id,logical_x:x,logical_y:0,
        physical_width:w,physical_height:h,scale:OutputScale120::new(scale).unwrap()},Normal).unwrap();
    let mut before=ScaledDesktopLayout::default();
    before.reconfigure_projected(vec![projection(1,0,1280,800,120),projection(2,1280,1024,768,180)]).unwrap();
    let mut after=before.clone();
    after.reconfigure_projected(vec![projection(2,0,1024,768,180)]).unwrap();
    let panel=LayerRequest{layer:ShellLayer::Top,anchors:Anchors{top:true,left:true,right:true,bottom:false},
        width:0,height:40,margins:Insets::default(),exclusive_zone:40};
    let desktop=LayerRequest{layer:ShellLayer::Background,anchors:Anchors{top:true,bottom:true,left:true,right:true},
        width:0,height:0,margins:Insets::default(),exclusive_zone:0};
    let roles=[
        LayerReflowRole{slot:1,connector:1,request:panel,original:GpuRect{x:0,y:0,width:1280,height:40}},
        LayerReflowRole{slot:2,connector:1,request:desktop,original:GpuRect{x:0,y:0,width:1280,height:800}},
    ];
    let mut live=RecoverableLogicalScene::default();
    let pixels=|n|OwnedClientPixels{width:120,height:80,alpha:AlphaType::Opaque,data:vec![n;120*80*4]};
    live.upsert_layer(1,roles[0].original,pixels(1),1,ShellLayer::Top).unwrap();
    live.upsert_layer(2,roles[1].original,pixels(2),1,ShellLayer::Background).unwrap();
    let oversized=GpuRect{x:100,y:80,width:700,height:550};
    live.upsert(3,oversized,pixels(3)).unwrap();
    live.upsert(4,GpuRect{x:1350,y:60,width:120,height:80},pixels(4)).unwrap();
    live.set_visible(4,false).unwrap();
    let plan=PreparedLayerWithdrawal::prepare(&before,&after,1,&roles).unwrap();
    let staged=live.stage_installed_withdrawal(&before,&after,GpuViewport::new(683,512).unwrap(),&plan).unwrap();
    assert_eq!(staged.get(1).unwrap().layer_output(),Some(2));
    assert_eq!(staged.get(2).unwrap().rect,GpuRect{x:0,y:0,width:683,height:512});
    assert_eq!((staged.get(3).unwrap().rect.width,staged.get(3).unwrap().rect.height),(700,550));
    assert!(!staged.get(4).unwrap().visible);
    assert_eq!(staged.get(4).unwrap().rect.x,70);
    assert!(staged.windows().iter().zip(live.windows()).all(|(new,old)|
        new.id==old.id && std::ptr::eq(new.pixels(),old.pixels())));
    let mut bridge=RetainedGpuLayout::with_viewport(GpuViewport::new(1963,800).unwrap());
    bridge.update_buffer(3,700,550).unwrap();
    // Independently stage retained app layout from its actual position.
    let before_rect=bridge.geometry(3).unwrap();
    let mut same=RecoverableLogicalScene::default();
    same.upsert(3,before_rect,pixels(3)).unwrap();
    let planned=GpuViewport::new(683,512).unwrap().stage_withdrawal_rect(before_rect,&before,true).unwrap();
    let mut bridge=bridge.stage_installed_withdrawal(&before,&after,GpuViewport::new(683,512).unwrap(),1).unwrap();
    assert_eq!(bridge.geometry(3),Some(planned));
    assert_eq!(bridge.update_buffer(3,700,550).unwrap(),planned);
    assert!(bridge.update_buffer(5,700,550).is_err());
}

#[cfg(test)]
#[test]
fn installed_scale_plan_reconnect_keeps_latest_relocated_app_and_shell_geometry() {
    use crate::{native_mode_preview::OutputOrientation::Normal,
        output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,ScanoutProjection},
        owned_shm::{OwnedClientPixels,AlphaType},layer_surface_layout::ShellLayer};
    let projection=|id,x,w,h,scale|ScanoutProjection::new(ScaledOutput{id,logical_x:x,logical_y:0,
        physical_width:w,physical_height:h,scale:OutputScale120::new(scale).unwrap()},Normal).unwrap();
    let mut before=ScaledDesktopLayout::default();
    before.reconfigure_projected(vec![projection(2,0,1024,768,180)]).unwrap();
    let (after,viewport)=stage_installed_reconnect_layout(&before,projection(1,0,1280,800,120)).unwrap();
    assert_eq!(viewport.size(),(1963,800));
    assert_eq!(after.projections().iter().find(|projection|projection.native_head().id==2),before.projections().first());
    assert_eq!(after.logical().get(1).unwrap().x,683);
    let mut bridge=RetainedGpuLayout::with_viewport(GpuViewport::new(683,512).unwrap());
    bridge.update_buffer(3,360,224).unwrap();
    let rect=bridge.geometry(3).unwrap();
    let mut renderer=RecoverableLogicalScene::default();
    let pixels=|n|OwnedClientPixels{width:120,height:80,alpha:AlphaType::Opaque,data:vec![n;120*80*4]};
    renderer.upsert_layer(1,GpuRect{x:0,y:0,width:683,height:40},pixels(1),2,ShellLayer::Top).unwrap();
    renderer.upsert(3,rect,pixels(3)).unwrap();
    let next=bridge.stage_installed_reconnect(&before,&after,viewport).unwrap();
    let retained=renderer.stage_installed_reconnect(&before,&after,viewport).unwrap();
    assert_eq!(next.geometry(3),Some(rect));
    assert_eq!(retained.get(3).unwrap().rect,rect);
    assert_eq!(retained.get(1).unwrap().layer_output(),Some(2));
    assert!(std::ptr::eq(renderer.get(3).unwrap().pixels(),retained.get(3).unwrap().pixels()));
    let mut wrong=before.clone();
    wrong.reconfigure_projected(vec![projection(2,0,1024,768,120),projection(1,1024,1280,800,120)]).unwrap();
    assert!(bridge.stage_installed_reconnect(&before,&wrong,GpuViewport::new(2304,800).unwrap()).is_err());
}
