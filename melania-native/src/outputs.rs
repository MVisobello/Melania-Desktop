//! Non-destructive DRM/KMS output discovery, stage 3 of the native compositor.
//! Only read-only resource_handles/get_connector; no set_crtc, surfaces,
//! buffers, device reset or modesets.
use drm::control::{connector, Device as ControlDevice, Mode, ModeFlags};
use smithay::backend::drm::DrmDeviceFd;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}
impl DisplayMode {
    /// Reject bogus EDID modes without relying on arbitrary defaults.
    pub fn valid(&self) -> bool {
        self.width > 0 && self.height > 0 && self.refresh_hz > 0
    }
    fn score(&self) -> (u64,u32,u32,u32) {
        (u64::from(self.width)*u64::from(self.height),
         self.refresh_hz,self.width,self.height)
    }
}

/// Provisional recommendation only: the EDID preferred bit and CRTC/plane
/// compatibility still need inspection before actual modesetting.
pub fn recommended_mode(modes:&[DisplayMode]) -> Option<DisplayMode> {
    modes.iter().filter(|mode|mode.valid())
        .max_by_key(|mode|mode.score()).cloned()
}

/// Choose an EDID candidate only when the proposed number of CPU/GPU
/// framebuffer copies fits the caller's budget. This is a planner, not a
/// KMS modeset or a claim of memory actually allocated on the GPU.
pub fn recommended_mode_for_budget(
    modes:&[DisplayMode],buffer_count:usize,budget_bytes:usize
)->Option<DisplayMode>{
    if !(2..=4).contains(&buffer_count) || budget_bytes==0 {return None;}
    modes.iter().filter(|mode|{
        if !mode.valid() || mode.width>16384 || mode.height>16384 {
            return false;
        }
        usize::try_from(mode.width).ok()
            .and_then(|w|w.checked_mul(mode.height as usize))
            .and_then(|p|p.checked_mul(4))
            .and_then(|frame|frame.checked_mul(buffer_count))
            .is_some_and(|required|required<=budget_bytes)
    }).max_by_key(|mode|mode.score()).cloned()
}

/// Resolution and computed refresh, not DRM's rounded integer vrefresh.
/// Keep the underlying Mode in the inventory: two distinct timings can
/// still round to the same millihertz label and must not be interchanged.
#[derive(Clone,Copy,Debug,PartialEq,Eq,PartialOrd,Ord)]
pub struct ExactModeKey {
    pub width:u16,
    pub height:u16,
    pub refresh_millihz:u32,
}

fn refresh_millihz(clock_khz:u32,htotal:u16,vtotal:u16,vscan:u16,
    interlace:bool,double_scan:bool)->Option<u32> {
    if clock_khz==0 || htotal==0 || vtotal==0 {return None;}
    // kHz of pixel clock -> mHz of vertical fields/frames, with the
    // same timing factors used by DRM. Round only once, at 1 mHz.
    let numerator=u64::from(clock_khz)*1_000_000*if interlace {2} else {1};
    let denominator=u64::from(htotal)*u64::from(vtotal)*u64::from(vscan.max(1))*
        if double_scan {2} else {1};
    u32::try_from((numerator+denominator/2)/denominator).ok().filter(|rate|*rate>0)
}

pub fn exact_mode_key(mode:&Mode)->Option<ExactModeKey> {
    let (width,height)=mode.size();
    let (_,_,htotal)=mode.hsync();
    let (_,_,vtotal)=mode.vsync();
    if width==0 || height==0 || htotal<width || vtotal<height {return None;}
    let flags=mode.flags();
    let refresh_millihz=refresh_millihz(mode.clock(),htotal,vtotal,mode.vscan(),
        flags.contains(ModeFlags::INTERLACE),flags.contains(ModeFlags::DBLSCAN))?;
    Some(ExactModeKey{width,height,refresh_millihz})
}

/// A mode label for each *acquired* connector in the same readback as
/// the CRTC viewport. These labels describe the active kernel timings, not
/// the EDID preference or an assumed 60 Hz. A caller must still verify that
/// the live route has not changed before publishing the corresponding frame.
pub struct ActiveOutputModes(std::collections::BTreeMap<u32,ExactModeKey>);

