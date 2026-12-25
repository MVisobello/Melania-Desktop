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
use smithay::backend::drm::DrmDeviceFd;
use std::{collections::BTreeMap,error::Error,os::fd::AsFd,sync::atomic::{AtomicU64,Ordering}};

const MAX_DRM_MODES:usize=512;
static REVISION:AtomicU64=AtomicU64::new(1);

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Candidate<M>{key:ExactModeKey,timing:M}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
enum TimingDelta {
    Unchanged,
    Geometry,
    RefreshOnly,
}

/// Separate an ordinary geometry change from a refresh-only change on the
/// same framebuffer extent. A changed raw mode with identical public
/// metadata is ambiguous, not a no-op or a selectable frequency.
fn timing_delta<M:Eq>(current:Candidate<M>,chosen:Candidate<M>)->Option<TimingDelta>{
    if current.timing==chosen.timing {
        return (current.key==chosen.key).then_some(TimingDelta::Unchanged);
    }
    if (current.key.width,current.key.height)!=(chosen.key.width,chosen.key.height) {
        return Some(TimingDelta::Geometry);
    }
    (current.key.refresh_millihz!=chosen.key.refresh_millihz).then_some(TimingDelta::RefreshOnly)
}

/// Work from the already deduplicated full kernel inventory: never
/// turn a second raw timing with the same public key into a choice.
fn keep_same_raw_refresh_choices<M:Copy+Eq>(
    candidates:Vec<Candidate<M>>,current:M,
)->Result<(Vec<Candidate<M>>,u8),&'static str>{
    let baseline=*candidates.iter().find(|mode|mode.timing==current)
        .ok_or("current raw refresh mode is absent or ambiguous")?;
    let choices=candidates.into_iter()
        .filter(|candidate|candidate.timing==current ||
            timing_delta(baseline,*candidate)==Some(TimingDelta::RefreshOnly))
        .collect::<Vec<_>>();
    let index=choices.iter().position(|candidate|candidate.timing==current)
        .ok_or("current raw refresh mode disappeared")?;
    Ok((choices,u8::try_from(index).map_err(|_|"current refresh index is too large")?))
}
/// Keep the current mode, exact same-size refresh rows, and only the
/// size-changing timings explicitly staged by the full-scene owner.
/// The input is already deduplicated against the complete kernel catalog.
fn keep_staged_resolution_choices<M:Copy+Eq>(
    candidates:Vec<Candidate<M>>,current:M,mut staged:impl FnMut(Candidate<M>)->bool,
)->Result<(Vec<Candidate<M>>,u8),&'static str>{
    let baseline=*candidates.iter().find(|mode|mode.timing==current)
        .ok_or("current resolution mode is absent or ambiguous")?;
    let choices=candidates.into_iter().filter(|candidate|
        candidate.timing==current || match timing_delta(baseline,*candidate) {
            Some(TimingDelta::RefreshOnly)=>true,
            Some(TimingDelta::Geometry)=>staged(*candidate),
            _=>false,
        }).collect::<Vec<_>>();
    let index=choices.iter().position(|choice|choice.timing==current)
        .ok_or("current resolution disappeared")?;
    Ok((choices,u8::try_from(index).map_err(|_|"current resolution index is too large")?))
}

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

/// Filter *after* deduplicating the full kernel catalogue. An unsupported
/// timing must not leak into Settings, and a backend allowlist must not make
/// one of two ambiguous kernel timings look unique. The current row is
/// needed even when this presenter admits no timing change.
fn keep_admitted_choices<M: Copy + Eq>(
    candidates: Vec<Candidate<M>>,
    current: M,
    mut admits: impl FnMut(M) -> bool,
) -> Result<(Vec<Candidate<M>>, u8), &'static str> {
    let choices = candidates.into_iter()
        .filter(|candidate| candidate.timing == current || admits(candidate.timing))
        .collect::<Vec<_>>();
    let index = choices.iter().position(|candidate| candidate.timing == current)
        .ok_or("current timing is absent or ambiguous in display catalog")?;
    let index = u8::try_from(index).map_err(|_| "current timing index is too large")?;
    Ok((choices, index))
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
    /// A complete retained-scene presenter has staged the listed software turns.
    Installed { current: Orientation, orientations:u8 },
}

impl RenderedOrientation {
    pub(crate) fn current(self) -> Orientation {
        match self {
            Self::HalfTurnCapable { inverted: true } => Orientation::Degrees180,
            Self::PortraitCapable { current } | Self::Installed { current,.. } => current,
            _ => Orientation::Normal,
        }
    }

    pub(crate) fn mask(self) -> u8 {
        match self {
            Self::UnrotatedOnly=>Orientation::Normal.bit(),
            Self::HalfTurnCapable{..}=>Orientation::Normal.bit()|Orientation::Degrees180.bit(),
            Self::PortraitCapable{..}=>Orientation::Normal.bit()|Orientation::Degrees90.bit()|Orientation::Degrees270.bit(),
            Self::Installed{orientations,..}=>orientations,
        }
    }

