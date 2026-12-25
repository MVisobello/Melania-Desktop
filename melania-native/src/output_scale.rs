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

/// Two reserved repaint generations per installed scale transaction.
/// The first two high bits' namespace values are used only by the boot
/// proof; ordinary frames use their separate acknowledged sequence.
/// Never reuse a candidate or restore generation after settlement.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledScaleGenerations(u64);
impl Default for InstalledScaleGenerations {
    fn default()->Self {Self((1u64<<63)+2)}
}
impl InstalledScaleGenerations {
    pub fn candidate(self)->u64 {self.0}
    pub fn restoration(self)->u64 {self.0+1}
    pub fn advance(&mut self)->Option<()> {
        let next=self.0.checked_add(2)?;
        next.checked_add(1)?;
        self.0=next;
        Some(())
    }
}

/// A narrow first protected-display wake handoff. The compositor must
/// call it only at a settled normal boundary, before retiring KMS. It
/// retains no GBM object or authentication authority. A fresh worker
/// must independently acquire and verify the same raw route/geometry;
/// only then may the bridge and worker advance the catalog revision and
/// reuse the *next unused* repaint generation, never a pre-sleep choice.
#[derive(Clone,Debug)]
pub struct InstalledDisplayResumeSeed {
    original:ScaledDesktopLayout,
    kept_software:bool,
    next_revision:u64,
    next_generations:InstalledScaleGenerations,
}
impl InstalledDisplayResumeSeed {
    pub fn prepare_settled_original(
        current:&ScaledDesktopLayout,next_generations:InstalledScaleGenerations,
        settled:bool,
    )->Option<Self> {
        use crate::native_mode_preview::OutputOrientation::Normal;
        let heads=ordered_installed_horizontal_cohort(current.projections()).ok()?;
        if !settled ||
            heads.iter().any(|head|head.orientation()!=Normal || head.native_head().scale.numerator()!=120) ||
            next_generations.candidate()<(1u64<<63)+2 ||
            next_generations.candidate().checked_add(1).is_none() {
            return None;
        }
        Self::prepare(current,next_generations,false)
    }
    /// Separately opt in only after pinning a settled layout and verifying
    /// that its real raw mode/timing cohort is unchanged. This seed carries
    /// *software* projections, not permission to set a different DRM mode.
    /// The caller still owns the original actual console/seat check.
    pub fn prepare_settled_software(
        current:&ScaledDesktopLayout,next_generations:InstalledScaleGenerations,settled:bool,
    )->Option<Self> {
        if !settled || next_generations.candidate()<(1u64<<63)+2 ||
            next_generations.candidate().checked_add(1).is_none() {
            return None;
        }
        ordered_installed_horizontal_cohort(current.projections()).ok()?;
        Self::prepare(current,next_generations,true)
    }
    fn prepare(current:&ScaledDesktopLayout,next_generations:InstalledScaleGenerations,kept_software:bool)->Option<Self> {
        let next_revision=current.logical().revision().checked_add(1)?;
        Some(Self{original:current.clone(),kept_software,next_revision,next_generations})
    }
    /// A newly acquired normal 100% physical layout may not carry the
    /// compositor's last kept software transforms. Check the entire fresh
    /// ordered raw cohort (identity, extents and order) before returning the
    /// pinned projection. Actual DRM CRTC/timing, master and authority
    /// checks remain mandatory outside this pure geometry method.
    pub fn reconcile_verified_raw_acquisition(&self,fresh:&ScaledDesktopLayout)->Option<ScaledDesktopLayout> {
        use crate::native_mode_preview::OutputOrientation::Normal;
        if !self.kept_software {return self.reconcile_verified_projection(fresh);}
        let prior=ordered_installed_horizontal_cohort(self.original.projections()).ok()?;
        let actual=ordered_installed_horizontal_cohort(fresh.projections()).ok()?;
        if fresh.logical().revision()>=self.next_revision || prior.len()!=actual.len() ||
            actual.iter().any(|head|head.orientation()!=Normal || head.native_head().scale.numerator()!=120) ||
            prior.iter().zip(&actual).any(|(old,new)|{
                let (a,b)=(old.native_head(),new.native_head());
                (a.id,a.physical_width,a.physical_height)!=(b.id,b.physical_width,b.physical_height)
            }) {return None;}
        self.reconcile_verified_projection(&self.original)
    }
    /// Both old and freshly acquired projections must match exactly.
    /// No new mode, DPI, origin, connector or orientation is inferred.
    pub fn reconcile_verified_projection(&self,fresh:&ScaledDesktopLayout)->Option<ScaledDesktopLayout> {
        if fresh.projections()!=self.original.projections() ||
            fresh.logical().outputs()!=self.original.logical().outputs() ||
            fresh.logical().revision()>=self.next_revision {
            return None;
        }
        let mut next=self.original.clone();
        next.invalidate_timing_revision();
        (next.logical().revision()==self.next_revision).then_some(next)
    }
    pub fn next_generations(&self)->InstalledScaleGenerations { self.next_generations }
}

#[cfg(test)]
#[test]
fn installed_scale_plan_protected_resume_rejects_old_choice_and_changed_projection() {
    use crate::native_mode_preview::OutputOrientation::Normal;
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let right=ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
        scale:OutputScale120::new(120).unwrap()};
    let mut previous=ScaledDesktopLayout::default();
    previous.reconfigure(vec![left,right]).unwrap();
    // Two actual transactions would already have consumed generations
    // and catalog revisions, even after returning to the same geometry.
    previous.invalidate_timing_revision();
    previous.invalidate_timing_revision();
    let mut generation=InstalledScaleGenerations::default();
    generation.advance().unwrap();
    let mut fresh=ScaledDesktopLayout::default();
    fresh.reconfigure(vec![left,right]).unwrap();
    let seed=InstalledDisplayResumeSeed::prepare_settled_original(&previous,generation,true).unwrap();
    let restored=seed.reconcile_verified_projection(&fresh).unwrap();
    assert_eq!(restored.projections(),previous.projections());
    assert_eq!(restored.logical().revision(),previous.logical().revision()+1);
    assert_eq!(seed.next_generations().candidate(),(1u64<<63)+4);
    assert!(seed.reconcile_verified_projection(&restored).is_none());
    assert!(InstalledDisplayResumeSeed::prepare_settled_original(&previous,generation,false).is_none());
    let mut changed=ScaledDesktopLayout::default();
    changed.reconfigure(vec![left,ScaledOutput{physical_width:800,..right}]).unwrap();
    assert!(seed.reconcile_verified_projection(&changed).is_none());
    changed.reconfigure(vec![left,ScaledOutput{scale:OutputScale120::new(150).unwrap(),..right}]).unwrap();
    assert!(InstalledDisplayResumeSeed::prepare_settled_original(&changed,generation,true).is_none());
    let mut rotated=ScaledDesktopLayout::default();
    rotated.reconfigure_projected(vec![
        ScanoutProjection::new(left,Normal).unwrap(),
        ScanoutProjection::new(right,crate::native_mode_preview::OutputOrientation::Degrees180).unwrap(),
    ]).unwrap();
    assert!(seed.reconcile_verified_projection(&rotated).is_none());
}

#[cfg(test)]
#[test]
fn installed_scale_plan_protected_resume_software_requires_exact_fresh_raw_cohort() {
    use crate::native_mode_preview::OutputOrientation::{Normal,Degrees90};
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let raw_right=ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:1024,physical_height:768,
        scale:OutputScale120::new(120).unwrap()};
    let mut raw=ScaledDesktopLayout::default();
    raw.reconfigure(vec![left,raw_right]).unwrap();
    let mut kept=raw.clone();
    kept.reconfigure_projected(vec![ScanoutProjection::new(left,Normal).unwrap(),
        ScanoutProjection::new(ScaledOutput{scale:OutputScale120::new(150).unwrap(),..raw_right},Degrees90).unwrap()]).unwrap();
    let mut generations=InstalledScaleGenerations::default();
    generations.advance().unwrap();
    assert!(InstalledDisplayResumeSeed::prepare_settled_original(&kept,generations,true).is_none());
    assert!(InstalledDisplayResumeSeed::prepare_settled_software(&kept,generations,false).is_none());
    let seed=InstalledDisplayResumeSeed::prepare_settled_software(&kept,generations,true).unwrap();
    let restored=seed.reconcile_verified_raw_acquisition(&raw).unwrap();
    assert_eq!(restored.projections(),kept.projections());
    assert_eq!(restored.logical().outputs(),kept.logical().outputs());
    assert_eq!(restored.logical().revision(),kept.logical().revision()+1);
    assert_eq!(seed.next_generations(),generations);
    assert!(seed.reconcile_verified_raw_acquisition(&kept).is_none());
    assert!(seed.reconcile_verified_raw_acquisition(&restored).is_none());
    let mut different=ScaledDesktopLayout::default();
    different.reconfigure(vec![left,ScaledOutput{physical_width:800,..raw_right}]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&different).is_none());
    different=ScaledDesktopLayout::default();
    different.reconfigure(vec![left,ScaledOutput{id:44,..raw_right}]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&different).is_none());
    different=ScaledDesktopLayout::default();
    different.reconfigure(vec![ScaledOutput{logical_x:1024,..left},ScaledOutput{logical_x:0,..raw_right}]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&different).is_none());
    different=ScaledDesktopLayout::default();
    different.reconfigure(vec![left]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&different).is_none());
    assert!(seed.reconcile_verified_projection(&raw).is_none());
    assert_eq!(seed.reconcile_verified_projection(&kept).unwrap().projections(),kept.projections());
}

