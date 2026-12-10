//! Inspect only acquired, exactly identified KMS routes. A catalog
//! selects full advertised timings, but never authorizes or applies KMS.
use crate::{
    native_mode_preview::{ModePreviewEpoch,OutputOrientation},
    native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch,
        verify_restored_output_timings,ActiveOutputRoute,ActiveOutputTiming},
    outputs::{exact_mode_key,ExactModeKey},
};
use drm::control::{connector,Device as ControlDevice,Mode};
use melania_control::display_catalog::{CatalogCommand,CatalogReply,DisplayChoice,Orientation,MAX_HEADS,MAX_MODES};
use std::{collections::BTreeMap,error::Error,sync::atomic::{AtomicU64,Ordering}};

const MAX_DRM_MODES:usize=512;
static REVISION:AtomicU64=AtomicU64::new(1);

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Candidate<M>{key:ExactModeKey,timing:M}

fn unambiguous_modes<M:Copy+Eq>(
    advertised:impl IntoIterator<Item=Candidate<M>>,
)->Result<Vec<Candidate<M>>,&'static str> {
    let mut modes:BTreeMap<ExactModeKey,Option<M>>=BTreeMap::new();
    for candidate in advertised {
        modes.entry(candidate.key).and_modify(|previous|{
            if previous.is_some_and(|mode|mode!=candidate.timing) {*previous=None;}
        }).or_insert(Some(candidate.timing));
    }
    let modes=modes.into_iter().filter_map(|(key,value)|value.map(|timing|Candidate{key,timing}))
        .collect::<Vec<_>>();
    if modes.is_empty() || modes.len()>usize::from(MAX_MODES) {
        return Err("unsupported display mode catalog size");
    }
    Ok(modes)
}

fn admitted_rows<M:Copy+Eq>(
    modes:Vec<Candidate<M>>,current:M,mut admits:impl FnMut(M)->bool,
)->Result<(Vec<Candidate<M>>,u8),&'static str>{
    let modes=modes.into_iter().filter(|row|row.timing==current || admits(row.timing)).collect::<Vec<_>>();
    let index=modes.iter().position(|row|row.timing==current)
        .ok_or("current timing is absent or ambiguous in display catalog")?;
    Ok((modes,u8::try_from(index).map_err(|_|"current timing index is excessive")?))
}

/// Rendered desktop orientation is distinct from the DRM primary plane
/// rotation; the latter is independently verified Normal even for a
/// software half-turn. Do not advertise a transform merely because the
/// socket can parse its angle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum RenderedOrientation {
    #[default]
    UnrotatedOnly,
    HalfTurnCapable { inverted: bool },
    /// The caller has explicitly admitted the disposable mixed-density
    /// portrait renderer on this exact connector.
    PortraitCapable { current: Orientation },
}

impl RenderedOrientation {
    pub(crate) fn current(self) -> Orientation {
        match self {
            Self::HalfTurnCapable { inverted: true } => Orientation::Degrees180,
            Self::PortraitCapable { current } => current,
            _ => Orientation::Normal,
        }
    }

    pub(crate) fn mask(self) -> u8 {
        Orientation::Normal.bit() | match self {
            Self::UnrotatedOnly=>0,
            Self::HalfTurnCapable{..}=>Orientation::Degrees180.bit(),
            Self::PortraitCapable{..}=>Orientation::Degrees90.bit()|Orientation::Degrees270.bit(),
        }
    }

