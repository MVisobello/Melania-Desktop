//! Synthetic protected-prompt classification, separate from Gate::Black and
//! desktop recovery. No constructor here attests kernel facts or writes KMS.
use super::super::{next, Gate, Generation, Live, Phase, Route};
use super::{plan, Extent, Extents, Layer, SyntheticReadback};
use std::{
    collections::{BTreeMap, BTreeSet},
    num::{NonZeroU32, NonZeroU64},
    time::{Duration, Instant},
};

const PRESENT: Duration = Duration::from_millis(250);
const RECOVERY: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Buffer {
    fb: NonZeroU32,
    size: Extent,
}
// Ownership and content are modeled here, not proven by a raw FB number.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct SyntheticOwnedPrompt {
    buffer: Buffer,
    present: NonZeroU64,
}
type Targets = BTreeMap<Route, SyntheticOwnedPrompt>;
type BlackBuffers = BTreeMap<Route, Buffer>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Attempt {
    lock: Generation,
    serial: NonZeroU64,
}

// No interchangeability with a pure lock Front or a BlackReceipt.
struct PromptReceipt {
    attempt: Attempt,
    when: Instant,
    shown: Targets,
}
struct BlackReceipt {
    attempt: Attempt,
    when: Instant,
    restored: BTreeMap<Route, (Buffer, NonZeroU64)>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Status {
    Pending,
    ProtectedPrompt,
    NeedsBlack,
    AwaitBlack,
    BlackRestored,
    ClosedUnknown,
}
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Error {
    PriorBlack,
    Ownership,
    Bounds,
}

struct Transaction {
    live: Live,
    id: Attempt,
    submitted: Instant,
    by: Instant,
    last: Instant,
    min_black_serial: NonZeroU64,
    slots: Targets,
    old: BlackBuffers,
    status: Status,
    rollback_started: Option<Instant>,
}

impl Transaction {
    fn stage(
        gate: &mut Gate,
        lock: Generation,
        live: &Live,
        now: Instant,
        extents: &Extents,
        prior: SyntheticReadback<'_>,
        slots: Targets,
    ) -> Result<Self, Error> {
        let view = plan(gate, lock, live, now, extents, prior).map_err(|_| Error::PriorBlack)?;
        let Phase::Black(black) = &gate.phase else {
            return Err(Error::PriorBlack);
        };
        let prior_floor = black
            .values()
            .map(|f| f.present)
            .max()
            .ok_or(Error::PriorBlack)?;
        let mut distinct = BTreeSet::new();
        let stamp = slots.values().next().ok_or(Error::Ownership)?.present;
        if !slots.keys().eq(black.keys())
            || view.heads.iter().any(|head| {
                let Some(target) = slots.get(&head.route) else {
                    return true;
                };
                let Layer::ClearOpaqueBlack { full } = head.layers[0] else {
                    return true;
                };
                target.buffer.size != full
                    || target.present != stamp
                    || target.present <= prior_floor
                    || !distinct.insert((head.route.device, target.buffer.fb))
                    || black.iter().any(|(r, f)| {
                        r.device == head.route.device && f.framebuffer == target.buffer.fb
                    })
            })
        {
            return Err(Error::Ownership);
        }
        let by = now.checked_add(PRESENT).ok_or(Error::Bounds)?;
        let id = Attempt {
            lock,
            serial: next().ok_or(Error::Bounds)?,
        };
        let old = black
            .iter()
            .map(|(r, f)| {
                (
                    *r,
                    Buffer {
                        fb: f.framebuffer,
                        size: extents[r],
                    },
                )
            })
            .collect();
        let min_black_serial = stamp;
        // Once we could show a prompt, old black cannot authorize a worker
        // or ordinary work, even if a later visual proof is lost.
        gate.invalidate();
        Ok(Self {
            live: live.clone(),
            id,
            submitted: now,
            by,
            last: now,
            min_black_serial,
            slots,
            old,
            status: Status::Pending,
            rollback_started: None,
        })
    }

    fn accepts_live(&mut self, live: &Live, now: Instant) -> bool {
        if live != &self.live || now < self.last {
            self.status = Status::ClosedUnknown;
            return false;
        }
        self.last = now;
        true
    }

    fn fail(&mut self, now: Instant) -> Status {
        if matches!(self.status, Status::Pending | Status::ProtectedPrompt) {
            self.status = Status::NeedsBlack;
            self.by = now.checked_add(RECOVERY).unwrap_or(now);
        }
        self.status
    }