#[cfg(test)]
#[test]
fn installed_scale_plan_protected_resume_single_software_preserves_rotation_and_rejects_foreign_raw() {
    use crate::native_mode_preview::OutputOrientation::{Normal,Degrees90};
    let raw_head=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1200,physical_height:1920,
        scale:OutputScale120::new(120).unwrap()};
    let mut raw=ScaledDesktopLayout::default();
    raw.reconfigure(vec![raw_head]).unwrap();
    let mut kept=raw.clone();
    kept.reconfigure_projected(vec![ScanoutProjection::new(ScaledOutput{
        scale:OutputScale120::new(175).unwrap(),..raw_head},Degrees90).unwrap()]).unwrap();
    let mut generations=InstalledScaleGenerations::default();
    generations.advance().unwrap();
    let seed=InstalledDisplayResumeSeed::prepare_settled_software(&kept,generations,true).unwrap();
    let restored=seed.reconcile_verified_raw_acquisition(&raw).unwrap();
    assert_eq!(restored.projections(),kept.projections());
    assert_eq!(restored.logical().outputs(),kept.logical().outputs());
    assert_eq!(restored.logical().revision(),kept.logical().revision()+1);
    let mut foreign=ScaledDesktopLayout::default();
    foreign.reconfigure(vec![ScaledOutput{id:43,..raw_head}]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&foreign).is_none());
    foreign.reconfigure_projected(vec![ScanoutProjection::new(raw_head,Normal).unwrap(),
        ScanoutProjection::new(ScaledOutput{id:43,logical_x:1200,physical_width:1024,physical_height:768,..raw_head},Normal).unwrap()]).unwrap();
    assert!(seed.reconcile_verified_raw_acquisition(&foreign).is_none());
    assert!(seed.reconcile_verified_projection(&raw).is_none());
}

/// A blocked confirmation must not keep an expired layout alive. A
/// previously authenticated transaction can drain an already submitted
/// ordinary frame, but an unacknowledged changed shell extent requires
/// fail-closed teardown instead of inventing a buffer receipt.
#[derive(Clone,Copy,Debug,Default)]
pub struct InstalledScaleRecoveryBudget {
    restore_due_since:Option<std::time::Instant>,
    restored_reflow_until:Option<std::time::Instant>,
}
impl InstalledScaleRecoveryBudget {
    pub fn check_restore_boundary(&mut self,now:std::time::Instant,due:bool,
        reflow_pending:bool)->Result<(),&'static str> {
        if !due {self.restore_due_since=None;return Ok(());}
        if reflow_pending {return Err("expired scale trial has an unacknowledged shell extent");}
        let since=*self.restore_due_since.get_or_insert(now);
        if now.saturating_duration_since(since)>=std::time::Duration::from_secs(8) {
            return Err("expired scale trial did not reach a verified restoration boundary");
        }
        Ok(())
    }
    pub fn restored(&mut self,now:std::time::Instant, reflow_pending:bool) {
        self.restored_reflow_until=reflow_pending.then(||now+std::time::Duration::from_secs(16));
    }
    pub fn check_restored_reflow(&mut self,now:std::time::Instant,reflow_pending:bool)
        ->Result<(),&'static str> {
        if !reflow_pending {self.restored_reflow_until=None;}
        if self.restored_reflow_until.is_some_and(|deadline|now>=deadline) {
            return Err("restored scale shell never supplied the new verified frame");
        }
        Ok(())
    }
}

#[cfg(test)]
#[test]
fn installed_scale_plan_recovery_never_extends_confirmation_or_accepts_missing_shell_receipts() {
    use std::time::{Instant,Duration};
    let now=Instant::now();
    let mut budget=InstalledScaleRecoveryBudget::default();
    assert!(budget.check_restore_boundary(now,false,true).is_ok());
    assert!(budget.check_restore_boundary(now,true,true).is_err());
    assert!(budget.check_restore_boundary(now,true,false).is_ok());
    assert!(budget.check_restore_boundary(now+Duration::from_secs(7),true,false).is_ok());
    assert!(budget.check_restore_boundary(now+Duration::from_secs(8),true,false).is_err());
    assert!(budget.check_restore_boundary(now+Duration::from_secs(8),false,false).is_ok());
    assert!(budget.check_restore_boundary(now+Duration::from_secs(9),true,false).is_ok());
    budget.restored(now,true);
    assert!(budget.check_restored_reflow(now+Duration::from_secs(15),true).is_ok());
    assert!(budget.check_restored_reflow(now+Duration::from_secs(16),true).is_err());
    assert!(budget.check_restored_reflow(now+Duration::from_secs(16),false).is_ok());
    budget.restored(now,false);
    assert!(budget.check_restored_reflow(now+Duration::from_secs(60),false).is_ok());
}

/// Complete scale-only layout request for an already acquired output.
/// Connector identity, raw mode and orientation come from the captured
/// layout, not from Settings or inherited environment.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledScalePlacement {
    pub connector:u32,
    pub logical_x:i32,
    pub logical_y:i32,
    pub scale:OutputScale120,
}

/// Until changed-output layer reflow is implemented, offer only the
/// secondary, horizontally adjacent output while leaving the primary
/// shell projection byte-for-byte unchanged. No raw mode mutation.
pub fn installed_secondary_scale_placements(
    current:&ScaledDesktopLayout,connector:u32,scale120:u32,
)->Result<Vec<InstalledScalePlacement>,crate::output_layout::LayoutError> {
    use crate::output_layout::LayoutError;
    let [a,b]=current.outputs() else {return Err(LayoutError::InvalidOutput);};
    let (left,right)=if a.logical_x<b.logical_x {(a,b)}else{(b,a)};
    let left_rect=current.logical().get(left.id).ok_or(LayoutError::InvalidOutput)?;
    if left.logical_x!=0 || left.logical_y!=0 || right.logical_y!=0 ||
        i64::from(right.logical_x)!=i64::from(left_rect.width) ||
        right.id!=connector || right.scale.numerator()==scale120 ||
        !melania_control::display_catalog::SCALE_OPTIONS.contains(&scale120) {
        return Err(LayoutError::InvalidOutput);
    }
    let scale=OutputScale120::new(scale120).map_err(|_|LayoutError::InvalidOutput)?;
    Ok(current.outputs().iter().map(|head|InstalledScalePlacement{
        connector:head.id,logical_x:head.logical_x,logical_y:head.logical_y,
        scale:if head.id==connector {scale} else {head.scale},
    }).collect())
}

/// Plan a scale change of either head in a verified side-by-side
/// desktop. Changing the primary also moves the neighbor to the new
/// logical seam. The caller must stage all bound layers before applying
/// this plan; it deliberately does not grant presentation authority.
/// A disappearing connector normally leaves the survivor projection
/// unchanged except for its normalized origin. If that survivor was the
/// selected head of a verified in-flight geometry-only preview, use
/// exactly the original pre-trial scale OR software orientation (never
/// a raw timing change or an arbitrary combined replacement).
pub fn installed_withdrawal_survivor_projection_matches(
    current:ScanoutProjection,projected:ScanoutProjection,restore:Option<ScanoutProjection>,
)->bool {
    let now=current.native_head();
    let expected=restore.unwrap_or(current);
    let baseline=expected.native_head();
    let next=projected.native_head();
    if (now.id,now.physical_width,now.physical_height)!=(baseline.id,baseline.physical_width,baseline.physical_height) ||
        (next.id,next.physical_width,next.physical_height,next.scale,projected.orientation(),next.logical_x,next.logical_y)!=
        (baseline.id,baseline.physical_width,baseline.physical_height,baseline.scale,expected.orientation(),0,0) {
        return false;
    }
    if restore.is_some() {
        (now.scale!=baseline.scale) ^ (current.orientation()!=expected.orientation())
    } else {
        true
    }
}

/// Qualified original raw-resolution rollback of the still-connected
/// selected survivor. Software scale/orientation remain exact; only the
/// independently retained raw mode may have a different extent.
pub fn installed_withdrawal_survivor_raw_restore_matches(
    current:ScanoutProjection,projected:ScanoutProjection,original:ScanoutProjection,
)->bool {
    let now=current.native_head();let before=original.native_head();let next=projected.native_head();
    now.id==before.id && now.scale==before.scale && current.orientation()==original.orientation() &&
        (now.physical_width,now.physical_height)!=(before.physical_width,before.physical_height) &&
        (next.id,next.physical_width,next.physical_height,next.scale,projected.orientation(),next.logical_x,next.logical_y)==
        (before.id,before.physical_width,before.physical_height,before.scale,original.orientation(),0,0)
}

#[cfg(test)]
#[test]
fn installed_scale_plan_withdrawal_raw_restore_requires_exact_prior_extent_and_scale() {
    use crate::native_mode_preview::OutputOrientation::Normal;
    let projection=|w,h,scale|ScanoutProjection::new(ScaledOutput{id:36,logical_x:0,logical_y:0,
        physical_width:w,physical_height:h,scale:OutputScale120::new(scale).unwrap()},Normal).unwrap();
    let live=projection(800,600,120);
    let original=projection(1280,800,120);
    assert!(installed_withdrawal_survivor_raw_restore_matches(live,original,original));
    assert!(!installed_withdrawal_survivor_raw_restore_matches(live,projection(1024,768,120),original));
    assert!(!installed_withdrawal_survivor_raw_restore_matches(live,projection(1280,800,150),original));
    assert!(!installed_withdrawal_survivor_raw_restore_matches(live,live,live));
}