impl ActiveOutputModes {
    pub fn from_routes(
        routes:&crate::native_output_topology::NativeOutputTopology,
        timing:&[crate::native_output_topology::ActiveOutputTiming<Mode>],
    )->Result<Self,&'static str> {
        if routes.active.is_empty() || routes.active.len()!=timing.len() {
            return Err("active connector modes do not match the acquired CRTC inventory");
        }
        let mut keys=std::collections::BTreeMap::new();
        let mut used=std::collections::BTreeSet::new();
        for route in &routes.active {
            if !used.insert(u32::from(route.crtc)) {
                return Err("two output modes use the same CRTC");
            }
            let mut matching=timing.iter().filter(|row|row.crtc==route.crtc);
            let mode=matching.next().and_then(|row|exact_mode_key(&row.mode))
                .ok_or("missing or invalid active output timing")?;
            if matching.next().is_some() || (mode.width,mode.height)!=(route.width,route.height) ||
                keys.insert(u32::from(route.connector),mode).is_some() {
                return Err("output mode is ambiguous or has a different framebuffer size");
            }
        }
        Ok(Self(keys))
    }

    pub fn get(&self,connector:u32)->Option<ExactModeKey> {self.0.get(&connector).copied()}
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ExactMode {
    pub key:ExactModeKey,
    pub kernel_mode:Mode,
}

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum ExactModeError {NotAdvertised,AmbiguousTiming}

fn select_unambiguous<T:Copy+Eq>(
    entries:impl IntoIterator<Item=(ExactModeKey,T)>,key:ExactModeKey,
)->Result<T,ExactModeError> {
    let mut existing=None;
    for (_,mode) in entries.into_iter().filter(|(candidate,_)|*candidate==key) {
        if existing.is_some_and(|old|old!=mode) {return Err(ExactModeError::AmbiguousTiming);}
        existing=Some(mode);
    }
    existing.ok_or(ExactModeError::NotAdvertised)
}

impl ConnectorSnapshot {
    /// Select only a timing explicitly advertised by this connector, not
    /// a same-size or nearest-rate guess. A selection does not authorize
    /// scanout: encoder/planes and atomic TEST_ONLY still have to pass.
    pub fn select_exact_mode(&self,key:ExactModeKey)->Result<Mode,ExactModeError> {
        if !self.connected {return Err(ExactModeError::NotAdvertised);}
        select_unambiguous(self.exact_modes.iter().map(|mode|(mode.key,mode.kernel_mode)),key)
    }
}

#[derive(Debug,Clone,PartialEq,Eq)]
pub struct ConnectorSnapshot {
    pub name: String,
    pub connected: bool,
    pub physical_size_mm: Option<(u32,u32)>,
    pub advertised_modes: Vec<DisplayMode>,
    pub exact_modes:Vec<ExactMode>,
    pub recommendation: Option<DisplayMode>,
}
impl ConnectorSnapshot {
    /// Never infer an active output from a disconnected cable or corrupt EDID.
    pub fn viable(&self)->bool {
        self.connected && self.recommendation.is_some()
    }
}

fn to_snapshot(info:&connector::Info) -> ConnectorSnapshot {
    let connected=info.state()==connector::State::Connected;
    let name=format!("{}-{}",info.interface().as_str(),info.interface_id());
    let mut advertised_modes=if connected {
        info.modes().iter().map(|mode| {
            let (width,height)=mode.size();
            DisplayMode {width:u32::from(width),height:u32::from(height),
                refresh_hz:mode.vrefresh() as u32}
        }).filter(|mode|mode.valid()).collect::<Vec<_>>()
    } else {Vec::new()};
    // Deterministic order permits future multi-monitor reconciliation.
    advertised_modes.sort_unstable_by_key(|m|(m.width,m.height,m.refresh_hz));
    advertised_modes.dedup();
    let recommendation=recommended_mode(&advertised_modes);
    // Keep distinct full timings even if the display labels coincide.
    let mut exact_modes=if connected {
        info.modes().iter().filter_map(|mode|Some(ExactMode{
            key:exact_mode_key(mode)?,kernel_mode:*mode,
        })).collect::<Vec<_>>()
    } else {Vec::new()};
    exact_modes.sort_by_key(|mode|mode.key);
    ConnectorSnapshot {name,connected,
        physical_size_mm:info.size(),
        advertised_modes,exact_modes,recommendation}
}