    fn prompt(&mut self, live: &Live, now: Instant, receipt: PromptReceipt) -> Status {
        if !self.accepts_live(live, now) {
            return self.status;
        }
        if self.status != Status::Pending
            || now >= self.by
            || receipt.attempt != self.id
            || receipt.shown != self.slots
            || receipt.when < self.submitted
            || now
                .checked_duration_since(receipt.when)
                .is_none_or(|age| age >= PRESENT)
        {
            return self.fail(now);
        }
        self.status = Status::ProtectedPrompt;
        self.status
    }

    fn invalidate(&mut self, live: &Live, now: Instant) -> Status {
        if self.accepts_live(live, now) {
            self.fail(now);
        }
        self.status
    }

    // One modeled rollback attempt. Caller sees only exact retained black
    // targets on the STILL owned cohort. No authority to touch stale hardware.
    fn stage_black(&mut self, live: &Live, now: Instant) -> Option<&BlackBuffers> {
        if !self.accepts_live(live, now) || self.status != Status::NeedsBlack {
            return None;
        }
        if now >= self.by {
            self.status = Status::ClosedUnknown;
            return None;
        }
        self.rollback_started = Some(now);
        self.status = Status::AwaitBlack;
        Some(&self.old)
    }

    fn restored(&mut self, live: &Live, now: Instant, receipt: BlackReceipt) -> Status {
        if !self.accepts_live(live, now) {
            return self.status;
        }
        if self.status != Status::AwaitBlack {
            return self.fail(now);
        }
        if now >= self.by
            || self
                .rollback_started
                .is_none_or(|start| receipt.when < start)
            || now
                .checked_duration_since(receipt.when)
                .is_none_or(|age| age >= PRESENT)
            || receipt.attempt != self.id
            || !receipt.restored.keys().eq(self.old.keys())
            || receipt.restored.iter().any(|(route, (buffer, fresh))| {
                Some(buffer) != self.old.get(route) || *fresh <= self.min_black_serial
            })
        {
            self.status = Status::ClosedUnknown;
        } else {
            // Merely a classified synthetic receipt. Never mutate the older
            // Gate back to Black or reopen an input/authorization path.
            self.status = Status::BlackRestored;
        }
        self.status
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::{Cohort, FrameUse, Front, Owner};
    use super::*;
    fn n32(x: u32) -> NonZeroU32 {
        NonZeroU32::new(x).unwrap()
    }
    fn n64(x: u64) -> NonZeroU64 {
        NonZeroU64::new(x).unwrap()
    }
    fn route(i: u32) -> Route {
        Route {
            device: n64(11),
            connector: n32(i),
            crtc: n32(10 + i),
        }
    }
    fn setup() -> (Gate, Generation, Live, Instant, Extents, Cohort, Targets) {
        let now = Instant::now();
        let routes = [route(1), route(2)];
        let live = Live {
            owner: Owner {
                session: n64(1),
                uid: n32(1000),
            },
            lease: n64(2),
            topology: n64(3),
            locker: n64(4),
            outputs: routes.into_iter().collect(),
        };
        let mut g = Gate::new(live.owner);
        let id = g.begin(&live, now).unwrap();
        let front: Cohort = routes
            .into_iter()
            .map(|r| {
                (
                    r,
                    Front {
                        framebuffer: n32(r.connector.get() + 20),
                        present: n64(100),
                        purpose: FrameUse::Black,
                    },
                )
            })
            .collect();
        g.prove_black(id, &live, now, &front, front.clone())
            .unwrap();
        let sizes = Extents::from([
            (
                route(1),
                Extent {
                    width: 1280,
                    height: 800,
                },
            ),
            (
                route(2),
                Extent {
                    width: 1024,
                    height: 768,
                },
            ),
        ]);
        let slots = sizes
            .iter()
            .map(|(r, size)| {
                (
                    *r,
                    SyntheticOwnedPrompt {
                        buffer: Buffer {
                            fb: n32(r.connector.get() + 40),
                            size: *size,
                        },
                        present: n64(101),
                    },
                )
            })
            .collect();
        (g, id, live, now, sizes, front, slots)
    }
    fn staged() -> (Transaction, Gate, Generation, Live, Instant) {
        let (mut g, id, l, t, e, f, s) = setup();
        let tx = Transaction::stage(
            &mut g,
            id,
            &l,
            t,
            &e,
            SyntheticReadback {
                captured: t,
                fronts: &f,
                extents: &e,
            },
            s,
        )
        .unwrap();
        (tx, g, id, l, t)
    }
    fn present(tx: &Transaction, t: Instant) -> PromptReceipt {
        PromptReceipt {
            attempt: tx.id,
            when: t,
            shown: tx.slots.clone(),
        }
    }
    fn black(tx: &Transaction, t: Instant) -> BlackReceipt {
        BlackReceipt {
            attempt: tx.id,
            when: t,
            restored: tx
                .old
                .iter()
                .map(|(r, buf)| (*r, (*buf, n64(102))))
                .collect(),
        }
    }
    #[test]
    fn exact_prompt_is_distinct_from_black_and_never_opens_old_gate() {
        let (mut tx, mut g, id, l, t) = staged();
        assert_eq!(tx.prompt(&l, t, present(&tx, t)), Status::ProtectedPrompt);
        assert!(tx.stage_black(&l, t).is_none());
        assert!(!g.ordinary_input(id, &l, t));
        assert_eq!(tx.invalidate(&l, t), Status::NeedsBlack);
        assert_eq!(tx.stage_black(&l, t).unwrap().len(), 2);
        assert!(tx.stage_black(&l, t).is_none());
        assert_eq!(tx.restored(&l, t, black(&tx, t)), Status::BlackRestored);
        assert!(!g.ordinary_input(id, &l, t));
    }
    #[test]
    fn stage_rejects_missing_prior_coverage_incompatible_extents_and_shared_or_stale_buffers() {
        for kind in 0..7 {
            let (mut g, id, l, t, e, mut f, mut s) = setup();
            match kind {
                0 => {
                    f.remove(&route(2));
                }
                1 => {
                    s.remove(&route(2));
                }
                2 => s.get_mut(&route(2)).unwrap().buffer.size.width = 30,
                3 => s.get_mut(&route(2)).unwrap().buffer.fb = f[&route(1)].framebuffer,
                4 => s.get_mut(&route(2)).unwrap().buffer.fb = s[&route(1)].buffer.fb,
                5 => s.get_mut(&route(2)).unwrap().present = n64(100),
                _ => s.get_mut(&route(2)).unwrap().present = n64(102),
            }
            assert!(Transaction::stage(
                &mut g,
                id,
                &l,
                t,
                &e,
                SyntheticReadback {
                    captured: t,
                    fronts: &f,
                    extents: &e
                },
                s
            )
            .is_err());
            assert!(!g.ordinary_input(id, &l, t));
        }
    }
    #[test]
    fn wrong_missing_or_duplicate_prompt_marks_no_prompt_and_needs_exact_black() {
        for kind in 0..5 {
            let (mut tx, _, _, l, t) = staged();
            let mut r = present(&tx, t);
            match kind {
                0 => {
                    r.shown.remove(&route(2));
                }
                1 => r.shown.get_mut(&route(2)).unwrap().buffer.fb = tx.old[&route(2)].fb,
                2 => r.attempt.serial = n64(9_000_000),
                3 => r.when = t + Duration::from_millis(1),
                _ => assert_eq!(tx.prompt(&l, t, present(&tx, t)), Status::ProtectedPrompt),
            }
            assert_eq!(tx.prompt(&l, t, r), Status::NeedsBlack);
            assert!(tx.stage_black(&l, t).is_some());
        }
    }
    #[test]
    fn rollback_requires_current_live_scope_and_fresh_black_for_every_head() {
        for kind in 0..4 {
            let (mut tx, _, _, mut l, t) = staged();
            tx.invalidate(&l, t);
            if kind == 0 {
                l.lease = n64(99);
                assert!(tx.stage_black(&l, t).is_none());
                assert_eq!(tx.status, Status::ClosedUnknown);
                continue;
            }
            tx.stage_black(&l, t).unwrap();
            let mut r = black(&tx, t);
            match kind {
                1 => {
                    r.restored.remove(&route(2));
                }
                2 => r.restored.get_mut(&route(2)).unwrap().1 = n64(101),
                _ => r.restored.get_mut(&route(2)).unwrap().0 = tx.slots[&route(2)].buffer,
            }
            assert_eq!(tx.restored(&l, t, r), Status::ClosedUnknown);
            assert!(tx.stage_black(&l, t).is_none());
        }
    }
    #[test]
    fn deadline_is_exclusive_in_both_stages_and_rollback_cannot_be_extended() {
        let (mut tx, _, _, l, t) = staged();
        let now = t + PRESENT;
        assert_eq!(tx.prompt(&l, now, present(&tx, now)), Status::NeedsBlack);
        assert!(tx.stage_black(&l, now).is_some());
        let late = now + RECOVERY;
        assert_eq!(
            tx.restored(&l, late, black(&tx, late)),
            Status::ClosedUnknown
        );
    }
}
