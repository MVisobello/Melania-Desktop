//! Bounded work-area and anchor policy for future native wlr-layer-shell.
//! This pure model does not import real layer buffers or submit KMS frames.
use crate::scene::Layer;

pub const MAX_LAYER_SIDE:u32=8192;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ShellLayer {Background,Bottom,Top,Overlay}
impl ShellLayer {
    pub fn scene_layer(self)->Layer {
        match self {
            Self::Background=>Layer::Background,
            Self::Bottom=>Layer::Bottom,
            Self::Top=>Layer::Top,
            Self::Overlay=>Layer::Overlay,
        }
    }
}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Anchors {pub top:bool,pub bottom:bool,pub left:bool,pub right:bool}
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct Insets {pub top:i32,pub right:i32,pub bottom:i32,pub left:i32}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum Edge {Top,Bottom,Left,Right}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LayerRequest {
    pub layer:ShellLayer,pub anchors:Anchors,
    /// Zero requests stretching between opposite anchored edges.
    pub width:u32,pub height:u32,pub margins:Insets,pub exclusive_zone:i32,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Rect {pub x:i32,pub y:i32,pub width:u32,pub height:u32}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct Reservation {pub edge:Edge,pub pixels:u32}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LayerPlacement {
    pub rect:Rect,pub layer:ShellLayer,pub reservation:Option<Reservation>,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum LayoutError {
    InvalidOutput,InvalidDimensions,InvalidAnchor,InvalidMargins,
    NoRoom,AmbiguousExclusiveEdge,
}

/// Intersection in desktop-global logical coordinates. A renderer uses
/// the complete surface rectangle to sample its texture, but only the
/// pixels in this intersection are attributable to the selected output.
pub(crate) fn clip_to_output(rect:crate::retained_gpu_layout::GpuRect,
    output:crate::output_layout::DisplayRect)->Option<crate::retained_gpu_layout::GpuRect> {
    use crate::retained_gpu_layout::GpuRect;
    if !output.valid() || rect.width<=0 || rect.height<=0 {return None;}
    let x=rect.x.max(output.x);
    let y=rect.y.max(output.y);
    let right=(i64::from(rect.x)+i64::from(rect.width))
        .min(i64::from(output.x)+i64::from(output.width));
    let bottom=(i64::from(rect.y)+i64::from(rect.height))
        .min(i64::from(output.y)+i64::from(output.height));
    let width=i32::try_from(right-i64::from(x)).ok()?;
    let height=i32::try_from(bottom-i64::from(y)).ok()?;
    (width>0 && height>0).then_some(GpuRect{x,y,width,height})
}

/// Translate a server-configured anchor from output-local coordinates to
/// desktop space without discarding clipped source pixels. A mapped layer
/// which slides fully off its output must retire through a separate action.
pub(crate) fn place_on_output(r:LayerRequest,output:crate::output_layout::DisplayRect)
    ->Result<(crate::retained_gpu_layout::GpuRect,Option<crate::retained_gpu_layout::GpuRect>),LayoutError> {
    use crate::retained_gpu_layout::GpuRect;
    if !output.valid(){return Err(LayoutError::InvalidOutput);}
    let r=place(r,output.width,output.height)?.rect;
    let rect=GpuRect {
        x:output.x.checked_add(r.x).ok_or(LayoutError::InvalidDimensions)?,
        y:output.y.checked_add(r.y).ok_or(LayoutError::InvalidDimensions)?,
        width:i32::try_from(r.width).map_err(|_|LayoutError::InvalidDimensions)?,
        height:i32::try_from(r.height).map_err(|_|LayoutError::InvalidDimensions)?,
    };
    Ok((rect,clip_to_output(rect,output)))
}

/// Place a non-reserving bottom-left overlay above the actual panel pixels.
/// The caller must pass the confirmed logical footprint on the same live
/// connector; a missing, clipped elsewhere or stale panel is not a fallback.
pub(crate) fn place_above_bottom_panel(
    request: LayerRequest,
    output: crate::output_layout::DisplayRect,
    panel: crate::retained_gpu_layout::GpuRect,
) -> Result<(crate::retained_gpu_layout::GpuRect,Option<crate::retained_gpu_layout::GpuRect>),LayoutError> {
    if request.layer != ShellLayer::Overlay || request.exclusive_zone != 0 || request.margins.bottom < 0 ||
        !request.anchors.bottom || !request.anchors.left ||
        request.anchors.top || request.anchors.right {
        return Err(LayoutError::InvalidAnchor);
    }
    let bottom = i64::from(output.y) + i64::from(output.height);
    if !output.valid() || panel.x != output.x || Some(panel.width) != i32::try_from(output.width).ok() ||
        i64::from(panel.y) + i64::from(panel.height) != bottom || panel.height <= 0 ||
        panel.y <= output.y {
        return Err(LayoutError::InvalidOutput);
    }
    let usable_height = u32::try_from(i64::from(panel.y) - i64::from(output.y))
        .map_err(|_| LayoutError::InvalidOutput)?;
    let usable = crate::output_layout::DisplayRect { height: usable_height, ..output };
    place_on_output(request, usable)
}

#[cfg(test)]
#[test]
fn retained_overlay_uses_confirmed_bottom_panel_and_hides_offscreen() {
    use crate::{output_layout::DisplayRect, retained_gpu_layout::GpuRect};
    let output = DisplayRect { id: 36, x: 800, y: -50, width: 1280, height: 800 };
    let panel = GpuRect { x: 800, y: 690, width: 1280, height: 60 };
    let mut request = LayerRequest {
        layer: ShellLayer::Overlay,
        anchors: Anchors { bottom: true, left: true, top: false, right: false },
        width: 510, height: 430, margins: Insets { left: 8, bottom: 6, ..Insets::default() },
        exclusive_zone: 0,
    };
    let rect = GpuRect { x: 808, y: 254, width: 510, height: 430 };
    assert_eq!(place_above_bottom_panel(request, output, panel), Ok((rect, Some(rect))));
    assert_eq!(place_above_bottom_panel(request, output, GpuRect { x: 0, ..panel }),
        Err(LayoutError::InvalidOutput));
    assert_eq!(place_above_bottom_panel(request, output, GpuRect { y: 689, ..panel }),
        Err(LayoutError::InvalidOutput));
    request.margins.left = -4000;
    assert_eq!(place_above_bottom_panel(request, output, panel).unwrap().1, None);
    request.exclusive_zone = 1;
    assert_eq!(place_above_bottom_panel(request, output, panel), Err(LayoutError::InvalidAnchor));
}

/// Retained native shell role from the compositor's already confirmed
/// layer binding, never from a Settings client or its claimed output.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LayerReflowRole {
    pub slot:u64,pub connector:u32,pub request:LayerRequest,
    pub original:crate::retained_gpu_layout::GpuRect,
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LayerReflowGeometry {
    pub role:LayerReflowRole,
    pub target:crate::retained_gpu_layout::GpuRect,
}

/// CPU-side layer anchor plan for a same-cohort display transition.
/// An open overlay or clipped role requires its own reservation/retirement
/// transaction and is intentionally not admitted through this first path.
/// The plan does not send a configure, release a buffer or publish KMS.
#[derive(Debug)]
pub struct PreparedLayerReflow {
    revision:u64,
    original:Vec<crate::output_scale::ScanoutProjection>,
    candidate:Vec<crate::output_scale::ScanoutProjection>,
    roles:Vec<LayerReflowGeometry>,
}
impl PreparedLayerReflow {
    pub fn prepare(
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
        roles:&[LayerReflowRole],
    )->Result<Self,LayoutError> {
        if roles.is_empty() || roles.len()>16 || current.projections().len()!=candidate.projections().len() ||
            current.projections().iter().any(|old|!candidate.projections().iter().any(|new|
                old.native_head().id==new.native_head().id)) {
            return Err(LayoutError::InvalidOutput);
        }
        let mut planned=Vec::with_capacity(roles.len());
        for role in roles {
            if role.slot==0 || planned.iter().any(|other:&LayerReflowGeometry|other.role.slot==role.slot) ||
                !matches!(role.request.layer,ShellLayer::Background|ShellLayer::Top) {
                return Err(LayoutError::InvalidAnchor);
            }
            let old=current.logical().get(role.connector).ok_or(LayoutError::InvalidOutput)?;
            let new=candidate.logical().get(role.connector).ok_or(LayoutError::InvalidOutput)?;
            let (before,before_clip)=place_on_output(role.request,old)?;
            let (target,target_clip)=place_on_output(role.request,new)?;
            if before!=role.original || before_clip!=Some(before) || target_clip!=Some(target) {
                return Err(LayoutError::InvalidDimensions);
            }
            planned.push(LayerReflowGeometry{role:*role,target});
        }
        planned.sort_unstable_by_key(|layer|layer.role.slot);
        Ok(Self{revision:current.logical().revision(),original:current.projections().to_vec(),
            candidate:candidate.projections().to_vec(),roles:planned})
    }
    pub fn geometry_if_current<'a>(&'a self,
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
    )->Result<&'a [LayerReflowGeometry],LayoutError>{
        if self.revision!=current.logical().revision() || self.original.as_slice()!=current.projections() ||
            self.candidate.as_slice()!=candidate.projections() {
            return Err(LayoutError::InvalidOutput);
        }
        Ok(&self.roles)
    }
}

