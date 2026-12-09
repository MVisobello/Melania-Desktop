//! Bounded 120ths-of-an-integer output scaling, CPU-side only.
//! Wayland fractional-scale negotiation is NOT enabled by this type.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct OutputScale120(u32);
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ScaleError {InvalidScale,InvalidCoordinate}

impl OutputScale120 {
    /// Support logical scales from 1x through 4x in 1/120 increments.
    pub fn new(units:u32)->Result<Self,ScaleError> {
        if !(120..=480).contains(&units) {return Err(ScaleError::InvalidScale);}
        Ok(Self(units))
    }
    pub fn numerator(self)->u32 {self.0}
    pub fn physical_to_logical(self,value:f64)->Option<f64> {
        // Scale is always >= 1x. Divide by the scale rather than first
        // multiplying by 120: finite large coordinates must not overflow
        // an intermediate f64 and masquerade as an infinite pointer.
        if !value.is_finite() {return None;}
        let logical=value/(f64::from(self.0)/120.0);
        logical.is_finite().then_some(logical)
    }
    pub fn logical_to_physical(self,value:f64)->Result<i32,ScaleError> {
        if !value.is_finite() {return Err(ScaleError::InvalidCoordinate);}
        let scaled=(value*f64::from(self.0)/120.0).round();
        if scaled<f64::from(i32::MIN) || scaled>f64::from(i32::MAX) {
            return Err(ScaleError::InvalidCoordinate);
        }
        Ok(scaled as i32)
    }
    pub fn physical_extent(self,length:u32)->Option<u32> {
        let pixels=u64::from(length).checked_mul(u64::from(self.0))?;
        u32::try_from((pixels+60)/120).ok()
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]
    fn stable_one_and_fractional_output_scales() {
        let one=OutputScale120::new(120).unwrap();
        assert_eq!(one.logical_to_physical(400.0),Ok(400));
        assert_eq!(one.physical_extent(800),Some(800));
        let one_half=OutputScale120::new(180).unwrap();
        assert_eq!(one_half.logical_to_physical(200.0),Ok(300));
        assert_eq!(one_half.physical_to_logical(300.0),Some(200.0));
        assert_eq!(one_half.physical_extent(3),Some(5));
    }
    #[test]
    fn extreme_finite_coordinates_never_overflow_the_transform() {
        let one=OutputScale120::new(120).unwrap();
        let four=OutputScale120::new(480).unwrap();
        assert_eq!(one.physical_to_logical(f64::MAX),Some(f64::MAX));
        assert_eq!(four.physical_to_logical(f64::MAX),Some(f64::MAX/4.0));
        assert_eq!(four.physical_to_logical(-f64::MAX),Some(-f64::MAX/4.0));
        assert_eq!(four.physical_to_logical(f64::NEG_INFINITY),None);
        assert_eq!(four.logical_to_physical(f64::MAX),Err(ScaleError::InvalidCoordinate));
    }
    #[test]
    fn rejects_unbounded_and_nonfinite_geometry() {
        assert_eq!(OutputScale120::new(0),Err(ScaleError::InvalidScale));
        assert_eq!(OutputScale120::new(119),Err(ScaleError::InvalidScale));
        assert_eq!(OutputScale120::new(481),Err(ScaleError::InvalidScale));
        let s=OutputScale120::new(240).unwrap();
        assert_eq!(s.logical_to_physical(f64::NAN),Err(ScaleError::InvalidCoordinate));
        assert_eq!(s.logical_to_physical(1e300),Err(ScaleError::InvalidCoordinate));
        assert_eq!(s.physical_to_logical(f64::INFINITY),None);
    }
}


/// Convert a hit in an actually presented physical content rect to the
/// associated viewport destination in surface-local Wayland units. This
/// ratio includes physical rounding (e.g. 149 logical rows -> 224 px),
/// which applying the nominal fractional scale alone would lose.
pub fn surface_pointer_local(
    point:(f64,f64),physical:(i32,i32,i32,i32),logical:(u32,u32),
)->Option<(f64,f64)> {
    use crate::output_layout::MAX_SIDE;
    let (x,y,w,h)=physical;
    let (lw,lh)=logical;
    if w<=0 || h<=0 || w as u32>MAX_SIDE || h as u32>MAX_SIDE ||
        lw==0 || lh==0 || lw>MAX_SIDE || lh>MAX_SIDE ||
        !point.0.is_finite() || !point.1.is_finite() {return None;}
    let dx=point.0-f64::from(x);
    let dy=point.1-f64::from(y);
    if dx<0.0 || dy<0.0 || dx>=f64::from(w) || dy>=f64::from(h) {return None;}
    // Stay inside the half-open viewport even after wl_fixed quantization.
    let axis=|value:f64,physical:i32,logical:u32| {
        (value*f64::from(logical)/f64::from(physical)).min(f64::from(logical)-1.0/256.0)
    };
    Some((axis(dx,w,lw),axis(dy,h,lh)))
}

/// A physical connector mode and its separate desktop-global logical
/// position. The logical size is rounded outward to whole Wayland units.
/// The actual framebuffer extent is authoritative at the last pixel.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ScaledOutput {
    pub id:u32,
    pub logical_x:i32,
    pub logical_y:i32,
    pub physical_width:u32,
    pub physical_height:u32,
    pub scale:OutputScale120,
}

impl ScaledOutput {
    pub fn logical_rect(self)->Option<crate::output_layout::DisplayRect> {
        use crate::output_layout::{DisplayRect,MAX_SIDE};
        if self.physical_width==0 || self.physical_height==0 ||
            self.physical_width>MAX_SIDE || self.physical_height>MAX_SIDE {return None;}
        let units=u64::from(self.scale.numerator());
        let logical=|pixels:u32|u32::try_from((u64::from(pixels)*120).div_ceil(units)).ok();
        let rect=DisplayRect{id:self.id,x:self.logical_x,y:self.logical_y,
            width:logical(self.physical_width)?,height:logical(self.physical_height)?};
        rect.valid().then_some(rect)
    }

