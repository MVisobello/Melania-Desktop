//! QEMU-only bounded pointer interaction model for two Wayland windows.
//!
//! Movement and resize are driven exclusively by a real left-button press
//! while a libseat/libinput session is active. Geometry remains separate from
//! the framebuffer submission: moving/resizing does not claim a KMS repaint.
const OUT_W:i32=1280;
const OUT_H:i32=800;
const MIN_W:i32=96;
const MIN_H:i32=72;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct WindowRect {
    pub x:i32,
    pub y:i32,
    pub width:i32,
    pub height:i32,
}

impl WindowRect {
    pub fn valid(self)->bool { self.valid_for(OUT_W,OUT_H) }
    pub fn valid_for(self,output_width:i32,output_height:i32)->bool {
        self.x>=0 && self.y>=0 &&
        self.width>=MIN_W && self.height>=MIN_H &&
        self.x.checked_add(self.width).is_some_and(|r|r<=output_width) &&
        self.y.checked_add(self.height).is_some_and(|b|b<=output_height)
    }
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ResizeDirection {
    Top, Bottom, Left, Right, TopLeft, TopRight, BottomLeft, BottomRight,
}
impl ResizeDirection {
    pub fn left(self)->bool {matches!(self,Self::Left|Self::TopLeft|Self::BottomLeft)}
    pub fn right(self)->bool {matches!(self,Self::Right|Self::TopRight|Self::BottomRight)}
    pub fn top(self)->bool {matches!(self,Self::Top|Self::TopLeft|Self::TopRight)}
    pub fn bottom(self)->bool {matches!(self,Self::Bottom|Self::BottomLeft|Self::BottomRight)}
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum InteractionKind {Move, ResizeBottomRight, Resize(ResizeDirection)}

#[derive(Clone,Copy,Debug,PartialEq)]
struct Active {
    key:u64,
    kind:InteractionKind,
    origin:WindowRect,
    x0:f64,
    y0:f64,
}

#[derive(Debug)]
pub struct WindowInteraction {
    active:Option<Active>,
    output_width:i32,
    output_height:i32,
}

impl Default for WindowInteraction {
    fn default()->Self {Self {active:None,output_width:OUT_W,output_height:OUT_H}}
}

impl WindowInteraction {
    /// Output bounds are runtime state, not fixed to the QEMU 1280x800 probe.
    pub fn with_output(width:i32,height:i32)->Option<Self> {
        if !(MIN_W..=16384).contains(&width) ||
           !(MIN_H..=16384).contains(&height) {return None;}
        Some(Self {active:None,output_width:width,output_height:height})
    }
    pub fn resize_output(&mut self,width:i32,height:i32)->bool {
        let Some(next)=Self::with_output(width,height) else {return false;};
        self.cancel();
        self.output_width=next.output_width;
        self.output_height=next.output_height;
        true
    }
    pub fn output_size(&self)->(i32,i32) {(self.output_width,self.output_height)}
    pub fn active_key(&self)->Option<u64> { self.active.map(|a|a.key) }
    pub fn active_kind(&self)->Option<InteractionKind> { self.active.map(|a|a.kind) }

    /// Caller must validate a real compositor-owned left-button press.
    /// Never transfer an active grab to another client without a release.
    pub fn begin(&mut self,key:u64,rect:WindowRect,x:f64,y:f64,
                 kind:InteractionKind)->bool {
        if key==0 || self.active.is_some() || !rect.valid_for(self.output_width,self.output_height) ||
           !x.is_finite() || !y.is_finite() ||
           !(0.0..self.output_width as f64).contains(&x) ||
           !(0.0..self.output_height as f64).contains(&y)
        {
            return false;
        }
        self.active=Some(Active{key,kind,origin:rect,x0:x,y0:y});
        true
    }

    /// Pointer motion is bounded to the current virtual output and respects
    /// the minimum client size. Return geometry without changing the scene:
    /// the caller chooses when an actual Wayland scene is ready to update.
    pub fn motion(&self,x:f64,y:f64)->Option<(u64,WindowRect)> {
        let active=self.active?;
        if !x.is_finite() || !y.is_finite() {return None;}
        let x=x.clamp(0.0,(self.output_width-1) as f64);
        let y=y.clamp(0.0,(self.output_height-1) as f64);
        let dx=(x-active.x0).round() as i32;
        let dy=(y-active.y0).round() as i32;
        let mut rect=active.origin;
        match active.kind {
            InteractionKind::Move=>{
                rect.x=(rect.x.saturating_add(dx)).clamp(0,self.output_width-rect.width);
                rect.y=(rect.y.saturating_add(dy)).clamp(0,self.output_height-rect.height);
            },
            InteractionKind::ResizeBottomRight | InteractionKind::Resize(_) => {
                let direction=match active.kind {
                    InteractionKind::Resize(direction)=>direction,
                    InteractionKind::ResizeBottomRight=>ResizeDirection::BottomRight,
                    InteractionKind::Move=>unreachable!(),
                };
                // Move each selected edge independently, keeping the
                // opposite edge anchored. Saturate at the output bounds and
                // never invert the window or shrink below the client minimum.
                let mut left=active.origin.x;
                let mut top=active.origin.y;
                let mut right=active.origin.x+active.origin.width;
                let mut bottom=active.origin.y+active.origin.height;
                if direction.left() {
                    left=left.saturating_add(dx).clamp(0,right-MIN_W);
                } else if direction.right() {
                    right=right.saturating_add(dx).clamp(left+MIN_W,self.output_width);
                }
                if direction.top() {
                    top=top.saturating_add(dy).clamp(0,bottom-MIN_H);
                } else if direction.bottom() {
                    bottom=bottom.saturating_add(dy).clamp(top+MIN_H,self.output_height);
                }
                rect=WindowRect{x:left,y:top,width:right-left,height:bottom-top};
            },
        }
        Some((active.key,rect))
    }

