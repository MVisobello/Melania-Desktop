//! Stage 20: native libinput device lifecycle accounting, without input delivery.
//!
//! Only the explicitly gated TTY experiment may attach a real libinput
//! event source. No keyboard contents, coordinates, or user actions are logged.
//! Device IDs are invalidated on both seat pause and resume. This registry
//! does not synthesize Wayland input, inject keys into the host or run a session.
use std::collections::BTreeMap;
use std::num::NonZeroU64;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InputCapabilities {
    pub keyboard: bool,
    pub pointer: bool,
    pub touch: bool,
}

impl InputCapabilities {
    pub fn any(&self) -> bool { self.keyboard || self.pointer || self.touch }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputRegistryError {
    InactiveSeat,
    UnknownDevice,
    NoCapabilities,
    DeviceIdentityExhausted,
}

/// Identity of one successful libinput registration, not a Linux path.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct DeviceRegistration(NonZeroU64);

#[derive(Debug)]
struct RegisteredInput {
    caps: InputCapabilities,
    qemu_prompt_keyboard: bool,
    instance: DeviceRegistration,
}

#[derive(Debug, Default)]
pub struct NativeInputRegistry {
    seat_active: bool,
    generation: u64,
    devices: BTreeMap<String, RegisteredInput>,
    last_instance: u64,
    accepted_events: u64,
    rejected_events: u64,
}

impl NativeInputRegistry {
    pub fn seat_active(&self) -> bool { self.seat_active }
    pub fn generation(&self) -> u64 { self.generation }
    pub fn device_count(&self) -> usize { self.devices.len() }
    pub fn accepted_events(&self) -> u64 { self.accepted_events }
    pub fn rejected_events(&self) -> u64 { self.rejected_events }

    /// Release stale libinput identities on pause AND resume. Real device
    /// enumeration must happen again after libinput's resume, not be inferred
    /// from IDs previously observed by this process.
    pub fn set_seat_active(&mut self, active: bool) {
        self.seat_active = active;
        self.generation = self.generation.wrapping_add(1);
        self.devices.clear();
    }

    pub fn device_added(
        &mut self,
        id: String,
        caps: InputCapabilities,
    ) -> Result<(), InputRegistryError> {
        self.device_added_with_qemu_prompt_keyboard(id,caps,false)
    }

    /// The caller classifies only devices from the private QEMU fixture's
    /// libinput enumeration, never from a key event or client request.
    pub fn device_added_with_qemu_prompt_keyboard(
        &mut self,
        id: String,
        caps: InputCapabilities,
        qemu_usb_keyboard: bool,
    ) -> Result<(), InputRegistryError> {
        if !self.seat_active {
            return Err(InputRegistryError::InactiveSeat);
        }
        if id.is_empty() || !caps.any() {
            return Err(InputRegistryError::NoCapabilities);
        }
        let Some(next)=self.last_instance.checked_add(1).and_then(NonZeroU64::new) else {
            // No registration may inherit authority from a reused path after
            // the sequence is exhausted, even if the caller ignores the error.
            self.devices.remove(&id);
            return Err(InputRegistryError::DeviceIdentityExhausted);
        };
        self.last_instance=next.get();
        self.devices.insert(id,RegisteredInput{
            caps,qemu_prompt_keyboard:caps.keyboard && qemu_usb_keyboard,
            instance:DeviceRegistration(next),
        });
        Ok(())
    }

    pub fn device_removed(&mut self, id: &str) {
        self.devices.remove(id);
    }

    /// Count only events from currently registered devices on the active
    /// seat. No raw key values or coordinates are stored.
    pub fn event(&mut self, id: &str) -> Result<(), InputRegistryError> {
        if !self.seat_active {
            self.rejected_events = self.rejected_events.saturating_add(1);
            return Err(InputRegistryError::InactiveSeat);
        }
        if !self.devices.contains_key(id) {
            self.rejected_events = self.rejected_events.saturating_add(1);
            return Err(InputRegistryError::UnknownDevice);
        }
        self.accepted_events = self.accepted_events.saturating_add(1);
        Ok(())
    }