/// Validate a complete, bounded horizontal cohort from actual projections.
/// Sorting never infers a missing head. Reflow may move following origins
/// but may not introduce gaps, overlap, duplicate connectors or overflow.
fn ordered_installed_horizontal_cohort(projections:&[ScanoutProjection])
    ->Result<Vec<ScanoutProjection>,crate::output_layout::LayoutError> {
    use crate::output_layout::{LayoutError,MAX_LAYOUT_OUTPUTS};
    if projections.is_empty() || projections.len()>MAX_LAYOUT_OUTPUTS {
        return Err(LayoutError::InvalidOutput);
    }
    let mut ordered=projections.to_vec();
    ordered.sort_unstable_by_key(|head|(head.native_head().logical_x,head.native_head().id));
    let mut seen=std::collections::BTreeSet::new();
    let mut edge=0i32;
    for projection in &ordered {
        let rect=projection.desktop_head().logical_rect().ok_or(LayoutError::InvalidOutput)?;
        if rect.id==0 || !seen.insert(rect.id) || (rect.x,rect.y)!=(edge,0) {
            return Err(LayoutError::InvalidOutput);
        }
        edge=edge.checked_add(i32::try_from(rect.width).map_err(|_|LayoutError::InvalidOutput)?)
            .ok_or(LayoutError::InvalidOutput)?;
    }
    Ok(ordered)
}

pub fn installed_horizontal_scale_placements(
    current:&ScaledDesktopLayout,connector:u32,scale120:u32,
)->Result<Vec<InstalledScalePlacement>,crate::output_layout::LayoutError> {
    use crate::output_layout::LayoutError;
    if !melania_control::display_catalog::SCALE_OPTIONS.contains(&scale120) {
        return Err(LayoutError::InvalidOutput);
    }
    let ordered=ordered_installed_horizontal_cohort(current.projections())?;
    let scale=OutputScale120::new(scale120).map_err(|_|LayoutError::InvalidOutput)?;
    if ordered.iter().find(|projection|projection.native_head().id==connector)
        .is_none_or(|chosen|chosen.native_head().scale==scale) {
        return Err(LayoutError::InvalidOutput);
    }
    let mut edge=0i32;
    let mut placements=Vec::with_capacity(ordered.len());
    for old in ordered {
        let raw=old.native_head();
        let scale=if raw.id==connector {scale}else{raw.scale};
        let projected=ScanoutProjection::new(ScaledOutput{logical_x:edge,logical_y:0,scale,..raw},old.orientation())
            .ok_or(LayoutError::InvalidOutput)?;
        placements.push(InstalledScalePlacement{connector:raw.id,logical_x:edge,logical_y:0,scale});
        let rect=projected.desktop_head().logical_rect().ok_or(LayoutError::InvalidOutput)?;
        edge=edge.checked_add(i32::try_from(rect.width).map_err(|_|LayoutError::InvalidOutput)?)
            .ok_or(LayoutError::InvalidOutput)?;
    }
    // Preserve the established request ordering of the original layout.
    current.outputs().iter().map(|head|placements.iter().copied()
        .find(|placement|placement.connector==head.id).ok_or(LayoutError::InvalidOutput)).collect()
}

/// One selected same-raw-mode change. All render and publication code
/// must agree on this exact delta; raw timings remain separately checked
/// by the DRM owner. A rotation must not masquerade as a scale change.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum InstalledSameModeChange { Scale, Orientation }

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledSameModeUpdate {
    pub connector:u32,
    pub scale:Option<OutputScale120>,
    pub orientation:Option<crate::native_mode_preview::OutputOrientation>,
    pub origin:Option<(i32,i32)>,
}

/// Derive the outgoing wl_output batch independently of the renderer.
/// Validate the full horizontal two-head cohort, including the unchanged
/// spectator and the exact seam. Neither this batch nor the layout grants
/// permission to publish: verify DRM ownership/readback and scene first.
pub fn installed_same_mode_updates(
    before:&[ScanoutProjection],after:&[ScanoutProjection],selected:u32,
    kind:InstalledSameModeChange,
)->Result<Vec<InstalledSameModeUpdate>,crate::output_layout::LayoutError> {
    use crate::output_layout::LayoutError;
    let before=ordered_installed_horizontal_cohort(before)?;
    let after=ordered_installed_horizontal_cohort(after)?;
    if before.len()!=after.len() {return Err(LayoutError::InvalidOutput);}
    let mut updates=Vec::new();
    let mut found=false;
    for (old,new) in before.into_iter().zip(after) {
        let a=old.native_head();let b=new.native_head();
        if (a.id,a.physical_width,a.physical_height)!=(b.id,b.physical_width,b.physical_height) {
            return Err(LayoutError::InvalidOutput);
        }
        let scale=(a.scale!=b.scale).then_some(b.scale);
        let orientation=(old.orientation()!=new.orientation()).then_some(new.orientation());
        let origin=((a.logical_x,a.logical_y)!=(b.logical_x,b.logical_y)).then_some((b.logical_x,b.logical_y));
        if a.id==selected {
            found=true;
            match kind {
                InstalledSameModeChange::Scale if scale.is_some() && orientation.is_none()=>{},
                InstalledSameModeChange::Orientation if scale.is_none() && orientation.is_some()=>{},
                _=>return Err(LayoutError::InvalidOutput),
            }
        } else if scale.is_some() || orientation.is_some() {return Err(LayoutError::InvalidOutput);}
        if scale.is_some() || orientation.is_some() || origin.is_some() {
            updates.push(InstalledSameModeUpdate{connector:a.id,scale,orientation,origin});
        }
    }
    if !found {return Err(LayoutError::InvalidOutput);}
    Ok(updates)
}

/// Resolution changes differ from scale and orientation: publish an exact
/// raw mode for the selected original wl_output, and move only the head
/// whose logical origin consequently follows the primary's new seam.
/// Full timing identity (including refresh) must independently come from
/// the verified KMS receipt; the extent alone is not a mode selection.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct InstalledResolutionUpdate {
    pub connector:u32,
    pub raw_extent:Option<(u32,u32)>,
    pub origin:Option<(i32,i32)>,
}
pub fn installed_resolution_updates(
    before:&[ScanoutProjection],after:&[ScanoutProjection],selected:u32,
)->Result<Vec<InstalledResolutionUpdate>,crate::output_layout::LayoutError> {
    use crate::output_layout::LayoutError;
    let before=ordered_installed_horizontal_cohort(before)?;
    let after=ordered_installed_horizontal_cohort(after)?;
    if before.len()!=after.len() {return Err(LayoutError::InvalidOutput);}
    let mut updates=Vec::new();
    let mut found=false;
    for (old,new) in before.into_iter().zip(after) {
        let a=old.native_head();let b=new.native_head();
        if (a.id,a.scale,old.orientation())!=(b.id,b.scale,new.orientation()) {
            return Err(LayoutError::InvalidOutput);
        }
        let extent=((a.physical_width,a.physical_height)!=(b.physical_width,b.physical_height))
            .then_some((b.physical_width,b.physical_height));
        let origin=((a.logical_x,a.logical_y)!=(b.logical_x,b.logical_y)).then_some((b.logical_x,b.logical_y));
        if a.id==selected {
            if extent.is_none() {return Err(LayoutError::InvalidOutput);}
            found=true;
        } else if extent.is_some() {return Err(LayoutError::InvalidOutput);}
        if extent.is_some() || origin.is_some() {
            updates.push(InstalledResolutionUpdate{connector:a.id,raw_extent:extent,origin});
        }
    }
    if !found {return Err(LayoutError::InvalidOutput);}
    Ok(updates)
}

#[cfg(test)]
#[test]
fn installed_scale_plan_resolution_wire_updates_only_selected_raw_size_and_primary_seam() {
    use crate::native_mode_preview::OutputOrientation::Normal;
    let projection=|id,x,w,h,scale|ScanoutProjection::new(ScaledOutput{
        id,logical_x:x,logical_y:0,physical_width:w,physical_height:h,
        scale:OutputScale120::new(scale).unwrap()},Normal).unwrap();
    let old=[projection(1,0,1280,800,120),projection(2,1280,1024,768,180)];
    let primary=[projection(1,0,1024,768,120),projection(2,1024,1024,768,180)];
    let secondary=[old[0],projection(2,1280,800,600,180)];
    assert_eq!(installed_resolution_updates(&old,&primary,1).unwrap(),vec![
        InstalledResolutionUpdate{connector:1,raw_extent:Some((1024,768)),origin:None},
        InstalledResolutionUpdate{connector:2,raw_extent:None,origin:Some((1024,0))}]);
    assert_eq!(installed_resolution_updates(&old,&secondary,2).unwrap(),vec![
        InstalledResolutionUpdate{connector:2,raw_extent:Some((800,600)),origin:None}]);
    assert_eq!(installed_resolution_updates(&primary,&old,1).unwrap()[1].origin,Some((1280,0)));
    assert!(installed_resolution_updates(&old,&primary,2).is_err());
    assert!(installed_resolution_updates(&old,&old,1).is_err());
    assert!(installed_resolution_updates(&old,&[old[0],projection(2,1280,800,600,120)],2).is_err());
    assert!(installed_resolution_updates(&old,&[primary[0],projection(2,1024,800,600,180)],1).is_err());
}

/// Prepared candidate is only CPU-side. It is not presentation authority:
/// the live dispatcher must recheck the seat/CRTC epoch, paint the trial
/// projections, verify every KMS receipt and publish Wayland geometry
/// together. Retain the old projections for the bounded preview rollback.
#[derive(Debug,Clone)]
pub struct PreparedInstalledScaleLayout {
    revision:u64,
    original:Vec<ScanoutProjection>,
    candidate:Vec<ScanoutProjection>,
}

