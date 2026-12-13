//! Recognition only. A complete gesture can request protection, never
//! acknowledge a lock, start PAM, or unblock desktop input.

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
        evdev: Option<u32>, pressed: bool, count: u32, now_us: u64,
    ) -> LockGestureAction {
        let registered = Self::registered_scope(registry);
        let scope = registered.filter(|(id, _)| *id == device).map(|(_, scope)| scope);
        self.key(scope, evdev, pressed, count, now_us)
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
        pressed: bool, count: u32, now_us: u64,
    ) -> LockGestureAction {
        use self::LockGestureAction::*;
        const MAX_DURATION_US: u64 = 2_000_000;
        const L: u32 = 38;
        let old = self.pending.take();
        let Some(scope) = scope else { return Forward; };
        let Some(code) = evdev else { return Forward; };
        let withheld = code == L && self.intercepted_letter == Some(scope);
        if withheld && !pressed { self.intercepted_letter = None; }
        if let Some((owner, meta, stage, started, previous)) = old {
            if owner == scope && now_us > previous &&
                now_us.saturating_sub(started) <= MAX_DURATION_US {
                let next = match (stage, code, pressed, count) {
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
        if scope.seat_generation != 0 && matches!(code,125 | 126) && pressed && count == 1 && now_us != 0 {
            self.pending = Some((scope, code, Stage::Meta, now_us, now_us));
        }
        if withheld { Consume } else { Forward }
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
            (38,true,2,2,LockGestureAction::Consume),
            (38,false,1,3,LockGestureAction::Consume),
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
            g.key(scope, Some(38), true, 2, 2);
            g.key(a, Some(38), false, 1, 3);
            assert_ne!(g.key(a, Some(126), false, 0, 4), LockGestureAction::Request);
        }
    }

    #[test]
    fn extra_keys_reordered_edges_and_expired_holds_cancel() {
        let mut r = NativeInputRegistry::default();
        let scope = Some(scope_of(&mut r));
        for (letter_time, letter_count, release_time) in [(1,2,2),(2,3,3),(2,2,2_000_005)] {
            let mut g = NativeLockGesture::default();
            g.key(scope, Some(125), true, 1, 1);
            g.key(scope, Some(38), true, letter_count, letter_time);
            g.key(scope, Some(38), false, 1, release_time);
            assert_ne!(g.key(scope, Some(125), false, 0, release_time + 1), LockGestureAction::Request);
        }
        let mut g = NativeLockGesture::default();
        g.key(scope, Some(125), true, 1, 1);
        g.key(scope, Some(38), true, 2, 2);
        g.reset();
        g.key(scope, Some(38), false, 1, 3);
        assert_ne!(g.key(scope, Some(125), false, 0, 4), LockGestureAction::Request);
    }

    #[test]
    fn unrelated_keys_preserve_modifiers_and_cancel_without_orphan_release() {
        let mut r = NativeInputRegistry::default();
        scope_of(&mut r);
        let mut g = NativeLockGesture::default();
        for (c,p,n,t,a) in [
            (125,true,1,1,LockGestureAction::Forward),
            (38,true,2,2,LockGestureAction::Consume),
            (23,true,3,3,LockGestureAction::Forward),
            (38,false,2,4,LockGestureAction::Consume),
            (23,false,1,5,LockGestureAction::Forward),
            (125,false,0,6,LockGestureAction::Forward),
        ] { assert_eq!(g.qemu_key(&r, "fixture", Some(c), p, n, t), a); }
        assert!(!g.take_qemu_request(&r));
    }

    #[test]
    fn completed_request_is_one_shot_and_invalidated_by_replacement() {
        let mut r = NativeInputRegistry::default();
        scope_of(&mut r);
        let gesture = |g: &mut NativeLockGesture, r: &NativeInputRegistry| {
            for (c,p,n,t) in [(125,true,1,1),(38,true,2,2),(38,false,1,3)] {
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

}