    fn classify(self, same_timing: bool, requested: Orientation) -> Option<DisplayDelta> {
        if self.mask() & requested.bit() == 0 {
            return None;
        }
        match (same_timing, requested == self.current()) {
            (false, true) => Some(DisplayDelta::Timing),
            (true, false) => Some(DisplayDelta::SoftwareOrientation {
                from: self.current(),
                to: requested,
            }),
            // Until the live path can verify both changes together, do not
            // present a combined preview or an identical candidate.
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DisplayDelta {
    Timing,
    SoftwareOrientation { from: Orientation, to: Orientation },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct SelectedDisplay {
    pub(crate) connector: connector::Handle,
    pub(crate) timing: Mode,
    pub(crate) delta: DisplayDelta,
}

impl SelectedDisplay {
    fn timing_only(self) -> Option<(connector::Handle, Mode)> {
        (self.delta == DisplayDelta::Timing).then_some((self.connector, self.timing))
    }
}

struct Head {
    id:connector::Handle,
    current:u8,
    modes:Vec<Candidate<Mode>>,
    rendered:RenderedOrientation,
}

pub(crate) struct NativeDisplayCatalog {
    epoch:ModePreviewEpoch,
    revision:u64,
    heads:Vec<Head>,
    routes:Vec<ActiveOutputRoute>,
    timings:Vec<ActiveOutputTiming<Mode>>,
}

fn same_catalog_routes(before:&[ActiveOutputRoute],after:&[ActiveOutputRoute])->bool {
    use crate::native_output_topology::validate_active_routes;
    validate_active_routes(before).is_ok() && validate_active_routes(after).is_ok() &&
        before.len()==after.len() && before.iter().all(|route|after.iter().any(|actual|
            (route.connector,route.original_encoder,route.crtc,route.width,route.height)==
            (actual.connector,actual.original_encoder,actual.crtc,actual.width,actual.height)))
}

impl NativeDisplayCatalog {
    pub(crate) fn inspect(
        card:&impl ControlDevice,epoch:ModePreviewEpoch,guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        Self::inspect_with_rendered_orientation(card,epoch,None,guard)
    }

    /// The caller must own the verified renderer and its current transform.
    /// Keep the optional software orientation bound to a single exact
    /// connector; a stale ID cannot silently fall back to another head.
    pub(crate) fn inspect_with_rendered_orientation(
        card:&impl ControlDevice,epoch:ModePreviewEpoch,rotation:Option<(connector::Handle,RenderedOrientation)>,
        guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        Self::inspect_admitted(card,epoch,rotation,|_,_|true,guard)
    }

    pub(crate) fn inspect_admitted(
        card:&impl ControlDevice,epoch:ModePreviewEpoch,rotation:Option<(connector::Handle,RenderedOrientation)>,
        mut admits:impl FnMut(connector::Handle,Mode)->bool,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (topology,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if topology.active.is_empty() || topology.active.len()>usize::from(MAX_HEADS) {
            return Err("unsupported active connector inventory for Settings".into());
        }
        if rotation.is_some_and(|(id,rendered)|
            !topology.active.iter().any(|route|route.connector==id) || rendered.mask()&rendered.current().bit()==0) {
            return Err("software orientation renderer no longer owns its original connector".into());
        }
        let mut heads=Vec::new();
        for route in &topology.active {
            guard()?;
            let info=card.get_connector(route.connector,false)?;
            if info.state()!=connector::State::Connected || info.current_encoder()!=Some(route.original_encoder) ||
                info.modes().len()>MAX_DRM_MODES ||
                crate::native_atomic_output_test::read_orientation(card,*route)?!=OutputOrientation::Normal {
                return Err("connected unrotated mode inventory could not be verified".into());
            }
            let candidates=unambiguous_modes(info.modes().iter().filter_map(|timing|{
                let key=exact_mode_key(timing)?;
                crate::renderer::validate_gbm_output_dimensions(u32::from(key.width),u32::from(key.height),2).ok()?;
                Some(Candidate{key,timing:*timing})
            }))?;
            let mode=timings.iter().find(|mode|mode.crtc==route.crtc).ok_or("missing current CRTC timing")?;
            let (modes,current)=admitted_rows(candidates,mode.mode,|timing|admits(route.connector,timing))?;
            let rendered=match rotation {
                Some((id,rendered)) if id==route.connector => rendered,
                _=>RenderedOrientation::UnrotatedOnly,
            };
            heads.push(Head{id:route.connector,current,modes,rendered});
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (after,after_timings)=inspect_stable_active_outputs_with_timings(card)?;
        verify_unchanged_scanout_epoch(&topology,&timings,&after,&after_timings)?;
        let revision=REVISION.fetch_update(Ordering::Relaxed,Ordering::Relaxed,|id|id.checked_add(1))
            .map_err(|_|"display catalog revisions exhausted")?;
        heads.sort_unstable_by_key(|head|u32::from(head.id));
        Ok(Self{epoch,revision,heads,routes:topology.active,timings})
    }

    pub(crate) fn describe(&self,active:Option<ModePreviewEpoch>,request:CatalogCommand)->CatalogReply {
        if active!=Some(self.epoch) {return CatalogReply::Rejected;}
        let head_by_index=|index:u8|self.heads.get(usize::from(index));
        let head_by_id=|id:u32|self.heads.iter().find(|head|u32::from(head.id)==id);
        match request {
            CatalogCommand::List=>CatalogReply::Catalog{revision:self.revision,heads:self.heads.len() as u8},
            CatalogCommand::Head{revision,index} if revision==self.revision=>
                head_by_index(index).map_or(CatalogReply::Rejected,|head|CatalogReply::Head{
                    revision,connector:u32::from(head.id),current:head.current,
                    modes:head.modes.len() as u8,orientations:head.rendered.mask()}),
            CatalogCommand::CurrentOrientation{revision,connector} if revision==self.revision=>
                head_by_id(connector).map_or(CatalogReply::Rejected,|head|CatalogReply::CurrentOrientation{
                    revision,connector,orientation:head.rendered.current()}),
            CatalogCommand::Mode{revision,connector,index} if revision==self.revision=>
                head_by_id(connector).and_then(|head|head.modes.get(usize::from(index)))
                    .map_or(CatalogReply::Rejected,|candidate|CatalogReply::Mode{revision,connector,index,
                        width:candidate.key.width,height:candidate.key.height,
                        refresh_millihz:candidate.key.refresh_millihz}),
            _=>CatalogReply::Rejected,
        }
    }

    /// Consume a queued choice only at a quiescent frame boundary. A
    /// catalog may outlive ordinary page flips, but not a route/mode
    /// change, lease change, rotation or removal of the exact timing.
    /// This readback is not a substitute for the later atomic TEST_ONLY.
    pub(crate) fn revalidate_choice(&self,card:&impl ControlDevice,active:Option<ModePreviewEpoch>,
        choice:DisplayChoice,guard:impl FnMut()->Result<(),String>,
    )->Result<(connector::Handle,Mode),Box<dyn Error>> {
        self.revalidate_rendered_choice(card,active,choice,guard)?.timing_only()
            .ok_or_else(||"timing-only caller cannot apply a software orientation".into())
    }

    pub(crate) fn revalidate_rendered_choice(&self,card:&impl ControlDevice,active:Option<ModePreviewEpoch>,
        choice:DisplayChoice,mut guard:impl FnMut()->Result<(),String>,
    )->Result<SelectedDisplay,Box<dyn Error>> {
        let selection=self.select_rendered(active,choice).ok_or("display choice is no longer current")?;
        let SelectedDisplay{connector,timing:mode,..}=selection;
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (topology,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if !same_catalog_routes(&self.routes,&topology.active) {
            return Err("display catalog routes changed before preview admission".into());
        }
        verify_restored_output_timings(&self.timings,&timings)?;
        for route in &topology.active {
            guard()?;
            if crate::native_atomic_output_test::read_orientation(card,*route)?!=OutputOrientation::Normal {
                return Err("display orientation changed before preview admission".into());
            }
        }
        let info=card.get_connector(connector,false)?;
        let route=topology.active.iter().find(|route|route.connector==connector).ok_or("chosen display disappeared")?;
        if info.state()!=connector::State::Connected || info.current_encoder()!=Some(route.original_encoder) ||
            info.modes().len()>MAX_DRM_MODES {
            return Err("chosen display no longer advertises a bounded active mode set".into());
        }
        let key=exact_mode_key(&mode).ok_or("chosen display mode lost its timing")?;
        // A newly ambiguous advertised timing is not the selected row even
        // if the old mode still appears in the list.
        let mut matching=info.modes().iter().filter(|timing|exact_mode_key(timing)==Some(key));
        if matching.next()!=Some(&mode) || matching.any(|timing|timing!=&mode) {
            return Err("chosen display mode is missing or newly ambiguous".into());
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (after,after_timings)=inspect_stable_active_outputs_with_timings(card)?;
        verify_unchanged_scanout_epoch(&topology,&timings,&after,&after_timings)?;
        Ok(selection)
    }

    pub(crate) fn select(&self,active:Option<ModePreviewEpoch>,choice:DisplayChoice)
        ->Option<(connector::Handle,Mode)> {
        self.select_rendered(active,choice)?.timing_only()
    }

    pub(crate) fn select_rendered(&self,active:Option<ModePreviewEpoch>,choice:DisplayChoice)
        ->Option<SelectedDisplay> {
        if active!=Some(self.epoch) || self.revision!=choice.revision {
            return None;
        }
        let head=self.heads.iter().find(|head|u32::from(head.id)==choice.connector)?;
        let current=head.modes.get(usize::from(head.current))?.timing;
        let timing=head.modes.get(usize::from(choice.mode))?.timing;
        let delta=head.rendered.classify(current==timing,choice.orientation)?;
        Some(SelectedDisplay{connector:head.id,timing,delta})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_survives_front_swaps_but_not_changes_to_its_acquired_routes() {
        use drm::control::from_u32;
        let route=ActiveOutputRoute {connector:from_u32(36).unwrap(),crtc:from_u32(35).unwrap(),
            original_encoder:from_u32(34).unwrap(),original_fb:from_u32(37).unwrap(),width:1280,height:800};
        let second=ActiveOutputRoute {connector:from_u32(43).unwrap(),crtc:from_u32(42).unwrap(),
            original_encoder:from_u32(41).unwrap(),original_fb:from_u32(44).unwrap(),..route};
        let next=ActiveOutputRoute {original_fb:from_u32(99).unwrap(),..route};
        assert!(same_catalog_routes(&[route,second],&[second,next]));
        assert!(!same_catalog_routes(&[route,second],&[route]));
        assert!(!same_catalog_routes(&[route,second],&[route,route]));
        assert!(!same_catalog_routes(&[route,second],&[second,ActiveOutputRoute{
            original_encoder:from_u32(98).unwrap(),..next}]));
        assert!(!same_catalog_routes(&[route,second],&[second,ActiveOutputRoute{width:1281,..next}]));
    }

    #[test]
    fn software_half_turn_is_orthogonal_to_the_exact_timing() {
        use Orientation::*;
        let ordinary=RenderedOrientation::UnrotatedOnly;
        assert_eq!(ordinary.mask(),Normal.bit());
        assert_eq!(ordinary.classify(false,Normal),Some(DisplayDelta::Timing));
        assert_eq!(ordinary.classify(true,Degrees180),None);
        let upright=RenderedOrientation::HalfTurnCapable{inverted:false};
        let inverted=RenderedOrientation::HalfTurnCapable{inverted:true};
        assert_eq!(upright.mask(),Normal.bit()|Degrees180.bit());
        assert_eq!(inverted.current(),Degrees180);
        assert_eq!(upright.classify(true,Degrees180),
            Some(DisplayDelta::SoftwareOrientation{from:Normal,to:Degrees180}));
        assert_eq!(inverted.classify(true,Normal),
            Some(DisplayDelta::SoftwareOrientation{from:Degrees180,to:Normal}));
        assert_eq!(inverted.classify(false,Degrees180),Some(DisplayDelta::Timing));
        assert_eq!(upright.classify(false,Degrees180),None);
        assert_eq!(inverted.classify(false,Normal),None);
        for orientation in [Degrees90,Degrees270] {
            assert_eq!(upright.classify(true,orientation),None);
            assert_eq!(inverted.classify(true,orientation),None);
        }
        assert_eq!(upright.classify(true,Normal),None);
        assert_eq!(inverted.classify(true,Degrees180),None);
    }

    #[test]
    fn portrait_choices_pin_one_timing_and_never_admit_a_combined_change() {
        use Orientation::*;
        let upright=RenderedOrientation::PortraitCapable{current:Normal};
        let portrait=RenderedOrientation::PortraitCapable{current:Degrees90};
        assert_eq!(upright.mask(),Normal.bit()|Degrees90.bit()|Degrees270.bit());
        assert_eq!(upright.classify(true,Degrees90),Some(DisplayDelta::SoftwareOrientation{from:Normal,to:Degrees90}));
        assert_eq!(portrait.classify(true,Degrees270),Some(DisplayDelta::SoftwareOrientation{from:Degrees90,to:Degrees270}));
        assert_eq!(portrait.classify(true,Normal),Some(DisplayDelta::SoftwareOrientation{from:Degrees90,to:Normal}));
        assert_eq!(portrait.classify(false,Degrees270),None);
        assert_eq!(portrait.classify(true,Degrees180),None);
        assert_eq!(portrait.classify(true,Degrees90),None);
    }

    #[test]
    fn ambiguous_labels_are_not_silently_substituted() {
        let c=|refresh_millihz,timing|Candidate{key:ExactModeKey{width:1280,height:800,refresh_millihz},timing};
        assert_eq!(unambiguous_modes([c(59940,1),c(60000,2),c(59940,3),c(60000,2)]).unwrap(),
            [c(60000,2)]);
        assert!(unambiguous_modes([c(59940,1),c(59940,3),c(59940,1)]).is_err());
    }
}