    /// Query current keyboard membership without exposing registration
    /// identity or granting authority to forward an event.
    pub fn is_registered_keyboard(&self,id:&str)->bool {
        self.keyboard_registration(id).is_some()
    }

    /// Look up the live registration created by trusted libinput enumeration.
    pub(crate) fn keyboard_registration(&self,id:&str)->Option<DeviceRegistration> {
        if !self.seat_active {return None;}
        self.devices.get(id).filter(|entry|entry.caps.keyboard).map(|entry|entry.instance)
    }

    pub(crate) fn has_keyboard_registration(&self,instance:DeviceRegistration)->bool {
        self.seat_active && self.devices.values().any(|entry|
            entry.caps.keyboard && entry.instance==instance)
    }

    /// The diagnostic may not infer a keyboard identity from an event.
    pub fn unique_qemu_prompt_keyboard(&self) -> Option<&str> {
        self.unique_qemu_prompt_registration().map(|(id,_)|id)
    }

    pub(crate) fn unique_qemu_prompt_registration(&self) -> Option<(&str,DeviceRegistration)> {
        if !self.seat_active {return None;}
        let mut keys=self.devices.iter().filter(|(_,entry)|entry.qemu_prompt_keyboard);
        let (id,entry)=keys.next()?;
        keys.next().is_none().then_some((id.as_str(),entry.instance))
    }

    pub fn counts(&self) -> (usize,usize,usize) {
        self.devices.values().fold((0,0,0),|(k,p,t),entry|
            (k+usize::from(entry.caps.keyboard),
             p+usize::from(entry.caps.pointer),
             t+usize::from(entry.caps.touch)))
    }

    pub fn forwards_to_wayland(&self) -> bool {false}
    pub fn can_activate_native_session(&self) -> bool {false}
}

#[cfg(test)]
mod tests {
    use super::*;
    const KEYBOARD:InputCapabilities=InputCapabilities{
        keyboard:true,pointer:false,touch:false
    };
    const MOUSE:InputCapabilities=InputCapabilities{
        keyboard:false,pointer:true,touch:false
    };
    #[test]
    fn enumerates_multiple_real_capability_classes_without_accepting_host_input() {
        let mut r=NativeInputRegistry::default();
        assert_eq!(r.device_added("kbd".into(),KEYBOARD),Err(InputRegistryError::InactiveSeat));
        r.set_seat_active(true);
        r.device_added("kbd".into(),KEYBOARD).unwrap();
        r.device_added("mouse".into(),MOUSE).unwrap();
        assert_eq!(r.counts(),(1,1,0));
        r.event("kbd").unwrap();
        r.event("mouse").unwrap();
        assert_eq!(r.accepted_events(),2);
        assert!(!r.forwards_to_wayland());
        assert!(!r.can_activate_native_session());
    }
    #[test]
    fn only_a_unique_enumerated_fixture_keyboard_on_the_active_seat_is_selected() {
        let mut r=NativeInputRegistry::default();
        assert_eq!(r.unique_qemu_prompt_keyboard(),None);
        r.set_seat_active(true);
        r.device_added("ps2".into(),KEYBOARD).unwrap();
        r.device_added("power-button".into(),KEYBOARD).unwrap();
        r.device_added_with_qemu_prompt_keyboard("pointer".into(),MOUSE,true).unwrap();
        assert_eq!(r.unique_qemu_prompt_keyboard(),None);
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        assert_eq!(r.unique_qemu_prompt_keyboard(),Some("usb1"));
        r.device_added_with_qemu_prompt_keyboard("usb2".into(),KEYBOARD,true).unwrap();
        assert_eq!(r.unique_qemu_prompt_keyboard(),None);
        r.device_removed("usb2");
        assert_eq!(r.unique_qemu_prompt_keyboard(),Some("usb1"));
        // An input path reused by a different kind of device doesn't retain trust.
        r.device_added("usb1".into(),KEYBOARD).unwrap();
        assert_eq!(r.unique_qemu_prompt_keyboard(),None);
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        r.set_seat_active(false);
        r.set_seat_active(true);
        assert_eq!(r.unique_qemu_prompt_keyboard(),None);
    }