impl PreparedInstalledScaleLayout {
    pub fn prepare(
        current:&ScaledDesktopLayout,expected_revision:u64,
        requests:&[InstalledScalePlacement],
    )->Result<Self,crate::output_layout::LayoutError> {
        use crate::output_layout::{LayoutError,MAX_LAYOUT_OUTPUTS};
        if expected_revision!=current.logical().revision() {
            return Err(LayoutError::StaleRevision);
        }
        let original=current.projections().to_vec();
        if original.is_empty() || requests.len()!=original.len() ||
            requests.len()>MAX_LAYOUT_OUTPUTS {
            return Err(LayoutError::InvalidOutput);
        }
        let mut candidate=Vec::with_capacity(requests.len());
        for request in requests {
            if candidate.iter().any(|mapping:&ScanoutProjection|
                mapping.native_head().id==request.connector) {
                return Err(LayoutError::DuplicateOutput);
            }
            let old=original.iter().copied().find(|projection|
                projection.native_head().id==request.connector)
                .ok_or(LayoutError::InvalidOutput)?;
            let raw=ScaledOutput{
                logical_x:request.logical_x,logical_y:request.logical_y,
                scale:request.scale,..old.native_head()
            };
            candidate.push(ScanoutProjection::new(raw,old.orientation())
                .ok_or(LayoutError::InvalidOutput)?);
        }
        // Validate the entire cohort at once: no intermediate overlap,
        // fake connector, invalid scale, or unbounded rectangle.
        let mut checked=ScaledDesktopLayout::default();
        checked.reconfigure_projected(candidate)?;
        Ok(Self{revision:expected_revision,original,candidate:checked.projections().to_vec()})
    }

    /// CPU-side same-raw-mode orientation candidate. The selected raw
    /// timing is immutable here; the catalog and actual DRM cohort must
    /// independently establish this before any frame is submitted.
    pub fn prepare_orientation(
        current:&ScaledDesktopLayout,expected_revision:u64,connector:u32,
        orientation:crate::native_mode_preview::OutputOrientation,
    )->Result<Self,crate::output_layout::LayoutError> {
        use crate::output_layout::LayoutError;
        if expected_revision!=current.logical().revision() {return Err(LayoutError::StaleRevision);}
        let original=current.projections().to_vec();
        let mut ordered=original.clone();
        ordered.sort_unstable_by_key(|head|head.native_head().logical_x);
        let mut edge=0i32;
        let mut candidate=Vec::new();
        for old in ordered {
            let raw=old.native_head();
            let rotated=if raw.id==connector {orientation}else{old.orientation()};
            let next=ScanoutProjection::new(ScaledOutput{logical_x:edge,logical_y:0,..raw},rotated)
                .ok_or(LayoutError::InvalidOutput)?;
            let rect=next.desktop_head().logical_rect().ok_or(LayoutError::InvalidOutput)?;
            edge=edge.checked_add(i32::try_from(rect.width).map_err(|_|LayoutError::InvalidOutput)?)
                .ok_or(LayoutError::InvalidOutput)?;
            candidate.push(next);
        }
        let mut checked=ScaledDesktopLayout::default();
        checked.reconfigure_projected(candidate)?;
        let candidate=checked.projections().to_vec();
        installed_same_mode_updates(&original,&candidate,connector,InstalledSameModeChange::Orientation)?;
        Ok(Self{revision:expected_revision,original,candidate})
    }

    /// Reject obsolete/foreign requests even if the caller accidentally
    /// reloaded a different layout carrying the same numeric revision.
    pub fn candidate_if_current<'a>(&'a self,current:&ScaledDesktopLayout)
        ->Result<&'a [ScanoutProjection],crate::output_layout::LayoutError> {
        use crate::output_layout::LayoutError;
        if current.logical().revision()!=self.revision || current.projections()!=self.original.as_slice() {
            return Err(LayoutError::StaleRevision);
        }
        Ok(&self.candidate)
    }

    pub fn original_projections(&self)->&[ScanoutProjection] {&self.original}
}

/// CPU-side installed display timing/orientation preparation. The
/// selected full timing must come from the compositor's revalidated
/// kernel catalog, never from public width/height/Hz supplied by a
/// client. The complete acquired route cohort remains immutable.
impl PreparedInstalledScaleLayout {
    pub(crate) fn prepare_display<M:Clone+Eq>(
        current:&ScaledDesktopLayout,expected_revision:u64,
        acquired:&[crate::native_mode_preview::OutputMode<M>],
        selected:&crate::native_mode_preview::OutputMode<M>,
        key:impl Fn(&M)->Option<crate::outputs::ExactModeKey>,
    )->Result<(Self,Vec<crate::native_mode_preview::OutputMode<M>>),crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::PreviewError;
        if current.logical().revision()!=expected_revision {return Err(PreviewError::StaleRequest);}
        let original=current.projections().to_vec();
        if acquired.len()!=original.len() {return Err(PreviewError::InvalidPlan);}
        let ordered=ordered_installed_horizontal_cohort(&original).map_err(|_|PreviewError::InvalidPlan)?;
        let mut old_edge=0i32;
        let mut new_edge=0i32;
        let mut candidate=Vec::with_capacity(original.len());
        let mut proposed=Vec::with_capacity(original.len());
        let mut found=false;
        for projection in ordered {
            let raw=projection.native_head();
            let old=projection.desktop_head().logical_rect().ok_or(PreviewError::InvalidPlan)?;
            if (old.x,old.y)!=(old_edge,0) {return Err(PreviewError::InvalidPlan);}
            old_edge=old_edge.checked_add(i32::try_from(old.width).map_err(|_|PreviewError::InvalidPlan)?)
                .ok_or(PreviewError::InvalidPlan)?;
            let mut matching=acquired.iter().filter(|mode|mode.connector==raw.id);
            let mode=matching.next().ok_or(PreviewError::InvalidPlan)?;
            if matching.next().is_some() || mode.crtc==0 || mode.orientation!=projection.orientation() ||
                proposed.iter().any(|out:&crate::native_mode_preview::OutputMode<M>|out.crtc==mode.crtc) {
                return Err(PreviewError::InvalidPlan);
            }
            let old_key=key(&mode.timing).ok_or(PreviewError::InvalidPlan)?;
            if (u32::from(old_key.width),u32::from(old_key.height))!=(raw.physical_width,raw.physical_height) ||
                old_key.refresh_millihz==0 {return Err(PreviewError::InvalidPlan);}
            let next=if mode.connector==selected.connector {
                found=true;
                if selected.crtc!=mode.crtc {return Err(PreviewError::StaleRequest);}
                let changed_timing=selected.timing!=mode.timing;
                let changed_orientation=selected.orientation!=mode.orientation;
                // Same timing and orientation is not a request. A combined
                // mode+orientation change is not yet a qualified operation.
                if changed_timing==changed_orientation {return Err(PreviewError::InvalidPlan);}
                if changed_timing && key(&selected.timing)==Some(old_key) {
                    return Err(PreviewError::InvalidPlan); // ambiguous timing metadata
                }
                (*selected).clone()
            } else {(*mode).clone()};
            let new_key=key(&next.timing).ok_or(PreviewError::InvalidPlan)?;
            if new_key.refresh_millihz==0 {return Err(PreviewError::InvalidPlan);}
            let next_projection=ScanoutProjection::new(ScaledOutput{
                logical_x:new_edge,logical_y:0,
                physical_width:u32::from(new_key.width),physical_height:u32::from(new_key.height),..raw
            },next.orientation).ok_or(PreviewError::InvalidPlan)?;
            new_edge=new_edge.checked_add(i32::try_from(next_projection.desktop_head().logical_rect()
                .ok_or(PreviewError::InvalidPlan)?.width).map_err(|_|PreviewError::InvalidPlan)?)
                .ok_or(PreviewError::InvalidPlan)?;
            candidate.push(next_projection);
            proposed.push(next);
        }
        if !found {return Err(PreviewError::StaleRequest);}
        let mut checked=ScaledDesktopLayout::default();
        checked.reconfigure_projected(candidate).map_err(|_|PreviewError::InvalidPlan)?;
        Ok((Self{revision:expected_revision,original,candidate:checked.projections().to_vec()},proposed))
    }
}

/// Binds a prepared scale-only geometry to exact DRM timings and the
/// existing native preview confirmation state machine. In particular a
/// geometry-only change cannot be kept on the strength of a UI request,
/// partial flip receipts, or a stale Wayland output advertisement.
/// The owning renderer still performs TEST_ONLY, draws the cohort, and
/// independently reads back the CRTC and publishes the geometry.
#[derive(Clone,Debug,PartialEq,Eq)]
struct InstalledScaleMode<M> {
    raw_timing:M,
    projection:ScanoutProjection,
}

pub struct InstalledScalePreview<M> {
    layout:PreparedInstalledScaleLayout,
    candidate:Vec<ScanoutProjection>,
    candidate_modes:Vec<crate::native_mode_preview::OutputMode<InstalledScaleMode<M>>>,
    policy:crate::native_mode_preview::NativeModePreview<InstalledScaleMode<M>>,
}