    /// Convert a logical damage rectangle into an outward-rounded physical
    /// output-local region. Floor the near edges and ceil the far edges:
    /// adjacent logical damage rectangles may overlap by one physical pixel,
    /// but must never leave a gap or extend outside the actual framebuffer.
    /// Use the exact physical/logical extent ratio after rounding the
    /// advertised logical size, matching a viewport stretched to that size.
    pub fn physical_damage(self,x:i32,y:i32,width:u32,height:u32)
        ->Option<crate::damage_regions::DamageRect> {
        use crate::damage_regions::DamageRect;
        if width==0 || height==0 {return None;}
        let rect=self.logical_rect()?;
        let ox=i64::from(rect.x);
        let oy=i64::from(rect.y);
        let left=i64::from(x).max(ox);
        let top=i64::from(y).max(oy);
        let right=(i64::from(x)+i64::from(width)).min(ox+i64::from(rect.width));
        let bottom=(i64::from(y)+i64::from(height)).min(oy+i64::from(rect.height));
        if left>=right || top>=bottom {return None;}
        let floor=|v:i64,p:u32,l:u32|(v as u64*u64::from(p)/u64::from(l)) as u32;
        let ceil=|v:i64,p:u32,l:u32|(v as u64*u64::from(p)).div_ceil(u64::from(l)) as u32;
        let px=floor(left-ox,self.physical_width,rect.width);
        let py=floor(top-oy,self.physical_height,rect.height);
        let far_x=ceil(right-ox,self.physical_width,rect.width);
        let far_y=ceil(bottom-oy,self.physical_height,rect.height);
        Some(DamageRect{x:px,y:py,width:far_x-px,height:far_y-py})
    }

    pub fn physical_pointer(self,x:f64,y:f64)->Option<(f64,f64)> {
        let rect=self.logical_rect()?;
        if !rect.contains(x,y) {return None;}
        let px=(x-f64::from(rect.x))*f64::from(self.physical_width)/f64::from(rect.width);
        let py=(y-f64::from(rect.y))*f64::from(self.physical_height)/f64::from(rect.height);
        // Rounding near the far edge must not address an out-of-range pixel.
        Some((px.min(f64::from(self.physical_width)-1e-8),
              py.min(f64::from(self.physical_height)-1e-8)))
    }
}