/// A separately qualified one-head withdrawal layer plan. Its output
/// membership changes only from an already-admitted original binding;
/// the bridge still has to distinguish automatic server-owned anchors
/// from explicit client-selected outputs (which must be closed/recreated).
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LayerWithdrawalGeometry {
    pub role:LayerReflowRole,
    pub target_connector:u32,
    pub target:crate::retained_gpu_layout::GpuRect,
}
#[derive(Debug)]
pub struct PreparedLayerWithdrawal {
    revision:u64,
    original:Vec<crate::output_scale::ScanoutProjection>,
    candidate:Vec<crate::output_scale::ScanoutProjection>,
    removed:u32,
    survivor:u32,
    roles:Vec<LayerWithdrawalGeometry>,
}
impl PreparedLayerWithdrawal {
    pub fn prepare(
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
        removed:u32,roles:&[LayerReflowRole],
    )->Result<Self,LayoutError> {
        Self::prepare_projected(current,candidate,removed,None,false,roles)
    }

    /// The caller independently pinned a still-active geometry-only
    /// preview on the surviving selected connector. Reflow only to that
    /// exact original projection while retiring the disappeared output.
    pub fn prepare_restoring_survivor(
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
        removed:u32,restore:crate::output_scale::ScanoutProjection,roles:&[LayerReflowRole],
    )->Result<Self,LayoutError> {
        Self::prepare_projected(current,candidate,removed,Some(restore),false,roles)
    }