    fn classify(self, timing: TimingDelta, requested: Orientation) -> Option<DisplayDelta> {
        if self.mask() & requested.bit() == 0 {
            return None;
        }
        match (timing, requested == self.current()) {
            (TimingDelta::Geometry, true) => Some(DisplayDelta::Timing),
            (TimingDelta::RefreshOnly, true) => Some(DisplayDelta::RefreshOnly),
            (TimingDelta::Unchanged, false) => Some(DisplayDelta::SoftwareOrientation {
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
    RefreshOnly,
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
        matches!(self.delta,DisplayDelta::Timing|DisplayDelta::RefreshOnly).then_some((self.connector,self.timing))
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
        card:&DrmDeviceFd,epoch:ModePreviewEpoch,guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        Self::inspect_with_rendered_orientation(card,epoch,None,None,guard)
    }

    /// The caller must own the verified renderer and its current transform.
    /// Keep the optional software orientation bound to a single exact
    /// connector; a stale ID cannot silently fall back to another head.
    pub(crate) fn inspect_with_rendered_orientation(
        card:&DrmDeviceFd,epoch:ModePreviewEpoch,rotation:Option<(connector::Handle,RenderedOrientation)>,
        supported:Option<&[(connector::Handle,Mode)]>,
        guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        let rotations=rotation.into_iter().collect::<Vec<_>>();
        Self::inspect_with_rendered_orientations(card,epoch,&rotations,supported,false,guard)
    }

    fn inspect_with_rendered_orientations(
        card:&impl ControlDevice,epoch:ModePreviewEpoch,rotations:&[(connector::Handle,RenderedOrientation)],
        supported:Option<&[(connector::Handle,Mode)]>,
        same_raw_refresh:bool,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (topology,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if topology.active.is_empty() || topology.active.len()>usize::from(MAX_HEADS) {
            return Err("unsupported active connector inventory for Settings".into());
        }
        let mut seen=std::collections::BTreeSet::new();
        if rotations.iter().any(|(id,rendered)|
            !seen.insert(u32::from(*id)) || !topology.active.iter().any(|route|route.connector==*id) ||
            rendered.mask()&rendered.current().bit()==0 || rendered.mask()&!0x0f!=0) {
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
            let (modes,current)=if same_raw_refresh {
                // No geometry/mode-size changes enter this installed lane.
                keep_same_raw_refresh_choices(candidates,mode.mode)?
            } else {
                keep_admitted_choices(candidates,mode.mode,|timing|
                    supported.is_none_or(|supported|supported.contains(&(route.connector,timing))))?
            };
            let rendered=rotations.iter().find(|(id,_)|*id==route.connector)
                .map_or(RenderedOrientation::UnrotatedOnly,|(_,rendered)|*rendered);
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
    pub(crate) fn revalidate_choice(&self,card:&DrmDeviceFd,active:Option<ModePreviewEpoch>,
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

    /// Prepare a mode/orientation transaction for the installed full
    /// scene using the exact revalidated catalog, not the QEMU fixture
    /// mode list. The caller must still stage every client/layer, execute
    /// actual atomic TEST_ONLY and repaint, and verify real KMS and Wayland
    /// publication before the preview can start or receive confirmation.
    pub(crate) fn revalidate_installed_display_preview(
        &self,card:&DrmDeviceFd,active:Option<ModePreviewEpoch>,choice:DisplayChoice,
        layout:&crate::output_scale::ScaledDesktopLayout,layout_revision:u64,
        generation:u64,now:std::time::Instant,guard:impl FnMut()->Result<(),String>,
    )->Result<crate::output_scale::InstalledScalePreview<Mode>,Box<dyn Error>> {
        use crate::native_mode_preview::OutputMode;
        let selection=self.revalidate_rendered_choice(card,active,choice,guard)?;
        let orientation=|o:Orientation|match o {
            Orientation::Normal=>OutputOrientation::Normal,
            Orientation::Degrees90=>OutputOrientation::Degrees90,
            Orientation::Degrees180=>OutputOrientation::Degrees180,
            Orientation::Degrees270=>OutputOrientation::Degrees270,
        };
        let acquired=self.routes.iter().map(|route|{
            let head=self.heads.iter().find(|head|head.id==route.connector)
                .ok_or("revalidated installed catalog lost current head")?;
            let timing=self.timings.iter().find(|timing|timing.crtc==route.crtc)
                .ok_or("revalidated installed catalog lost current timing")?;
            Ok::<_,Box<dyn Error>>(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
                timing:timing.mode,orientation:orientation(head.rendered.current())})
        }).collect::<Result<Vec<_>,_>>()?;
        let original=acquired.iter().find(|mode|mode.connector==u32::from(selection.connector))
            .ok_or("revalidated installed display selection lost its route")?;
        let proposed=OutputMode{timing:selection.timing,orientation:orientation(choice.orientation),..(*original).clone()};
        crate::output_scale::InstalledScalePreview::prepare_display(layout,layout_revision,
            acquired,proposed,exact_mode_key,self.epoch,generation,now)
            .map_err(|error|format!("installed display candidate: {error:?}").into())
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
        let current=*head.modes.get(usize::from(head.current))?;
        let chosen=*head.modes.get(usize::from(choice.mode))?;
        let delta=head.rendered.classify(timing_delta(current,chosen)?,choice.orientation)?;
        Some(SelectedDisplay{connector:head.id,timing:chosen.timing,delta})
    }
}

/// Narrow read-only wrapper around the live seat's existing descriptor.
/// It never opens a DRM device, changes master or owns a framebuffer.
struct InstalledCatalogCard<'a>(std::os::fd::BorrowedFd<'a>);
impl AsFd for InstalledCatalogCard<'_> {
    fn as_fd(&self)->std::os::fd::BorrowedFd<'_> {self.0}
}
impl drm::Device for InstalledCatalogCard<'_> {}
impl drm::control::Device for InstalledCatalogCard<'_> {}

fn protocol_orientation(o:OutputOrientation)->Orientation {
    match o {
        OutputOrientation::Normal=>Orientation::Normal,
        OutputOrientation::Degrees90=>Orientation::Degrees90,
        OutputOrientation::Degrees180=>Orientation::Degrees180,
        OutputOrientation::Degrees270=>Orientation::Degrees270,
    }
}
fn renderer_orientation(o:Orientation)->OutputOrientation {
    match o {
        Orientation::Normal=>OutputOrientation::Normal,
        Orientation::Degrees90=>OutputOrientation::Degrees90,
        Orientation::Degrees180=>OutputOrientation::Degrees180,
        Orientation::Degrees270=>OutputOrientation::Degrees270,
    }
}

/// Catalog for an installed same-raw-mode rotation. This deliberately
/// advertises ONE current raw timing per connector and only orientations
/// the caller has independently staged in its full retained scene.
/// Keep the original route/timing/transform and layout revision pinned.
pub struct InstalledOrientationCatalog {
    catalog:NativeDisplayCatalog,
    layout_revision:u64,
    projections:Vec<crate::output_scale::ScanoutProjection>,
}

pub type InstalledRawMode=(Mode,(u32,u32));

/// Exact full raw timing selected from the verified kernel inventory.
/// The scene owner still has to allocate both target swapchains, paint
/// TEST_ONLY targets and obtain complete actual KMS mode events.
pub struct PreparedInstalledResolution {
    pub layout:crate::output_scale::PreparedInstalledScaleLayout,
    pub preview:crate::output_scale::InstalledScalePreview<InstalledRawMode>,
    pub connector:u32,
    pub original:InstalledRawMode,
    pub candidate:InstalledRawMode,
    pub acquired:Vec<crate::native_mode_preview::OutputMode<InstalledRawMode>>,
    pub proposed:Vec<crate::native_mode_preview::OutputMode<InstalledRawMode>>,
}
pub struct PreparedInstalledRefresh {
    pub preview:crate::output_scale::InstalledScalePreview<InstalledRawMode>,
    pub connector:u32,
    pub original:ExactModeKey,
    pub candidate:ExactModeKey,
}

pub struct PreparedInstalledOrientation {
    pub layout:crate::output_scale::PreparedInstalledScaleLayout,
    pub preview:crate::output_scale::InstalledScalePreview<InstalledRawMode>,
}

fn installed_orientation_inventory(
    layout:&crate::output_scale::ScaledDesktopLayout,allowed:&[(u32,u8)],
)->Result<Vec<(connector::Handle,RenderedOrientation)>,Box<dyn Error>> {
    use crate::output_scale::PreparedInstalledScaleLayout;
    if layout.projections().is_empty() || layout.projections().len()>crate::output_layout::MAX_LAYOUT_OUTPUTS ||
        allowed.len()!=layout.projections().len() {
        return Err("installed orientation requires every original head exactly once".into());
    }
    let mut seen=std::collections::BTreeSet::new();
    allowed.iter().map(|(id,mask)|{
        if !seen.insert(*id) || *mask&!0x0f!=0 {
            return Err("invalid or duplicate installed orientation capability".into());
        }
        let projection=layout.projections().iter().find(|p|p.native_head().id==*id)
            .ok_or("orientation capability names a foreign output")?;
        let current=protocol_orientation(projection.orientation());
        if *mask&current.bit()==0 {return Err("orientation capability excludes current state".into());}
        for proposed in Orientation::ALL.into_iter().filter(|o|o!=&current && *mask&o.bit()!=0) {
            PreparedInstalledScaleLayout::prepare_orientation(layout,layout.logical().revision(),*id,renderer_orientation(proposed))
                .map_err(|error|format!("orientation capability has invalid geometry: {error:?}"))?;
        }
        let connector=drm::control::from_u32(*id).ok_or("invalid installed orientation connector")?;
        Ok((connector,RenderedOrientation::Installed{current,orientations:*mask}))
    }).collect()
}

impl InstalledOrientationCatalog {
    pub fn inspect(
        fd:std::os::fd::BorrowedFd<'_>,epoch:ModePreviewEpoch,
        layout:&crate::output_scale::ScaledDesktopLayout,allowed:&[(u32,u8)],
        guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        Self::inspect_selected_modes(fd,epoch,layout,allowed,false,guard)
    }

    /// The installed refresh path still pins the original geometry and
    /// exact per-head software orientation. Admit only unique advertised
    /// raw timings of the same dimensions, never a resolution or combined
    /// orientation/timing change. Callers must still prove actual KMS
    /// TEST_ONLY, modeset completion, Wayland publication and rollback.
    pub fn inspect_with_refresh(
        fd:std::os::fd::BorrowedFd<'_>,epoch:ModePreviewEpoch,
        layout:&crate::output_scale::ScaledDesktopLayout,allowed:&[(u32,u8)],
        guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        Self::inspect_selected_modes(fd,epoch,layout,allowed,true,guard)
    }

    /// Full-scene installed resolution catalog (not the currently live
    /// orientation/refresh-only endpoint). Capture the complete actual
    /// unambiguous DRM inventory once, then offer a changed raw extent
    /// only when the caller can stage every original logical role/layer.
    /// No TEST_ONLY, KMS commit or buffer lifetime authority on its own.
    pub fn inspect_with_resolution(
        fd:std::os::fd::BorrowedFd<'_>,epoch:ModePreviewEpoch,
        layout:&crate::output_scale::ScaledDesktopLayout,allowed:&[(u32,u8)],
        mut stage:impl FnMut(u32,&crate::output_scale::PreparedInstalledScaleLayout)->bool,
        guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        use crate::{native_mode_preview::OutputMode,output_scale::PreparedInstalledScaleLayout};
        let rotations=installed_orientation_inventory(layout,allowed)?;
        let card=InstalledCatalogCard(fd);
        let mut catalog=NativeDisplayCatalog::inspect_with_rendered_orientations(
            &card,epoch,&rotations,None,false,guard)?;
        let acquired=catalog.routes.iter().map(|route|{
            let head=catalog.heads.iter().find(|head|head.id==route.connector)
                .ok_or("missing original installed resolution head")?;
            let timing=catalog.timings.iter().find(|timing|timing.crtc==route.crtc)
                .ok_or("missing original installed resolution CRTC timing")?;
            let projection=layout.projections().iter().find(|p|p.native_head().id==u32::from(route.connector))
                .ok_or("resolution catalog replaced original projection")?;
            let raw=projection.native_head();
            if timing.position!=(0,0) || (raw.physical_width,raw.physical_height)!=
                (u32::from(timing.mode.size().0),u32::from(timing.mode.size().1)) ||
                protocol_orientation(projection.orientation())!=head.rendered.current() {
                return Err("resolution catalog raw extent, transform or CRTC position differs".into());
            }
            Ok::<_,Box<dyn Error>>(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
                timing:(timing.mode,timing.position),orientation:projection.orientation()})
        }).collect::<Result<Vec<_>,_>>()?;
        if acquired.len()!=layout.projections().len() {return Err("resolution catalog changed original output inventory".into());}
        for head in &mut catalog.heads {
            let original=acquired.iter().find(|mode|mode.connector==u32::from(head.id))
                .ok_or("resolution catalog lost acquired mode")?;
            let current=original.timing.0;
            let (rows,index)=keep_staged_resolution_choices(std::mem::take(&mut head.modes),current,|candidate|{
                let selected=OutputMode{timing:(candidate.timing,original.timing.1),..(*original).clone()};
                PreparedInstalledScaleLayout::prepare_display(layout,layout.logical().revision(),&acquired,&selected,
                    |mode:&InstalledRawMode|exact_mode_key(&mode.0)).is_ok_and(|(plan,_)|
                        stage(original.connector,&plan))
            })?;
            head.modes=rows;
            head.current=index;
        }
        Ok(Self{catalog,layout_revision:layout.logical().revision(),projections:layout.projections().to_vec()})
    }

    fn inspect_selected_modes(
        fd:std::os::fd::BorrowedFd<'_>,epoch:ModePreviewEpoch,
        layout:&crate::output_scale::ScaledDesktopLayout,allowed:&[(u32,u8)],
        same_raw_refresh:bool,guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn Error>> {
        let rotations=installed_orientation_inventory(layout,allowed)?;
        let card=InstalledCatalogCard(fd);
        let catalog=NativeDisplayCatalog::inspect_with_rendered_orientations(&card,epoch,&rotations,
            if same_raw_refresh {None}else{Some(&[])},same_raw_refresh,guard)?;
        // A caller-supplied logical layout cannot invent a raw mode or an
        // unseen connector. Verify exact current raw extent on both heads.
        if catalog.heads.len()!=layout.projections().len() ||
            catalog.heads.iter().any(|head|{
                let Some(projection)=layout.projections().iter().find(|p|p.native_head().id==u32::from(head.id)) else {return true;};
                let raw=projection.native_head();
                let Some(mode)=head.modes.get(usize::from(head.current)) else {return true;};
                (!same_raw_refresh && head.modes.len()!=1) ||
                    head.modes.iter().any(|entry|(entry.key.width,entry.key.height)!=(mode.key.width,mode.key.height)) ||
                    (raw.physical_width,raw.physical_height)!=(u32::from(mode.key.width),u32::from(mode.key.height)) ||
                    protocol_orientation(projection.orientation())!=head.rendered.current()
            }) {
            return Err("installed orientation catalog differs from original layout or raw timing".into());
        }
        Ok(Self{catalog,layout_revision:layout.logical().revision(),projections:layout.projections().to_vec()})
    }

    fn still_current(&self,active:Option<ModePreviewEpoch>,layout:&crate::output_scale::ScaledDesktopLayout)->bool {
        active==Some(self.catalog.epoch) && layout.logical().revision()==self.layout_revision &&
            layout.projections()==self.projections.as_slice()
    }

    pub fn describe(&self,active:Option<ModePreviewEpoch>,layout:&crate::output_scale::ScaledDesktopLayout,
        command:CatalogCommand)->CatalogReply {
        if !self.still_current(active,layout) {return CatalogReply::Rejected;}
        self.catalog.describe(active,command)
    }

    pub fn admits(&self,active:Option<ModePreviewEpoch>,layout:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice)->bool {
        self.still_current(active,layout) && self.catalog.select_rendered(active,choice)
            .is_some_and(|selected|matches!(selected.delta,DisplayDelta::SoftwareOrientation{..}))
    }

    pub fn admits_refresh(&self,active:Option<ModePreviewEpoch>,
        layout:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice)->bool {
        self.still_current(active,layout) && self.catalog.select_rendered(active,choice)
            .is_some_and(|selected|selected.delta==DisplayDelta::RefreshOnly)
    }

    /// Renderer-side gate deliberately ignores the bridge's numeric
    /// layout revision; both own independent monotonic serials. The
    /// projections, lease, catalog serial, raw connector and choice must
    /// nevertheless match in full. Existing selected-refresh dispatcher
    /// independently revalidates the live kernel timing before TEST_ONLY.
    pub(crate) fn renderer_refresh_catalog(&self,active:Option<ModePreviewEpoch>,
        layout:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice)->Option<&NativeDisplayCatalog> {
        (layout.projections()==self.projections.as_slice() &&
            self.catalog.select_rendered(active,choice).is_some_and(|selected|
                selected.delta==DisplayDelta::RefreshOnly)).then_some(&self.catalog)
    }

    /// Capture the bridge's original complete current timing cohort and
    /// the exact same-size selected timing at a quiescent frame boundary.
    /// No mode, geometry, event serial or connector is inferred from UI
    /// width/height/Hz. This policy cannot authorize a modeset.
    pub fn prepare_refresh(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        current:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        generation:u64,now:std::time::Instant,
        guard:impl FnMut()->Result<(),String>,
    )->Result<PreparedInstalledRefresh,Box<dyn Error>> {
        use crate::{native_mode_preview::OutputMode,output_scale::InstalledScalePreview};
        if !self.admits_refresh(active,current,choice) {return Err("stale or unsupported installed refresh choice".into());}
        let card=InstalledCatalogCard(fd);
        let selected=self.catalog.revalidate_rendered_choice(&card,active,choice,guard)?;
        if selected.delta!=DisplayDelta::RefreshOnly {return Err("installed refresh choice changed geometry or orientation".into());}
        let acquired=self.catalog.routes.iter().map(|route|{
            let head=self.catalog.heads.iter().find(|head|head.id==route.connector)
                .ok_or("missing original installed refresh head")?;
            let timing=self.catalog.timings.iter().find(|timing|timing.crtc==route.crtc)
                .ok_or("missing original installed refresh CRTC timing")?;
            Ok::<_,Box<dyn Error>>(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
                timing:(timing.mode,timing.position),orientation:renderer_orientation(head.rendered.current())})
        }).collect::<Result<Vec<_>,_>>()?;
        let original=acquired.iter().find(|mode|mode.connector==choice.connector)
            .ok_or("missing selected installed refresh route")?;
        let old=original.timing.0;
        if old==selected.timing || old.size()!=selected.timing.size() ||
            protocol_orientation(original.orientation)!=choice.orientation {
            return Err("installed refresh cannot alter raw size or software transform".into());
        }
        let proposed=OutputMode{timing:(selected.timing,original.timing.1),..(*original).clone()};
        let preview=InstalledScalePreview::prepare_display(current,self.layout_revision,acquired,proposed,
            |mode:&InstalledRawMode|exact_mode_key(&mode.0),self.catalog.epoch,generation,now)
            .map_err(|error|format!("installed refresh confirmation plan: {error:?}"))?;
        Ok(PreparedInstalledRefresh{preview,connector:choice.connector,
            original:exact_mode_key(&old).ok_or("missing old refresh key")?,
            candidate:exact_mode_key(&selected.timing).ok_or("missing selected refresh key")?})
    }

    pub fn admits_resolution(&self,active:Option<ModePreviewEpoch>,
        layout:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice)->bool {
        self.still_current(active,layout) && self.catalog.select_rendered(active,choice)
            .is_some_and(|selected|selected.delta==DisplayDelta::Timing)
    }

    pub fn prepare_resolution(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        current:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        generation:u64,now:std::time::Instant,
        guard:impl FnMut()->Result<(),String>,
    )->Result<PreparedInstalledResolution,Box<dyn Error>> {
        if !self.admits_resolution(active,current,choice) {return Err("stale or unsupported installed resolution choice".into());}
        self.prepare_renderer_resolution(fd,active,current,choice,generation,now,guard)
    }

    /// The actual KMS renderer must call again on its own idle acquisition
    /// before allocating or testing a replacement output-sized swapchain.
    pub(crate) fn prepare_renderer_resolution(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        current:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        generation:u64,now:std::time::Instant,
        guard:impl FnMut()->Result<(),String>,
    )->Result<PreparedInstalledResolution,Box<dyn Error>> {
        use crate::{native_mode_preview::OutputMode,output_scale::{InstalledScalePreview,PreparedInstalledScaleLayout}};
        if current.projections()!=self.projections.as_slice() ||
            !self.catalog.select_rendered(active,choice).is_some_and(|selected|selected.delta==DisplayDelta::Timing) {
            return Err("renderer lost its original selected resolution projection".into());
        }
        let card=InstalledCatalogCard(fd);
        let selected=self.catalog.revalidate_rendered_choice(&card,active,choice,guard)?;
        if selected.delta!=DisplayDelta::Timing {return Err("resolution choice changed to refresh or orientation".into());}
        let acquired=self.catalog.routes.iter().map(|route|{
            let head=self.catalog.heads.iter().find(|head|head.id==route.connector)
                .ok_or("missing original installed resolution head")?;
            let timing=self.catalog.timings.iter().find(|timing|timing.crtc==route.crtc)
                .ok_or("missing original installed resolution CRTC timing")?;
            Ok::<_,Box<dyn Error>>(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
                timing:(timing.mode,timing.position),orientation:renderer_orientation(head.rendered.current())})
        }).collect::<Result<Vec<_>,_>>()?;
        let original=acquired.iter().find(|mode|mode.connector==choice.connector)
            .ok_or("missing selected installed resolution route")?;
        if original.timing.1!=(0,0) || original.timing.0.size()==selected.timing.size() ||
            protocol_orientation(original.orientation)!=choice.orientation {
            return Err("installed resolution must change exactly one raw extent without changing software transform".into());
        }
        let old=original.timing;
        let candidate=(selected.timing,original.timing.1);
        let proposed=OutputMode{timing:candidate,..(*original).clone()};
        let revision=current.logical().revision();
        let key=|mode:&InstalledRawMode|exact_mode_key(&mode.0);
        let (layout,candidate_modes)=PreparedInstalledScaleLayout::prepare_display(current,revision,&acquired,&proposed,key)
            .map_err(|e|format!("installed resolution layout: {e:?}"))?;
        let preview=InstalledScalePreview::prepare_display(current,revision,acquired.clone(),proposed,key,
            self.catalog.epoch,generation,now).map_err(|e|format!("installed resolution confirmation: {e:?}"))?;
        Ok(PreparedInstalledResolution{layout,preview,connector:choice.connector,original:old,candidate,
            acquired,proposed:candidate_modes})
    }

    /// Independent bridge readback for an already event-confirmed
    /// same-size refresh leg. Only the exact selected CRTC may change
    /// its raw timing; every connector, encoder, position and spectator
    /// timing remains the original acquired cohort. Ordinary animation
    /// can change the front framebuffer, so pin the current coherent
    /// readback on both sides of the guard instead of the obsolete FB_ID.
    pub fn verify_refresh_readback(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        layout:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        restored:bool,mut guard:impl FnMut()->Result<(),String>,
    )->Result<(),Box<dyn Error>> {
        if !self.admits_refresh(active,layout,choice) {
            return Err("stale installed refresh publication".into());
        }
        let selected=self.catalog.select_rendered(active,choice).ok_or("lost original selected refresh")?;
        let original_route=self.catalog.routes.iter().find(|r|r.connector==selected.connector)
            .ok_or("missing original selected refresh route")?;
        let mut expected=self.catalog.timings.clone();
        let timing=expected.iter_mut().find(|mode|mode.crtc==original_route.crtc)
            .ok_or("missing original selected refresh timing")?;
        if !restored {timing.mode=selected.timing;}
        let card=InstalledCatalogCard(fd);
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,timings)=inspect_stable_active_outputs_with_timings(&card)?;
        if !same_catalog_routes(&self.catalog.routes,&live.active) {
            return Err("installed refresh publication replaced the original CRTC cohort".into());
        }
        verify_restored_output_timings(&expected,&timings)?;
        for route in &live.active {
            if crate::native_atomic_output_test::read_orientation(&card,*route)?!=OutputOrientation::Normal {
                return Err("installed refresh unexpectedly changed the hardware plane".into());
            }
        }
        let info=card.get_connector(selected.connector,false)?;
        if info.state()!=connector::State::Connected || info.current_encoder()!=Some(original_route.original_encoder) ||
            info.modes().len()>MAX_DRM_MODES {
            return Err("installed refresh lost the selected connector".into());
        }
        let target=expected.iter().find(|mode|mode.crtc==original_route.crtc)
            .ok_or("missing expected refresh timing")?.mode;
        let key=exact_mode_key(&target).ok_or("missing expected refresh key")?;
        let mut choices=info.modes().iter().filter(|mode|exact_mode_key(mode)==Some(key));
        if choices.next()!=Some(&target) || choices.any(|mode|mode!=&target) {
            return Err("installed refresh timing is no longer uniquely advertised".into());
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (after,after_timings)=inspect_stable_active_outputs_with_timings(&card)?;
        verify_unchanged_scanout_epoch(&live,&timings,&after,&after_timings)?;
        guard()?;
        Ok(())
    }

    /// The bridge and the actual renderer must call this independently at
    /// the authenticated quiescent boundary. The original CRTC/timing
    /// witnesses are captured from kernel readback by inspect, not the UI.
    /// No candidate is ever accepted on the strength of the catalog alone.
    pub fn prepare(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        current:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        generation:u64,now:std::time::Instant,
        guard:impl FnMut()->Result<(),String>,
    )->Result<PreparedInstalledOrientation,Box<dyn Error>> {
        if !self.admits(active,current,choice) {return Err("stale or unsupported installed orientation choice".into());}
        self.prepare_renderer(fd,active,current,choice,generation,now,guard)
    }

    /// The renderer retains its own monotonic layout revision, distinct
    /// from the bridge's published catalog serial. It must match every
    /// original projection and the exact lease/catalog choice, then stage
    /// against its OWN current revision, not override the bridge serial.
    pub(crate) fn prepare_renderer(
        &self,fd:std::os::fd::BorrowedFd<'_>,active:Option<ModePreviewEpoch>,
        current:&crate::output_scale::ScaledDesktopLayout,choice:DisplayChoice,
        generation:u64,now:std::time::Instant,
        guard:impl FnMut()->Result<(),String>,
    )->Result<PreparedInstalledOrientation,Box<dyn Error>> {
        use crate::{native_mode_preview::OutputMode,output_scale::{InstalledScalePreview,PreparedInstalledScaleLayout}};
        if current.projections()!=self.projections.as_slice() ||
            !self.catalog.select_rendered(active,choice).is_some_and(|selected|
                matches!(selected.delta,DisplayDelta::SoftwareOrientation{..})) {
            return Err("renderer lost its original selected orientation layout".into());
        }
        let revision=current.logical().revision();
        let card=InstalledCatalogCard(fd);
        let selected=self.catalog.revalidate_rendered_choice(&card,active,choice,guard)?;
        let DisplayDelta::SoftwareOrientation{from,to}=selected.delta else {return Err("installed orientation cannot change raw timings".into());};
        if to!=choice.orientation || from==to {return Err("stale installed orientation transform".into());}
        let acquired=self.catalog.routes.iter().map(|route|{
            let head=self.catalog.heads.iter().find(|head|head.id==route.connector)
                .ok_or("missing original installed orientation head")?;
            let timing=self.catalog.timings.iter().find(|timing|timing.crtc==route.crtc)
                .ok_or("missing original installed orientation CRTC timing")?;
            Ok::<_,Box<dyn Error>>(OutputMode{connector:u32::from(route.connector),crtc:u32::from(route.crtc),
                timing:(timing.mode,timing.position),orientation:renderer_orientation(head.rendered.current())})
        }).collect::<Result<Vec<_>,_>>()?;
        let original=acquired.iter().find(|mode|mode.connector==choice.connector)
            .ok_or("missing selected installed orientation route")?;
        if original.timing.0!=selected.timing || protocol_orientation(original.orientation)!=from {
            return Err("installed orientation changed original raw timing or transform".into());
        }
        let proposed=OutputMode{orientation:renderer_orientation(to),..(*original).clone()};
        let layout=PreparedInstalledScaleLayout::prepare_orientation(current,revision,choice.connector,proposed.orientation)
            .map_err(|error|format!("installed orientation geometry: {error:?}"))?;
        let preview=InstalledScalePreview::prepare_display(current,revision,acquired,proposed,
            |mode:&InstalledRawMode|exact_mode_key(&mode.0),self.catalog.epoch,generation,now)
            .map_err(|error|format!("installed orientation confirmation plan: {error:?}"))?;
        Ok(PreparedInstalledOrientation{layout,preview})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn installed_scale_plan_orientation_catalog_pins_both_heads_and_current_mask() {
        use crate::output_scale::{ScaledDesktopLayout,ScaledOutput,OutputScale120,ScanoutProjection};
        use OutputOrientation::*;
        let raw=|id,x,w,h,scale| ScaledOutput{id,logical_x:x,logical_y:0,
            physical_width:w,physical_height:h,scale:OutputScale120::new(scale).unwrap()};
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure_projected(vec![
            ScanoutProjection::new(raw(36,0,1280,800,120),Normal).unwrap(),
            ScanoutProjection::new(raw(43,1280,1024,768,180),Degrees90).unwrap()
        ]).unwrap();
        let qualified=[(36,Orientation::Normal.bit()|Orientation::Degrees180.bit()),
            (43,Orientation::Degrees90.bit()|Orientation::Normal.bit()|Orientation::Degrees270.bit())];
        let inventory=installed_orientation_inventory(&layout,&qualified).unwrap();
        assert_eq!(inventory[0].1.current(),Orientation::Normal);
        assert_eq!(inventory[0].1.mask(),qualified[0].1);
        assert_eq!(inventory[1].1.current(),Orientation::Degrees90);
        assert_eq!(inventory[1].1.classify(TimingDelta::Unchanged,Orientation::Normal),
            Some(DisplayDelta::SoftwareOrientation{from:Orientation::Degrees90,to:Orientation::Normal}));
        assert_eq!(inventory[1].1.classify(TimingDelta::Unchanged,Orientation::Degrees180),None);
        for rejected in [
            [(36,1),(36,1)],
            [(36,1),(99,2)],
            [(36,1),(43,1)], // excludes current portrait
            [(36,0x81),(43,2)],
        ] {
            assert!(installed_orientation_inventory(&layout,&rejected).is_err());
        }
        assert!(installed_orientation_inventory(&layout,&qualified[..1]).is_err());
    }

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
        assert_eq!(ordinary.classify(TimingDelta::Geometry,Normal),Some(DisplayDelta::Timing));
        assert_eq!(ordinary.classify(TimingDelta::Unchanged,Degrees180),None);
        let upright=RenderedOrientation::HalfTurnCapable{inverted:false};
        let inverted=RenderedOrientation::HalfTurnCapable{inverted:true};
        assert_eq!(upright.mask(),Normal.bit()|Degrees180.bit());
        assert_eq!(inverted.current(),Degrees180);
        assert_eq!(upright.classify(TimingDelta::Unchanged,Degrees180),
            Some(DisplayDelta::SoftwareOrientation{from:Normal,to:Degrees180}));
        assert_eq!(inverted.classify(TimingDelta::Unchanged,Normal),
            Some(DisplayDelta::SoftwareOrientation{from:Degrees180,to:Normal}));
        assert_eq!(inverted.classify(TimingDelta::Geometry,Degrees180),Some(DisplayDelta::Timing));
        assert_eq!(upright.classify(TimingDelta::Geometry,Degrees180),None);
        assert_eq!(inverted.classify(TimingDelta::Geometry,Normal),None);
        for orientation in [Degrees90,Degrees270] {
            assert_eq!(upright.classify(TimingDelta::Unchanged,orientation),None);
            assert_eq!(inverted.classify(TimingDelta::Unchanged,orientation),None);
        }
        assert_eq!(upright.classify(TimingDelta::Unchanged,Normal),None);
        assert_eq!(inverted.classify(TimingDelta::Unchanged,Degrees180),None);
    }

    #[test]
    fn portrait_choices_pin_one_timing_and_never_admit_a_combined_change() {
        use Orientation::*;
        let upright=RenderedOrientation::PortraitCapable{current:Normal};
        let portrait=RenderedOrientation::PortraitCapable{current:Degrees90};
        assert_eq!(upright.mask(),Normal.bit()|Degrees90.bit()|Degrees270.bit());
        assert_eq!(upright.classify(TimingDelta::Unchanged,Degrees90),Some(DisplayDelta::SoftwareOrientation{from:Normal,to:Degrees90}));
        assert_eq!(portrait.classify(TimingDelta::Unchanged,Degrees270),Some(DisplayDelta::SoftwareOrientation{from:Degrees90,to:Degrees270}));
        assert_eq!(portrait.classify(TimingDelta::Unchanged,Normal),Some(DisplayDelta::SoftwareOrientation{from:Degrees90,to:Normal}));
        assert_eq!(portrait.classify(TimingDelta::Geometry,Degrees270),None);
        assert_eq!(portrait.classify(TimingDelta::Unchanged,Degrees180),None);
        assert_eq!(portrait.classify(TimingDelta::Unchanged,Degrees90),None);
    }

    #[test]
    fn exact_refresh_change_is_distinct_from_geometry_rotation_and_ambiguous_timing() {
        let mode=|width,height,refresh_millihz,timing|
            Candidate{key:ExactModeKey{width,height,refresh_millihz},timing};
        let current=mode(1024,768,60004,1);
        let faster=mode(1024,768,74993,2);
        let resized=mode(1280,800,60004,3);
        assert_eq!(timing_delta(current,current),Some(TimingDelta::Unchanged));
        assert_eq!(timing_delta(current,resized),Some(TimingDelta::Geometry));
        assert_eq!(timing_delta(current,faster),Some(TimingDelta::RefreshOnly));
        assert_eq!(timing_delta(current,mode(1024,768,60004,4)),None);
        assert_eq!(timing_delta(current,mode(1024,768,74993,1)),None);
        let renderer=RenderedOrientation::HalfTurnCapable{inverted:false};
        assert_eq!(renderer.classify(TimingDelta::RefreshOnly,Orientation::Normal),
            Some(DisplayDelta::RefreshOnly));
        assert_eq!(renderer.classify(TimingDelta::RefreshOnly,Orientation::Degrees180),None);
    }

    #[test]
    fn installed_scale_plan_same_raw_refresh_catalog_preserves_current_and_rejects_ambiguous_size() {
        let candidate=|w,h,r,timing|Candidate{key:ExactModeKey{width:w,height:h,refresh_millihz:r},timing};
        let old=candidate(1024,768,74993,1);
        let slower=candidate(1024,768,60004,2);
        let resized=candidate(1280,800,60000,3);
        let ambiguous=candidate(1024,768,72000,4);
        let alias=candidate(1024,768,72000,5);
        let candidates=unambiguous_modes([old,slower,resized,ambiguous,alias]).unwrap();
        let (choices,index)=keep_same_raw_refresh_choices(candidates.clone(),1).unwrap();
        assert_eq!(choices,[slower,old]);
        assert_eq!(index,1);
        assert!(keep_same_raw_refresh_choices(candidates,99).is_err());
    }

    #[test]
    fn installed_scale_plan_resolution_catalog_offers_only_staged_distinct_full_timing() {
        let c=|width,height,refresh_millihz,timing|Candidate{key:ExactModeKey{width,height,refresh_millihz},timing};
        let original=c(1280,800,74994,1);
        let slower=c(1280,800,60000,2);
        let smaller=c(1024,768,60004,3);
        let unsupported=c(800,600,60000,4);
        let alias=c(1024,768,74993,5);
        let ambiguous=c(1024,768,74993,6);
        let all=unambiguous_modes([original,slower,smaller,unsupported,alias,ambiguous]).unwrap();
        let (rows,index)=keep_staged_resolution_choices(all,1,|candidate|candidate.timing==3).unwrap();
        assert_eq!(rows,[smaller,slower,original]);
        assert_eq!(index,2);
    }

    #[test]
    fn settings_only_lists_exact_admitted_timings_and_keeps_current_row() {
        let c=|refresh_millihz,timing|Candidate{key:ExactModeKey{width:1280,height:800,refresh_millihz},timing};
        let all=[c(59940,1),c(60000,2),c(74993,3),c(75000,4)];
        let candidates=unambiguous_modes(all).unwrap();
        assert_eq!(keep_admitted_choices(candidates.clone(),2,|timing|timing==3),Ok((vec![all[1],all[2]],0)));
        assert_eq!(keep_admitted_choices(candidates.clone(),2,|timing|timing==1),Ok((vec![all[0],all[1]],1)));
        assert_eq!(keep_admitted_choices(candidates,2,|_|false),Ok((vec![all[1]],0)));
        let ambiguous=unambiguous_modes([all[1],all[2],c(74993,5)]).unwrap();
        assert_eq!(keep_admitted_choices(ambiguous.clone(),2,|timing|timing==3),Ok((vec![all[1]],0)));
        assert!(keep_admitted_choices(ambiguous,3,|_|true).is_err());
    }

    #[test]
    fn ambiguous_labels_are_not_silently_substituted() {
        let c=|refresh_millihz,timing|Candidate{key:ExactModeKey{width:1280,height:800,refresh_millihz},timing};
        assert_eq!(unambiguous_modes([c(59940,1),c(60000,2),c(59940,3),c(60000,2)]).unwrap(),
            [c(60000,2)]);
        assert!(unambiguous_modes([c(59940,1),c(59940,3),c(59940,1)]).is_err());
    }
}