/// Read every connector from the DRM fd acquired through libseat. One
/// disappearing hotplug connector must not hide all the remaining displays.
pub fn inspect_connectors(fd:&DrmDeviceFd) -> Result<Vec<ConnectorSnapshot>,String> {
    let resources=fd.resource_handles()
        .map_err(|e|format!("DRM resource discovery failed: {e}"))?;
    let mut outputs=Vec::new();
    for handle in resources.connectors() {
        match fd.get_connector(*handle,false) {
            Ok(info)=>outputs.push(to_snapshot(&info)),
            Err(error)=>eprintln!("Melania: inaccessible DRM connector {handle:?}: {error}"),
        }
    }
    outputs.sort_by(|a,b|a.name.cmp(&b.name));
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn mode(width:u32,height:u32,refresh_hz:u32)->DisplayMode {
        DisplayMode{width,height,refresh_hz}
    }
    #[test]
    fn exact_refresh_distinguishes_fractional_rates_and_scan_factors() {
        assert_eq!(refresh_millihz(148500,2200,1125,1,false,false),Some(60000));
        assert_eq!(refresh_millihz(148352,2200,1125,0,false,false),Some(59940));
        assert_eq!(refresh_millihz(74250,2200,1125,1,true,false),Some(60000));
        assert_eq!(refresh_millihz(148500,2200,1125,1,false,true),Some(30000));
        assert_eq!(refresh_millihz(148500,2200,1125,2,false,false),Some(30000));
        assert_eq!(refresh_millihz(148500,0,1125,1,false,false),None);
        assert_eq!(refresh_millihz(u32::MAX,1,1,1,true,false),None);
    }
    #[test]
    fn exact_requests_never_substitute_rounded_or_ambiguous_timings() {
        let sixty=ExactModeKey{width:1920,height:1080,refresh_millihz:60000};
        let fractional=ExactModeKey{refresh_millihz:59940,..sixty};
        let different=ExactModeKey{width:1280,..sixty};
        assert_eq!(select_unambiguous([(sixty,1),(fractional,2)],fractional),Ok(2));
        assert_eq!(select_unambiguous([(sixty,1),(sixty,1)],sixty),Ok(1));
        assert_eq!(select_unambiguous([(sixty,1),(sixty,2)],sixty),Err(ExactModeError::AmbiguousTiming));
        assert_eq!(select_unambiguous([(sixty,1),(fractional,2)],different),Err(ExactModeError::NotAdvertised));
    }

    #[test]
    fn pick_largest_resolution_then_refresh_without_mutating_modes() {
        let modes=[mode(1920,1080,60),mode(2560,1440,60),
                   mode(1920,1080,144),mode(2560,1440,75)];
        assert_eq!(recommended_mode(&modes),Some(mode(2560,1440,75)));
        assert_eq!(modes.len(),4);
    }
    #[test]
    fn rendering_budget_prevents_advertising_unallocatable_high_res_mode() {
        let modes=[mode(1920,1080,60),mode(2560,1440,144),mode(7680,4320,60)];
        let budget=1920*1080*4*3;
        assert_eq!(recommended_mode_for_budget(&modes,3,budget),
                   Some(mode(1920,1080,60)));
        assert_eq!(recommended_mode_for_budget(&modes,3,100),None);
        assert_eq!(recommended_mode_for_budget(&modes,0,budget),None);
        assert_eq!(recommended_mode_for_budget(&modes,5,budget),None);
        assert_eq!(recommended_mode_for_budget(&[mode(u32::MAX,u32::MAX,60)],
                                               3,usize::MAX),None);
    }

    #[test]
    fn zero_bogus_and_empty_modes_do_not_create_fake_outputs() {
        assert_eq!(recommended_mode(&[]),None);
        assert_eq!(recommended_mode(&[mode(0,1080,60),mode(800,0,60),mode(640,480,0)]),None);
        let unplugged=ConnectorSnapshot {
            name:"HDMI-A-1".into(),connected:false,physical_size_mm:None,
            advertised_modes:vec![mode(1920,1080,60)],exact_modes:Vec::new(),
            recommendation:Some(mode(1920,1080,60)),
        };
        assert!(!unplugged.viable());
    }
    #[test]
    fn valid_connected_monitor_is_candidate_only_not_activated() {
        let connected=ConnectorSnapshot {
            name:"DP-1".into(),connected:true,
            physical_size_mm:Some((600,340)),
            advertised_modes:vec![mode(2560,1440,60)],exact_modes:Vec::new(),
            recommendation:Some(mode(2560,1440,60)),
        };
        assert!(connected.viable());
        // KMS is still deliberately blocked by the native lifecycle.
        assert!(!crate::NativeLifecycle::default().can_present_kms());
    }
}