/// A validated, atomically replaceable mixed-scale logical layout. DRM
/// framebuffer offsets never enter this coordinate system. This is not
/// fractional-scale Wayland protocol negotiation or a modeset.
#[derive(Debug,Default)]
pub struct ScaledDesktopLayout {
    logical:crate::output_layout::OutputLayout,
    outputs:Vec<ScaledOutput>,
    projections:Vec<ScanoutProjection>,
}
/// Raw KMS geometry after independent route/ownership verification.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct RestoredConnectorGeometry {
    pub connector:u32,
    pub physical_width:u32,
    pub physical_height:u32,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) struct ViewportWindow {
    pub id:u64,
    pub x:i32,
    pub y:i32,
    pub width:u32,
    pub height:u32,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub(crate) enum ViewportRebaseError {
    Topology(crate::output_layout::LayoutError),
    InvalidWindow,
    TooManyWindows,
    InvalidPointer,
}

/// Prospective layout and scene coordinates only. These values do not
/// grant presentation authority and never change the live scene. A caller
/// must independently verify a new scanout receipt and the current source
/// generations before publishing the relocation, layout or focus together.
#[derive(Debug)]
pub(crate) struct ViewportRebasePlan {
    source_revision:u64,
    source_projections:Vec<ScanoutProjection>,
    source_scene_generation:u64,
    source_windows:Vec<ViewportWindow>,
    source_pointer:(f64,f64),
    layout:ScaledDesktopLayout,
    windows:Vec<ViewportWindow>,
    pointer:(f64,f64),
}

impl ViewportRebasePlan {
    pub(crate) fn matches_source(
        &self,layout:&ScaledDesktopLayout,scene_generation:u64,
        windows:&[ViewportWindow],pointer:(f64,f64),
    )->bool {
        self.source_revision==layout.logical().revision() &&
            self.source_projections==layout.projections() &&
            self.source_scene_generation==scene_generation &&
            self.source_windows==windows && self.source_pointer==pointer
    }

    pub(crate) fn prospective(&self)->(&ScaledDesktopLayout,&[ViewportWindow],(f64,f64)) {
        (&self.layout,&self.windows,self.pointer)
    }
}

impl ScaledDesktopLayout {
    pub fn outputs(&self)->&[ScaledOutput] {&self.outputs}
    pub fn logical(&self)->&crate::output_layout::OutputLayout {&self.logical}
    pub fn reconfigure(&mut self,outputs:Vec<ScaledOutput>)
        ->Result<bool,crate::output_layout::LayoutError> {
        use crate::{native_mode_preview::OutputOrientation::Normal,output_layout::LayoutError};
        if outputs.len()>crate::output_layout::MAX_LAYOUT_OUTPUTS {
            return Err(LayoutError::CapacityExceeded);
        }
        let projections=outputs.into_iter().map(|output|
            ScanoutProjection::new(output,Normal).ok_or(LayoutError::InvalidOutput))
            .collect::<Result<Vec<_>,_>>()?;
        self.reconfigure_projected(projections)
    }

    pub fn projections(&self)->&[ScanoutProjection] {&self.projections}

    /// Install one complete set of raw-to-upright mappings. A half-turn
    /// can change the pixels of a scene without changing any logical rect.
    /// Advance the same layout revision checked by a prepared scene.
    pub fn reconfigure_projected(&mut self,mut projections:Vec<ScanoutProjection>)
        ->Result<bool,crate::output_layout::LayoutError> {
        use crate::output_layout::{LayoutError,MAX_LAYOUT_OUTPUTS};
        if projections.len()>MAX_LAYOUT_OUTPUTS {return Err(LayoutError::CapacityExceeded);}
        projections.sort_unstable_by_key(|mapping|mapping.native_head().id);
        let outputs=projections.iter().map(|mapping|mapping.desktop_head()).collect::<Vec<_>>();
        let rects=outputs.iter().map(|output|output.logical_rect()
            .ok_or(LayoutError::InvalidOutput)).collect::<Result<Vec<_>,_>>()?;
        let geometry_changed=self.logical.reconfigure(rects)?;
        let changed=self.projections!=projections;
        if changed && !geometry_changed {self.logical.invalidate_projection_revision();}
        self.outputs=outputs;
        self.projections=projections;
        Ok(changed)
    }
    /// Withdrawal-only projection preserving the confirmed signed logical
    /// position, scale and orientation of the strict surviving subset.
    pub(crate) fn stage_withdrawal_projections(
        &self,confirmed_revision:u64,restored:&[RestoredConnectorGeometry],
    )->Result<Self,crate::output_layout::LayoutError> {
        use crate::output_layout::LayoutError;
        if confirmed_revision!=self.logical.revision() {
            return Err(LayoutError::StaleRevision);
        }
        if restored.is_empty() || restored.len()>=self.projections.len() {
            return Err(LayoutError::InvalidOutput);
        }
        let mut projections=Vec::with_capacity(restored.len());
        let mut seen=std::collections::BTreeSet::new();
        for observed in restored {
            if !seen.insert(observed.connector) {return Err(LayoutError::InvalidOutput);}
            let projection=self.projections.iter().find(|projection|
                projection.native_head().id==observed.connector).ok_or(LayoutError::InvalidOutput)?;
            let raw=projection.native_head();
            if (raw.physical_width,raw.physical_height)!=(observed.physical_width,observed.physical_height) {
                return Err(LayoutError::InvalidOutput);
            }
            projections.push(*projection);
        }
        let mut staged=Self::default();
        staged.reconfigure_projected(projections)?;
        Ok(staged)
    }

    /// Convert one independently proved original survivor into an
    /// origin-zero prospective viewport, without modifying raw scanout
    /// geometry. Fit existing windows fully, with original extents and
    /// order, and clamp the pointer to the half-open logical viewport.
    pub(crate) fn stage_single_survivor_rebase(
        &self,confirmed_revision:u64,scene_generation:u64,restored:RestoredConnectorGeometry,
        windows:&[ViewportWindow],pointer:(f64,f64),
    )->Result<ViewportRebasePlan,ViewportRebaseError> {
        use crate::output_layout::LayoutError;
        use ViewportRebaseError as Error;
        let survivor=self.stage_withdrawal_projections(confirmed_revision,&[restored])
            .map_err(Error::Topology)?;
        let projection=survivor.projections()[0];
        let viewport=survivor.logical().get(restored.connector)
            .ok_or(Error::Topology(LayoutError::InvalidOutput))?;
        let native=ScaledOutput{logical_x:0,logical_y:0,..projection.native_head()};
        let rebased=ScanoutProjection::new(native,projection.orientation())
            .ok_or(Error::Topology(LayoutError::InvalidOutput))?;
        let mut layout=Self::default();
        layout.reconfigure_projected(vec![rebased]).map_err(Error::Topology)?;

        if windows.len()>crate::window_placement::MAX_PLACED_WINDOWS as usize {
            return Err(Error::TooManyWindows);
        }
        let mut seen=std::collections::BTreeSet::new();
        let fit=|start:i32,origin:i32,size:u32,extent:u32| {
            let maximum=i64::from(extent.checked_sub(size).filter(|_|size>0)?);
            let translated=(i64::from(start)-i64::from(origin)).clamp(0,maximum);
            i32::try_from(translated).ok()
        };
        let mut mapped=Vec::with_capacity(windows.len());
        for &window in windows {
            if window.id==0 || !seen.insert(window.id) {return Err(Error::InvalidWindow);}
            let x=fit(window.x,viewport.x,window.width,viewport.width).ok_or(Error::InvalidWindow)?;
            let y=fit(window.y,viewport.y,window.height,viewport.height).ok_or(Error::InvalidWindow)?;
            mapped.push(ViewportWindow{x,y,..window});
        }
        let clamp=|value:f64,origin:i32,extent:u32| {
            value.is_finite().then(||(value-f64::from(origin)).clamp(0.0,f64::from(extent).next_down()))
        };
        let rebased_pointer=(clamp(pointer.0,viewport.x,viewport.width).ok_or(Error::InvalidPointer)?,
            clamp(pointer.1,viewport.y,viewport.height).ok_or(Error::InvalidPointer)?);
        Ok(ViewportRebasePlan{source_revision:confirmed_revision,
            source_projections:self.projections.clone(),source_scene_generation:scene_generation,
            source_windows:windows.to_vec(),source_pointer:pointer,
            layout,windows:mapped,pointer:rebased_pointer})
    }

    /// Membership and preferred scale of a committed surface in logical
    /// coordinates. A window spanning outputs enters all intersected heads,
    /// but takes one buffer scale from its largest *logical* visible area.
    /// Keep a still-intersecting previous preference on ties to avoid
    /// rescaling during a stationary drag at the seam.
    pub fn surface_output_assignment(
        &self,x:i32,y:i32,width:u32,height:u32,previous:Option<u32>,
    )->SurfaceOutputAssignment {
        let mut assignment=SurfaceOutputAssignment::default();
        if width==0 || height==0 {return assignment;}
        let (x,y)=(i64::from(x),i64::from(y));
        let (right,bottom)=(x+i64::from(width),y+i64::from(height));
        let mut best=None;
        for rect in self.logical.outputs() {
            let (left,top)=(i64::from(rect.x),i64::from(rect.y));
            let w=right.min(left+i64::from(rect.width))-x.max(left);
            let h=bottom.min(top+i64::from(rect.height))-y.max(top);
            if w<=0 || h<=0 {continue;}
            let Some(output)=self.outputs.iter().find(|output|output.id==rect.id) else {continue;};
            assignment.entered.push(rect.id);
            // Without a previous preference, choose the lower ID on ties.
            // Reconfiguring the same connectors in a different order does
            // not reassign the surface or cause extra buffer allocations.
            let score=(w*h,previous==Some(rect.id),std::cmp::Reverse(rect.id));
            if best.is_none_or(|old|score>old) {
                best=Some(score);
                assignment.preferred=Some((rect.id,output.scale));
            }
        }
        assignment
    }

    pub fn route_pointer(&self,x:f64,y:f64)->Option<(u32,f64,f64)> {
        let (id,_,_)=self.logical.route(x,y)?;
        let (px,py)=self.outputs.iter().find(|output|output.id==id)?.physical_pointer(x,y)?;
        Some((id,px,py))
    }
    pub fn damage(&self,x:i32,y:i32,width:u32,height:u32)
        ->Vec<(u32,crate::damage_regions::DamageRect)> {
        self.projections.iter().filter_map(|mapping|
            mapping.damage(x,y,width,height).map(|rect|(mapping.native_head().id,rect))).collect()
    }
}

/// Output identities and client buffer recommendation from one confirmed
/// geometry. An empty set means hidden/offscreen/disconnected; a consumer
/// leaves removed outputs and must not invent a fractional-scale event.
#[derive(Clone,Debug,Default,PartialEq,Eq)]
pub struct SurfaceOutputAssignment {
    pub entered:Vec<u32>,
    pub preferred:Option<(u32,OutputScale120)>,
}
#[cfg(test)]
mod mixed_scale_tests {
    use super::*;
    use crate::damage_regions::DamageRect;
    fn output(id:u32,x:i32,w:u32,h:u32,scale:u32)->ScaledOutput {
        ScaledOutput{id,logical_x:x,logical_y:0,physical_width:w,physical_height:h,
            scale:OutputScale120::new(scale).unwrap()}
    }

    #[test]
    fn surface_pointer_uses_exact_rounded_viewport_ratio_not_nominal_scale() {
        let viewport=(160,120,360,224);
        assert_eq!(surface_pointer_local((250.0,176.0),viewport,(240,149)),Some((60.0,37.25)));
        assert_eq!(surface_pointer_local((310.0,232.0),viewport,(240,149)),Some((100.0,74.5)));
        let edge=surface_pointer_local((519.999,343.999),viewport,(240,149)).unwrap();
        assert_eq!(edge,(240.0-1.0/256.0,149.0-1.0/256.0));
        assert_eq!(surface_pointer_local((520.0,160.0),viewport,(240,149)),None);
        assert_eq!(surface_pointer_local((160.0,344.0),viewport,(240,149)),None);
        assert_eq!(surface_pointer_local((f64::NAN,130.0),viewport,(240,149)),None);
        assert_eq!(surface_pointer_local((-10.0,-20.0),(-10,-20,1,1),(1,1)),Some((0.0,0.0)));
        assert_eq!(surface_pointer_local((160.0,120.0),viewport,(0,149)),None);
    }

    #[test]
    fn mixed_scale_pointer_and_damage_cross_monitor_seam() {
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![output(1,-1280,1280,800,120),output(2,0,1920,1080,180)]).unwrap();
        assert_eq!(layout.route_pointer(-1.0,100.0),Some((1,1279.0,100.0)));
        assert_eq!(layout.route_pointer(0.0,100.0),Some((2,0.0,150.0)));
        assert_eq!(layout.route_pointer(200.0,200.0),Some((2,300.0,300.0)));
        assert_eq!(layout.damage(-2,10,5,4),vec![
            (1,DamageRect{x:1278,y:10,width:2,height:4}),
            (2,DamageRect{x:0,y:15,width:5,height:6}),
        ]);
        assert_eq!(layout.route_pointer(1280.0,0.0),None);
    }

    #[test]
    fn surface_membership_follows_committed_logical_geometry() {
        let mut layout=ScaledDesktopLayout::default();
        let a=output(7,-1280,1280,800,120);
        let b=output(2,0,1920,1080,180);
        layout.reconfigure(vec![a,b]).unwrap();
        let crossed=layout.surface_output_assignment(-80,40,160,100,Some(a.id));
        assert_eq!(crossed.entered,vec![2,7]);
        assert_eq!(crossed.preferred,Some((a.id,a.scale))); // logical tie, not physical
        let moved=layout.surface_output_assignment(0,40,160,100,Some(a.id));
        assert_eq!(moved.entered,vec![b.id]);
        assert_eq!(moved.preferred,Some((b.id,b.scale)));
        let returned=layout.surface_output_assignment(-80,40,160,100,Some(b.id));
        assert_eq!(returned.preferred,Some((b.id,b.scale)));
        assert!(layout.surface_output_assignment(1280,40,160,100,Some(b.id)).entered.is_empty());
    }

    #[test]
    fn scale_only_change_contributes_even_with_same_connector_and_logical_extent() {
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![output(4,0,800,600,120)]).unwrap();
        let before=layout.surface_output_assignment(100,50,201,101,None);
        layout.reconfigure(vec![output(4,0,1200,900,180)]).unwrap();
        let after=layout.surface_output_assignment(100,50,201,101,Some(4));
        assert_eq!(before.entered,after.entered);
        assert_ne!(before.preferred,after.preferred);
        let preferred=after.preferred.unwrap().1;
        assert_eq!(preferred.physical_extent(201),Some(302));
        assert_eq!(preferred.physical_extent(101),Some(152));
        layout.reconfigure(Vec::new()).unwrap();
        let unplugged=layout.surface_output_assignment(100,50,201,101,Some(4));
        assert_eq!(unplugged,SurfaceOutputAssignment::default());
    }

    #[test]
    fn assigning_large_or_empty_surfaces_has_no_overflow_or_false_membership() {
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![output(3,0,100,100,120)]).unwrap();
        assert!(layout.surface_output_assignment(i32::MAX,0,u32::MAX,1,None).entered.is_empty());
        assert!(layout.surface_output_assignment(0,0,0,100,None).entered.is_empty());
        assert_eq!(layout.surface_output_assignment(i32::MIN,i32::MIN,u32::MAX,u32::MAX,None).entered,vec![3]);
    }

    #[test]
    fn odd_physical_extent_rounds_damage_outward_without_gaps() {
        let output=output(1,0,1366,768,150);
        let rect=output.logical_rect().unwrap();
        assert_eq!((rect.width,rect.height),(1093,615));
        assert_eq!(output.physical_damage(0,0,rect.width,rect.height),
            Some(DamageRect{x:0,y:0,width:1366,height:768}));
        let a=output.physical_damage(0,0,100,1).unwrap();
        let b=output.physical_damage(100,0,993,1).unwrap();
        assert!(a.x+a.width>=b.x);
        assert_eq!(b.x+b.width,1366);
    }

    #[test]
    fn rejected_layout_preserves_previous_scale_and_geometry() {
        let mut layout=ScaledDesktopLayout::default();
        let first=output(1,0,1920,1080,180);
        layout.reconfigure(vec![first]).unwrap();
        assert!(layout.reconfigure(vec![first,output(2,100,1280,800,120)]).is_err());
        assert_eq!(layout.outputs(),&[first]);
        assert_eq!(layout.route_pointer(100.0,100.0),Some((1,150.0,150.0)));
    }
}


