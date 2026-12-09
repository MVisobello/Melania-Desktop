//! Dormant ordinary-lock editor and router model. Synthetic tests only.
//! This is not a device-proven event source or KMS coverage authority. Neither
//! proof construction nor a submission consumer is wired into the compositor.
use std::{
    num::NonZeroU64,
    sync::atomic::{compiler_fence, Ordering},
    time::{Duration, Instant},
};

const LIMIT: usize = 512;
const KEYS: usize = 256;
const EDIT_TIME: Duration = Duration::from_secs(30);

#[derive(Clone, Copy, Eq, PartialEq)]
struct Scope {
    session: NonZeroU64,
    shield: NonZeroU64,
    seat: NonZeroU64,
    topology: NonZeroU64,
    keyboard: NonZeroU64,
    attempt: NonZeroU64,
}

// Deliberately no runtime producer. A future adapter must derive this from
// all-current-output protected receipts, not from metadata or a boolean.
// Its held-key snapshot and source sequence must come from the SAME router.
struct Protected {
    scope: Scope,
    held: [bool; KEYS],
    sequence: u64,
}

struct Secret {
    bytes: Box<[u8; LIMIT]>,
    len: usize,
}

fn wipe(bytes: &mut [u8]) {
    for byte in bytes {
        // SAFETY: this points to a uniquely borrowed initialized live byte.
        unsafe { std::ptr::write_volatile(byte, 0) };
    }
    compiler_fence(Ordering::SeqCst);
}

impl Secret {
    fn new() -> Self {
        Self {
            bytes: Box::new([0; LIMIT]),
            len: 0,
        }
    }

    fn clear(&mut self) {
        wipe(&mut self.bytes[..]);
        self.len = 0;
    }

    fn push(&mut self, b: u8) {
        if self.len < LIMIT && (b' '..=b'~').contains(&b) {
            self.bytes[self.len] = b;
            self.len += 1;
        }
    }

    fn backspace(&mut self) {
        if self.len != 0 {
            self.len -= 1;
            wipe(&mut self.bytes[self.len..=self.len]);
        }
    }
}

impl Drop for Secret {
    fn drop(&mut self) {
        self.clear();
    }
}

// One byte from a future compositor-owned private keymap, not clipboard text.
// Printable ASCII only is the initial pure fixture, not a production keymap.
enum Key {
    Ascii(u8),
    Erase,
    Submit,
    Cancel,
    Other,
}

enum Edge {
    Press(Key),
    Release,
    Repeat,
}

// Deliberately no Clone/Debug for events with typed password bytes.
struct Event {
    source: Scope,
    sequence: u64,
    code: u16,
    edge: Edge,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum State {
    Editing,
    Pending,
    Terminal,
}

#[derive(Debug, Eq, PartialEq)]
enum Step {
    Consumed,
    SubmissionReady,
    Rejected,
}

struct Editor {
    scope: Scope,
    held: [bool; KEYS],
    sequence: u64,
    by: Instant,
    last_time: Instant,
    state: State,
    secret: Secret,
}

impl Editor {
    fn arm(proof: Protected, current: Scope, now: Instant) -> Option<Self> {
        (proof.scope == current).then_some(())?;
        let by = now.checked_add(EDIT_TIME)?;
        Some(Self {
            scope: proof.scope,
            held: proof.held,
            sequence: proof.sequence,
            by,
            last_time: now,
            state: State::Editing,
            secret: Secret::new(),
        })
    }

    fn revoke(&mut self) {
        self.secret.clear();
        self.held.fill(false);
        self.state = State::Terminal;
    }

    fn live(&mut self, current: Option<Scope>, now: Instant) -> bool {
        if self.state == State::Terminal {
            return false;
        }
        if current != Some(self.scope) || now < self.last_time || now >= self.by {
            self.revoke();
            return false;
        }
        self.last_time = now;
        true
    }