impl<M:Clone+Eq> InstalledScalePreview<M> {
    fn combine(
        modes:Vec<crate::native_mode_preview::OutputMode<M>>,
        projections:&[ScanoutProjection],
    )->Result<Vec<crate::native_mode_preview::OutputMode<InstalledScaleMode<M>>>,
        crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{OutputMode,PreviewError};
        if modes.len()!=projections.len() {
            return Err(PreviewError::UnverifiedReadback);
        }
        let mut combined=Vec::with_capacity(modes.len());
        for mode in modes {
            let projection=projections.iter().copied()
                .find(|p|p.native_head().id==mode.connector)
                .ok_or(PreviewError::UnverifiedReadback)?;
            if projection.orientation()!=mode.orientation || mode.crtc==0 ||
                combined.iter().any(|old:&OutputMode<InstalledScaleMode<M>>|
                    old.connector==mode.connector || old.crtc==mode.crtc) {
                return Err(PreviewError::UnverifiedReadback);
            }
            combined.push(OutputMode{connector:mode.connector,crtc:mode.crtc,
                orientation:mode.orientation,
                timing:InstalledScaleMode{raw_timing:mode.timing,projection}});
        }
        combined.sort_unstable_by_key(|m|m.connector);
        Ok(combined)
    }

    /// The caller supplies the actual acquired mode cohort, not timings
    /// chosen by a UI. All requests retain the same raw modes and rotation.
    pub fn prepare(
        current:&ScaledDesktopLayout,expected_revision:u64,
        requests:&[InstalledScalePlacement],
        acquired:Vec<crate::native_mode_preview::OutputMode<M>>,
        epoch:crate::native_mode_preview::ModePreviewEpoch,generation:u64,
        now:std::time::Instant,
    )->Result<Self,crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{NativeModePreview,PreviewError};
        let layout=PreparedInstalledScaleLayout::prepare(current,expected_revision,requests)
            .map_err(|_|PreviewError::InvalidPlan)?;
        let candidate=layout.candidate_if_current(current)
            .map_err(|_|PreviewError::StaleRequest)?.to_vec();
        let before=Self::combine(acquired.clone(),layout.original_projections())
            .map_err(|_|PreviewError::InvalidPlan)?;
        let candidate_modes=Self::combine(acquired,&candidate)
            .map_err(|_|PreviewError::InvalidPlan)?;
        let policy=NativeModePreview::new(epoch,generation,before,candidate_modes.clone(),now)?;
        Ok(Self{layout,candidate,candidate_modes,policy})
    }

    /// Use the same receipt and 50-second confirmation machinery for a
    /// catalog-qualified timing or software orientation change. Preparing
    /// the geometry never implies that KMS TEST_ONLY or fresh shell frame
    /// admission has succeeded.
    pub(crate) fn prepare_display(
        current:&ScaledDesktopLayout,expected_revision:u64,
        acquired:Vec<crate::native_mode_preview::OutputMode<M>>,
        selected:crate::native_mode_preview::OutputMode<M>,
        key:impl Fn(&M)->Option<crate::outputs::ExactModeKey>,
        epoch:crate::native_mode_preview::ModePreviewEpoch,generation:u64,
        now:std::time::Instant,
    )->Result<Self,crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{NativeModePreview,PreviewError};
        let (layout,proposed)=PreparedInstalledScaleLayout::prepare_display(
            current,expected_revision,&acquired,&selected,key)?;
        let candidate=layout.candidate_if_current(current)
            .map_err(|_|PreviewError::StaleRequest)?.to_vec();
        let before=Self::combine(acquired,layout.original_projections())?;
        let candidate_modes=Self::combine(proposed,&candidate)?;
        let policy=NativeModePreview::new(epoch,generation,before,candidate_modes.clone(),now)?;
        Ok(Self{layout,candidate,candidate_modes,policy})
    }

    /// Read the previously verified raw mode of a named connector.  This
    /// is an original data snapshot, not authority to restore a CRTC
    /// after a topology change. A returning output must re-advertise it.
    pub fn original_raw_mode(&self,connector:u32)->Option<M> {
        self.policy.original_modes().iter().find(|mode|mode.connector==connector)
            .map(|mode|mode.timing.raw_timing.clone())
    }

    /// Only apply a complete still-current layout during its original
    /// lease. A hotplug/seat change makes the old plan unusable.
    pub fn candidate_if_current(
        &mut self,current:&ScaledDesktopLayout,
        active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->Result<&[ScanoutProjection],crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{PreviewError,PreviewState};
        if self.policy.tick(active,now)!=PreviewState::Applying {
            return Err(PreviewError::InvalidState);
        }
        self.layout.candidate_if_current(current).map_err(|_|PreviewError::StaleRequest)
    }

    pub fn observe(
        &mut self,receipt:&crate::native_output_dispatch::MultiOutputFlipReceipt,
        active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->bool {self.policy.observe(receipt,active,now)}

    /// Independently reject incorrect raw timings before any output mode
    /// events are sent. The confirmation window is not yet started.
    pub fn check_readback_before_publication(
        &mut self,rendered:&ScaledDesktopLayout,readback:Vec<crate::native_mode_preview::OutputMode<M>>,
        active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->Result<(),crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{PreviewError,PreviewState};
        let expected=match self.policy.tick(active,now) {
            PreviewState::Applying=>self.candidate.as_slice(),
            PreviewState::Restoring=>self.layout.original_projections(),
            _=>return Err(PreviewError::InvalidState),
        };
        if rendered.projections()!=expected {return Err(PreviewError::UnverifiedReadback);}
        self.policy.check_scanout(Self::combine(readback,rendered.projections())?,active,now)
    }

    /// Require both the worker's actual projections and the bridge's
    /// published cohort to match exactly. Only then can verified CRTC
    /// events/readback start the shared 50-second confirmation timer.
    pub fn verify_publication(
        &mut self,rendered:&ScaledDesktopLayout,published:&ScaledDesktopLayout,
        readback:Vec<crate::native_mode_preview::OutputMode<M>>,
        active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->Result<crate::native_mode_preview::PreviewState,crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::{PreviewError,PreviewState};
        let expected=match self.policy.tick(active,now) {
            PreviewState::Applying=>self.candidate.as_slice(),
            PreviewState::Restoring=>self.layout.original_projections(),
            _=>return Err(PreviewError::InvalidState),
        };
        if rendered.projections()!=expected || published.projections()!=expected {
            return Err(PreviewError::UnverifiedReadback);
        }
        let observed=Self::combine(readback,rendered.projections())?;
        self.policy.verify_scanout(observed,active,now)
    }

    /// Keep cannot commit a different set of modes or geometry that
    /// replaced the published candidate while the dialog was open.
    pub fn confirm(
        &mut self,generation:u64,rendered:&ScaledDesktopLayout,published:&ScaledDesktopLayout,
        readback:Vec<crate::native_mode_preview::OutputMode<M>>,
        active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->Result<(),crate::native_mode_preview::PreviewError> {
        use crate::native_mode_preview::PreviewError;
        let (waiting,_)=self.policy.confirmation_window(active,now)
            .ok_or(PreviewError::InvalidState)?;
        if waiting!=generation {return Err(PreviewError::StaleRequest);}
        if rendered.projections()!=self.candidate.as_slice() ||
            published.projections()!=self.candidate.as_slice() ||
            Self::combine(readback,rendered.projections()).ok().as_ref()!=Some(&self.candidate_modes) {
            // The caller lost a coherent presentation cohort. Do not
            // allow Keep or reuse the previous CRTC plan blindly.
            self.policy.tick(None,now);
            return Err(PreviewError::UnverifiedReadback);
        }
        self.policy.confirm(generation,active,now)
    }

    pub fn confirmation_window(
        &mut self,active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->Option<(u64,std::time::Duration)> {self.policy.confirmation_window(active,now)}

    pub fn tick(
        &mut self,active:Option<crate::native_mode_preview::ModePreviewEpoch>,now:std::time::Instant,
    )->crate::native_mode_preview::PreviewState {self.policy.tick(active,now)}

    pub fn request_revert(
        &mut self,generation:u64,active:Option<crate::native_mode_preview::ModePreviewEpoch>,
        now:std::time::Instant,
    )->Result<(),crate::native_mode_preview::PreviewError> {
        self.policy.request_revert(generation,active,now)
    }

    /// The original projections remain owned until rollback is verified.
    /// The backend must repaint under a new generation and call
    /// verify_publication with real restored CRTC/Wayland receipts.
    pub fn begin_restore(
        &mut self,generation:u64,active:Option<crate::native_mode_preview::ModePreviewEpoch>,
        now:std::time::Instant,
    )->Result<&[ScanoutProjection],crate::native_mode_preview::PreviewError> {
        self.policy.begin_restore(generation,active,now)?;
        Ok(self.layout.original_projections())
    }
}

#[cfg(test)]
mod installed_scale_layout_tests {
    use super::*;
    use crate::{native_mode_preview::OutputOrientation,output_layout::LayoutError};

    fn head(id:u32,x:i32,w:u32,h:u32)->ScaledOutput {
        ScaledOutput{id,logical_x:x,logical_y:0,physical_width:w,physical_height:h,
            scale:OutputScale120::new(120).unwrap()}
    }
    fn choice(connector:u32,logical_x:i32,scale:u32)->InstalledScalePlacement {
        InstalledScalePlacement{connector,logical_x,logical_y:0,
            scale:OutputScale120::new(scale).unwrap()}
    }
    #[test]
    fn installed_scale_plan_repeated_generations_and_revision_are_never_reused() {
        let mut generations=InstalledScaleGenerations::default();
        assert_eq!((generations.candidate(),generations.restoration()),((1u64<<63)+2,(1u64<<63)+3));
        let mut current=ScaledDesktopLayout::default();
        current.reconfigure(vec![head(36,0,1280,800),head(43,1280,1024,768)]).unwrap();
        let initial=current.logical().revision();
        let original=current.projections().to_vec();
        let old=PreparedInstalledScaleLayout::prepare(&current,initial,
            &installed_secondary_scale_placements(&current,43,150).unwrap()).unwrap();
        let mut trial=current.clone();
        trial.reconfigure_projected(old.candidate_if_current(&current).unwrap().to_vec()).unwrap();
        assert_eq!(trial.logical().revision(),initial+1);
        trial.reconfigure_projected(original.clone()).unwrap();
        assert_eq!(trial.logical().revision(),initial+2);
        assert_eq!(trial.projections(),original);
        assert_eq!(old.candidate_if_current(&trial),Err(LayoutError::StaleRevision));
        generations.advance().unwrap();
        assert_eq!((generations.candidate(),generations.restoration()),((1u64<<63)+4,(1u64<<63)+5));
        let mut exhausted=InstalledScaleGenerations(u64::MAX-1);
        assert_eq!(exhausted.advance(),None);
        assert_eq!(exhausted.candidate(),u64::MAX-1);
    }
    #[test]
    fn installed_scale_plan_single_and_three_head_cohorts_validate_every_origin() {
        let mut single=ScaledDesktopLayout::default();
        single.reconfigure(vec![head(36,0,1200,1920)]).unwrap();
        let req=installed_horizontal_scale_placements(&single,36,150).unwrap();
        assert_eq!(req,vec![choice(36,0,150)]);
        let scaled=PreparedInstalledScaleLayout::prepare(&single,single.logical().revision(),&req).unwrap();
        let next=scaled.candidate_if_current(&single).unwrap();
        assert_eq!(installed_same_mode_updates(single.projections(),next,36,InstalledSameModeChange::Scale).unwrap(),
            vec![InstalledSameModeUpdate{connector:36,scale:Some(OutputScale120::new(150).unwrap()),orientation:None,origin:None}]);
        let rotated=PreparedInstalledScaleLayout::prepare_orientation(&single,single.logical().revision(),36,
            OutputOrientation::Degrees90).unwrap();
        assert_eq!(installed_same_mode_updates(single.projections(),rotated.candidate_if_current(&single).unwrap(),36,
            InstalledSameModeChange::Orientation).unwrap().len(),1);
        assert!(InstalledDisplayResumeSeed::prepare_settled_original(&single,InstalledScaleGenerations::default(),true).is_some());
        let mut three=ScaledDesktopLayout::default();
        three.reconfigure(vec![head(43,1200,1024,768),head(99,2224,800,600),head(36,0,1200,1920)]).unwrap();
        let placements=installed_horizontal_scale_placements(&three,43,240).unwrap();
        assert_eq!(placements.iter().find(|p|p.connector==99).unwrap().logical_x,1712);
        let prepared=PreparedInstalledScaleLayout::prepare(&three,three.logical().revision(),&placements).unwrap();
        let after=prepared.candidate_if_current(&three).unwrap();
        assert_eq!(installed_same_mode_updates(three.projections(),after,43,InstalledSameModeChange::Scale).unwrap().len(),2);
        assert!(installed_same_mode_updates(three.projections(),&after[..2],43,InstalledSameModeChange::Scale).is_err());
        let mut raw=after.to_vec();
        let p=raw.iter_mut().find(|head|head.native_head().id==99).unwrap();
        *p=ScanoutProjection::new(ScaledOutput{logical_x:1713,..p.native_head()},p.orientation()).unwrap();
        assert!(ordered_installed_horizontal_cohort(&raw).is_err());
        assert!(installed_resolution_updates(three.projections(),single.projections(),36).is_err());
        let one=ScanoutProjection::new(head(36,0,800,600),OutputOrientation::Normal).unwrap();
        assert_eq!(installed_resolution_updates(single.projections(),&[one],36).unwrap(),
            vec![InstalledResolutionUpdate{connector:36,raw_extent:Some((800,600)),origin:None}]);
    }
    #[test]
    fn installed_scale_plan_primary_recalculates_neighbor_seam_without_overlap() {
        let mut current=ScaledDesktopLayout::default();
        let left=ScanoutProjection::new(head(36,0,1280,800),OutputOrientation::Normal).unwrap();
        let right=ScanoutProjection::new(ScaledOutput{scale:OutputScale120::new(180).unwrap(),
            ..head(43,1280,1024,768)},OutputOrientation::Normal).unwrap();
        current.reconfigure_projected(vec![left,right]).unwrap();
        let req=installed_horizontal_scale_placements(&current,36,150).unwrap();
        let prepared=PreparedInstalledScaleLayout::prepare(&current,current.logical().revision(),&req).unwrap();
        let mut next=current.clone();
        next.reconfigure_projected(prepared.candidate_if_current(&current).unwrap().to_vec()).unwrap();
        assert_eq!((next.logical().get(36).unwrap().width,next.logical().get(36).unwrap().height),(1024,640));
        assert_eq!(next.logical().get(43).unwrap().x,1024);
        assert_eq!(next.projections()[1].native_head().physical_width,1024);
        assert_eq!(next.outputs()[1].scale.numerator(),180);
        assert_eq!(current.projections(),&[left,right]);
        assert!(installed_horizontal_scale_placements(&current,36,120).is_err());
        assert!(installed_horizontal_scale_placements(&current,99,150).is_err());
        assert_eq!(installed_horizontal_scale_placements(&current,43,150),
            installed_secondary_scale_placements(&current,43,150));
    }
    #[test]
    fn installed_scale_plan_secondary_choices_preserve_shell_projection() {
        let mut current=ScaledDesktopLayout::default();
        let left=ScanoutProjection::new(head(36,0,1280,800),OutputOrientation::Normal).unwrap();
        let right=ScanoutProjection::new(ScaledOutput{scale:OutputScale120::new(180).unwrap(),
            ..head(43,1280,1024,768)},OutputOrientation::Normal).unwrap();
        current.reconfigure_projected(vec![left,right]).unwrap();
        for scale in [120,150,210,240,480] {
            let placed=installed_secondary_scale_placements(&current,43,scale).unwrap();
            let plan=PreparedInstalledScaleLayout::prepare(&current,current.logical().revision(),&placed).unwrap();
            let candidate=plan.candidate_if_current(&current).unwrap();
            assert_eq!(candidate[0],left);
            assert_eq!(candidate[1].native_head().scale.numerator(),scale);
            assert_eq!(candidate[1].native_head().physical_width,1024);
        }
        for (connector,scale) in [(36,150),(43,180),(43,175),(99,120)] {
            assert_eq!(installed_secondary_scale_placements(&current,connector,scale),Err(LayoutError::InvalidOutput));
        }
        assert_eq!(current.projections(),&[left,right]);
    }
    #[test]
    fn installed_scale_plan_preserves_modes_rotation_and_mixed_output_geometry() {
        let mut current=ScaledDesktopLayout::default();
        let left=ScanoutProjection::new(head(36,0,1280,800),OutputOrientation::Normal).unwrap();
        let right=ScanoutProjection::new(head(43,1280,1024,768),OutputOrientation::Degrees90).unwrap();
        current.reconfigure_projected(vec![left,right]).unwrap();
        let revision=current.logical().revision();
        let plan=PreparedInstalledScaleLayout::prepare(&current,revision,
            &[choice(43,854,240),choice(36,0,180)]).unwrap();
        // Preflight must not alter live routing.
        assert_eq!(current.projections(),&[left,right]);
        assert_eq!(current.logical().revision(),revision);
        let mut trial=ScaledDesktopLayout::default();
        trial.reconfigure_projected(plan.candidate_if_current(&current).unwrap().to_vec()).unwrap();
        let projected=trial.projections();
        assert_eq!((projected[0].native_head().physical_width,projected[0].native_head().physical_height),(1280,800));
        assert_eq!((projected[1].native_head().physical_width,projected[1].native_head().physical_height),(1024,768));
        assert_eq!(projected[1].orientation(),OutputOrientation::Degrees90);
        assert_eq!(trial.logical().get(36).unwrap().width,854);
        assert_eq!(trial.logical().get(43).unwrap().width,384);
        assert_eq!(trial.logical().route(853.0,12.0).unwrap().0,36);
        assert_eq!(trial.logical().route(854.0,12.0).unwrap().0,43);
        assert_eq!(trial.surface_output_assignment(800,0,160,50,None).preferred.unwrap().0,43);
        assert_eq!(plan.original_projections(),&[left,right]);
        // A subsequent real-layout publication cannot consume this old plan.
        current.reconfigure_projected(projected.to_vec()).unwrap();
        assert_eq!(plan.candidate_if_current(&current),Err(LayoutError::StaleRevision));
    }
    #[test]
    fn installed_scale_plan_rejects_stale_foreign_duplicate_or_overlap() {
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![head(36,0,1280,800),head(43,1280,1024,768)]).unwrap();
        let revision=layout.logical().revision();
        for (requested,error) in [
            (vec![choice(36,0,180)],LayoutError::InvalidOutput),
            (vec![choice(36,0,180),choice(99,854,120)],LayoutError::InvalidOutput),
            (vec![choice(36,0,180),choice(36,854,120)],LayoutError::DuplicateOutput),
            (vec![choice(36,0,180),choice(43,853,120)],LayoutError::OverlappingOutputs),
        ] {
            assert_eq!(PreparedInstalledScaleLayout::prepare(&layout,revision,&requested).unwrap_err(),error);
        }
        assert_eq!(PreparedInstalledScaleLayout::prepare(&layout,revision+1,&[choice(36,0,180),choice(43,854,120)]).unwrap_err(),LayoutError::StaleRevision);
        let plan=PreparedInstalledScaleLayout::prepare(&layout,revision,&[choice(36,0,180),choice(43,854,120)]).unwrap();
        let mut foreign=ScaledDesktopLayout::default();
        foreign.reconfigure(vec![head(36,0,1920,1080),head(43,1920,1024,768)]).unwrap();
        assert_eq!(foreign.logical().revision(),revision);
        assert_eq!(plan.candidate_if_current(&foreign),Err(LayoutError::StaleRevision));
        assert_eq!(layout.logical().revision(),revision);
    }

    fn scale_preview_setup()->(ScaledDesktopLayout,
        crate::native_mode_preview::ModePreviewEpoch,Vec<crate::native_mode_preview::OutputMode<u32>>) {
        use crate::{native_mode_preview::{ModePreviewEpoch,OutputMode},
            native_presentation_guard::NativePresentationGuard};
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![head(36,0,1280,800),head(43,1280,1024,768)]).unwrap();
        let mut owner=NativePresentationGuard::default();
        owner.arm_initial(true).unwrap();
        let epoch=ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),routing_revision:1};
        let modes=vec![
            OutputMode{connector:36,crtc:35,timing:74994,orientation:OutputOrientation::Normal},
            OutputMode{connector:43,crtc:42,timing:74993,orientation:OutputOrientation::Normal},
        ];
        (layout,epoch,modes)
    }
    fn scale_flip(connector:u32,crtc:u32,generation:u64)->crate::native_output_dispatch::MultiOutputFlipReceipt {
        crate::native_output_dispatch::MultiOutputFlipReceipt{
            connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            framebuffer:drm::control::from_u32(52).unwrap(),generation,vblank:1,
        }
    }

    #[test]
    fn installed_scale_plan_same_mode_publication_matches_selected_rotation_and_exact_seam() {
        use crate::native_mode_preview::OutputOrientation::*;
        let (original,_,_)=scale_preview_setup();
        let revision=original.logical().revision();
        let plan=PreparedInstalledScaleLayout::prepare_orientation(&original,revision,36,Degrees90).unwrap();
        let candidate=plan.candidate_if_current(&original).unwrap();
        let updates=installed_same_mode_updates(original.projections(),candidate,36,InstalledSameModeChange::Orientation).unwrap();
        assert_eq!(updates,vec![
            InstalledSameModeUpdate{connector:36,orientation:Some(Degrees90),scale:None,origin:None},
            InstalledSameModeUpdate{connector:43,orientation:None,scale:None,origin:Some((800,0))},
        ]);
        let mut trial=original.clone();
        trial.reconfigure_projected(candidate.to_vec()).unwrap();
        assert_eq!(trial.logical().get(36).unwrap().height,1280);
        let restore=PreparedInstalledScaleLayout::prepare_orientation(&trial,trial.logical().revision(),36,Normal).unwrap();
        assert_eq!(restore.candidate_if_current(&trial).unwrap(),original.projections());
        assert_eq!(installed_same_mode_updates(candidate,original.projections(),36,InstalledSameModeChange::Orientation).unwrap()[1].origin,Some((1280,0)));
        let half=PreparedInstalledScaleLayout::prepare_orientation(&original,revision,36,Degrees180).unwrap();
        assert_eq!(installed_same_mode_updates(original.projections(),half.candidate_if_current(&original).unwrap(),36,
            InstalledSameModeChange::Orientation).unwrap().len(),1);
        let right=PreparedInstalledScaleLayout::prepare_orientation(&original,revision,43,Degrees270).unwrap();
        assert_eq!(installed_same_mode_updates(original.projections(),right.candidate_if_current(&original).unwrap(),43,
            InstalledSameModeChange::Orientation).unwrap(),vec![InstalledSameModeUpdate{
                connector:43,orientation:Some(Degrees270),scale:None,origin:None}]);
        for (connector,orientation,rev) in [(36,Normal,revision),(99,Degrees90,revision),(36,Degrees90,revision+1)] {
            assert!(PreparedInstalledScaleLayout::prepare_orientation(&original,rev,connector,orientation).is_err());
        }
        assert!(installed_same_mode_updates(original.projections(),candidate,43,InstalledSameModeChange::Orientation).is_err());
        assert!(installed_same_mode_updates(original.projections(),candidate,36,InstalledSameModeChange::Scale).is_err());
        let req=installed_horizontal_scale_placements(&trial,36,150).unwrap();
        let scale_plan=PreparedInstalledScaleLayout::prepare(&trial,trial.logical().revision(),&req).unwrap();
        let scaled=scale_plan.candidate_if_current(&trial).unwrap();
        assert_eq!(scaled[0].orientation(),Degrees90);
        assert!(installed_same_mode_updates(trial.projections(),scaled,36,InstalledSameModeChange::Scale).is_ok());
        assert!(installed_same_mode_updates(trial.projections(),original.projections(),36,InstalledSameModeChange::Scale).is_err());
        let mut wrong=candidate.to_vec();
        let head=wrong.iter_mut().find(|head|head.native_head().id==43).unwrap();
        *head=ScanoutProjection::new(ScaledOutput{logical_x:801,..head.native_head()},head.orientation()).unwrap();
        assert!(installed_same_mode_updates(original.projections(),&wrong,36,InstalledSameModeChange::Orientation).is_err());
    }

    #[test]
    fn installed_scale_plan_display_mode_and_rotation_use_raw_timing_and_full_logical_bounds() {
        use crate::{outputs::ExactModeKey,native_mode_preview::{OutputMode,PreviewError,PreviewState,MODE_CONFIRMATION_WINDOW}};
        use std::time::{Instant,Duration};
        let (mut original,epoch,_)=scale_preview_setup();
        let placements=installed_horizontal_scale_placements(&original,43,180).unwrap();
        let scale=PreparedInstalledScaleLayout::prepare(&original,original.logical().revision(),&placements).unwrap();
        original.reconfigure_projected(scale.candidate_if_current(&original).unwrap().to_vec()).unwrap();
        let raw=|width,height,refresh_millihz,id| (ExactModeKey{width,height,refresh_millihz},id);
        let acquired=vec![
            OutputMode{connector:36,crtc:35,timing:raw(1280,800,74994,1),orientation:OutputOrientation::Normal},
            OutputMode{connector:43,crtc:42,timing:raw(1024,768,74993,2),orientation:OutputOrientation::Normal},
        ];
        let key=|mode:&(ExactModeKey,u32)|Some(mode.0);
        let start=Instant::now();
        let selected=OutputMode{orientation:OutputOrientation::Degrees90,..acquired[0].clone()};
        let mut p=InstalledScalePreview::prepare_display(&original,original.logical().revision(),
            acquired.clone(),selected.clone(),key,epoch,7,start).unwrap();
        let mut trial=original.clone();
        trial.reconfigure_projected(p.candidate_if_current(&original,Some(epoch),start).unwrap().to_vec()).unwrap();
        assert_eq!((trial.logical().get(36).unwrap().width,trial.logical().get(36).unwrap().height),(800,1280));
        assert_eq!(trial.logical().get(43).unwrap().x,800);
        assert_eq!(trial.projections()[0].native_head().physical_width,1280);
        assert_eq!(trial.projections()[1].native_head().scale.numerator(),180);
        let real=vec![selected.clone(),acquired[1].clone()];
        assert!(p.observe(&scale_flip(36,35,7),Some(epoch),start));
        assert_eq!(p.verify_publication(&trial,&trial,real.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert!(p.observe(&scale_flip(43,42,7),Some(epoch),start));
        assert_eq!(p.verify_publication(&trial,&trial,acquired.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.verify_publication(&trial,&original,real.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        let shown=start+Duration::from_secs(2);
        let deadline=shown+MODE_CONFIRMATION_WINDOW;
        assert_eq!(p.verify_publication(&trial,&trial,real,Some(epoch),shown),Ok(PreviewState::AwaitingConfirmation(deadline)));
        assert_eq!(p.tick(Some(epoch),deadline),PreviewState::RestoreRequired);
        assert_eq!(p.begin_restore(8,Some(epoch),deadline).unwrap(),original.projections());
        for (c,r) in [(36,35),(43,42)] {assert!(p.observe(&scale_flip(c,r,8),Some(epoch),deadline));}
        assert_eq!(p.verify_publication(&original,&original,acquired.clone(),Some(epoch),deadline),Ok(PreviewState::Restored));

        // A primary mode changes the seam; a same-size refresh changes
        // raw timings only. Both preserve the original scale on each head.
        let timing=OutputMode{timing:raw(1024,768,60004,3),..acquired[0].clone()};
        let plan=PreparedInstalledScaleLayout::prepare_display(&original,original.logical().revision(),
            &acquired,&timing,key).unwrap().0;
        let mut new=original.clone();
        new.reconfigure_projected(plan.candidate_if_current(&original).unwrap().to_vec()).unwrap();
        assert_eq!(new.logical().get(43).unwrap().x,1024);
        assert_eq!(new.logical().get(36).unwrap().height,768);
        let refresh=OutputMode{timing:raw(1280,800,60000,4),..acquired[0].clone()};
        let (refresh_plan,refresh_modes)=PreparedInstalledScaleLayout::prepare_display(&original,
            original.logical().revision(),&acquired,&refresh,key).unwrap();
        assert_eq!(refresh_plan.candidate_if_current(&original).unwrap(),original.projections());
        assert_eq!(refresh_modes[0],refresh);

        // A stale catalog or invented route never gains a proposal.
        let invalid=[
            acquired[0].clone(),
            OutputMode{crtc:99,..timing.clone()},
            OutputMode{connector:99,..timing.clone()},
            OutputMode{orientation:OutputOrientation::Degrees180,..timing.clone()},
            OutputMode{timing:raw(1280,800,74994,99),..acquired[0].clone()},
        ];
        for selected in invalid {
            assert!(PreparedInstalledScaleLayout::prepare_display(&original,original.logical().revision(),&acquired,&selected,key).is_err());
        }
        assert!(PreparedInstalledScaleLayout::prepare_display(&original,original.logical().revision()+1,&acquired,&timing,key).is_err());
        let mut wrong=acquired.clone();wrong[1].crtc=35;
        assert!(PreparedInstalledScaleLayout::prepare_display(&original,original.logical().revision(),&wrong,&timing,key).is_err());
    }

    #[test]
    fn installed_scale_plan_live_50_seconds_wait_for_both_crtcs_and_wayland_and_restore() {
        use crate::native_mode_preview::{MODE_CONFIRMATION_WINDOW,PreviewError,PreviewState};
        use std::time::{Duration,Instant};
        let (before,epoch,modes)=scale_preview_setup();
        let start=Instant::now();
        let mut p=InstalledScalePreview::prepare(&before,before.logical().revision(),
            &[choice(36,0,120),choice(43,1280,180)],modes.clone(),epoch,7,start).unwrap();
        let mut trial=ScaledDesktopLayout::default();
        trial.reconfigure_projected(p.candidate_if_current(&before,Some(epoch),start).unwrap().to_vec()).unwrap();
        assert!(!p.observe(&scale_flip(36,35,8),Some(epoch),start));
        assert!(p.observe(&scale_flip(36,35,7),Some(epoch),start));
        assert!(!p.observe(&scale_flip(36,35,7),Some(epoch),start));
        assert_eq!(p.verify_publication(&trial,&trial,modes.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert!(p.observe(&scale_flip(43,42,7),Some(epoch),start));
        assert_eq!(p.verify_publication(&trial,&before,modes.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.confirmation_window(Some(epoch),start),None);
        let shown=start+Duration::from_secs(3);
        let deadline=shown+MODE_CONFIRMATION_WINDOW;
        assert_eq!(p.verify_publication(&trial,&trial,modes.clone(),Some(epoch),shown),
            Ok(PreviewState::AwaitingConfirmation(deadline)));
        // A stale dialog cannot keep or revoke the current transaction.
        assert_eq!(p.confirm(6,&trial,&before,modes.clone(),Some(epoch),shown),Err(PreviewError::StaleRequest));
        assert_eq!(p.confirmation_window(Some(epoch),deadline-Duration::from_millis(1)),Some((7,Duration::from_millis(1))));
        assert_eq!(p.confirm(7,&trial,&trial,modes.clone(),Some(epoch),deadline),Err(PreviewError::InvalidState));
        assert_eq!(p.tick(Some(epoch),deadline),PreviewState::RestoreRequired);
        assert!(matches!(p.begin_restore(7,Some(epoch),deadline),Err(PreviewError::StaleRequest)));
        assert_eq!(p.begin_restore(9,Some(epoch),deadline).unwrap(),before.projections());
        assert!(!p.observe(&scale_flip(36,35,7),Some(epoch),deadline));
        assert!(p.observe(&scale_flip(36,35,9),Some(epoch),deadline));
        assert!(p.observe(&scale_flip(43,42,9),Some(epoch),deadline));
        assert_eq!(p.verify_publication(&before,&trial,modes.clone(),Some(epoch),deadline),Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.verify_publication(&before,&before,modes,Some(epoch),deadline),Ok(PreviewState::Restored));
    }

    #[test]
    fn installed_scale_plan_live_keep_rejects_replaced_geometry_and_revoked_topology() {
        use crate::native_mode_preview::{PreviewError,PreviewState};
        let (before,epoch,modes)=scale_preview_setup();
        let start=std::time::Instant::now();
        let requests=[choice(36,0,120),choice(43,1280,180)];
        let mut p=InstalledScalePreview::prepare(&before,before.logical().revision(),&requests,modes.clone(),epoch,7,start).unwrap();
        let mut trial=ScaledDesktopLayout::default();
        trial.reconfigure_projected(p.candidate_if_current(&before,Some(epoch),start).unwrap().to_vec()).unwrap();
        for (c,r) in [(36,35),(43,42)] {assert!(p.observe(&scale_flip(c,r,7),Some(epoch),start));}
        p.verify_publication(&trial,&trial,modes.clone(),Some(epoch),start).unwrap();
        assert_eq!(p.confirm(7,&trial,&before,modes.clone(),Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.tick(Some(epoch),start),PreviewState::ReprobeRequired);
        assert!(matches!(p.begin_restore(8,Some(epoch),start),Err(PreviewError::InvalidState)));

        let mut p=InstalledScalePreview::prepare(&before,before.logical().revision(),&requests,modes.clone(),epoch,10,start).unwrap();
        for (c,r) in [(36,35),(43,42)] {assert!(p.observe(&scale_flip(c,r,10),Some(epoch),start));}
        p.verify_publication(&trial,&trial,modes.clone(),Some(epoch),start).unwrap();
        let changed=crate::native_mode_preview::ModePreviewEpoch{routing_revision:2,..epoch};
        assert_eq!(p.confirm(10,&trial,&trial,modes.clone(),Some(changed),start),Err(PreviewError::InvalidState));
        assert_eq!(p.tick(Some(changed),start),PreviewState::ReprobeRequired);

        let mut p=InstalledScalePreview::prepare(&before,before.logical().revision(),&requests,modes.clone(),epoch,11,start).unwrap();
        for (c,r) in [(36,35),(43,42)] {assert!(p.observe(&scale_flip(c,r,11),Some(epoch),start));}
        p.verify_publication(&trial,&trial,modes.clone(),Some(epoch),start).unwrap();
        p.confirm(11,&trial,&trial,modes,Some(epoch),start).unwrap();
        assert_eq!(p.tick(Some(epoch),start+crate::native_mode_preview::MODE_CONFIRMATION_WINDOW),PreviewState::Kept);
    }

    #[test]
    fn installed_scale_plan_live_rejects_noop_wrong_raw_mode_and_foreign_crtc() {
        use crate::native_mode_preview::{PreviewError,PreviewState};
        let (before,epoch,modes)=scale_preview_setup();
        let start=std::time::Instant::now();
        assert!(matches!(InstalledScalePreview::prepare(&before,before.logical().revision(),
            &[choice(36,0,120),choice(43,1280,120)],modes.clone(),epoch,7,start),Err(PreviewError::InvalidPlan)));
        let requests=[choice(36,0,120),choice(43,1280,180)];
        let mut p=InstalledScalePreview::prepare(&before,before.logical().revision(),&requests,modes.clone(),epoch,7,start).unwrap();
        let mut trial=ScaledDesktopLayout::default();
        trial.reconfigure_projected(p.candidate_if_current(&before,Some(epoch),start).unwrap().to_vec()).unwrap();
        assert!(!p.observe(&scale_flip(43,35,7),Some(epoch),start));
        for (c,r) in [(36,35),(43,42)] {assert!(p.observe(&scale_flip(c,r,7),Some(epoch),start));}
        let mut bad=modes;
        bad[1].timing=60004;
        assert_eq!(p.verify_publication(&trial,&trial,bad,Some(epoch),start),Err(PreviewError::UnverifiedReadback));
        assert_eq!(p.tick(Some(epoch),start),PreviewState::RestoreRequired);
    }

}

/// A validated, atomically replaceable mixed-scale logical layout. DRM
/// framebuffer offsets never enter this coordinate system. This is not
/// fractional-scale Wayland protocol negotiation or a modeset.
#[derive(Clone,Debug,Default)]
pub struct ScaledDesktopLayout {
    logical:crate::output_layout::OutputLayout,
    outputs:Vec<ScaledOutput>,
    projections:Vec<ScanoutProjection>,
}
impl ScaledDesktopLayout {
    pub fn outputs(&self)->&[ScaledOutput] {&self.outputs}
    pub fn logical(&self)->&crate::output_layout::OutputLayout {&self.logical}
    /// A verified same-geometry timing transaction also invalidates the
    /// user's cached display catalogue even when no logical rect changes.
    pub fn invalidate_timing_revision(&mut self) {
        self.logical.invalidate_projection_revision();
    }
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

/// Full-source, normal-transform wl_shm raster divided by an integer
/// wl_surface buffer scale. No cropping, fractional viewport or output
/// configuration is authorized by this helper. The caller must pin the
/// same committed attributes and verified toplevel role.
pub fn installed_integer_shm_logical_extent(width:i32,height:i32,scale:i32)->Option<(i32,i32)> {
    use crate::output_layout::MAX_SIDE;
    if !(1..=4).contains(&scale) || width<=0 || height<=0 ||
        width as u32>MAX_SIDE || height as u32>MAX_SIDE ||
        width%scale!=0 || height%scale!=0 {
        return None;
    }
    Some((width/scale,height/scale))
}
#[cfg(test)]
mod installed_integer_shm_tests {
    use super::*;
    #[test]
    fn installed_full_source_keeps_logical_extent_separate_from_raster() {
        assert_eq!(installed_integer_shm_logical_extent(360,224,1),Some((360,224)));
        assert_eq!(installed_integer_shm_logical_extent(720,448,2),Some((360,224)));
        assert_eq!(installed_integer_shm_logical_extent(1440,896,4),Some((360,224)));
        for (w,h,s) in [(0,224,1),(-1,224,1),(721,448,2),(720,449,2),(720,448,0),(720,448,5),(i32::MAX,448,1)] {
            assert_eq!(installed_integer_shm_logical_extent(w,h,s),None);
        }
    }
}