/// One output-local draw of a desktop-global, logical window texture.
/// Source coordinates are in texture pixels, destination in scanout pixels.
#[derive(Clone,Copy,Debug,PartialEq)]
pub struct TextureProjection {
    pub source:[f64;4],
    pub destination:crate::damage_regions::DamageRect,
}

impl TextureProjection {
    /// Texture-space sample location at the center of the given scanout
    /// pixel. This includes the clipped source rectangle and outward-rounded
    /// destination, so a scaled readback need not guess nominal coordinates.
    pub(crate) fn source_at_pixel(
        self,x:u32,y:u32,orientation:crate::native_mode_preview::OutputOrientation,
    )->Option<(f64,f64)> {
        use crate::native_mode_preview::OutputOrientation::*;
        let dst=self.destination;
        let (x,y)=(x.checked_sub(dst.x)?,y.checked_sub(dst.y)?);
        if x>=dst.width || y>=dst.height {return None;}
        let (u,v)=((f64::from(x)+0.5)/f64::from(dst.width),
            (f64::from(y)+0.5)/f64::from(dst.height));
        let (u,v)=match orientation {
            Normal=>(u,v),Degrees90=>(v,1.0-u),Degrees180=>(1.0-u,1.0-v),
            Degrees270=>(1.0-v,u),
        };
        let [sx,sy,sw,sh]=self.source;
        Some((sx+u*sw,sy+v*sh))
    }
}