    // Called even with no key when a prospective runtime observes seat or
    // output loss. The invalidated attempt has no re-arm path.
    fn event(&mut self, current: Option<Scope>, now: Instant, event: Option<Event>) -> Step {
        if !self.live(current, now) {
            return Step::Rejected;
        }
        let Some(event) = event else {
            return Step::Rejected;
        };
        let code = usize::from(event.code);
        if event.source != self.scope || event.sequence <= self.sequence || code >= self.held.len()
        {
            return Step::Rejected;
        }
        self.sequence = event.sequence;
        match event.edge {
            Edge::Release => {
                if std::mem::replace(&mut self.held[code], false) {
                    Step::Consumed
                } else {
                    Step::Rejected
                }
            }
            Edge::Repeat => Step::Rejected,
            Edge::Press(key) => {
                if std::mem::replace(&mut self.held[code], true) {
                    return Step::Rejected;
                }
                if matches!(key, Key::Cancel) {
                    self.revoke();
                    return Step::Consumed;
                }
                if self.state != State::Editing {
                    return Step::Rejected;
                }
                match key {
                    Key::Ascii(byte) => self.secret.push(byte),
                    Key::Erase => self.secret.backspace(),
                    Key::Submit if self.secret.len != 0 => {
                        self.state = State::Pending;
                        return Step::SubmissionReady;
                    }
                    Key::Submit | Key::Other => {}
                    Key::Cancel => unreachable!(),
                }
                Step::Consumed
            }
        }
    }