    /// A real left-button release, libseat pause, disconnect or teardown
    /// revokes the current grab. A late motion is then ignored.
    /// A click or tiny pointer tremor at an edge must never trigger Snap.
    /// The compositor validates an actual XDG move grab before using this.
    pub fn dragged_far_enough(&self,x:f64,y:f64)->bool {
        let Some(active)=self.active else{return false;};
        if active.kind!=InteractionKind::Move || !x.is_finite() || !y.is_finite() {
            return false;
        }
        let dx=x-active.x0;
        let dy=y-active.y0;
        dx*dx+dy*dy>=16.0*16.0
    }
    pub fn end(&mut self)->Option<u64> { self.active.take().map(|a|a.key) }
    pub fn cancel(&mut self) { self.active=None; }
    /// Reject stale role changes from other clients without dropping
    /// the pointer grab currently owned by this window.
    pub fn cancel_for_key(&mut self,key:u64)->bool {
        if self.active_key()!=Some(key) {return false;}
        self.cancel();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect()->WindowRect {WindowRect{x:160,y:120,width:360,height:224}}

    #[test]
    fn drag_moves_without_resizing_and_bounds_to_virtual_output() {
        let mut model=WindowInteraction::default();
        assert!(model.begin(1,rect(),200.0,130.0,InteractionKind::Move));
        assert!(!model.begin(2,rect(),800.0,200.0,InteractionKind::Move));
        assert_eq!(model.active_key(),Some(1));
        assert_eq!(model.motion(350.0,300.0),
            Some((1,WindowRect{x:310,y:290,..rect()})));
        assert_eq!(model.motion(1279.0,799.0),
            Some((1,WindowRect{x:920,y:576,..rect()})));
        assert_eq!(model.end(),Some(1));
        assert_eq!(model.motion(300.0,200.0),None);
    }

    #[test]
    fn held_move_and_resize_can_cross_the_confirmed_monitor_boundary() {
        let mut model=WindowInteraction::with_output(2304,768).unwrap();
        let initial=WindowRect{x:160,y:120,width:280,height:180};
        assert!(model.begin(1,initial,225.0,175.0,InteractionKind::Move));
        let (_,moved)=model.motion(1555.0,175.0).unwrap();
        assert_eq!(moved,WindowRect{x:1490,..initial});
        assert_eq!(model.end(),Some(1));
        assert!(model.begin(1,moved,1763.0,293.0,
            InteractionKind::Resize(ResizeDirection::BottomRight)));
        let (_,resized)=model.motion(1843.0,333.0).unwrap();
        assert_eq!(resized,WindowRect{width:360,height:220,..moved});
    }

    #[test]
    fn resize_bottom_right_obeys_minimum_and_display_bounds() {
        let mut model=WindowInteraction::default();
        assert!(model.begin(2,WindowRect{x:650,y:190,..rect()},
                            1000.0,410.0,InteractionKind::ResizeBottomRight));
        assert_eq!(model.motion(1279.0,799.0),
            Some((2,WindowRect{x:650,y:190,width:630,height:610})));
        assert_eq!(model.motion(0.0,0.0),
            Some((2,WindowRect{x:650,y:190,width:96,height:72})));
        model.cancel();
        assert_eq!(model.active_key(),None);
    }

    #[test]
    fn eight_xdg_edges_keep_opposite_edges_fixed_and_clip_to_output() {
        let start=rect();
        for direction in [
            ResizeDirection::Top,ResizeDirection::Bottom,
            ResizeDirection::Left,ResizeDirection::Right,
            ResizeDirection::TopLeft,ResizeDirection::TopRight,
            ResizeDirection::BottomLeft,ResizeDirection::BottomRight,
        ] {
            let mut active=WindowInteraction::default();
            assert!(active.begin(1,start,200.0,130.0,InteractionKind::Resize(direction)));
            let (id,next)=active.motion(240.0,170.0).unwrap();
            assert_eq!(id,1);
            assert!(next.valid());
            assert_eq!(next.x,if direction.left(){200}else{160});
            assert_eq!(next.y,if direction.top(){160}else{120});
            assert_eq!(next.width,360+if direction.right(){40}else if direction.left(){-40}else{0});
            assert_eq!(next.height,224+if direction.bottom(){40}else if direction.top(){-40}else{0});
            assert_eq!(active.end(),Some(1));
            assert!(active.motion(240.0,170.0).is_none());
        }
    }

    #[test]
    fn left_top_resize_cannot_escape_output_or_invert_window() {
        let r=WindowRect{x:160,y:120,width:360,height:224};
        let mut active=WindowInteraction::default();
        assert!(active.begin(5,r,200.0,160.0,
                             InteractionKind::Resize(ResizeDirection::TopLeft)));
        assert_eq!(active.motion(0.0,0.0),
                   Some((5,WindowRect{x:0,y:0,width:520,height:344})));
        assert_eq!(active.motion(1279.0,799.0),
                   Some((5,WindowRect{x:424,y:272,width:96,height:72})));
    }

    #[test]
    fn role_transition_cancels_only_matching_grab() {
        let mut model=WindowInteraction::default();
        assert!(model.begin(7,rect(),200.0,140.0,
                            InteractionKind::Resize(ResizeDirection::TopLeft)));
        assert!(!model.cancel_for_key(8));
        assert_eq!(model.active_key(),Some(7));
        assert!(model.cancel_for_key(7));
        assert_eq!(model.active_key(),None);
        assert!(model.motion(320.0,260.0).is_none());
        assert!(!model.cancel_for_key(7));
    }

    #[test]
    fn invalid_client_id_bad_coordinates_and_geometry_are_rejected() {
        let mut model=WindowInteraction::default();
        assert!(!model.begin(0,rect(),200.0,140.0,InteractionKind::Move));
        assert!(!model.begin(1,rect(),f64::NAN,140.0,InteractionKind::Move));
        assert!(!model.begin(1,rect(),f64::INFINITY,140.0,InteractionKind::Move));
        assert!(!model.begin(1,rect(),2000.0,140.0,InteractionKind::Move));
        assert!(!model.begin(1,WindowRect{x:-1,..rect()},140.0,140.0,
                            InteractionKind::Move));
        assert!(!model.begin(1,WindowRect{width:50,..rect()},140.0,140.0,
                            InteractionKind::Move));
        assert!(!model.begin(1,WindowRect{x:i32::MAX,..rect()},140.0,140.0,
                            InteractionKind::Move));
        assert!(model.begin(1,rect(),140.0,140.0,InteractionKind::Move));
        assert_eq!(model.motion(f64::NAN,140.0),None);
        model.cancel();
        assert_eq!(model.motion(140.0,140.0),None);
    }

    #[test]
    fn runtime_small_and_large_outputs_bound_motion_and_resize() {
        let mut small=WindowInteraction::with_output(640,480).unwrap();
        let r=WindowRect{x:20,y:30,width:300,height:200};
        assert!(small.begin(1,r,40.0,40.0,InteractionKind::Move));
        assert_eq!(small.motion(640.0,480.0),
            Some((1,WindowRect{x:340,y:280,..r})));
        assert!(small.resize_output(1920,1080));
        assert_eq!(small.active_key(),None);
        assert_eq!(small.output_size(),(1920,1080));
        assert!(small.begin(2,r,40.0,40.0,InteractionKind::Move));
        assert_eq!(small.motion(1919.0,1079.0),
            Some((2,WindowRect{x:1620,y:880,..r})));
    }

    #[test]
    fn invalid_output_resize_leaves_active_grab_and_dimensions_intact() {
        let mut model=WindowInteraction::default();
        assert!(model.begin(1,rect(),200.0,130.0,InteractionKind::Move));
        assert!(!model.resize_output(0,1080));
        assert!(!model.resize_output(100000,1080));
        assert_eq!(model.output_size(),(1280,800));
        assert_eq!(model.active_key(),Some(1));
        assert!(WindowInteraction::with_output(80,80).is_none());
    }

    #[test]
    fn only_authenticated_move_grabs_beyond_drag_threshold_can_edge_snap() {
        let mut model=WindowInteraction::default();
        assert!(!model.dragged_far_enough(0.0,0.0));
        assert!(model.begin(9,rect(),200.0,200.0,InteractionKind::Move));
        assert!(!model.dragged_far_enough(200.0,200.0));
        assert!(!model.dragged_far_enough(210.0,208.0));
        assert!(model.dragged_far_enough(220.0,200.0));
        assert!(!model.dragged_far_enough(f64::NAN,200.0));
        assert_eq!(model.end(),Some(9));
        assert!(!model.dragged_far_enough(1279.0,400.0));
        assert!(model.begin(9,rect(),200.0,200.0,
                            InteractionKind::Resize(ResizeDirection::Left)));
        assert!(!model.dragged_far_enough(0.0,200.0));
        model.cancel();
    }

}