    /// Independently retained raw resolution rollback of selected
    /// surviving monitor, following actual loss of the other connector.
    pub fn prepare_restoring_raw_survivor(
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
        removed:u32,restore:crate::output_scale::ScanoutProjection,roles:&[LayerReflowRole],
    )->Result<Self,LayoutError> {
        Self::prepare_projected(current,candidate,removed,Some(restore),true,roles)
    }

    fn prepare_projected(
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
        removed:u32,restore:Option<crate::output_scale::ScanoutProjection>,raw_restore:bool,roles:&[LayerReflowRole],
    )->Result<Self,LayoutError> {
        let [next]=candidate.projections() else {return Err(LayoutError::InvalidOutput);};
        let raw=next.native_head();
        if current.projections().len()!=2 || raw.id==removed || (raw.logical_x,raw.logical_y)!=(0,0) ||
            !current.projections().iter().any(|head|head.native_head().id==removed) ||
            roles.is_empty() || roles.len()>16 {
            return Err(LayoutError::InvalidOutput);
        }
        let old=current.projections().iter().find(|head|head.native_head().id==raw.id)
            .ok_or(LayoutError::InvalidOutput)?;
        let matches=if raw_restore {
            restore.is_some_and(|baseline|crate::output_scale::installed_withdrawal_survivor_raw_restore_matches(*old,*next,baseline))
        } else {crate::output_scale::installed_withdrawal_survivor_projection_matches(*old,*next,restore)};
        if !matches {return Err(LayoutError::InvalidOutput);}
        let mut planned=Vec::new();
        for role in roles {
            if role.slot==0 || planned.iter().any(|other:&LayerWithdrawalGeometry|other.role.slot==role.slot) ||
                !matches!(role.request.layer,ShellLayer::Background|ShellLayer::Top) {
                return Err(LayoutError::InvalidAnchor);
            }
            let old=current.logical().get(role.connector).ok_or(LayoutError::InvalidOutput)?;
            let target=candidate.logical().get(raw.id).ok_or(LayoutError::InvalidOutput)?;
            let (before,before_clip)=place_on_output(role.request,old)?;
            let (target,target_clip)=place_on_output(role.request,target)?;
            if before!=role.original || before_clip!=Some(before) || target_clip!=Some(target) {
                return Err(LayoutError::InvalidDimensions);
            }
            planned.push(LayerWithdrawalGeometry{role:*role,target_connector:raw.id,target});
        }
        planned.sort_unstable_by_key(|layer|layer.role.slot);
        Ok(Self{revision:current.logical().revision(),original:current.projections().to_vec(),
            candidate:candidate.projections().to_vec(),removed,survivor:raw.id,roles:planned})
    }
    pub fn removed(&self)->u32 {self.removed}
    pub fn survivor(&self)->u32 {self.survivor}
    pub fn geometry_if_current<'a>(&'a self,
        current:&crate::output_scale::ScaledDesktopLayout,
        candidate:&crate::output_scale::ScaledDesktopLayout,
    )->Result<&'a [LayerWithdrawalGeometry],LayoutError>{
        if self.revision!=current.logical().revision() || self.original.as_slice()!=current.projections() ||
            self.candidate.as_slice()!=candidate.projections() {
            return Err(LayoutError::InvalidOutput);
        }
        Ok(&self.roles)
    }
}