    // Synthetic one-use borrowing sink only. There is deliberately no runtime
    // password/result export, worker launch, callback storage or authority.
    #[cfg(test)]
    fn with_submission(
        &mut self,
        current: Option<Scope>,
        now: Instant,
        sink: impl FnOnce(&[u8]),
    ) -> bool {
        if !self.live(current, now) || self.state != State::Pending {
            return false;
        }
        self.state = State::Terminal;
        self.held.fill(false);
        struct ClearOnDrop<'a>(&'a mut Secret);
        impl Drop for ClearOnDrop<'_> {
            fn drop(&mut self) {
                self.0.clear();
            }
        }
        let clear = ClearOnDrop(&mut self.secret);
        sink(&clear.0.bytes[..clear.0.len]);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn n(n: u64) -> NonZeroU64 {
        NonZeroU64::new(n).unwrap()
    }
    fn scope() -> Scope {
        Scope {
            session: n(1),
            shield: n(2),
            seat: n(3),
            topology: n(4),
            keyboard: n(5),
            attempt: n(6),
        }
    }
    fn arms(scope: Scope, now: Instant, held: &[u16]) -> Editor {
        let mut keys = [false; KEYS];
        for id in held {
            keys[*id as usize] = true;
        }
        Editor::arm(
            Protected {
                scope,
                held: keys,
                sequence: 9,
            },
            scope,
            now,
        )
        .unwrap()
    }
    fn ev(source: Scope, sequence: u64, code: u16, edge: Edge) -> Option<Event> {
        Some(Event {
            source,
            sequence,
            code,
            edge,
        })
    }
    fn press(e: &mut Editor, s: Scope, t: Instant, seq: u64, code: u16, key: Key) -> Step {
        e.event(Some(s), t, ev(s, seq, code, Edge::Press(key)))
    }
    fn zero(e: &Editor) -> bool {
        e.secret.len == 0 && e.secret.bytes.iter().all(|b| *b == 0)
    }
    #[test]
    fn exact_route_only_and_submission_is_one_use() {
        let t = Instant::now();
        let s = scope();
        let mut e = arms(s, t, &[]);
        assert_eq!(
            press(&mut e, s, t, 10, 12, Key::Ascii(b'x')),
            Step::Consumed
        );
        assert_eq!(
            press(&mut e, s, t, 11, 30, Key::Submit),
            Step::SubmissionReady
        );
        assert_eq!(
            press(&mut e, s, t, 12, 33, Key::Ascii(b'y')),
            Step::Rejected
        );
        assert!(e.with_submission(Some(s), t, |secret| assert!(secret == b"x")));
        assert!(zero(&e));
        assert!(!e.with_submission(Some(s), t, |_| panic!("reused secret")));
        assert_eq!(
            press(&mut e, s, t, 13, 35, Key::Ascii(b'z')),
            Step::Rejected
        );
    }
    #[test]
    fn stale_foreign_unbound_or_invalid_event_never_edits() {
        let t = Instant::now();
        let s = scope();
        let mut e = arms(s, t, &[]);
        let foreign = Scope {
            keyboard: n(99),
            ..s
        };
        for event in [
            None,
            ev(foreign, 1000, 11, Edge::Press(Key::Ascii(b'x'))),
            ev(s, 9, 11, Edge::Press(Key::Ascii(b'x'))),
            ev(s, 10, 256, Edge::Press(Key::Ascii(b'x'))),
        ] {
            assert_eq!(e.event(Some(s), t, event), Step::Rejected);
            assert!(zero(&e));
        }
        let no_proof = Protected {
            scope: s,
            held: [false; KEYS],
            sequence: 0,
        };
        assert!(Editor::arm(no_proof, foreign, t).is_none());
        assert_eq!(
            press(&mut e, s, t, 10, 11, Key::Ascii(b'y')),
            Step::Consumed
        );
        assert_eq!(e.secret.len, 1);
    }
    #[test]
    fn initial_held_duplicate_and_explicit_repeat_need_a_real_release() {
        let t = Instant::now();
        let s = scope();
        let mut e = arms(s, t, &[21]);
        assert_eq!(
            press(&mut e, s, t, 10, 21, Key::Ascii(b'x')),
            Step::Rejected
        );
        assert_eq!(
            e.event(Some(s), t, ev(s, 11, 21, Edge::Repeat)),
            Step::Rejected
        );
        assert!(zero(&e));
        assert_eq!(
            e.event(Some(s), t, ev(s, 12, 21, Edge::Release)),
            Step::Consumed
        );
        assert_eq!(
            press(&mut e, s, t, 12, 21, Key::Ascii(b'x')),
            Step::Rejected
        );
        assert_eq!(
            press(&mut e, s, t, 13, 21, Key::Ascii(b'x')),
            Step::Consumed
        );
        assert_eq!(
            press(&mut e, s, t, 14, 21, Key::Ascii(b'x')),
            Step::Rejected
        );
        assert_eq!(e.secret.len, 1);
    }
    #[test]
    fn cancel_topology_device_loss_and_deadline_wipe_even_pending() {
        let t = Instant::now();
        let s = scope();
        for case in 0..6 {
            let mut e = arms(s, t, &[]);
            press(&mut e, s, t, 10, 21, Key::Ascii(b'x'));
            press(&mut e, s, t, 11, 22, Key::Submit);
            match case {
                0 => {
                    press(&mut e, s, t, 12, 23, Key::Cancel);
                }
                1 => {
                    e.event(None, t, None);
                }
                2 => {
                    e.event(
                        Some(Scope {
                            topology: n(10),
                            ..s
                        }),
                        t,
                        None,
                    );
                }
                3 => {
                    e.event(
                        Some(Scope {
                            keyboard: n(101),
                            ..s
                        }),
                        t,
                        None,
                    );
                }
                4 => {
                    e.event(Some(s), t + EDIT_TIME, None);
                }
                _ => {
                    e.event(Some(s), t - Duration::from_millis(1), None);
                }
            }
            assert!(zero(&e));
            assert!(!e.with_submission(Some(s), t, |_| panic!("revoked secret")));
        }
    }
    #[test]
    fn length_cap_does_not_replace_bytes_and_deletion_wipes() {
        let t = Instant::now();
        let s = scope();
        let mut e = arms(s, t, &[]);
        for i in 0..(LIMIT + 2) as u64 {
            press(&mut e, s, t, 10 + 2 * i, 21, Key::Ascii(b'a'));
            e.event(Some(s), t, ev(s, 11 + 2 * i, 21, Edge::Release));
        }
        assert_eq!(e.secret.len, LIMIT);
        assert!(e.secret.bytes.iter().all(|b| *b == b'a'));
        press(&mut e, s, t, 2000, 22, Key::Erase);
        assert_eq!(e.secret.len, LIMIT - 1);
        assert_eq!(e.secret.bytes[LIMIT - 1], 0);
        press(&mut e, s, t, 2001, 23, Key::Ascii(0));
        press(&mut e, s, t, 2002, 24, Key::Ascii(0xff));
        press(&mut e, s, t, 2003, 25, Key::Other);
        assert_eq!(e.secret.len, LIMIT - 1);
    }
    #[test]
    fn retry_is_distinct_and_wipe_runs_during_sink_unwind() {
        let t = Instant::now();
        let s = scope();
        let mut e = arms(s, t, &[]);
        press(&mut e, s, t, 10, 21, Key::Ascii(b'x'));
        press(&mut e, s, t, 11, 22, Key::Submit);
        let unwind = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            e.with_submission(Some(s), t, |_| panic!("discard inert submission in test"));
        }));
        assert!(unwind.is_err());
        assert!(zero(&e));
        assert!(!e.with_submission(Some(s), t, |_| panic!("already consumed")));
        let retry = Scope { attempt: n(7), ..s };
        let mut new = arms(retry, t, &[]);
        assert_eq!(
            new.event(Some(retry), t, ev(s, 12, 21, Edge::Press(Key::Ascii(b'x')))),
            Step::Rejected
        );
        assert!(zero(&new));
        assert_eq!(
            press(&mut new, retry, t, 10, 21, Key::Ascii(b'y')),
            Step::Consumed
        );
    }
}