impl ScaledOutput {
    /// Clip in logical space first, then map the visible portion into the
    /// source texture and outward-rounded physical output bounds.
    /// Texture dimensions need not equal logical dimensions (HiDPI client).
    pub fn project_texture(self,x:i32,y:i32,w:u32,h:u32,tw:u32,th:u32)
        ->Option<TextureProjection> {
        if w==0 || h==0 || tw==0 || th==0 {return None;}
        let rect=self.logical_rect()?;
        let left=i64::from(x).max(i64::from(rect.x));
        let top=i64::from(y).max(i64::from(rect.y));
        let right=(i64::from(x)+i64::from(w)).min(i64::from(rect.x)+i64::from(rect.width));
        let bottom=(i64::from(y)+i64::from(h)).min(i64::from(rect.y)+i64::from(rect.height));
        if left>=right || top>=bottom {return None;}
        let sx=|v:i64| (v-i64::from(x)) as f64*f64::from(tw)/f64::from(w);
        let sy=|v:i64| (v-i64::from(y)) as f64*f64::from(th)/f64::from(h);
        Some(TextureProjection{
            source:[sx(left),sy(top),sx(right)-sx(left),sy(bottom)-sy(top)],
            destination:self.physical_damage(x,y,w,h)?,
        })
    }
}

/// Explicit orientation for a verified native scanout. The DRM timing
/// remains in raw framebuffer coordinates; the desktop extent may be
/// transposed. Positive angles rotate desktop content clockwise into
/// scanout coordinates (x right, y down).
///
/// This is geometry, not an authorization to rotate a plane or advertise a
/// Wayland transform. A caller must commit and verify the rendering backend
/// and Wayland configuration before installing a non-normal projection.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ScanoutProjection {
    native:ScaledOutput,
    orientation:crate::native_mode_preview::OutputOrientation,
}

impl ScanoutProjection {
    pub fn new(native:ScaledOutput,orientation:crate::native_mode_preview::OutputOrientation)
        ->Option<Self> {
        native.logical_rect()?;
        let mapping=Self{native,orientation};
        mapping.desktop_head().logical_rect()?;
        Some(mapping)
    }

    pub fn native_head(self)->ScaledOutput {self.native}
    pub fn orientation(self)->crate::native_mode_preview::OutputOrientation {self.orientation}

