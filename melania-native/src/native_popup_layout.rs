//! Bounded XDG popup placement for the actual native Wayland retained scene.
//! A role configure is NOT display evidence: only client-owned wl_shm pixels
//! committed at its ACKed size can enter the KMS scene. This module contains
//! no login, DRM or libseat privileges.
use crate::output_layout::{DisplayRect, OutputLayout, MAX_SIDE};

/// A target in desktop logical coordinates, never a raw DRM framebuffer or
/// a desktop bounding box which would permit invisible pixels in its gaps.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct PopupOutputTarget(DisplayRect);

impl PopupOutputTarget {
    pub fn from_rect(rect: DisplayRect) -> Option<Self> {
        rect.valid().then_some(Self(rect))
    }

    pub fn for_scene_extent(size: (usize, usize)) -> Option<Self> {
        Self::from_rect(DisplayRect {
            id: 1, x: 0, y: 0,
            width: u32::try_from(size.0).ok()?, height: u32::try_from(size.1).ok()?,
        })
    }

    pub fn output_id(self) -> u32 { self.0.id }

    /// The positioner requires the constraint rectangle in parent-local
    /// coordinates. Reject remote/overflowing geometry before calling it.
    pub fn parent_local_bounds(self, parent: (i32, i32))
        -> Option<((i32, i32), (i32, i32))> {
        let x = self.0.x.checked_sub(parent.0)?;
        let y = self.0.y.checked_sub(parent.1)?;
        let (w, h) = (self.0.width as i32, self.0.height as i32);
        let max_offset = MAX_SIDE as i32 * 2;
        if !(-max_offset..=max_offset).contains(&x) ||
           !(-max_offset..=max_offset).contains(&y) {
            return None;
        }
        Some(((x, y), (w, h)))
    }

    fn overlaps(self, x: i64, y: i64, right: i64, bottom: i64) -> u64 {
        let (left, top) = (i64::from(self.0.x), i64::from(self.0.y));
        let width = right.min(left + i64::from(self.0.width)) - x.max(left);
        let height = bottom.min(top + i64::from(self.0.height)) - y.max(top);
        (width.max(0) as u64) * (height.max(0) as u64)
    }
}