#[cfg(test)]
#[test]
fn installed_scale_plan_withdrawal_reflows_shell_roles_to_exact_surviving_output() {
    use crate::{native_mode_preview::OutputOrientation::Normal,
        output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,ScanoutProjection},
        retained_gpu_layout::GpuRect};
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
    let plan=PreparedLayerWithdrawal::prepare(&before,&after,1,&roles).unwrap();
    let planned=plan.geometry_if_current(&before,&after).unwrap();
    assert_eq!(planned[0].target_connector,2);
    assert_eq!(planned[0].target,GpuRect{x:0,y:0,width:683,height:40});
    assert_eq!(planned[1].target,GpuRect{x:0,y:0,width:683,height:512});
    assert!(PreparedLayerWithdrawal::prepare(&before,&after,2,&roles).is_err());
    let mut wrong=before.clone();
    wrong.reconfigure_projected(vec![projection(2,0,1024,768,150)]).unwrap();
    assert!(PreparedLayerWithdrawal::prepare(&before,&wrong,1,&roles).is_err());
    assert!(plan.geometry_if_current(&before,&wrong).is_err());
    let restored=PreparedLayerWithdrawal::prepare_restoring_survivor(&before,&wrong,1,
        projection(2,1280,1024,768,150),&roles).unwrap();
    let geometry=restored.geometry_if_current(&before,&wrong).unwrap();
    assert_eq!(geometry[1].target,GpuRect{x:0,y:0,width:820,height:615});
}