    /// The desktop head's pixel extent describes the upright intermediate
    /// image used by logical coordinates, not the physical BO dimensions.
    pub fn desktop_head(self)->ScaledOutput {
        use crate::native_mode_preview::OutputOrientation::*;
        if matches!(self.orientation,Degrees90|Degrees270) {
            ScaledOutput{physical_width:self.native.physical_height,
                physical_height:self.native.physical_width,..self.native}
        } else {self.native}
    }

    fn rotate_damage(self,r:crate::damage_regions::DamageRect)->crate::damage_regions::DamageRect {
        use crate::{damage_regions::DamageRect,native_mode_preview::OutputOrientation::*};
        let (w,h)=(self.native.physical_width,self.native.physical_height);
        match self.orientation {
            Normal=>r,
            Degrees90=>DamageRect{x:w-r.y-r.height,y:r.x,width:r.height,height:r.width},
            Degrees180=>DamageRect{x:w-r.x-r.width,y:h-r.y-r.height,..r},
            Degrees270=>DamageRect{x:r.y,y:h-r.x-r.width,width:r.height,height:r.width},
        }
    }

    pub fn damage(self,x:i32,y:i32,width:u32,height:u32)->Option<crate::damage_regions::DamageRect> {
        self.desktop_head().physical_damage(x,y,width,height).map(|rect|self.rotate_damage(rect))
    }

    /// The clipped source stays in client texture coordinates. The renderer
    /// must rotate that sample by the same orientation when drawing it in
    /// the returned raw scanout destination.
    pub fn project_texture(self,x:i32,y:i32,w:u32,h:u32,tw:u32,th:u32)->Option<TextureProjection> {
        let mut projection=self.desktop_head().project_texture(x,y,w,h,tw,th)?;
        projection.destination=self.rotate_damage(projection.destination);
        Some(projection)
    }

    fn inside(value:f64,length:f64)->f64 {value.min(length-1e-8).max(0.0)}

    pub fn desktop_to_scanout(self,x:f64,y:f64)->Option<(f64,f64)> {
        use crate::native_mode_preview::OutputOrientation::*;
        let (x,y)=self.desktop_head().physical_pointer(x,y)?;
        let (w,h)=(f64::from(self.native.physical_width),f64::from(self.native.physical_height));
        let (px,py)=match self.orientation {
            Normal=>(x,y),Degrees90=>(w-y,x),Degrees180=>(w-x,h-y),Degrees270=>(y,h-x),
        };
        Some((Self::inside(px,w),Self::inside(py,h)))
    }

    pub fn scanout_to_desktop(self,x:f64,y:f64)->Option<(f64,f64)> {
        use crate::native_mode_preview::OutputOrientation::*;
        let (w,h)=(f64::from(self.native.physical_width),f64::from(self.native.physical_height));
        if !x.is_finite() || !y.is_finite() || x<0.0 || y<0.0 || x>=w || y>=h {return None;}
        let (px,py)=match self.orientation {
            Normal=>(x,y),Degrees90=>(y,w-x),Degrees180=>(w-x,h-y),Degrees270=>(h-y,x),
        };
        let upright=self.desktop_head();
        let rect=upright.logical_rect()?;
        let (uw,uh)=(f64::from(upright.physical_width),f64::from(upright.physical_height));
        let (lw,lh)=(f64::from(rect.width),f64::from(rect.height));
        // Add origin first, then ensure the final coordinate remains in
        // this head at large positive/negative layout offsets.
        let ox=f64::from(rect.x);
        let oy=f64::from(rect.y);
        let dx=ox+(Self::inside(px,uw)*lw/uw);
        let dy=oy+(Self::inside(py,uh)*lh/uh);
        let x=dx.min((ox+lw).next_down());
        let y=dy.min((oy+lh).next_down());
        rect.contains(x,y).then_some((x,y))
    }
}

#[cfg(test)]
mod rotation_projection_tests {
    use super::*;
    use crate::{damage_regions::DamageRect,native_mode_preview::OutputOrientation::*};

    fn head()->ScaledOutput {
        ScaledOutput{id:12,logical_x:-400,logical_y:30,
            physical_width:1920,physical_height:1080,scale:OutputScale120::new(180).unwrap()}
    }

    #[test]
    fn normal_projection_keeps_the_existing_damage_and_texture_mapping() {
        let original=head();
        let mapping=ScanoutProjection::new(original,Normal).unwrap();
        assert_eq!(mapping.desktop_head(),original);
        assert_eq!(mapping.damage(-420,40,120,100),original.physical_damage(-420,40,120,100));
        assert_eq!(mapping.project_texture(-420,40,120,100,240,200),
            original.project_texture(-420,40,120,100,240,200));
    }

    #[test]
    fn clipped_fractional_readback_uses_exact_rounded_pixel_centers() {
        let original=ScaledOutput{
            physical_width:801,physical_height:601,..head()
        };
        let paints=|angle|ScanoutProjection::new(original,angle).unwrap()
            .project_texture(-420,40,120,100,180,150).unwrap();
        let normal=paints(Normal);
        let flipped=paints(Degrees180);
        let dst=normal.destination;
        let (x,y)=(dst.x+dst.width/4,dst.y+dst.height/4);
        let expected=normal.source_at_pixel(x,y,Normal).unwrap();
        assert_eq!(normal.source[0],30.0);
        assert!(expected.0>30.0 && expected.0<180.0);
        let rotated=flipped.source_at_pixel(800-x,600-y,Degrees180).unwrap();
        assert!((expected.0-rotated.0).abs()<1e-10);
        assert!((expected.1-rotated.1).abs()<1e-10);
        assert_eq!(flipped.source_at_pixel((flipped.destination.x-1).max(0),600-y,Degrees180),None);
        assert_eq!(normal.source_at_pixel(dst.x+dst.width,y,Normal),None);
    }