/// Prefer the positioner anchor on a head actually occupied by its parent.
/// Otherwise use greatest visible parent area, stable on ties even when
/// kernel enumeration order changes. The caller supplies verified *logical*
/// output rectangles and may retain the prior output ID to break a tie.
pub fn select_popup_output(
    layout: &OutputLayout, parent: (i32, i32, u32, u32),
    anchor: Option<(i32, i32)>, previous: Option<u32>,
) -> Option<PopupOutputTarget> {
    let (x, y, w, h) = parent;
    if w == 0 || h == 0 || w > MAX_SIDE || h > MAX_SIDE { return None; }
    let anchor = anchor.filter(|&(ax, ay)|
        ax >= 0 && ay >= 0 && (ax as u32) < w && (ay as u32) < h
    ).map(|(ax, ay)| (f64::from(x) + f64::from(ax), f64::from(y) + f64::from(ay)));
    let (px, py) = (i64::from(x), i64::from(y));
    layout.outputs().iter().filter_map(|&rect| {
        let target = PopupOutputTarget::from_rect(rect)?;
        target.parent_local_bounds((x, y))?;
        let area = target.overlaps(px, py, px + i64::from(w), py + i64::from(h));
        if area == 0 { return None; }
        let anchored = anchor.is_some_and(|(ax, ay)| rect.contains(ax, ay));
        Some(((anchored, area, previous == Some(rect.id), std::cmp::Reverse(rect.id)), target))
    }).max_by_key(|(score, _)| *score).map(|(_, target)| target)
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub struct PopupPlacement {
    pub parent_key:u64,
    pub relative_x:i32,
    pub relative_y:i32,
    pub width:i32,
    pub height:i32,
}

impl PopupPlacement {
    pub fn new(parent_key:u64,relative_x:i32,relative_y:i32,width:i32,height:i32)
        ->Option<Self>
    {
        if parent_key==0 || !(1..=8192).contains(&width) ||
           !(1..=8192).contains(&height) {return None;}
        Some(Self{parent_key,relative_x,relative_y,width,height})
    }

    /// The parent may move *after* xdg_popup.configure: use the current
    /// retained parent placement to follow it, never old screen coordinates.
    /// Negative coordinates are legal for a partially clipped popup.
    pub fn absolute(self,parent_x:i32,parent_y:i32,output_w:i32,output_h:i32)
        ->Option<(i32,i32)>
    {
        let target=PopupOutputTarget::for_scene_extent((
            usize::try_from(output_w).ok()?,usize::try_from(output_h).ok()?
        ))?;
        self.on_output((parent_x,parent_y),target)
    }

    pub fn on_output(self,parent:(i32,i32),target:PopupOutputTarget)
        ->Option<(i32,i32)> {
        let x=i64::from(parent.0)+i64::from(self.relative_x);
        let y=i64::from(parent.1)+i64::from(self.relative_y);
        let right=x+i64::from(self.width);
        let bottom=y+i64::from(self.height);
        // Keep only intersecting pixels on the chosen head; a popup in
        // a gap or on a neighbour cannot retain an invisible hit target.
        if target.overlaps(x,y,right,bottom)==0 {return None;}
        Some((i32::try_from(x).ok()?,i32::try_from(y).ok()?))
    }

    /// Supply a drawable position only after the caller has established the
    /// ACKed XDG popup role and its mapped parent. This is the validation
    /// gate BEFORE allocating the client's finite retained scene slot.
    pub fn accepted_buffer(self, w:usize, h:usize, parent_x:i32, parent_y:i32,
                           output_w:i32, output_h:i32)->Option<(i32,i32)> {
        if !self.matches_buffer(w,h) {return None;}
        self.absolute(parent_x,parent_y,output_w,output_h)
    }

    /// Reject wrong-sized popup commits after an XDG configure or reposition.
    pub fn matches_buffer(self,w:usize,h:usize)->bool {
        w==self.width as usize && h==self.height as usize
    }
}


/// Deterministic descendant-before-parent teardown of the actual XDG popup
/// graph. The bridge supplies only its registered Wayland surface identities.
///
/// No recursion: malformed parent cycles and duplicated relationships must
/// neither overflow the compositor's stack nor evict an unrelated tree.
/// Work and allocations are bounded by the finite registered role list.
pub fn popup_teardown_order<T:Clone+PartialEq>(
    root:&T, relationships:&[(T,T)]
)->Vec<T> {
    let mut seen=Vec::with_capacity(relationships.len().saturating_add(1));
    let mut order=Vec::with_capacity(relationships.len().saturating_add(1));
    let mut pending=vec![(root.clone(),false)];
    while let Some((current,expanded))=pending.pop() {
        if expanded {
            order.push(current);
            continue;
        }
        if seen.contains(&current) {continue;}
        seen.push(current.clone());
        pending.push((current.clone(),true));
        for (parent,child) in relationships.iter().rev() {
            if parent==&current && !seen.contains(child) {
                pending.push((child.clone(),false));
            }
        }
    }
    order
}

/// Select grabbed XDG popup roots to dismiss after a real pointer press.
///
/// A click in the topmost popup (including its registered descendants) keeps
/// the entire grab stack. A click in an earlier grabbed parent dismisses just
/// the more recent submenus, while a click on an unrelated application or
/// the parent toplevel dismisses the whole stack. Output is inner-to-outer.
///
/// Bounded iterative parent traversal tolerates duplicate/cyclic relationships
/// without a recursive stack overflow or an unrelated surface hit.
pub fn popup_click_dismissals<T:Clone+PartialEq>(
    grabbed:&[T], clicked:Option<&T>, relationships:&[(T,T)]
)->Vec<T> {
    fn within<T:Clone+PartialEq>(
        clicked:&T, root:&T, relationships:&[(T,T)]
    )->bool {
        let mut pending=vec![clicked.clone()];
        let mut seen=Vec::with_capacity(relationships.len().saturating_add(1));
        while let Some(current)=pending.pop() {
            if &current==root {return true;}
            if seen.contains(&current) {continue;}
            seen.push(current.clone());
            for (parent,child) in relationships {
                if child==&current && !seen.contains(parent) {
                    pending.push(parent.clone());
                }
            }
        }
        false
    }
    let keep=clicked.and_then(|hit| grabbed.iter().enumerate().rev()
        .find(|(_,root)|within(hit,root,relationships))
        .map(|(index,_)|index+1)).unwrap_or(0);
    grabbed[keep..].iter().rev().cloned().collect()
}

/// Remove only descendant popup roles, never their live parent toplevel.
/// Used when a toplevel is minimized or destroyed; preserving the root role
/// identity during minimize prevents an accidental client disconnect.
pub fn popup_descendant_teardown_order<T:Clone+PartialEq>(
    parent:&T,relationships:&[(T,T)]
)->Vec<T> {
    let mut order=popup_teardown_order(parent,relationships);
    order.retain(|candidate|candidate!=parent);
    order
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anchors_pick_one_fractional_logical_head_instead_of_the_bounding_box() {
        let mut layout=OutputLayout::default();
        // One 100% head and one portrait 150% head, starting lower.
        let left=DisplayRect{id:36,x:-1280,y:0,width:1280,height:800};
        let right=DisplayRect{id:43,x:0,y:100,width:512,height:683};
        layout.reconfigure([right,left]).unwrap();
        let parent=(-100,130,200,90);
        let selected=|anchor,previous|
            select_popup_output(&layout,parent,anchor,previous).unwrap();
        assert_eq!(selected(None,None).output_id(),36);
        assert_eq!(selected(None,Some(43)).output_id(),43);
        assert_eq!(selected(Some((100,5)),Some(36)).output_id(),43);
        assert_eq!(selected(Some((200,5)),Some(36)).output_id(),36);
        assert_eq!(selected(Some((100,5)),None).parent_local_bounds((-100,130)),
                   Some(((100,-30),(512,683))));
        assert_eq!(selected(Some((99,5)),None).parent_local_bounds((-100,130)),
                   Some(((-1180,-130),(1280,800))));
        assert!(select_popup_output(&layout,(600,20,10,10),Some((2,2)),None).is_none());
    }

    #[test]
    fn assigned_head_rejects_popup_hidden_in_gap_or_moved_to_neighbour() {
        let portrait=PopupOutputTarget::from_rect(
            DisplayRect{id:43,x:1280,y:100,width:512,height:683}).unwrap();
        let popup=PopupPlacement::new(1,-25,-30,80,40).unwrap();
        assert_eq!(popup.on_output((1290,120),portrait),Some((1265,90)));
        assert_eq!(popup.on_output((1290,90),portrait),None);
        assert_eq!(popup.on_output((1170,120),portrait),None);
        assert_eq!(popup.on_output((1792+25,120),portrait),None);
        assert_eq!(popup.on_output((i32::MIN,90),portrait),None);
        assert!(portrait.parent_local_bounds((i32::MIN,0)).is_none());
        assert!(portrait.parent_local_bounds((0,i32::MAX)).is_none());
    }

    #[test]
    fn alternate_scene_size_dismisses_old_outside_pixels_but_accepts_last_row() {
        let target=PopupOutputTarget::for_scene_extent((1024,768)).unwrap();
        let popup=PopupPlacement::new(3,10,20,30,30).unwrap();
        assert_eq!(popup.on_output((1013,747),target),Some((1023,767)));
        assert_eq!(popup.on_output((1014,747),target),None);
        assert_eq!(popup.on_output((1013,748),target),None);
        assert!(PopupOutputTarget::for_scene_extent((usize::MAX,768)).is_none());
        assert!(PopupOutputTarget::for_scene_extent((0,768)).is_none());
    }

    #[test]
    fn menu_tracks_parent_drags_without_inventing_a_new_surface_buffer() {
        let popup=PopupPlacement::new(1,40,30,210,160).unwrap();
        assert_eq!(popup.absolute(160,120,1280,800),Some((200,150)));
        assert_eq!(popup.absolute(420,260,1280,800),Some((460,290)));
        assert!(popup.matches_buffer(210,160));
        assert!(!popup.matches_buffer(211,160));
        assert!(!popup.matches_buffer(210,159));
    }
    #[test]
    fn popup_is_clipped_by_real_output_and_refuses_overflow_or_unmapped_roles() {
        let popup=PopupPlacement::new(3,-55,-30,80,50).unwrap();
        assert_eq!(popup.absolute(20,18,1280,800),Some((-35,-12)));
        assert_eq!(popup.absolute(-1000,-1000,1280,800),None);
        // A popup can remain partly visible even when its parent origin is
        // at the output edge; only reject it once its own left edge is offscreen.
        assert_eq!(popup.absolute(1280,2,1280,800),Some((1225,-28)));
        assert_eq!(popup.absolute(1335,2,1280,800),None);
        assert_eq!(popup.absolute(100,120,0,800),None);
        assert!(PopupPlacement::new(0,0,0,40,40).is_none());
        assert!(PopupPlacement::new(1,0,0,0,40).is_none());
        assert!(PopupPlacement::new(1,0,0,8193,40).is_none());
        let extreme=PopupPlacement::new(1,i32::MAX,i32::MIN,80,50).unwrap();
        assert!(extreme.absolute(500,500,1280,800).is_none());
    }
    #[test]
    fn no_scene_slot_for_wrong_size_or_offscreen_popup_buffer() {
        let popup=PopupPlacement::new(9,20,-10,128,72).unwrap();
        assert_eq!(popup.accepted_buffer(128,72,40,35,1280,800),Some((60,25)));
        assert_eq!(popup.accepted_buffer(127,72,40,35,1280,800),None);
        assert_eq!(popup.accepted_buffer(128,71,40,35,1280,800),None);
        assert_eq!(popup.accepted_buffer(128,72,-1000,35,1280,800),None);
        assert_eq!(popup.accepted_buffer(128,72,40,35,0,800),None);
        assert_eq!(popup.accepted_buffer(128,72,i32::MAX,35,1280,800),None);
    }
    #[test]
    fn nested_or_repositioned_popups_have_separate_parent_epochs() {
        let root=PopupPlacement::new(1,180,30,240,140).unwrap();
        let sub=PopupPlacement::new(2,210,0,170,90).unwrap();
        let parent=root.absolute(300,100,1280,800).unwrap();
        assert_eq!(sub.absolute(parent.0,parent.1,1280,800),Some((690,130)));
        let repositioned=PopupPlacement::new(1,20,50,240,140).unwrap();
        assert_eq!(repositioned.absolute(300,100,1280,800),Some((320,150)));
    }
}

/// Select the deepest mapped popup in the currently focused XDG parent chain.
///
/// No unrelated, hidden or uncommitted role may capture Escape. The input
/// bridge supplies only actual registered/mapped role keys; this pure policy
/// does not synthesize a grab or keyboard event.
pub fn escape_popup_target(
    focused:u64, children:&[(u64,u64,bool)]
)->Option<u64> {
    if focused==0 {return None;}
    let mut current=focused;
    let mut visited=vec![focused];
    let mut selected=children.iter().any(|(_,child,mapped)|
        *child==focused && *mapped).then_some(focused);
    for _ in 0..8 {
        let Some((_,child,_))=children.iter().rev().find(|(parent,child,mapped)|
            *parent==current && *child!=current && *mapped
        ) else {break;};
        // A malformed/cyclic parent chain must not hijack input.
        if visited.contains(child) {return None;}
        visited.push(*child);
        current=*child;
        selected=Some(current);
    }
    selected
}

#[cfg(test)]
mod popup_escape_tests {
    use super::{escape_popup_target,popup_teardown_order,popup_descendant_teardown_order,popup_click_dismissals};

    #[test]
    fn deepest_mapped_child_only_under_focused_parent() {
        let roles=[(1,2,true),(1,4,true),(2,3,true),(5,6,true)];
        assert_eq!(escape_popup_target(1,&roles),Some(4));
        assert_eq!(escape_popup_target(2,&roles),Some(3));
        assert_eq!(escape_popup_target(5,&roles),Some(6));
        assert_eq!(escape_popup_target(7,&roles),None);
        assert_eq!(escape_popup_target(0,&roles),None);
    }
    #[test]
    fn hidden_or_unacknowledged_roles_never_intercept_escape() {
        let roles=[(1,2,true),(2,3,false),(5,6,true)];
        assert_eq!(escape_popup_target(1,&roles),Some(2));
        assert_eq!(escape_popup_target(2,&roles),Some(2));
        assert_eq!(escape_popup_target(3,&roles),None);
        assert_eq!(escape_popup_target(4,&roles),None);
        assert_eq!(escape_popup_target(1,&[(1,2,false)]),None);
    }
    #[test]
    fn nested_popup_chain_is_bounded_even_on_corrupt_parent_cycles() {
        let roles=[(1,2,true),(2,3,true),(3,2,true)];
        assert_eq!(escape_popup_target(1,&roles),None);
    }

    #[test]
    fn grabbed_popup_click_preserves_only_matching_ancestor_chain() {
        let tree=[(1,2),(2,3),(3,4),(8,9)];
        let stack=[2,3];
        assert_eq!(popup_click_dismissals(&stack,Some(&3),&tree),Vec::<i32>::new());
        assert_eq!(popup_click_dismissals(&stack,Some(&4),&tree),Vec::<i32>::new());
        assert_eq!(popup_click_dismissals(&stack,Some(&2),&tree),vec![3]);
        assert_eq!(popup_click_dismissals(&stack,Some(&1),&tree),vec![3,2]);
        assert_eq!(popup_click_dismissals(&stack,Some(&9),&tree),vec![3,2]);
        assert_eq!(popup_click_dismissals(&stack,None,&tree),vec![3,2]);
        assert!(popup_click_dismissals::<i32>(&[],None,&tree).is_empty());
    }

    #[test]
    fn malformed_popup_grab_cycles_cannot_hijack_other_client() {
        let edges=[(1,2),(2,3),(3,2),(4,5)];
        assert_eq!(popup_click_dismissals(&[2,3],Some(&5),&edges),vec![3,2]);
        assert_eq!(popup_click_dismissals(&[2,3],Some(&2),&edges),Vec::<i32>::new());
        assert_eq!(popup_click_dismissals(&[2,3],Some(&1),&edges),vec![3,2]);
    }

    #[test]
    fn postorder_evicts_nested_popups_before_ancestors() {
        // Root 1 owns two menus; menu 2 also owns a submenu.
        assert_eq!(popup_teardown_order(&1,&[(1,2),(2,3),(1,4)]),
                   vec![3,2,4,1]);
        assert_eq!(popup_teardown_order(&7,&[(1,2),(2,3),(1,4)]),
                   vec![7]);
    }
    #[test]
    fn cyclic_or_duplicate_roles_cannot_recurse_or_evict_other_apps() {
        let malformed=[(1,2),(2,3),(3,1),(1,2),(5,6)];
        let order=popup_teardown_order(&1,&malformed);
        assert_eq!(order,vec![3,2,1]);
        assert_eq!(order.iter().filter(|item|**item==2).count(),1);
        assert!(!order.contains(&5));
        assert!(!order.contains(&6));
        assert_eq!(popup_teardown_order(&5,&malformed),vec![6,5]);
    }
    #[test]
    fn parent_minimize_clears_all_nested_menus_but_preserves_toplevel() {
        let tree=[(1,2),(2,3),(1,4),(8,9),(3,2)];
        assert_eq!(popup_descendant_teardown_order(&1,&tree),vec![3,2,4]);
        assert_eq!(popup_descendant_teardown_order(&8,&tree),vec![9]);
        assert!(popup_descendant_teardown_order(&9,&tree).is_empty());
        assert!(!popup_descendant_teardown_order(&1,&tree).contains(&1));
    }
    #[test]
    fn self_parent_and_diamond_teardown_visit_each_surface_once() {
        let edges=[(1,1),(1,2),(1,3),(2,4),(3,4)];
        let order=popup_teardown_order(&1,&edges);
        assert_eq!(order.len(),4);
        assert_eq!(order.last(),Some(&1));
        for role in 1..=4 {
            assert_eq!(order.iter().filter(|item|**item==role).count(),1);
        }
    }

}