    #[test]
    fn membership_requires_a_current_keyboard_on_the_active_seat() {
        let mut r=NativeInputRegistry::default();
        assert!(!r.is_registered_keyboard("kbd"));
        r.set_seat_active(true);
        r.device_added("kbd".into(),MOUSE).unwrap();
        assert!(!r.is_registered_keyboard("kbd"));
        r.device_added("kbd".into(),KEYBOARD).unwrap();
        assert!(r.is_registered_keyboard("kbd"));
        r.device_removed("kbd");
        assert!(!r.is_registered_keyboard("kbd"));
        r.device_added("kbd".into(),KEYBOARD).unwrap();
        r.set_seat_active(false);
        r.set_seat_active(true);
        assert!(!r.is_registered_keyboard("kbd"));
    }

    #[test]
    fn replacing_an_identical_keyboard_path_never_keeps_its_registration() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        let (_,first)=r.unique_qemu_prompt_registration().unwrap();
        r.device_added("mouse".into(),MOUSE).unwrap();
        assert_eq!(r.unique_qemu_prompt_registration(),Some(("usb1",first)));
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        let (_,second)=r.unique_qemu_prompt_registration().unwrap();
        assert_ne!(first,second);
        r.device_removed("usb1");
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        let (_,third)=r.unique_qemu_prompt_registration().unwrap();
        assert_ne!(second,third);
        r.set_seat_active(false);
        r.set_seat_active(true);
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        assert_ne!(r.unique_qemu_prompt_registration(),Some(("usb1",third)));
    }

    #[test]
    fn identity_exhaustion_removes_replaced_path() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        r.last_instance=u64::MAX-1;
        r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true).unwrap();
        assert!(r.unique_qemu_prompt_registration().is_some());
        assert_eq!(r.device_added_with_qemu_prompt_keyboard("usb1".into(),KEYBOARD,true),
            Err(InputRegistryError::DeviceIdentityExhausted));
        assert_eq!(r.unique_qemu_prompt_registration(),None);
    }

    #[test]
    fn pause_drops_devices_and_blocks_input_until_reenumerated() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        r.device_added("kbd".into(),KEYBOARD).unwrap();
        let old_epoch=r.generation();
        r.set_seat_active(false);
        assert_eq!(r.device_count(),0);
        assert_eq!(r.event("kbd"),Err(InputRegistryError::InactiveSeat));
        r.set_seat_active(true);
        assert_ne!(old_epoch,r.generation());
        assert_eq!(r.event("kbd"),Err(InputRegistryError::UnknownDevice));
        r.device_added("kbd".into(),KEYBOARD).unwrap();
        assert!(r.event("kbd").is_ok());
        assert_eq!(r.rejected_events(),2);
    }
    #[test]
    fn removal_and_unrecognized_devices_are_rejected() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        assert_eq!(r.device_added("".into(),KEYBOARD),
            Err(InputRegistryError::NoCapabilities));
        assert_eq!(r.device_added("joystick".into(),InputCapabilities{
            keyboard:false,pointer:false,touch:false,
        }),Err(InputRegistryError::NoCapabilities));
        r.device_added("mouse".into(),MOUSE).unwrap();
        r.device_removed("mouse");
        assert_eq!(r.event("mouse"),Err(InputRegistryError::UnknownDevice));
        assert_eq!(r.device_count(),0);
    }
    #[test]
    fn touch_and_composite_devices_are_counted_without_logging_payloads() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        r.device_added("combo".into(),InputCapabilities{
            keyboard:true,pointer:true,touch:true,
        }).unwrap();
        assert_eq!(r.counts(),(1,1,1));
        r.set_seat_active(true);
        assert_eq!(r.device_count(),0);
    }
    #[test]
    fn event_counters_saturate_rather_than_overflow() {
        let mut r=NativeInputRegistry::default();
        r.rejected_events=u64::MAX;
        assert_eq!(r.event("unknown"),Err(InputRegistryError::InactiveSeat));
        assert_eq!(r.rejected_events(),u64::MAX);
    }
}
