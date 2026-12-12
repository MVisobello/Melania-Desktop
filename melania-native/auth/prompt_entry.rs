//! Private password-entry storage; this has no seat, render or PAM I/O.
//! An owning bridge must derive the scope from a currently verified prompt
//! and admitted physical input, never a client event or a bare UI claim.

use super::{wipe_bytes, Password, SessionReauthScope, MAX_PASSWORD};
use std::num::NonZeroU64;

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) struct EntryScope {
    pub(crate) session: SessionReauthScope,
    pub(crate) presented_frame: NonZeroU64,
}

pub(crate) enum EditKey {
    Text(char),
    Backspace,
    Clear,
    Confirm,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum Phase {
    Editing,
    Submitted,
    Revoked,
}

/// Fixed capacity prevents reallocation with credential data in an old
/// allocation. No Clone, Debug, plaintext getters, or renderer-facing state.
pub(crate) struct ProtectedPasswordEntry {
    scope: EntryScope,
    phase: Phase,
    bytes: Box<[u8; MAX_PASSWORD]>,
    used: usize,
}

impl ProtectedPasswordEntry {
    pub(crate) fn new(scope: EntryScope) -> Self {
        Self {
            scope,
            phase: Phase::Editing,
            bytes: Box::new([0; MAX_PASSWORD]),
            used: 0,
        }
    }

    /// Enforce loss even if no more keyboard events arrive. A revoked
    /// instance can never be re-opened, even by its original scope.
    pub(crate) fn reconcile(&mut self, current: Option<EntryScope>) -> bool {
        if current != Some(self.scope) {
            self.phase = Phase::Revoked;
            self.clear();
        }
        self.phase != Phase::Revoked
    }

    /// The bridge calls this only after the current attempt failed and
    /// the protected UI is still valid. No matching scope means no retry.
    pub(crate) fn retry_after_denial(&mut self, current: Option<EntryScope>) -> bool {
        if !self.reconcile(current) || self.phase != Phase::Submitted {
            return false;
        }
        self.clear();
        self.phase = Phase::Editing;
        true
    }

    /// Accept committed scalars and navigation from the trusted seat
    /// adapter only. A successful Confirm transfers ownership into the
    /// existing zero-on-drop Password type. It proves nothing about PAM.
    pub(crate) fn edit(&mut self, current: Option<EntryScope>, key: EditKey) -> Option<Password> {
        if !self.reconcile(current) || self.phase != Phase::Editing {
            return None;
        }
        match key {
            EditKey::Text(c) if !c.is_control() => {
                let end = self.used + c.len_utf8();
                if let Some(dst) = self.bytes.get_mut(self.used..end) {
                    c.encode_utf8(dst);
                    self.used = end;
                }
            }
            EditKey::Text(_) => {}
            EditKey::Backspace => {
                if self.used != 0 {
                    let mut first = self.used - 1;
                    // Every append encodes one complete UTF-8 scalar.
                    while first > 0 && self.bytes[first] & 0b1100_0000 == 0b1000_0000 {
                        first -= 1;
                    }
                    wipe_bytes(&mut self.bytes[first..self.used]);
                    self.used = first;
                }
            }
            EditKey::Clear => self.clear(),
            EditKey::Confirm if self.used != 0 => {
                let owned: Box<[u8]> = self.bytes[..self.used].into();
                self.clear();
                self.phase = Phase::Submitted;
                return Password::from_owned(owned);
            }
            EditKey::Confirm => {}
        }
        None
    }

    fn clear(&mut self) {
        wipe_bytes(&mut self.bytes[..]);
        self.used = 0;
    }
}

impl Drop for ProtectedPasswordEntry {
    fn drop(&mut self) {
        self.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use EditKey::*;

    fn scope(lock: u64, seat: u64, lease: u64, topology: u64, frame: u64) -> EntryScope {
        let n = |v| NonZeroU64::new(v).unwrap();
        EntryScope {
            session: SessionReauthScope {
                lock: n(lock), seat: n(seat), lease: n(lease), topology: n(topology),
            },
            presented_frame: n(frame),
        }
    }

    #[test]
    fn backspace_removes_a_complete_scalar_and_erases_its_bytes() {
        let trusted = Some(scope(1, 2, 3, 4, 5));
        let mut entry = ProtectedPasswordEntry::new(trusted.unwrap());
        for c in ['a', 'é', '🙂'] {
            assert!(entry.edit(trusted, Text(c)).is_none());
        }
        assert!(entry.edit(trusted, Backspace).is_none());
        assert_eq!(entry.used, 3);
        assert!(entry.bytes[3..].iter().all(|&b| b == 0));
        assert_eq!(&*entry.edit(trusted, Confirm).unwrap().0, "aé".as_bytes());
        assert!(entry.bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn no_partial_scalar_control_or_empty_submission() {
        let trusted = Some(scope(1, 2, 3, 4, 5));
        let mut entry = ProtectedPasswordEntry::new(trusted.unwrap());
        for _ in 0..MAX_PASSWORD - 1 {
            entry.edit(trusted, Text('x'));
        }
        for c in ['é', '\0', '\n', '\u{7f}'] {
            entry.edit(trusted, Text(c));
        }
        assert_eq!(entry.used, MAX_PASSWORD - 1);
        assert_eq!(entry.bytes[MAX_PASSWORD - 1], 0);
        entry.edit(trusted, Text(' '));
        assert_eq!(entry.used, MAX_PASSWORD);
        entry.edit(trusted, Clear);
        assert!(entry.edit(trusted, Confirm).is_none());
        assert!(entry.bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn losing_any_scope_dimension_revokes_and_erases_without_a_key_event() {
        let expected = scope(1, 2, 3, 4, 5);
        for changed in [
            None, Some(scope(9, 2, 3, 4, 5)), Some(scope(1, 9, 3, 4, 5)),
            Some(scope(1, 2, 9, 4, 5)), Some(scope(1, 2, 3, 9, 5)),
            Some(scope(1, 2, 3, 4, 9)),
        ] {
            let mut entry = ProtectedPasswordEntry::new(expected);
            entry.edit(Some(expected), Text('z'));
            assert!(!entry.reconcile(changed));
            assert!(entry.bytes.iter().all(|&b| b == 0));
            assert!(!entry.retry_after_denial(Some(expected)));
            assert!(entry.edit(Some(expected), Text('q')).is_none());
            assert!(entry.edit(Some(expected), Confirm).is_none());
            assert_eq!(entry.used, 0);
        }
    }

    #[test]
    fn submitted_entry_accepts_no_keys_until_matching_denial() {
        let expected = scope(1, 2, 3, 4, 5);
        let mut entry = ProtectedPasswordEntry::new(expected);
        assert!(!entry.retry_after_denial(Some(expected)));
        entry.edit(Some(expected), Text('z'));
        assert!(entry.edit(Some(expected), Confirm).is_some());
        entry.edit(Some(expected), Text('q'));
        assert!(entry.edit(Some(expected), Confirm).is_none());
        assert_eq!(entry.used, 0);
        assert!(entry.retry_after_denial(Some(expected)));
        entry.edit(Some(expected), Text('r'));
        assert_eq!(&*entry.edit(Some(expected), Confirm).unwrap().0, b"r");
        assert!(!entry.retry_after_denial(Some(scope(1, 2, 3, 4, 9))));
        assert!(entry.bytes.iter().all(|&b| b == 0));
    }
}
