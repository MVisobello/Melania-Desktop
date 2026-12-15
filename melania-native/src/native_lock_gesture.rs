//! Recognition only. A complete gesture can request protection, never
//! acknowledge a lock, start PAM, or unblock desktop input.

use std::collections::BTreeSet;

use crate::input_registry::{DeviceRegistration, NativeInputRegistry};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct KeyboardScope {
    pub(crate) seat_generation: u64,
    pub(crate) registration: DeviceRegistration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockGestureAction {
    Forward,
    Consume,
    Request,
}

#[derive(Clone, Copy)]
enum Stage {
    Meta,
    Both,
    ReleasedLetter,
}

#[derive(Default)]
pub struct NativeLockGesture {
    pending: Option<(KeyboardScope, u32, Stage, u64, u64)>,
    intercepted_letter: Option<KeyboardScope>,
    request: Option<KeyboardScope>,
    held_scope: Option<KeyboardScope>,
    held: BTreeSet<u32>,
}

impl NativeLockGesture {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    fn registered_scope(registry: &NativeInputRegistry) -> Option<(&str, KeyboardScope)> {
        let (device, registration) = registry.unique_qemu_prompt_registration()?;
        Some((device, KeyboardScope { seat_generation: registry.generation(), registration }))
    }

    /// This route is for the isolated installed QEMU test only. The key
    /// originates from the bridge's live, registered libinput device.
    pub fn qemu_key(
        &mut self, registry: &NativeInputRegistry, device: &str,
        evdev: Option<u32>, pressed: bool, seat_count_for_key: u32, now_us: u64,
    ) -> LockGestureAction {
        let registered = Self::registered_scope(registry);
        let scope = registered.filter(|(id, _)| *id == device).map(|(_, scope)| scope);
        self.key(scope, evdev, pressed, seat_count_for_key, now_us)
    }

    pub fn take_qemu_request(&mut self, registry: &NativeInputRegistry) -> bool {
        self.request.take().is_some_and(|request|
            Self::registered_scope(registry).is_some_and(|(_, current)| current == request))
    }

    /// Forward both Meta edges, even on a recognized gesture. The bridge
    /// forwards the last Meta release before requesting input isolation.
    /// Intercept only L and never forward its unmatched release on cancellation.
    fn key(
        &mut self, scope: Option<KeyboardScope>, evdev: Option<u32>,
        pressed: bool, seat_count_for_key: u32, now_us: u64,
    ) -> LockGestureAction {
        use self::LockGestureAction::*;
        const MAX_DURATION_US: u64 = 2_000_000;
        const L: u32 = 38;
        let old = self.pending.take();
        let Some(scope) = scope else { return Forward; };
        let Some(code) = evdev.filter(|code| (1..=0x2ff).contains(code)) else { return Forward; };
        if self.held_scope != Some(scope) {
            self.held_scope = Some(scope);
            self.held.clear();
            self.intercepted_letter = None;
        }
        let no_keys_before = self.held.is_empty();
        let changed = if pressed { self.held.insert(code) } else { self.held.remove(&code) };
        let withheld = code == L && self.intercepted_letter == Some(scope);
        if withheld && !pressed { self.intercepted_letter = None; }
        // Libinput counts devices holding this specific key, not distinct
        // held keys (libinput_event_keyboard_get_seat_key_count). Maintain
        // the fixture keyboard's distinct held keys from its ordered edges.
        if !changed || seat_count_for_key != u32::from(pressed) {
            return if withheld { Consume } else { Forward };
        }
        if let Some((owner, meta, stage, started, previous)) = old {
            if owner == scope && now_us > previous &&
                now_us.saturating_sub(started) <= MAX_DURATION_US {
                let next = match (stage, code, pressed, self.held.len()) {
                    (Stage::Meta, L, true, 2) if !withheld => {
                        self.intercepted_letter = Some(scope);
                        Some(Stage::Both)
                    },
                    (Stage::Both, L, false, 1) if withheld => Some(Stage::ReleasedLetter),
                    (Stage::ReleasedLetter, c, false, 0) if c == meta => {
                        self.request = Some(scope);
                        return Request;
                    },
                    _ => None,
                };
                if let Some(next) = next {
                    self.pending = Some((scope, meta, next, started, now_us));
                    return Consume;
                }
            }
        }
        if scope.seat_generation != 0 && matches!(code,125 | 126) && pressed && no_keys_before && now_us != 0 {
            self.pending = Some((scope, code, Stage::Meta, now_us, now_us));
        }
        if withheld { Consume } else { Forward }
    }
}

/// Installed-session input witness. This is deliberately separate from the
/// diagnostic gesture instance and has no authentication or renderer authority.
#[must_use]
pub struct InstalledLockIntent(KeyboardScope);

impl InstalledLockIntent {
    pub(crate) fn matches_device(&self,registry:&NativeInputRegistry,device:&str)->bool{
        self.is_current(registry) && registry.keyboard_registration(device)==Some(self.0.registration)
    }

    /// Hot unplug, path reuse and a libseat generation change revoke intent.
    pub fn is_current(&self, registry:&NativeInputRegistry)->bool {
        self.0.seat_generation==registry.generation() &&
            registry.has_keyboard_registration(self.0.registration)
    }
}

/// A compositor-owned dispatcher may feed this only from registered libinput
/// events of the checked installed seat, not from Wayland or desktop clients.
#[derive(Default)]
pub struct InstalledLockGesture(NativeLockGesture);

impl InstalledLockGesture {
    pub fn reset(&mut self) {self.0.reset();}

    pub fn key(
        &mut self, registry:&NativeInputRegistry, device:&str, evdev:Option<u32>,
        pressed:bool, seat_count_for_key:u32, now_us:u64,
    )->LockGestureAction {
        let scope=registry.keyboard_registration(device).map(|registration|
            KeyboardScope{seat_generation:registry.generation(),registration});
        self.0.key(scope,evdev,pressed,seat_count_for_key,now_us)
    }

    pub fn take_request(&mut self, registry:&NativeInputRegistry)->Option<InstalledLockIntent> {
        self.0.request.take().map(InstalledLockIntent).filter(|intent|intent.is_current(registry))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input_registry::{InputCapabilities, NativeInputRegistry};
    fn scope_of(r: &mut NativeInputRegistry) -> KeyboardScope {
        r.set_seat_active(true);
        r.device_added_with_qemu_prompt_keyboard("fixture".into(), InputCapabilities {
            keyboard: true, pointer: false, touch: false,
        }, true).unwrap();
        KeyboardScope {
            seat_generation: r.generation(),
            registration: r.unique_qemu_prompt_registration().unwrap().1,
        }
    }

    #[test]
    fn exact_chord_requests_once_after_clean_release() {
        let mut r = NativeInputRegistry::default();
        let scope = Some(scope_of(&mut r));
        let mut g = NativeLockGesture::default();
        for (c,p,n,t,a) in [
            (125,true,1,1,LockGestureAction::Forward),
            (38,true,1,2,LockGestureAction::Consume),
            (38,false,0,3,LockGestureAction::Consume),
            (125,false,0,4,LockGestureAction::Request),
            (125,false,0,5,LockGestureAction::Forward),
        ] { assert_eq!(g.key(scope, Some(c), p, n, t), a); }
    }

    #[test]
    fn different_generation_and_unregistered_input_do_not_request() {
        let mut r = NativeInputRegistry::default();
        let a = Some(scope_of(&mut r));
        let b = Some(scope_of(&mut r));
        for scope in [None, b] {
            let mut g = NativeLockGesture::default();
            g.key(a, Some(126), true, 1, 1);
            g.key(scope, Some(38), true, 1, 2);
            g.key(a, Some(38), false, 0, 3);
            assert_ne!(g.key(a, Some(126), false, 0, 4), LockGestureAction::Request);
        }
    }

    #[test]
    fn extra_keys_reordered_edges_and_expired_holds_cancel() {
        let mut r = NativeInputRegistry::default();
        let scope = Some(scope_of(&mut r));
        for (letter_time, letter_count, release_time) in [(1,1,2),(2,2,3),(2,1,2_000_005)] {
            let mut g = NativeLockGesture::default();
            g.key(scope, Some(125), true, 1, 1);
            g.key(scope, Some(38), true, letter_count, letter_time);
            g.key(scope, Some(38), false, 0, release_time);
            assert_ne!(g.key(scope, Some(125), false, 0, release_time + 1), LockGestureAction::Request);
        }
        let mut g = NativeLockGesture::default();
        g.key(scope, Some(125), true, 1, 1);
        g.key(scope, Some(38), true, 1, 2);
        g.reset();
        g.key(scope, Some(38), false, 0, 3);
        assert_ne!(g.key(scope, Some(125), false, 0, 4), LockGestureAction::Request);
    }

    #[test]
    fn unrelated_keys_preserve_modifiers_and_cancel_without_orphan_release() {
        let mut r = NativeInputRegistry::default();
        scope_of(&mut r);
        let mut g = NativeLockGesture::default();
        for (c,p,n,t,a) in [
            (125,true,1,1,LockGestureAction::Forward),
            (38,true,1,2,LockGestureAction::Consume),
            (23,true,1,3,LockGestureAction::Forward),
            (38,false,0,4,LockGestureAction::Consume),
            (23,false,0,5,LockGestureAction::Forward),
            (125,false,0,6,LockGestureAction::Forward),
        ] { assert_eq!(g.qemu_key(&r, "fixture", Some(c), p, n, t), a); }
        assert!(!g.take_qemu_request(&r));
    }

    #[test]
    fn completed_request_is_one_shot_and_invalidated_by_replacement() {
        let mut r = NativeInputRegistry::default();
        scope_of(&mut r);
        let gesture = |g: &mut NativeLockGesture, r: &NativeInputRegistry| {
            for (c,p,n,t) in [(125,true,1,1),(38,true,1,2),(38,false,0,3)] {
                g.qemu_key(r, "fixture", Some(c), p, n, t);
            }
            assert_eq!(g.qemu_key(r, "fixture", Some(125), false, 0, 4), LockGestureAction::Request);
        };
        let mut g = NativeLockGesture::default();
        gesture(&mut g, &r);
        assert!(g.take_qemu_request(&r));
        assert!(!g.take_qemu_request(&r));
        gesture(&mut g, &r);
        scope_of(&mut r);
        assert!(!g.take_qemu_request(&r));
    }


    #[test]
    fn preheld_other_key_and_wrong_per_key_count_do_not_request() {
        let mut r = NativeInputRegistry::default();
        scope_of(&mut r);
        for (preheld, letter_count) in [(true,1),(false,2)] {
            let mut g = NativeLockGesture::default();
            if preheld {
                g.qemu_key(&r, "fixture", Some(29), true, 1, 1);
            }
            for (code,pressed,count,time) in [
                (125,true,1,2),(38,true,letter_count,3),
                (38,false,0,4),(125,false,0,5),
            ] {
                assert_ne!(g.qemu_key(&r, "fixture", Some(code), pressed, count, time),
                    LockGestureAction::Request);
            }
            assert!(!g.take_qemu_request(&r));
        }
    }


    fn ordinary_keyboard(r:&mut NativeInputRegistry,id:&str) {
        r.device_added(id.into(),InputCapabilities{keyboard:true,pointer:false,touch:false}).unwrap();
    }

    fn installed_chord(g:&mut InstalledLockGesture,r:&NativeInputRegistry,ids:[&str;4]) {
        for (id,(code,pressed,count,time)) in ids.into_iter().zip([
            (125,true,1,1),(38,true,1,2),(38,false,0,3),(125,false,0,4),
        ]) {
            g.key(r,id,Some(code),pressed,count,time);
        }
    }

    #[test]
    fn installed_shortcut_uses_one_real_keyboard_even_with_two_present() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        ordinary_keyboard(&mut r,"builtin");
        ordinary_keyboard(&mut r,"usb");
        let mut g=InstalledLockGesture::default();
        installed_chord(&mut g,&r,["usb";4]);
        let intent=g.take_request(&r).unwrap();
        assert!(intent.is_current(&r));
        assert!(g.take_request(&r).is_none());
        assert!(r.unique_qemu_prompt_keyboard().is_none());
    }

    #[test]
    fn installed_shortcut_rejects_split_unregistered_and_pointer_events() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        ordinary_keyboard(&mut r,"a");
        ordinary_keyboard(&mut r,"b");
        r.device_added("mouse".into(),InputCapabilities{keyboard:false,pointer:true,touch:false}).unwrap();
        for other in ["b","missing","mouse"] {
            let mut g=InstalledLockGesture::default();
            installed_chord(&mut g,&r,["a",other,"a","a"]);
            assert!(g.take_request(&r).is_none());
        }
    }

    #[test]
    fn installed_intent_does_not_survive_keyboard_replug_or_seat_resume() {
        let mut r=NativeInputRegistry::default();
        r.set_seat_active(true);
        ordinary_keyboard(&mut r,"usb");
        let mut g=InstalledLockGesture::default();
        installed_chord(&mut g,&r,["usb";4]);
        let intent=g.take_request(&r).unwrap();
        r.device_removed("usb");
        ordinary_keyboard(&mut r,"usb");
        assert!(!intent.is_current(&r));

        g.reset();
        installed_chord(&mut g,&r,["usb";4]);
        r.set_seat_active(false);
        r.set_seat_active(true);
        ordinary_keyboard(&mut r,"usb");
        assert!(g.take_request(&r).is_none());
    }
}