    #[test]
    fn clockwise_quarter_turn_rotates_clipped_hidpi_destination_not_client_crop() {
        let shifted=ScanoutProjection::new(head(),Degrees90).unwrap();
        let rect=shifted.desktop_head().logical_rect().unwrap();
        assert_eq!((rect.width,rect.height),(720,1280));
        let render=shifted.project_texture(-420,40,120,100,240,200).unwrap();
        assert_eq!(render.source,[40.0,0.0,200.0,200.0]);
        assert_eq!(render.destination,DamageRect{x:1755,y:0,width:150,height:150});
        assert_eq!(shifted.damage(-400,30,720,1280),
            Some(DamageRect{x:0,y:0,width:1920,height:1080}));
    }

    #[test]
    fn orientation_and_fractional_scale_share_one_reversible_pointer_mapping() {
        for orientation in [Normal,Degrees90,Degrees180,Degrees270] {
            let map=ScanoutProjection::new(head(),orientation).unwrap();
            let original=(-323.75,121.5);
            let raw=map.desktop_to_scanout(original.0,original.1).unwrap();
            let logical=map.scanout_to_desktop(raw.0,raw.1).unwrap();
            assert!((logical.0-original.0).abs()<1e-9);
            assert!((logical.1-original.1).abs()<1e-9);
            assert!(map.scanout_to_desktop(1920.0,0.0).is_none());
            assert!(map.scanout_to_desktop(0.0,1080.0).is_none());
            assert!(map.scanout_to_desktop(f64::NAN,0.0).is_none());
            assert!(map.desktop_to_scanout(-400.1,30.0).is_none());
            let start=map.scanout_to_desktop(0.0,0.0).unwrap();
            assert!(map.desktop_head().logical_rect().unwrap().contains(start.0,start.1));
        }
    }

    #[test]
    fn inverse_quarter_turns_and_half_turn_keep_split_damage_gap_free() {
        for orientation in [Degrees90,Degrees180,Degrees270] {
            let map=ScanoutProjection::new(head(),orientation).unwrap();
            let rect=map.desktop_head().logical_rect().unwrap();
            let first=map.damage(rect.x,rect.y,rect.width,1).unwrap();
            let rest=map.damage(rect.x,rect.y+1,rect.width,rect.height-1).unwrap();
            if orientation==Degrees180 {
                assert_eq!((first.y,first.height),(1078,2));
                assert!(rest.y+rest.height>=first.y);
            } else {
                assert_eq!(first.height,1080);
                assert!(first.x+first.width>=rest.x && rest.x+rest.width>=first.x);
            }
        }
    }
}

#[cfg(test)]
mod texture_projection_tests {
    use super::*;
    use crate::damage_regions::DamageRect;
    #[test]
    fn one_hidpi_texture_spans_two_differently_scaled_outputs() {
        let a=ScaledOutput{id:1,logical_x:-1280,logical_y:0,
            physical_width:1280,physical_height:800,scale:OutputScale120::new(120).unwrap()};
        let b=ScaledOutput{id:2,logical_x:0,logical_y:0,
            physical_width:1920,physical_height:1080,scale:OutputScale120::new(180).unwrap()};
        let left=a.project_texture(-80,40,160,100,320,200).unwrap();
        let right=b.project_texture(-80,40,160,100,320,200).unwrap();
        assert_eq!(left.source,[0.0,0.0,160.0,200.0]);
        assert_eq!(right.source,[160.0,0.0,160.0,200.0]);
        assert_eq!(left.destination,DamageRect{x:1200,y:40,width:80,height:100});
        assert_eq!(right.destination,DamageRect{x:0,y:60,width:120,height:150});
        assert!(a.project_texture(0,0,10,10,20,20).is_none());
        assert!(b.project_texture(0,0,0,10,20,20).is_none());
    }
    #[test]
    fn negative_and_overflowing_window_origins_are_clipped_before_conversion() {
        let output=ScaledOutput{id:1,logical_x:0,logical_y:0,
            physical_width:100,physical_height:100,scale:OutputScale120::new(120).unwrap()};
        let draw=output.project_texture(-25,-20,50,40,100,80).unwrap();
        assert_eq!(draw.source,[50.0,40.0,50.0,40.0]);
        assert_eq!(draw.destination,DamageRect{x:0,y:0,width:25,height:20});
        assert!(output.project_texture(i32::MAX,0,u32::MAX,5,50,5).is_none());
    }
}

#[cfg(test)]
mod survivor_rebase_tests {
    use super::*;
    use crate::{native_mode_preview::OutputOrientation::{Degrees180,Degrees270,Normal},
        output_layout::{DisplayRect,LayoutError}};

    fn geometry(head:ScaledOutput)->RestoredConnectorGeometry {
        RestoredConnectorGeometry{connector:head.id,physical_width:head.physical_width,
            physical_height:head.physical_height}
    }

    fn fixtures()->(ScaledDesktopLayout,[ScanoutProjection;3]) {
        let scale=|units|OutputScale120::new(units).unwrap();
        let projections=[
            ScanoutProjection::new(ScaledOutput{id:36,logical_x:-1200,logical_y:-140,
                physical_width:900,physical_height:600,scale:scale(180)},Degrees270).unwrap(),
            ScanoutProjection::new(ScaledOutput{id:43,logical_x:0,logical_y:30,
                physical_width:1280,physical_height:800,scale:scale(120)},Normal).unwrap(),
            ScanoutProjection::new(ScaledOutput{id:50,logical_x:1700,logical_y:17,
                physical_width:800,physical_height:600,scale:scale(120)},Normal).unwrap(),
        ];
        let mut current=ScaledDesktopLayout::default();
        current.reconfigure_projected(projections.to_vec()).unwrap();
        (current,projections)
    }

