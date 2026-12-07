//! An explicit DRM connector binding for a libinput absolute pointer.
//!
//! The compositor installs only names from the current verified DRM
//! acquisition and applies the same inverse projection as scanout. A device
//! with a configured but missing name is never stretched over the desktop.
use crate::output_layout::MAX_LAYOUT_OUTPUTS;
use crate::output_scale::{ScaledDesktopLayout, ScanoutProjection};
use std::collections::{BTreeMap, BTreeSet};

pub const ABSOLUTE_OUTPUT_PROPERTY: &str = "MELANIA_ABSOLUTE_OUTPUT";

#[derive(Debug, Default)]
pub struct AbsoluteOutputNames(BTreeMap<String, u32>);

impl AbsoluteOutputNames {
    pub fn from_verified_connectors(
        names: impl IntoIterator<Item=(String, u32)>,
    ) -> Result<Self, &'static str> {
        let mut map=BTreeMap::new();
        let mut ids=BTreeSet::new();
        for (name,id) in names {
            if map.len()==MAX_LAYOUT_OUTPUTS || id==0 || !valid_name(&name) ||
                !ids.insert(id) || map.insert(name,id).is_some() {
                return Err("invalid or duplicate connector name in verified output inventory");
            }
        }
        Ok(Self(map))
    }

    pub fn projection(&self,name:&str,layout:&ScaledDesktopLayout)->Option<ScanoutProjection> {
        let id=self.0.get(name)?;
        layout.projections().iter().find(|projection|projection.native_head().id==*id).copied()
    }
}

fn valid_name(name:&str)->bool {
    !name.is_empty() && name.len()<=64 &&
        name.bytes().all(|n|n.is_ascii_alphanumeric() || matches!(n,b'-'|b'_'))
}

pub fn output_local_absolute(
    projection:ScanoutProjection,point:(f64,f64),
)->Option<(f64,f64)> {
    let output=projection.native_head();
    let inside=|coordinate:f64,extent:u32| {
        let extent=f64::from(extent);
        if !coordinate.is_finite() || coordinate<0.0 || coordinate>extent {return None;}
        // libinput's transformed absolute range includes the far edge.
        // Leave the actual desktop rectangle half open at that edge.
        Some(coordinate.min(extent.next_down()))
    };
    projection.scanout_to_desktop(
        inside(point.0,output.physical_width)?,inside(point.1,output.physical_height)?,
    )
}

// Keep a bounded inventory of explicitly
// named devices. Invalid/unknown bindings are distinguishable from ordinary
// device-wide pointers, which keep their existing motion route.
#[derive(Debug,Default)]
pub struct AbsoluteOutputDevices {
    configured:BTreeMap<String,Option<String>>,
    last_motion:Option<String>,
    held:BTreeMap<u32,String>,
}

impl AbsoluteOutputDevices {
    pub fn register(&mut self,device:String,config:Option<&std::ffi::OsStr>)->bool {
        self.remove(&device);
        if let Some(raw)=config {
            let name=raw.to_str().filter(|name|valid_name(name)).map(str::to_owned);
            // Bound independent of the compositor's input registry policy.
            if self.configured.len()>=128 {return false;}
            self.configured.insert(device,name);
        }
        true
    }

    /// None means ordinary unbound input; Some(None) means invalid config.
    pub fn configured_output(&self,device:&str)->Option<Option<&str>> {
        self.configured.get(device).map(|name|name.as_deref())
    }

    pub fn accepted_motion(&mut self,device:Option<&str>) {
        self.last_motion=device.filter(|device|self.configured.contains_key(*device))
            .map(str::to_owned);
    }

    pub fn last_bound_motion(&self,device:&str)->bool { self.last_motion.as_deref()==Some(device) }

    pub fn accept_button(&mut self,device:&str,button:u32,pressed:bool)->bool {
        let Some(name)=self.configured_output(device) else {
            // Do not let another device release a bound device's press.
            return !self.held.contains_key(&button);
        };
        if pressed {
            if name.is_none() || !self.last_bound_motion(device) || self.held.contains_key(&button) {
                return false;
            }
            self.held.insert(button,device.into());
            true
        } else if self.held.get(&button).is_some_and(|owner|owner==device) {
            // The original client still needs this release if the absolute
            // motion went out of range after pressing the button.
            self.held.remove(&button);
            true
        } else {false}
    }

