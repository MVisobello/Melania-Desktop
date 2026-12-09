//! Offline control-plane seam, not a DRM reader or ioctl implementation.
//!
//! Linux v6.8 include/uapi/drm/drm.h: drm_event_vblank represents
//! DRM_EVENT_FLIP_COMPLETE. Native byte order: type/length u32, user_data
//! u64, tv_sec/tv_usec/sequence/crtc_id u32. Use the actual crtc_id, never
//! drm-rs's user_data-as-CRTC legacy fallback.
//! No resource handoff, authorization, protocol or release is provided.

use std::{
    num::{NonZeroU32, NonZeroU64},
    time::Instant,
};

const FLIP_COMPLETE: u32 = 0x02;
const RECORD: usize = 32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PairError {
    Reader,
    Deadline,
    Submit,
    Batch,
    Foreign,
    Duplicate,
    Tail,
    Readback,
    Used,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Flip {
    pub(crate) crtc: NonZeroU32,
    pub(crate) sequence: u32,
}

fn decode(record: &[u8], submission: NonZeroU64) -> Result<Flip, PairError> {
    if record.len() != RECORD {
        return Err(PairError::Batch);
    }
    let u32_at = |i| u32::from_ne_bytes(record[i..i + 4].try_into().unwrap());
    if u32_at(0) != FLIP_COMPLETE || u32_at(4) as usize != RECORD || u32_at(20) >= 1_000_000 {
        return Err(PairError::Batch);
    }
    if u64::from_ne_bytes(record[8..16].try_into().unwrap()) != submission.get() {
        return Err(PairError::Foreign);
    }
    Ok(Flip {
        crtc: NonZeroU32::new(u32_at(28)).ok_or(PairError::Foreign)?,
        sequence: u32_at(24),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct OwnedFlipRoute {
    pub(crate) crtc: NonZeroU32,
    pub(crate) before: NonZeroU32,
    pub(crate) to: NonZeroU32,
}

/// Read methods may only be implemented against a worker-owned **exclusive**
/// event reader held through the complete attempt. A generation means proven
/// current lease + single idle-channel reader, not merely a raw FD. A
/// separate non-consuming quiet check verifies that no events are pending.
/// Any failure, including EINVAL on submit until classified by real code,
/// is ambiguous here. Neither this trait nor a positive fixture opens a DRM
/// path, assumes pixel content, or proves session admission.
pub(crate) trait PairBackend {
    fn exclusive_generation(&mut self) -> Option<NonZeroU64>;
    fn now(&mut self) -> Instant;
    fn submit(&mut self, submission: NonZeroU64, routes: [OwnedFlipRoute; 2]) -> Result<(), ()>;
    /// One bounded nonempty kernel read, or error/timeout. Do not retry
    /// beyond deadline, and do not coalesce multiple syscall results.
    fn read_batch(&mut self, deadline: Instant, storage: &mut [u8; 64]) -> Result<usize, ()>;
    /// Non-consuming check that no further DRM record is pending.
    fn quiet(&mut self) -> Result<bool, ()>;
    /// Recheck complete active cohort, exact routes and current source mode.
    fn verify_readback(&mut self, routes: [OwnedFlipRoute; 2]) -> Result<bool, ()>;
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct TaggedPairReceipt {
    pub(crate) submission: NonZeroU64,
    pub(crate) reader_generation: NonZeroU64,
    pub(crate) events: [Flip; 2],
}

/// Keep resources in the worker's existing lease lifetime, not a Result that
/// can accidentally drop fronts on `?`. Repeated calls and failed receipts do
/// not remove them. Destruction of the worker slot itself requires separate,
/// genuinely verified retirement; that outer lifecycle is deliberately absent.
pub(crate) struct PinnedPair<R> {
    _resources: R,
    used: bool,
}

impl<R> PinnedPair<R> {
    pub(crate) fn new(resources: R) -> Self {
        Self {
            _resources: resources,
            used: false,
        }
    }

    pub(crate) fn execute(
        &mut self,
        backend: &mut impl PairBackend,
        reader: NonZeroU64,
        submission: NonZeroU64,
        routes: [OwnedFlipRoute; 2],
        deadline: Instant,
    ) -> Result<TaggedPairReceipt, PairError> {
        if std::mem::replace(&mut self.used, true) {
            return Err(PairError::Used);
        }
        let [a, b] = routes;
        if a.crtc == b.crtc
            || a.before == b.before
            || a.to == b.to
            || [a.before, b.before]
                .iter()
                .any(|old| *old == a.to || *old == b.to)
        {
            return Err(PairError::Foreign);
        }
        let fresh = |backend: &mut dyn PairBackend| {
            if backend.now() >= deadline {
                return Err(PairError::Deadline);
            }
            if backend.exclusive_generation() != Some(reader) {
                return Err(PairError::Reader);
            }
            Ok(())
        };
        fresh(backend)?;
        if backend.quiet() != Ok(true) {
            return Err(PairError::Tail);
        }
        fresh(backend)?;
        backend
            .submit(submission, routes)
            .map_err(|()| PairError::Submit)?;
        let mut events = [None; 2];
        for _ in 0..2 {
            fresh(backend)?;
            let mut storage = [0; 64];
            let bytes = backend
                .read_batch(deadline, &mut storage)
                .map_err(|()| PairError::Batch)?;
            fresh(backend)?;
            if bytes != RECORD && bytes != 2 * RECORD {
                return Err(PairError::Batch);
            }
            for record in storage[..bytes].chunks_exact(RECORD) {
                let event = decode(record, submission)?;
                let index = routes
                    .iter()
                    .position(|r| r.crtc == event.crtc)
                    .ok_or(PairError::Foreign)?;
                if events[index].replace(event).is_some() {
                    return Err(PairError::Duplicate);
                }
            }
            if let [Some(a), Some(b)] = events {
                if backend.quiet() != Ok(true) {
                    return Err(PairError::Tail);
                }
                fresh(backend)?;
                if backend.verify_readback(routes) != Ok(true) {
                    return Err(PairError::Readback);
                }
                fresh(backend)?;
                if backend.quiet() != Ok(true) {
                    return Err(PairError::Tail);
                }
                fresh(backend)?;
                return Ok(TaggedPairReceipt {
                    submission,
                    reader_generation: reader,
                    events: [a, b],
                });
            }
        }
        Err(PairError::Batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{cell::Cell, collections::VecDeque, rc::Rc, time::Duration};

    const COOKIE: u64 = 0xfedc_ba98_7654_3210;
    fn tag(v: u64) -> NonZeroU64 {
        v.try_into().unwrap()
    }
    fn id(v: u32) -> NonZeroU32 {
        v.try_into().unwrap()
    }
    fn flip(crtc: u32, cookie: u64) -> Vec<u8> {
        let mut b = Vec::new();
        for v in [FLIP_COMPLETE, RECORD as u32] {
            b.extend(v.to_ne_bytes());
        }
        b.extend(cookie.to_ne_bytes());
        // Linux CRTC sequence can be equal or wrap; do not infer identity.
        for v in [0u32, 999_999, 0, crtc] {
            b.extend(v.to_ne_bytes());
        }
        b
    }
    fn routes() -> [OwnedFlipRoute; 2] {
        [11, 12].map(|i| OwnedFlipRoute {
            crtc: id(i),
            before: id(i + 10),
            to: id(i + 20),
        })
    }
    struct Mock {
        at: Instant,
        batches: VecDeque<Vec<u8>>,
        reader: Option<NonZeroU64>,
        check: bool,
        submit_ok: bool,
        lose_on_read: bool,
        readable_tail: bool,
        preexisting: bool,
        read_delay: Duration,
        events: Vec<&'static str>,
    }
    impl Mock {
        fn new(batches: Vec<Vec<u8>>) -> Self {
            Self {
                at: Instant::now(),
                batches: batches.into(),
                reader: Some(tag(3)),
                check: true,
                submit_ok: true,
                lose_on_read: false,
                readable_tail: false,
                preexisting: false,
                read_delay: Duration::ZERO,
                events: vec![],
            }
        }
    }
    impl PairBackend for Mock {
        fn exclusive_generation(&mut self) -> Option<NonZeroU64> {
            self.reader
        }
        fn now(&mut self) -> Instant {
            self.at
        }
        fn submit(&mut self, cookie: NonZeroU64, selected: [OwnedFlipRoute; 2]) -> Result<(), ()> {
            self.events.push("submit");
            assert_eq!(cookie, tag(COOKIE));
            assert_eq!(selected, routes());
            self.submit_ok.then_some(()).ok_or(())
        }
        fn read_batch(&mut self, _: Instant, storage: &mut [u8; 64]) -> Result<usize, ()> {
            self.events.push("read");
            self.at += self.read_delay;
            if self.lose_on_read {
                self.reader = None;
            }
            let bytes = self.batches.pop_front().ok_or(())?;
            if bytes.len() <= storage.len() {
                storage[..bytes.len()].copy_from_slice(&bytes);
            }
            Ok(bytes.len())
        }
        fn quiet(&mut self) -> Result<bool, ()> {
            self.events.push("poll");
            Ok(!self.preexisting && (!self.readable_tail || !self.events.contains(&"read")))
        }
        fn verify_readback(&mut self, selected: [OwnedFlipRoute; 2]) -> Result<bool, ()> {
            self.events.push("readback");
            assert_eq!(selected, routes());
            Ok(self.check)
        }
    }
    struct Resource(Rc<Cell<usize>>);
    impl Drop for Resource {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    fn attempt(backend: &mut Mock, expected: Result<(), PairError>) {
        let released = Rc::new(Cell::new(0));
        let mut worker = PinnedPair::new([
            Resource(released.clone()),
            Resource(released.clone()),
            Resource(released.clone()),
            Resource(released.clone()),
        ]);
        let deadline = backend.at + Duration::from_secs(2);
        let got = worker.execute(backend, tag(3), tag(COOKIE), routes(), deadline);
        assert_eq!(got.as_ref().map(|_| ()).map_err(|e| *e), expected);
        if let Ok(receipt) = got {
            assert_eq!(receipt.events.map(|e| e.crtc), [id(11), id(12)]);
            assert_eq!(receipt.submission, tag(COOKIE));
        }
        assert_eq!(
            released.get(),
            0,
            "all original and candidate owners remain pinned"
        );
        let operations = backend.events.clone();
        assert_eq!(
            worker.execute(backend, tag(3), tag(COOKIE), routes(), deadline),
            Err(PairError::Used)
        );
        assert_eq!(backend.events, operations);
        // Only the test can dispose of fake BOs; no runtime owner is created.
        drop(worker);
        assert_eq!(released.get(), 4);
    }

    #[test]
    fn exact_reversed_pair_split_or_same_batch() {
        for batches in [
            vec![flip(12, COOKIE), flip(11, COOKIE)],
            vec![[flip(12, COOKIE), flip(11, COOKIE)].concat()],
        ] {
            let mut k = Mock::new(batches);
            attempt(&mut k, Ok(()));
            assert_eq!(k.events[0..3], ["poll", "submit", "read"]);
            assert_eq!(k.events[k.events.len() - 3..], ["poll", "readback", "poll"]);
        }
    }
    #[test]
    fn parser_fails_on_stale_unknown_zero_crtc_truncated_and_trailing() {
        let mut unknown = flip(11, COOKIE);
        unknown[..4].copy_from_slice(&1u32.to_ne_bytes());
        let mut bad_size = flip(11, COOKIE);
        bad_size[4..8].copy_from_slice(&24u32.to_ne_bytes());
        let mut bad_time = flip(11, COOKIE);
        bad_time[20..24].copy_from_slice(&1_000_000u32.to_ne_bytes());
        for (frame, e) in [
            (unknown, PairError::Batch),
            (bad_size, PairError::Batch),
            (bad_time, PairError::Batch),
            (flip(11, COOKIE & 0xffff_ffff), PairError::Foreign),
            (flip(0, COOKIE), PairError::Foreign),
            (flip(99, COOKIE), PairError::Foreign),
            (flip(11, COOKIE)[..31].to_vec(), PairError::Batch),
            (
                [flip(11, COOKIE), flip(12, COOKIE), vec![0]].concat(),
                PairError::Batch,
            ),
        ] {
            attempt(&mut Mock::new(vec![frame]), Err(e));
        }
    }
    #[test]
    fn preexisting_events_are_not_consumed_and_deadline_is_absolute() {
        let pair = vec![[flip(11, COOKIE), flip(12, COOKIE)].concat()];
        let mut busy = Mock::new(pair.clone());
        busy.preexisting = true;
        attempt(&mut busy, Err(PairError::Tail));
        assert_eq!(busy.events, ["poll"]);
        let mut slow = Mock::new(pair);
        slow.read_delay = Duration::from_secs(2);
        attempt(&mut slow, Err(PairError::Deadline));
        assert!(!slow.events.contains(&"readback"));
    }

    #[test]
    fn ambiguous_hardware_and_scope_loss_retain_both_front_cohorts() {
        let pair = vec![[flip(11, COOKIE), flip(12, COOKIE)].concat()];
        attempt(
            &mut Mock::new(vec![flip(11, COOKIE)]),
            Err(PairError::Batch),
        );
        attempt(
            &mut Mock::new(vec![flip(11, COOKIE), flip(11, COOKIE)]),
            Err(PairError::Duplicate),
        );
        for (case, error) in [
            (0, PairError::Reader),
            (1, PairError::Reader),
            (2, PairError::Submit),
            (3, PairError::Readback),
            (4, PairError::Tail),
        ] {
            let mut k = Mock::new(pair.clone());
            match case {
                0 => k.reader = None,
                1 => k.lose_on_read = true,
                2 => k.submit_ok = false,
                3 => k.check = false,
                _ => k.readable_tail = true,
            }
            attempt(&mut k, Err(error));
            if case == 0 {
                assert!(k.events.is_empty());
            }
            if case == 1 {
                assert!(!k.events.contains(&"readback"));
            }
            if case == 2 {
                assert!(!k.events.contains(&"read"));
            }
        }
    }
}
