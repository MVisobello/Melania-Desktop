//! Separate bounded raw byte reader for the unwired disposable diagnostic.
//! No default runtime caller. Do not select this while drm-rs or any other
//! reader/flip submitter can still consume or queue events on the same OFD.
use std::{num::NonZeroU64, os::fd::BorrowedFd, time::Instant};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ReadError {
    Scope,
    Deadline,
    Descriptor,
    Kernel(i32),
    Unexpected,
    Eof,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PollState {
    Idle,
    Ready,
}

// Contract supplied by the future same in-process worker, not a requester.
// It must pin the original lease and exclusive event reader as one epoch,
// check the registered nonblocking descriptor and react to seat changes.
trait ReaderOps {
    fn exclusive(&mut self, fd: BorrowedFd<'_>) -> Option<NonZeroU64>;
    fn now(&mut self) -> Instant;
    fn poll(&mut self, fd: BorrowedFd<'_>, milliseconds: i32) -> Result<PollState, ReadError>;
    fn read(&mut self, fd: BorrowedFd<'_>, out: &mut [u8; 64]) -> Result<usize, ReadError>;
}

fn current(
    ops: &mut impl ReaderOps,
    fd: BorrowedFd<'_>,
    expected: NonZeroU64,
    deadline: Instant,
) -> Result<(), ReadError> {
    if ops.now() >= deadline {
        return Err(ReadError::Deadline);
    }
    if ops.exclusive(fd) != Some(expected) {
        return Err(ReadError::Scope);
    }
    Ok(())
}

fn read_exact_batch(
    ops: &mut impl ReaderOps,
    fd: BorrowedFd<'_>,
    expected: NonZeroU64,
    deadline: Instant,
    out: &mut [u8; 64],
) -> Result<usize, ReadError> {
    loop {
        current(ops, fd, expected, deadline)?;
        // Floor, then refuse the sub-millisecond interval rather than
        // rounding up beyond the existing deadline or spinning on poll(0).
        let remaining = deadline.saturating_duration_since(ops.now()).as_millis();
        if remaining == 0 {
            return Err(ReadError::Deadline);
        }
        let ready = ops.poll(fd, remaining.min(16) as i32)?;
        current(ops, fd, expected, deadline)?;
        if ready == PollState::Idle {
            continue;
        }
        let size = ops.read(fd, out)?;
        current(ops, fd, expected, deadline)?;
        return match size {
            0 => Err(ReadError::Eof),
            1..=64 => Ok(size),
            _ => Err(ReadError::Unexpected),
        };
    }
}

fn quiet_now(
    ops: &mut impl ReaderOps,
    fd: BorrowedFd<'_>,
    expected: NonZeroU64,
    deadline: Instant,
) -> Result<bool, ReadError> {
    current(ops, fd, expected, deadline)?;
    let ready = ops.poll(fd, 0)?;
    current(ops, fd, expected, deadline)?;
    Ok(ready == PollState::Idle)
}

#[cfg(all(
    feature = "diagnostic-tagged-drm",
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
impl<F: FnMut(BorrowedFd<'_>) -> Option<NonZeroU64>> ReaderOps for LinuxReader<F> {
    fn exclusive(&mut self, fd: BorrowedFd<'_>) -> Option<NonZeroU64> {
        (self.live)(fd)
    }

    fn now(&mut self) -> Instant {
        Instant::now()
    }

    fn poll(&mut self, fd: BorrowedFd<'_>, ms: i32) -> Result<PollState, ReadError> {
        use rustix::event::{poll, PollFd, PollFlags};
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, ms).map_err(|e| ReadError::Kernel(e.raw_os_error()))? {
            0 if fds[0].revents().is_empty() => Ok(PollState::Idle),
            1 if fds[0].revents() == PollFlags::IN => Ok(PollState::Ready),
            _ => Err(ReadError::Descriptor),
        }
    }

    fn read(&mut self, fd: BorrowedFd<'_>, out: &mut [u8; 64]) -> Result<usize, ReadError> {
        // Check the real borrowed descriptor, never change its flags. The
        // worker contract prohibits concurrent F_SETFL on this OFD.
        use rustix::fs::{fcntl_getfl, OFlags};
        let flags = fcntl_getfl(fd).map_err(|e| ReadError::Kernel(e.raw_os_error()))?;
        if !flags.contains(OFlags::NONBLOCK) {
            return Err(ReadError::Descriptor);
        }
        rustix::io::read(fd, out).map_err(|e| ReadError::Kernel(e.raw_os_error()))
    }
}

#[cfg(all(
    feature = "diagnostic-tagged-drm",
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
pub(crate) struct LinuxReader<F> {
    live: F,
}

#[cfg(all(
    feature = "diagnostic-tagged-drm",
    target_os = "linux",
    target_arch = "x86_64",
    target_pointer_width = "64"
))]
impl<F: FnMut(BorrowedFd<'_>) -> Option<NonZeroU64>> LinuxReader<F> {
    pub(crate) fn new(live: F) -> Self {
        Self { live }
    }
    pub(crate) fn read_batch(
        &mut self,
        fd: BorrowedFd<'_>,
        expected: NonZeroU64,
        deadline: Instant,
        out: &mut [u8; 64],
    ) -> Result<usize, ReadError> {
        read_exact_batch(self, fd, expected, deadline, out)
    }
    pub(crate) fn quiet(
        &mut self,
        fd: BorrowedFd<'_>,
        expected: NonZeroU64,
        deadline: Instant,
    ) -> Result<bool, ReadError> {
        quiet_now(self, fd, expected, deadline)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{os::fd::AsFd, time::Duration};
    struct Mock {
        at: Instant,
        scope: Option<NonZeroU64>,
        after_poll_lost: bool,
        after_read_lost: bool,
        idle: bool,
        size: usize,
        reads: usize,
        polls: Vec<i32>,
    }
    impl Mock {
        fn new() -> Self {
            Self {
                at: Instant::now(),
                scope: Some(tag()),
                after_poll_lost: false,
                after_read_lost: false,
                idle: false,
                size: 32,
                reads: 0,
                polls: vec![],
            }
        }
    }
    fn tag() -> NonZeroU64 {
        NonZeroU64::new(192).unwrap()
    }
    impl ReaderOps for Mock {
        fn exclusive(&mut self, _: BorrowedFd<'_>) -> Option<NonZeroU64> {
            self.scope
        }
        fn now(&mut self) -> Instant {
            self.at
        }
        fn poll(&mut self, _: BorrowedFd<'_>, ms: i32) -> Result<PollState, ReadError> {
            self.polls.push(ms);
            if self.after_poll_lost {
                self.scope = None;
            }
            if self.idle {
                self.at += Duration::from_millis(ms as u64);
                Ok(PollState::Idle)
            } else {
                Ok(PollState::Ready)
            }
        }
        fn read(&mut self, _: BorrowedFd<'_>, out: &mut [u8; 64]) -> Result<usize, ReadError> {
            self.reads += 1;
            if self.after_read_lost {
                self.scope = None;
            }
            out[0] = 42;
            Ok(self.size)
        }
    }
    #[test]
    fn exclusive_reader_before_poll_after_poll_and_after_read() {
        let (s, _) = std::os::unix::net::UnixStream::pair().unwrap();
        for case in 0..3 {
            let mut k = Mock::new();
            match case {
                0 => k.scope = None,
                1 => k.after_poll_lost = true,
                _ => k.after_read_lost = true,
            }
            let deadline = k.at + Duration::from_millis(100);
            assert_eq!(
                read_exact_batch(&mut k, s.as_fd(), tag(), deadline, &mut [0; 64]),
                Err(ReadError::Scope)
            );
            assert_eq!(k.reads, usize::from(case == 2));
            if case == 0 {
                assert!(k.polls.is_empty());
            }
        }
    }
    #[test]
    fn quiet_never_reads_and_bounded_reads_do_not_restart_absolute_timer() {
        let (s, _) = std::os::unix::net::UnixStream::pair().unwrap();
        let mut k = Mock::new();
        let deadline = k.at + Duration::from_millis(36);
        assert_eq!(quiet_now(&mut k, s.as_fd(), tag(), deadline), Ok(false));
        assert_eq!(k.reads, 0);
        k.idle = true;
        assert_eq!(
            read_exact_batch(&mut k, s.as_fd(), tag(), deadline, &mut [0; 64]),
            Err(ReadError::Deadline)
        );
        assert_eq!(k.polls, [0, 16, 16, 4]);
        assert_eq!(k.reads, 0);
    }
    #[test]
    fn exactly_one_nonblocking_batch_or_no_receipt() {
        let (s, _) = std::os::unix::net::UnixStream::pair().unwrap();
        for (size, want) in [
            (0, Err(ReadError::Eof)),
            (32, Ok(32)),
            (64, Ok(64)),
            (65, Err(ReadError::Unexpected)),
        ] {
            let mut k = Mock::new();
            k.size = size;
            let deadline = k.at + Duration::from_millis(36);
            assert_eq!(
                read_exact_batch(&mut k, s.as_fd(), tag(), deadline, &mut [0; 64]),
                want
            );
            assert_eq!(k.reads, 1);
        }
    }
}