    pub fn remove(&mut self,device:&str) {
        self.configured.remove(device);
        if self.last_bound_motion(device) {self.last_motion=None;}
        self.held.retain(|_,owner|owner!=device);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{native_mode_preview::OutputOrientation::*,output_scale::{OutputScale120,ScaledOutput}};
    use std::ffi::OsStr;

    fn projection(id:u32,x:i32,angle:crate::native_mode_preview::OutputOrientation)->ScanoutProjection {
        ScanoutProjection::new(ScaledOutput{id,logical_x:x,logical_y:0,
            physical_width:1024,physical_height:768,scale:OutputScale120::new(180).unwrap()},angle).unwrap()
    }

    #[test]
    fn actual_named_head_uses_its_inverse_portrait_projection_and_never_its_neighbour() {
        let names=AbsoluteOutputNames::from_verified_connectors([
            ("Virtual-1".into(),36),("Virtual-2".into(),43)]).unwrap();
        let left=projection(36,0,Normal);
        let right=projection(43,1280,Degrees270);
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure_projected(vec![left,right]).unwrap();
        let bound=names.projection("Virtual-2",&layout).unwrap();
        // Raw u=256, v=192 rotates back to upright (576,256).
        let global=output_local_absolute(bound,(256.0,192.0)).unwrap();
        assert_eq!(global,(1664.0,170.75));
        assert_eq!(layout.logical().route(global.0,global.1).unwrap().0,43);
        for raw in [(0.0,0.0),(1024.0,768.0),(1024.0,0.0)] {
            let edge=output_local_absolute(bound,raw).unwrap();
            assert_eq!(layout.logical().route(edge.0,edge.1).unwrap().0,43);
        }
        assert!(output_local_absolute(bound,(1024.1,4.0)).is_none());
        assert!(output_local_absolute(bound,(0.0,f64::NAN)).is_none());
        layout.reconfigure_projected(vec![left]).unwrap();
        assert!(names.projection("Virtual-2",&layout).is_none());
        assert!(names.projection("Virtual",&layout).is_none());
    }

    #[test]
    fn routing_uses_latest_projection_under_same_connector_without_rebinding() {
        let names=AbsoluteOutputNames::from_verified_connectors([("Virtual-2".into(),43)]).unwrap();
        let mut layout=ScaledDesktopLayout::default();
        for angle in [Normal,Degrees90,Degrees180,Degrees270] {
            layout.reconfigure_projected(vec![projection(43,1280,angle)]).unwrap();
            let mapped=names.projection("Virtual-2",&layout).unwrap();
            let source=(23.5,91.25);
            let xy=output_local_absolute(mapped,source).unwrap();
            let raw=mapped.desktop_to_scanout(xy.0,xy.1).unwrap();
            assert!((raw.0-source.0).abs()<1e-8 && (raw.1-source.1).abs()<1e-8);
        }
        assert!(AbsoluteOutputNames::from_verified_connectors(
            [("DP-1".into(),4),("DP-1".into(),5)]).is_err());
        assert!(AbsoluteOutputNames::from_verified_connectors(
            [("DP-1".into(),4),("DP-2".into(),4)]).is_err());
    }

    #[test]
    fn bound_click_needs_its_own_valid_motion_but_its_release_is_not_lost() {
        let mut devices=AbsoluteOutputDevices::default();
        devices.register("tablet".into(),Some(OsStr::new("Virtual-2")));
        devices.register("bad".into(),Some(OsStr::new("virtual*")));
        assert_eq!(devices.configured_output("bad"),Some(None));
        assert_eq!(devices.configured_output("mouse"),None);
        assert!(!devices.accept_button("tablet",272,true));
        devices.accepted_motion(Some("tablet"));
        assert!(devices.accept_button("tablet",272,true));
        devices.accepted_motion(None);
        assert!(!devices.accept_button("mouse",272,false));
        assert!(!devices.accept_button("tablet",273,true));
        assert!(devices.accept_button("tablet",272,false));
        assert!(!devices.accept_button("bad",272,true));
        devices.remove("tablet");
        assert_eq!(devices.configured_output("tablet"),None);
    }
}
