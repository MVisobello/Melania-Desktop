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
}
impl ScaledDesktopLayout {
    pub fn outputs(&self)->&[ScaledOutput] {&self.outputs}
    pub fn logical(&self)->&crate::output_layout::OutputLayout {&self.logical}
    pub fn reconfigure(&mut self,mut outputs:Vec<ScaledOutput>)
        ->Result<bool,crate::output_layout::LayoutError> {
        use crate::output_layout::{LayoutError,MAX_LAYOUT_OUTPUTS};
        if outputs.len()>MAX_LAYOUT_OUTPUTS {return Err(LayoutError::CapacityExceeded);}
        outputs.sort_unstable_by_key(|output|output.id);
        let rects=outputs.iter().map(|output|output.logical_rect()
            .ok_or(LayoutError::InvalidOutput)).collect::<Result<Vec<_>,_>>()?;
        self.logical.reconfigure(rects)?;
        let changed=self.outputs!=outputs;
        self.outputs=outputs;
        Ok(changed)
    }
    pub fn route_pointer(&self,x:f64,y:f64)->Option<(u32,f64,f64)> {
        let (id,_,_)=self.logical.route(x,y)?;
        let (px,py)=self.outputs.iter().find(|output|output.id==id)?.physical_pointer(x,y)?;
        Some((id,px,py))
    }
    pub fn damage(&self,x:i32,y:i32,width:u32,height:u32)
        ->Vec<(u32,crate::damage_regions::DamageRect)> {
        self.outputs.iter().filter_map(|output|
            output.physical_damage(x,y,width,height).map(|rect|(output.id,rect))).collect()
    }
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