    #[test]
    fn exact_nonorigin_projection_is_kept_until_rebase_is_requested() {
        let (current,[left,_,other])=fixtures();
        let revision=current.logical().revision();
        let staged=current.stage_withdrawal_projections(revision,
            &[geometry(other.native_head()),geometry(left.native_head())]).unwrap();
        assert_eq!(staged.projections(),&[left,other]);
        assert_eq!(staged.logical().get(36),Some(DisplayRect{id:36,x:-1200,y:-140,width:400,height:600}));
        assert_eq!(current.projections().len(),3);
        assert_eq!(current.logical().revision(),revision);
    }

    #[test]
    fn mixed_dpi_negative_origin_rebases_roles_and_pointer_without_changing_scanout_pixels() {
        let (current,[survivor,home,_])=fixtures();
        let revision=current.logical().revision();
        let windows=[ViewportWindow{id:2,x:30,y:100,width:180,height:150},
            ViewportWindow{id:1,x:-1150,y:-90,width:180,height:150}];
        let pointer=(-1100.25,-40.5);
        let plan=current.stage_single_survivor_rebase(revision,7,geometry(survivor.native_head()),&windows,pointer).unwrap();
        assert!(plan.matches_source(&current,7,&windows,pointer));
        assert!(!plan.matches_source(&current,7,&windows,(pointer.0+1.0,pointer.1)));
        assert!(!plan.matches_source(&current,7,&[ViewportWindow{id:3,..windows[0]},windows[1]],pointer));
        let (layout,positions,pointer)=plan.prospective();
        assert_eq!(layout.logical().outputs(),&[DisplayRect{id:36,x:0,y:0,width:400,height:600}]);
        assert_eq!(layout.projections()[0].orientation(),Degrees270);
        assert_eq!(layout.projections()[0].native_head(),ScaledOutput{logical_x:0,logical_y:0,..survivor.native_head()});
        assert_eq!(positions,[ViewportWindow{x:220,y:240,..windows[0]},ViewportWindow{x:50,y:50,..windows[1]}]);
        assert_eq!(pointer,(99.75,99.5));
        assert_eq!(survivor.desktop_to_scanout(-1100.25,-40.5),layout.projections()[0].desktop_to_scanout(pointer.0,pointer.1));
        assert_eq!(layout.surface_output_assignment(50,50,180,150,None).preferred,
            Some((36,OutputScale120::new(180).unwrap())));
        assert_eq!(current.projections()[1],home);
        assert_eq!(windows[0].x,30);
        assert!(layout.damage(50,50,180,150).iter().all(|(id,_)|*id==36));
    }

    #[test]
    fn overflow_and_outside_policy_clamp_only_valid_windows_and_finite_pointer() {
        let (current,[survivor,_,_])=fixtures();
        let revision=current.logical().revision();
        let head=geometry(survivor.native_head());
        let w=ViewportWindow{id:1,x:i32::MAX,y:i32::MIN,width:400,height:10};
        let plan=current.stage_single_survivor_rebase(revision,0,head,&[w],(f64::MAX,-f64::MAX)).unwrap();
        let (layout,windows,pointer)=plan.prospective();
        assert_eq!(windows,&[ViewportWindow{x:0,y:0,..w}]);
        assert_eq!(pointer,(400.0_f64.next_down(),0.0));
        assert!(layout.logical().get(36).unwrap().contains(pointer.0,pointer.1));
        assert!(matches!(current.stage_single_survivor_rebase(revision,0,head,&[w],(f64::NAN,0.0)),
            Err(ViewportRebaseError::InvalidPointer)));
        for bad in [vec![ViewportWindow{width:401,..w}],vec![ViewportWindow{height:0,..w}],vec![w,w],
            vec![ViewportWindow{id:0,..w}]] {
            assert!(matches!(current.stage_single_survivor_rebase(revision,0,head,&bad,(0.0,0.0)),
                Err(ViewportRebaseError::InvalidWindow)));
        }
        assert!(matches!(current.stage_single_survivor_rebase(revision,0,head,&[w;17],(0.0,0.0)),
            Err(ViewportRebaseError::TooManyWindows)));
    }

    #[test]
    fn projection_revision_and_scene_generation_reject_stale_or_replacement_inputs() {
        let (mut current,[survivor,right,last])=fixtures();
        let revision=current.logical().revision();
        let head=geometry(survivor.native_head());
        let plan=current.stage_single_survivor_rebase(revision,9,head,&[],(-1200.0,-140.0)).unwrap();
        assert!(!plan.matches_source(&current,10,&[],(-1200.0,-140.0)));
        let mut aliased=ScaledDesktopLayout::default();
        aliased.reconfigure_projected(vec![survivor,last]).unwrap();
        assert_eq!(aliased.logical().revision(),revision);
        assert!(!plan.matches_source(&aliased,9,&[],(-1200.0,-140.0)));
        current.reconfigure_projected(vec![survivor,ScanoutProjection::new(right.native_head(),Degrees180).unwrap(),last]).unwrap();
        assert!(!plan.matches_source(&current,9,&[],(-1200.0,-140.0)));
        assert!(matches!(current.stage_single_survivor_rebase(revision,9,head,&[],(0.0,0.0)),
            Err(ViewportRebaseError::Topology(LayoutError::StaleRevision))));
        let revision=current.logical().revision();
        for geometry in [RestoredConnectorGeometry{connector:99,..head},
            RestoredConnectorGeometry{physical_width:600,physical_height:900,..head}] {
            assert!(matches!(current.stage_single_survivor_rebase(revision,9,geometry,&[],(0.0,0.0)),
                Err(ViewportRebaseError::Topology(LayoutError::InvalidOutput))));
        }
        for snapshot in [vec![],vec![head,head],vec![head,geometry(right.native_head()),geometry(last.native_head())]] {
            assert!(matches!(current.stage_withdrawal_projections(revision,&snapshot),Err(LayoutError::InvalidOutput)));
        }
        assert_eq!(current.logical().revision(),revision);
    }
}