fn axis(output:i64,length:u32,start:bool,end:bool,
        start_margin:i32,end_margin:i32)->Result<(i32,u32),LayoutError>
{
    if length==0 && !(start && end) {return Err(LayoutError::InvalidAnchor);}
    let span=if length==0 {
        output-i64::from(start_margin)-i64::from(end_margin)
    } else {i64::from(length)};
    if span<1 || span>i64::from(MAX_LAYER_SIDE) {return Err(LayoutError::NoRoom);}
    let pos=match (start,end) {
        (true,false)=>i64::from(start_margin),
        (false,true)=>output-i64::from(end_margin)-span,
        (true,true) if length==0=>i64::from(start_margin),
        (true,true)=>i64::from(start_margin)+
             (output-i64::from(start_margin)-i64::from(end_margin)-span)/2,
        (false,false)=>(output-span)/2,
    };
    let coordinate=i32::try_from(pos).map_err(|_|LayoutError::InvalidDimensions)?;
    Ok((coordinate,span as u32))
}
fn exclusive_edge(a:Anchors)->Option<Edge> {
    // Opposing anchors give no unique edge to exclude from normal work areas.
    if a.top && !a.bottom {Some(Edge::Top)}
    else if a.bottom && !a.top {Some(Edge::Bottom)}
    else if a.left && !a.right {Some(Edge::Left)}
    else if a.right && !a.left {Some(Edge::Right)}
    else {None}
}
/// Compute a safe layer placement on a single output. This does not alter
/// client-owned pixels or claim a native panel has rendered.
pub fn place(r:LayerRequest,output_width:u32,output_height:u32)
    ->Result<LayerPlacement,LayoutError>
{
    if output_width==0 || output_height==0 ||
       output_width>MAX_LAYER_SIDE || output_height>MAX_LAYER_SIDE {
        return Err(LayoutError::InvalidOutput);
    }
    if r.width>MAX_LAYER_SIDE || r.height>MAX_LAYER_SIDE {
        return Err(LayoutError::InvalidDimensions);
    }
    if [r.margins.top,r.margins.right,r.margins.bottom,r.margins.left]
        .iter().any(|m|i64::from(*m).abs()>i64::from(MAX_LAYER_SIDE)) {
        return Err(LayoutError::InvalidMargins);
    }
    let (x,width)=axis(i64::from(output_width),r.width,
        r.anchors.left,r.anchors.right,r.margins.left,r.margins.right)?;
    let (y,height)=axis(i64::from(output_height),r.height,
        r.anchors.top,r.anchors.bottom,r.margins.top,r.margins.bottom)?;
    let reservation=if r.exclusive_zone>0 {
        let edge=exclusive_edge(r.anchors).ok_or(LayoutError::AmbiguousExclusiveEdge)?;
        let margin=match edge {
            Edge::Top=>r.margins.top, Edge::Bottom=>r.margins.bottom,
            Edge::Left=>r.margins.left, Edge::Right=>r.margins.right,
        };
        let px=(i64::from(r.exclusive_zone)+i64::from(margin))
            .max(0).min(i64::from(MAX_LAYER_SIDE)) as u32;
        Some(Reservation{edge,pixels:px})
    } else {None};
    Ok(LayerPlacement{rect:Rect{x,y,width,height},layer:r.layer,reservation})
}
/// Space available for normal toplevels, not the rendered output bounds.
/// Summed zones are saturated, so malicious panels cannot underflow width.
#[derive(Clone,Copy,Debug,Default,PartialEq,Eq)]
pub struct WorkAreaReservations {
    pub top:u32,pub bottom:u32,pub left:u32,pub right:u32,
}
impl WorkAreaReservations {
    pub fn add(&mut self,r:Option<Reservation>) {
        let Some(r)=r else {return;};
        let target=match r.edge {
            Edge::Top=>&mut self.top,Edge::Bottom=>&mut self.bottom,
            Edge::Left=>&mut self.left,Edge::Right=>&mut self.right,
        };
        *target=target.saturating_add(r.pixels);
    }
    pub fn normal_area(self,width:u32,height:u32)->Result<Rect,LayoutError> {
        if width==0 || height==0 || width>MAX_LAYER_SIDE || height>MAX_LAYER_SIDE {
            return Err(LayoutError::InvalidOutput);
        }
        let left=self.left.min(width);
        let top=self.top.min(height);
        let free_width=width.saturating_sub(left).saturating_sub(self.right);
        let free_height=height.saturating_sub(top).saturating_sub(self.bottom);
        if free_width==0 || free_height==0 {return Err(LayoutError::NoRoom);}
        Ok(Rect{x:left as i32,y:top as i32,width:free_width,height:free_height})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scene::{compose,Pixels,Surface};

    fn panel()->LayerRequest {
        LayerRequest{layer:ShellLayer::Top,
            anchors:Anchors{top:true,left:true,right:true,bottom:false},
            width:0,height:40,margins:Insets::default(),exclusive_zone:40}
    }
    #[test]
    fn top_panel_stretches_and_reserves_work_area() {
        let p=place(panel(),1280,800).unwrap();
        assert_eq!(p.rect,Rect{x:0,y:0,width:1280,height:40});
        assert_eq!(p.layer.scene_layer(),Layer::Top);
        let mut work=WorkAreaReservations::default();
        work.add(p.reservation);
        assert_eq!(work.normal_area(1280,800),
                   Ok(Rect{x:0,y:40,width:1280,height:760}));
    }
    #[test]
    fn gtk_taskbar_52px_stretches_and_reserves_bottom_work_area() {
        let request=LayerRequest {
            layer:ShellLayer::Top,
            anchors:Anchors{bottom:true,left:true,right:true,top:false},
            width:0,height:52,margins:Insets::default(),exclusive_zone:52,
        };
        let placed=place(request,1280,800).unwrap();
        assert_eq!(placed.rect,Rect{x:0,y:748,width:1280,height:52});
        assert_eq!(placed.reservation,
                   Some(Reservation{edge:Edge::Bottom,pixels:52}));
        let mut work=WorkAreaReservations::default();
        work.add(placed.reservation);
        assert_eq!(work.normal_area(1280,800),
                   Ok(Rect{x:0,y:0,width:1280,height:748}));
    }
    #[test]
    fn real_gtk_shell_five_surfaces_fit_virtual_output_without_stealing_work_area() {
        // Values come from melania-panel/src/main.rs make_surface calls.
        // This tests placement only; no GTK process or Wayland buffer is used.
        let cases=[
            ("taskbar",ShellLayer::Top,Anchors{bottom:true,left:true,right:true,top:false},
             0,52,0,0,52,Rect{x:0,y:748,width:1280,height:52}),
            ("start",ShellLayer::Overlay,Anchors{left:true,bottom:true,top:false,right:false},
             510,565,8,6,0,Rect{x:8,y:229,width:510,height:565}),
            ("quick",ShellLayer::Overlay,Anchors{right:true,bottom:true,top:false,left:false},
             350,430,12,65,0,Rect{x:918,y:305,width:350,height:430}),
            ("notifications",ShellLayer::Overlay,Anchors{right:true,bottom:true,top:false,left:false},
             380,440,12,65,0,Rect{x:888,y:295,width:380,height:440}),
            ("calendar",ShellLayer::Overlay,Anchors{right:true,bottom:true,top:false,left:false},
             330,315,12,58,0,Rect{x:938,y:427,width:330,height:315}),
        ];
        let mut work=WorkAreaReservations::default();
        for (name,layer,anchors,width,height,left,bottom,zone,expected) in cases {
            let request=LayerRequest {
                layer,anchors,width,height,
                margins:Insets{left,bottom,right:if anchors.right {left} else {0},..Insets::default()},
                exclusive_zone:zone,
            };
            let placed=place(request,1280,800).unwrap();
            assert_eq!(placed.rect,expected,"{name} geometry changed");
            if name=="taskbar" {
                work.add(placed.reservation);
            } else {
                assert_eq!(placed.reservation,None,"{name} must not reserve workspace");
            }
        }
        assert_eq!(work.normal_area(1280,800),
                   Ok(Rect{x:0,y:0,width:1280,height:748}));
    }
    #[test]
    fn bottom_taskbar_margins_and_exclusive_zone() {
        let mut r=panel();
        r.anchors=Anchors{bottom:true,left:true,right:true,top:false};
        r.margins.bottom=4;
        r.exclusive_zone=42;
        let p=place(r,1280,800).unwrap();
        assert_eq!(p.rect,Rect{x:0,y:756,width:1280,height:40});
        assert_eq!(p.reservation,
                   Some(Reservation{edge:Edge::Bottom,pixels:46}));
    }
    #[test]
    fn overlay_centers_and_does_not_reserve() {
        let r=LayerRequest{layer:ShellLayer::Overlay,
            anchors:Anchors::default(),width:400,height:200,
            margins:Insets::default(),exclusive_zone:-1};
        let p=place(r,1280,800).unwrap();
        assert_eq!(p.rect,Rect{x:440,y:300,width:400,height:200});
        assert_eq!(p.reservation,None);
    }
    #[test]
    fn dock_vertical_stretch_and_wallpaper_full_output() {
        let r=LayerRequest{layer:ShellLayer::Bottom,
            anchors:Anchors{left:true,top:true,bottom:true,right:false},
            width:64,height:0,margins:Insets::default(),exclusive_zone:64};
        assert_eq!(place(r,800,600).unwrap().rect,
                   Rect{x:0,y:0,width:64,height:600});
        let mut wall=LayerRequest{layer:ShellLayer::Background,
            anchors:Anchors{top:true,bottom:true,left:true,right:true},
            width:0,height:0,margins:Insets::default(),exclusive_zone:0};
        assert_eq!(place(wall,800,600).unwrap().rect,
                   Rect{x:0,y:0,width:800,height:600});
        wall.exclusive_zone=12;
        assert_eq!(place(wall,800,600),Err(LayoutError::AmbiguousExclusiveEdge));
    }
    #[test]
    fn compositor_scene_layers_put_panel_above_normal_windows() {
        let p=place(panel(),16,12).unwrap();
        let layers=[
            Surface{x:0,y:0,width:16,height:12,layer:Layer::Normal,
                pixels:Pixels::Solid([40,50,60,0])},
            Surface{x:p.rect.x,y:p.rect.y,
                width:p.rect.width as usize,
                height:p.rect.height as usize,
                layer:p.layer.scene_layer(),pixels:Pixels::Solid([80,90,100,0])},
        ];
        let img=compose(16,12,[1,2,3,0],&layers).unwrap();
        assert_eq!(&img[..3],&[80,90,100]);
    }
    #[test]
    fn rejects_invalid_stretch_dimensions_and_margins() {
        let mut r=panel();
        assert_eq!(place(r,0,800),Err(LayoutError::InvalidOutput));
        assert_eq!(place(r,1280,9000),Err(LayoutError::InvalidOutput));
        r.width=9000;
        assert_eq!(place(r,1280,800),Err(LayoutError::InvalidDimensions));
        r.width=0;
        r.anchors.right=false;
        assert_eq!(place(r,1280,800),Err(LayoutError::InvalidAnchor));
        r.anchors.right=true;
        r.margins.left=8193;
        assert_eq!(place(r,1280,800),Err(LayoutError::InvalidMargins));
        r.margins.left=8000;
        assert_eq!(place(r,1280,800),Err(LayoutError::NoRoom));
    }
    #[test]
    fn multiple_panels_saturate_without_negative_work_area() {
        let mut w=WorkAreaReservations::default();
        w.add(Some(Reservation{edge:Edge::Top,pixels:24}));
        w.add(Some(Reservation{edge:Edge::Bottom,pixels:42}));
        w.add(Some(Reservation{edge:Edge::Left,pixels:8}));
        assert_eq!(w.normal_area(1280,800),
                   Ok(Rect{x:8,y:24,width:1272,height:734}));
        w.add(Some(Reservation{edge:Edge::Top,pixels:9000}));
        assert_eq!(w.normal_area(1280,800),Err(LayoutError::NoRoom));
    }
}

#[cfg(test)]
#[test]
fn output_anchored_shell_retains_the_original_source_while_sliding_out() {
    use crate::{output_layout::DisplayRect,retained_gpu_layout::GpuRect};
    let output=DisplayRect{id:7,x:-800,y:20,width:800,height:600};
    let mut shell=LayerRequest{layer:ShellLayer::Overlay,
        anchors:Anchors{bottom:true,left:true,..Anchors::default()},width:280,height:160,
        margins:Insets{left:-40,bottom:45,..Insets::default()},exclusive_zone:0};
    let (source,visible)=place_on_output(shell,output).unwrap();
    assert_eq!(source,GpuRect{x:-840,y:415,width:280,height:160});
    assert_eq!(visible,Some(GpuRect{x:-800,y:415,width:240,height:160}));
    shell.margins.left=-280;
    assert_eq!(place_on_output(shell,output).unwrap().1,None);
}
