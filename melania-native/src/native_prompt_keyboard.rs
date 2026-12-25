//! Keyboard decoding for the protected entry, separate from the desktop
//! Wayland keyboard and its focus, key grabs, IME, and clients. The owning
//! bridge must pass a fresh verified scope and a registered physical device.
//! The isolated graphical hold is currently its only caller.

use crate::native_wake_auth::{
    prompt_entry::{EditKey, EntryScope, ProtectedPasswordEntry},
    Password,
};
use xkbcommon::xkb;

pub(crate) struct ProtectedKeyboard {
    device: String,
    registry_epoch: u64,
    admitted_after_us: u64,
    last_edge_us: u64,
    resetting: bool,
    state: xkb::State,
    down: [bool; 768],
    held: usize,
    entry: ProtectedPasswordEntry,
    vm_trace: bool,
    observed_edge: bool,
    observed_stale: bool,
    observed_reset: bool,
    observed_confirm: bool,
    observed_neutral_release: bool,
}

pub(crate) struct PhysicalKey<'a> {
    pub(crate) device: &'a str,
    pub(crate) registry_epoch: u64,
    pub(crate) time_us: u64,
    pub(crate) seat_key_count: u32,
    /// XKB keycode (libinput evdev number plus 8, as reported by Smithay).
    pub(crate) code: u32,
    pub(crate) pressed: bool,
}

impl ProtectedKeyboard {
    /// A fixed, explicitly selected layout, never an ambient XKB keymap,
    /// is used by this diagnostic. The bridge must pin the sole keyboard.
    pub(crate) fn new(
        scope: EntryScope,
        device: String,
        registry_epoch: u64,
        admitted_after_us: u64,
        layout: &str,
    ) -> Option<Self> {
        if device.is_empty() || registry_epoch == 0 || !matches!(layout, "us" | "it") {
            return None;
        }
        let context = xkb::Context::new(xkb::CONTEXT_NO_ENVIRONMENT_NAMES);
        let keymap = xkb::Keymap::new_from_names(
            &context, "evdev", "pc105", layout, "", Some(String::new()),
            xkb::KEYMAP_COMPILE_NO_FLAGS,
        )?;
        Some(Self {
            device, registry_epoch, admitted_after_us, last_edge_us: admitted_after_us,
            resetting: false, state: xkb::State::new(&keymap),
            down: [false; 768], held: 0, entry: ProtectedPasswordEntry::new(scope),
            vm_trace: crate::native_gbm_scanout::installed_display_lock_vm_opt_in(),
            observed_edge:false, observed_stale:false, observed_reset:false, observed_confirm:false,
            observed_neutral_release:false,
        })
    }

    /// The bridge checks this even without a key event. Device removal,
    /// registry replacement or a lost lock scope retires the editor.
    pub(crate) fn reconcile(&mut self, current: Option<EntryScope>, epoch: u64, present: bool) -> bool {
        let current = if present && epoch == self.registry_epoch {current} else {None};
        let active = self.entry.reconcile(current);
        if !active && self.held != 0 {
            self.reset_state();
        }
        active
    }

    pub(crate) fn retry_after_denial(&mut self, current: EntryScope) -> bool {
        self.entry.retry_after_denial(Some(current))
    }

    fn reset_state(&mut self) {
        self.down.fill(false);
        self.held = 0;
        self.state = xkb::State::new(&self.state.get_keymap());
    }

