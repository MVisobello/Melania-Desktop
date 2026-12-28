//! Input-independent workspace swipe policy. Deliberately separate from
//! window mapping, physical input and presentation; a renderer may preview
//! the adjacent workspace but only a successful release may switch it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GestureConfig {
    pub enabled: bool,
    pub fingers: u8,
    /// Travel in backend logical motion units needed for a full transition.
    pub travel: f64,
    pub commit_fraction: f64,
    pub reverse: bool,
    pub reduce_motion: bool,
}
impl Default for GestureConfig {
    fn default() -> Self {
        Self {enabled:false,fingers:3,travel:400.0,commit_fraction:0.35,
              reverse:false,reduce_motion:false}
    }
}
impl GestureConfig {
    pub fn valid(self)->bool {
        matches!(self.fingers,3|4) && self.travel.is_finite() &&
            (100.0..=2000.0).contains(&self.travel) &&
            self.commit_fraction.is_finite() && (0.25..=0.75).contains(&self.commit_fraction)
    }
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Preview {
    pub from: u8,
    pub to: u8,
    pub progress: f64,
}
impl Preview {
    /// Output-relative physical offsets. Each workspace also needs its own
    /// translated viewport clip; a caller must not expose off-screen windows
    /// outside the adjacent workspace's viewport.
    pub fn offsets(self,width:i32)->Option<(i32,i32)> {
        if width<=0 || !self.progress.is_finite() ||
           !(0.0..=1.0).contains(&self.progress) ||
           self.from.abs_diff(self.to)!=1 {return None;}
        let current=(f64::from(width)*self.progress).round() as i32;
        Some(if self.to>self.from {(-current,width-current)}
             else {(current,current-width)})
    }
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Axis { Undecided, Horizontal, Rejected }
#[derive(Clone, Copy, Debug)]
struct Active {
    config:GestureConfig,
    from:u8,
    count:u8,
    x:f64,
    y:f64,
    axis:Axis,
}
#[derive(Default, Debug)]
pub struct WorkspaceSwipe { active:Option<Active> }
impl WorkspaceSwipe {
    pub fn begin(&mut self, config:GestureConfig, from:u8,count:u8,fingers:u8)->bool {
        // A second begin invalidates the first sequence; never inherit motion.
        self.cancel();
        if !config.enabled || !config.valid() || count<2 || count>16 ||
           from==0 || from>count || fingers!=config.fingers {return false;}
        self.active=Some(Active{config,from,count,x:0.0,y:0.0,axis:Axis::Undecided});
        true
    }
    pub fn is_active(&self)->bool {self.active.is_some()}
    pub fn cancel(&mut self)->bool {self.active.take().is_some()}
    /// Apply actual relative motion. Bad data fails closed; ordinary vertical
    /// gestures cannot accidentally become a workspace switch.
    pub fn update(&mut self,dx:f64,dy:f64)->bool {
        if !dx.is_finite() || !dy.is_finite() || dx.abs()>10000.0 || dy.abs()>10000.0 {
            self.cancel();
            return false;
        }
        let Some(active)=self.active.as_mut() else{return false;};
        let limit=active.config.travel*2.0;
        active.x=(active.x+dx).clamp(-limit,limit);
        active.y=(active.y+dy).clamp(-limit,limit);
        if active.axis==Axis::Undecided {
            let slop=(active.config.travel*0.025).clamp(8.0,25.0);
            let x=active.x.abs();let y=active.y.abs();
            if x.max(y)>=slop {
                if x>=y*1.35 {active.axis=Axis::Horizontal;}
                else if y>=x*1.35 {active.axis=Axis::Rejected;}
            }
        }
        true
    }
    fn transition(active:&Active)->Option<Preview> {
        if active.axis!=Axis::Horizontal {return None;}
        let x=if active.config.reverse {-active.x}else{active.x};
        let to=if x<0.0 && active.from<active.count {active.from+1}
            else if x>0.0 && active.from>1 {active.from-1}else{return None;};
        Some(Preview{from:active.from,to,progress:(x.abs()/active.config.travel).clamp(0.0,1.0)})
    }
    /// Reduced motion retains the gesture action, but draws no translated
    /// desktop or window surfaces before release.
    pub fn preview(&self,current:u8)->Option<Preview> {
        let active=self.active.as_ref()?;
        if active.config.reduce_motion || current!=active.from{return None;}
        Self::transition(active)
    }
    pub fn finish(&mut self,current:u8,cancelled:bool)->Option<u8> {
        let active=self.active.take()?;
        if cancelled || current!=active.from{return None;}
        let preview=Self::transition(&active)?;
        (preview.progress>=active.config.commit_fraction).then_some(preview.to)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn config()->GestureConfig{GestureConfig{enabled:true,..Default::default()}}
    #[test]fn disabled_and_wrong_fingers_never_enter(){
        let mut swipe=WorkspaceSwipe::default();
        assert!(!swipe.begin(GestureConfig::default(),1,4,3));
        assert!(!swipe.begin(config(),1,4,2));
        assert!(!swipe.begin(config(),1,1,3));
        assert!(!swipe.begin(GestureConfig{travel:f64::NAN,..config()},1,4,3));
        assert!(swipe.preview(1).is_none());
    }
    #[test]fn one_to_one_offsets_and_cancel_do_not_change_workspace(){
        let mut swipe=WorkspaceSwipe::default();
        assert!(swipe.begin(config(),1,4,3));assert!(swipe.update(-100.0,4.0));
        assert_eq!(swipe.preview(1).unwrap().offsets(1280),Some((-320,960)));
        swipe.update(-100.0,0.0);
        assert_eq!(swipe.preview(1).unwrap().offsets(1280),Some((-640,640)));
        swipe.update(100.0,0.0);
        assert_eq!(swipe.preview(1).unwrap().offsets(1280),Some((-320,960)));
        assert_eq!(swipe.finish(1,true),None);assert!(!swipe.is_active());
    }
    #[test]fn commit_only_on_release_threshold(){
        let mut swipe=WorkspaceSwipe::default();
        swipe.begin(config(),2,4,3);swipe.update(-139.0,0.0);
        assert_eq!(swipe.finish(2,false),None);
        swipe.begin(config(),2,4,3);swipe.update(-140.0,0.0);
        assert_eq!(swipe.finish(2,false),Some(3));
        swipe.begin(config(),2,4,3);swipe.update(-200.0,0.0);
        assert_eq!(swipe.finish(3,false),None);
    }
    #[test]fn boundary_vertical_and_corrupted_events_never_switch(){
        let mut swipe=WorkspaceSwipe::default();
        swipe.begin(config(),1,4,3);swipe.update(390.0,0.0);
        assert!(swipe.preview(1).is_none());assert_eq!(swipe.finish(1,false),None);
        swipe.begin(config(),4,4,3);swipe.update(-390.0,0.0);
        assert_eq!(swipe.finish(4,false),None);
        swipe.begin(config(),2,4,3);swipe.update(0.0,100.0);swipe.update(-400.0,0.0);
        assert!(swipe.preview(2).is_none());assert_eq!(swipe.finish(2,false),None);
        swipe.begin(config(),2,4,3);assert!(!swipe.update(f64::INFINITY,0.0));
        assert!(!swipe.is_active());assert_eq!(swipe.finish(2,false),None);
    }
    #[test]fn reverse_direction_and_reduced_motion_are_independent(){
        let mut swipe=WorkspaceSwipe::default();
        let cfg=GestureConfig{reverse:true,reduce_motion:true,fingers:4,..config()};
        swipe.begin(cfg,2,4,4);swipe.update(-200.0,0.0);
        assert!(swipe.preview(2).is_none());assert_eq!(swipe.finish(2,false),Some(1));
        swipe.begin(GestureConfig{reduce_motion:false,..cfg},2,4,4);
        swipe.update(-200.0,0.0);
        assert_eq!(swipe.preview(2).unwrap().offsets(1280),Some((640,-640)));
    }
}