/// CRTC compatibility discovered through real DRM encoders. This is an
/// *advisory* route, not an activated scanout or a claimed plane.
#[derive(Debug,Clone,PartialEq,Eq)]
pub struct OutputRoute {
    pub connector: String,
    pub possible_crtcs: Vec<String>,
}
/// Each connector is enumerated independently so a removed encoder does not
/// make every monitor disappear during hotplug.
pub fn inspect_output_routes(fd:&DrmDeviceFd) -> Result<Vec<OutputRoute>,String> {
    let resources=fd.resource_handles()
        .map_err(|e|format!("DRM CRTC discovery failed: {e}"))?;
    let mut routes=Vec::new();
    for connector_handle in resources.connectors() {
        let info=match fd.get_connector(*connector_handle,false) {
            Ok(info)=>info,
            Err(error)=>{
                eprintln!("Melania: connector vanished while matching CRTC: {error}");
                continue;
            }
        };
        if info.state()!=connector::State::Connected || info.modes().is_empty(){
            continue;
        }
        let name=format!("{}-{}",info.interface().as_str(),info.interface_id());
        let mut possible_crtcs=Vec::new();
        for handle in info.encoders() {
            let encoder=match fd.get_encoder(*handle) {
                Ok(encoder)=>encoder,
                Err(error)=>{
                    eprintln!("Melania: encoder vanished for {name}: {error}");
                    continue;
                }
            };
            for crtc in resources.filter_crtcs(encoder.possible_crtcs()) {
                possible_crtcs.push(format!("{crtc:?}"));
            }
        }
        possible_crtcs.sort();
        possible_crtcs.dedup();
        routes.push(OutputRoute{connector:name,possible_crtcs});
    }
    routes.sort_by(|a,b|a.connector.cmp(&b.connector));
    Ok(routes)
}

/// Find a maximum-cardinality one-to-one mapping of candidate connectors to
/// CRTCs, without ever touching a KMS plane. A simple greedy pass can lose
/// a usable display when two connectors share one CRTC; augmenting paths
/// relocate already assigned connectors to alternatives.
pub fn plan_crtc_routes(routes:&[OutputRoute]) -> Vec<(String,String)> {
    use std::collections::{BTreeMap,BTreeSet};
    fn assign(name:&str, by_name:&BTreeMap<String,&OutputRoute>,
              seen:&mut BTreeSet<String>, owners:&mut BTreeMap<String,String>) -> bool {
        let Some(route)=by_name.get(name) else {return false;};
        for crtc in &route.possible_crtcs {
            if !seen.insert(crtc.clone()){continue;}
            let previous=owners.get(crtc).cloned();
            if previous.is_none_or(|old|assign(&old,by_name,seen,owners)) {
                owners.insert(crtc.clone(),name.to_owned());
                return true;
            }
        }
        false
    }
    let mut by_name=BTreeMap::new();
    for route in routes {
        by_name.insert(route.connector.clone(),route);
    }
    let mut owners=BTreeMap::new();
    for name in by_name.keys(){
        let mut seen=BTreeSet::new();
        assign(name,&by_name,&mut seen,&mut owners);
    }
    let mut layout=owners.into_iter().map(|(crtc,connector)|(connector,crtc))
        .collect::<Vec<_>>();
    layout.sort();
    layout
}

#[cfg(test)]
mod route_tests {
    use super::*;
    fn r(name:&str, crtcs:&[&str])->OutputRoute {
        OutputRoute{
            connector:name.into(),
            possible_crtcs:crtcs.iter().map(|c|c.to_string()).collect()
        }
    }
    #[test]
    fn two_monitors_never_share_a_crtc() {
        let actual=plan_crtc_routes(&[r("DP-1",&["1","2"]),r("HDMI-A-1",&["1"])]);
        assert_eq!(actual.len(),2);
        assert_eq!(actual[0],("DP-1".into(),"2".into()));
        assert_eq!(actual[1],("HDMI-A-1".into(),"1".into()));
    }
    #[test]
    fn planner_does_not_invent_crtcs_for_unrouteable_monitors() {
        let actual=plan_crtc_routes(&[r("DP-1",&[]),r("DP-2",&["1"]),r("DP-3",&["1"])]);
        assert_eq!(actual.len(),1);
        assert!(actual[0].0=="DP-2" || actual[0].0=="DP-3");
        assert_eq!(actual[0].1,"1");
    }
    #[test]
    fn order_of_discovery_does_not_change_mapping() {
        let a=[r("eDP-1",&["1","3"]),r("DP-2",&["1","2"]),r("DP-1",&["3"])];
        let b=[a[2].clone(),a[0].clone(),a[1].clone()];
        assert_eq!(plan_crtc_routes(&a),plan_crtc_routes(&b));
    }
}