    pub(crate) fn event(&mut self, current: Option<EntryScope>, key: PhysicalKey<'_>) -> Option<Password> {
        if !self.reconcile(current, key.registry_epoch, key.device == self.device) {
            return None;
        }
        if key.time_us <= self.admitted_after_us || key.time_us < self.last_edge_us {
            if self.vm_trace && !self.observed_stale {
                self.observed_stale=true;
                println!("MELANIA_NATIVE_PROTECTED_KEYBOARD_STALE_EDGE_REJECTED=true");
            }
            return None;
        }
        self.last_edge_us = key.time_us;
        if self.vm_trace && !self.observed_edge {
            self.observed_edge=true;
            println!("MELANIA_NATIVE_PROTECTED_KEYBOARD_FIRST_LIVE_EDGE=true");
        }
        if self.resetting {
            if key.seat_key_count == 0 {
                self.resetting = false;
            }
            return None;
        }
        let index = usize::try_from(key.code.checked_sub(8)?).ok()?;
        let already_down = *self.down.get(index)?;
        if key.pressed && already_down && key.seat_key_count as usize == self.held {
            return None;
        }
        if !key.pressed && !already_down && key.seat_key_count == 0 && self.held == 0 {
            return None;
        }
        let expected = if key.pressed { self.held + 1 } else { self.held.saturating_sub(1) };
        if key.seat_key_count as usize != expected || key.pressed == already_down {
            // Held before admission, an unseen modifier, or an unexpected
            // device sequence. Clear all text and wait for a clean release.
            if self.vm_trace && !self.observed_reset {
                self.observed_reset=true;
                println!("MELANIA_NATIVE_PROTECTED_KEYBOARD_EDGE_SEQUENCE_RESET=true");
            }
            self.entry.edit(current, EditKey::Clear);
            self.reset_state();
            self.resetting = key.seat_key_count != 0;
            return None;
        }
        let code = xkb::Keycode::new(key.code);
        if !key.pressed {
            self.down[index] = false;
            self.held -= 1;
            let neutral=self.state.key_get_one_sym(code).raw()==xkb::keysyms::KEY_F8;
            self.state.update_key(code, xkb::KeyDirection::Up);
            // A disposable VM host can independently prove a complete,
            // non-text key cycle reached this live protected editor before
            // sending the private fixture credential. Nothing about text,
            // character edges, or password length is logged.
            if self.vm_trace && neutral && self.held==0 && !self.observed_neutral_release {
                self.observed_neutral_release=true;
                println!("MELANIA_NATIVE_PROTECTED_KEYBOARD_NEUTRAL_RELEASE=true");
            }
            return None;
        }
        self.down[index] = true;
        self.held += 1;
        // Lookup uses only the modifiers from already admitted key edges.
        let symbol = self.state.key_get_one_sym(code);
        self.state.update_key(code, xkb::KeyDirection::Down);
        if [xkb::MOD_NAME_CTRL, xkb::MOD_NAME_ALT, xkb::MOD_NAME_LOGO]
            .iter().any(|name| self.state.mod_name_is_active(*name, xkb::STATE_MODS_EFFECTIVE))
        {
            return None;
        }
        use xkb::keysyms::{KEY_BackSpace as BACKSPACE, KEY_Escape as ESCAPE,
            KEY_KP_Enter as KP_ENTER, KEY_Return as RETURN};
        let edit = match symbol.raw() {
            BACKSPACE => EditKey::Backspace,
            ESCAPE => EditKey::Clear,
            RETURN | KP_ENTER => EditKey::Confirm,
            _ => EditKey::Text(char::from_u32(xkb::keysym_to_utf32(symbol))?),
        };
        if matches!(symbol.raw(),RETURN|KP_ENTER) && self.vm_trace && !self.observed_confirm {
            self.observed_confirm=true;
            println!("MELANIA_NATIVE_PROTECTED_KEYBOARD_CONFIRM_EDGE=true");
        }
        self.entry.edit(current, edit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::native_wake_auth::SessionReauthScope;
    use std::num::NonZeroU64;

    fn scope(frame:u64) -> EntryScope {
        EntryScope {
            session: SessionReauthScope {
                lock: NonZeroU64::MIN, seat: NonZeroU64::MIN,
                lease: NonZeroU64::MIN, topology: NonZeroU64::MIN,
            },
            presented_frame: NonZeroU64::new(frame).unwrap(),
        }
    }

    fn key(code:u32,pressed:bool,count:u32,time:u64)->PhysicalKey<'static> {
        PhysicalKey {
            device:"kbd",registry_epoch:1,time_us:time,seat_key_count:count,code,pressed,
        }
    }

    fn keyboard()->ProtectedKeyboard {
        ProtectedKeyboard::new(scope(1),"kbd".into(),1,100,"us").unwrap()
    }

    #[test]
    fn actual_xkb_maps_fresh_key_edges_and_consumes_only_one_submission() {
        let mut ctl=keyboard();
        let current=Some(scope(1));
        assert!(ctl.event(current,key(50,true,1,101)).is_none()); // Shift
        assert!(ctl.event(current,key(38,true,2,102)).is_none()); // A
        assert!(ctl.event(current,key(38,true,2,103)).is_none()); // repeat
        assert!(ctl.event(current,key(38,false,1,104)).is_none());
        assert!(ctl.event(current,key(50,false,0,105)).is_none());
        let submitted=ctl.event(current,key(36,true,1,106)).unwrap();
        assert!(submitted.matches_test_bytes(b"A"));
        assert!(ctl.event(current,key(36,false,0,107)).is_none());
        assert!(ctl.event(current,key(36,true,1,108)).is_none());
    }

    #[test]
    fn protected_neutral_receipt_does_not_admit_or_modify_password() {
        let mut ctl=keyboard();
        ctl.vm_trace=true;
        let current=Some(scope(1));
        assert!(ctl.event(current,key(74,false,0,101)).is_none());
        assert!(!ctl.observed_neutral_release);
        assert!(ctl.event(current,key(74,true,1,102)).is_none()); // F8
        assert!(!ctl.observed_neutral_release);
        assert!(ctl.event(current,key(74,false,0,103)).is_none());
        assert!(ctl.observed_neutral_release);
        assert!(ctl.event(current,key(38,true,1,104)).is_none());
        assert!(ctl.event(current,key(38,false,0,105)).is_none());
        let submitted=ctl.event(current,key(36,true,1,106)).unwrap();
        assert!(submitted.matches_test_bytes(b"a"));
    }

    #[test]
    fn pre_admission_held_key_sequence_does_not_make_text() {
        let mut ctl=keyboard();
        let current=Some(scope(1));
        assert!(ctl.event(current,key(38,true,1,99)).is_none());
        assert!(ctl.event(current,key(38,true,2,101)).is_none());
        assert!(ctl.event(current,key(38,false,1,102)).is_none());
        assert!(ctl.event(current,key(50,false,0,103)).is_none());
        assert!(ctl.event(current,key(36,true,1,104)).is_none());
        ctl.event(current,key(36,false,0,105));
        ctl.event(current,key(38,true,1,106));
        ctl.event(current,key(38,false,0,106));
        assert!(ctl.event(current,key(36,true,1,107)).is_some());
    }

    #[test]
    fn foreign_or_replaced_device_and_stale_prompt_revoke_entry() {
        for reason in 0..3 {
            let mut ctl=keyboard();
            let current=Some(scope(1));
            ctl.event(current,key(38,true,1,101));
            ctl.event(current,key(38,false,0,102));
            let mut event=key(36,true,1,103);
            if reason==0 {event.device="other";}
            if reason==1 {event.registry_epoch=2;}
            let current=if reason==2 {Some(scope(2))} else {current};
            assert!(ctl.event(current,event).is_none());
            assert!(ctl.event(Some(scope(1)),key(36,true,1,104)).is_none());
        }
    }

    #[test]
    fn control_chord_does_not_enter_or_submit_a_password() {
        let mut ctl=keyboard();
        let current=Some(scope(1));
        for (i,(code,pressed,count)) in [(37,true,1),(38,true,2),(38,false,1),
            (36,true,2),(36,false,1),(37,false,0),(36,true,1)].into_iter().enumerate() {
            assert!(ctl.event(current,key(code,pressed,count,101+i as u64)).is_none());
        }
    }
}
