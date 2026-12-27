//! Bounded diagnostic timestamps for verified new SHM scene presentations.
//! This is not a frame callback, KMS receipt, or permission to expose a scene.

use std::{io::{self, Write}, num::NonZeroU32};

const CAPACITY: usize = 64;

#[derive(Clone, Copy)]
struct Sample {
    frame: u64,
    time_ns: u64,
    connector: NonZeroU32,
    crtc: NonZeroU32,
    fb: NonZeroU32,
    vblank: u32,
}

pub(super) struct Timeline {
    samples: Vec<Sample>,
}

impl Timeline {
    pub(super) fn new() -> Self {
        Self { samples: Vec::with_capacity(CAPACITY) }
    }

    /// The caller must pass the routed kernel event and call only after
    /// checking that the exact new GBM front is visible under DRM master.
    /// No logging, allocation, or output I/O on the timed path.
    pub(super) fn record_scene(
        &mut self, frame: u64, connector: u32, crtc: u32, fb: u32, vblank: u32,
    ) -> io::Result<()> {
        self.record_at(frame, connector, crtc, fb, vblank, monotonic_ns()?)
    }

    fn record_at(
        &mut self, frame: u64, connector: u32, crtc: u32, fb: u32, vblank: u32, time_ns: u64,
    ) -> io::Result<()> {
        let invalid = || io::Error::other("invalid or full verified scene timeline");
        let sample = Sample {
            frame, time_ns, connector: NonZeroU32::new(connector).ok_or_else(invalid)?,
            crtc: NonZeroU32::new(crtc).ok_or_else(invalid)?,
            fb: NonZeroU32::new(fb).ok_or_else(invalid)?, vblank,
        };
        if self.samples.len() >= CAPACITY || frame < 2 || time_ns == 0 ||
            self.samples.last().is_some_and(|last|
                last.frame >= frame || last.time_ns >= time_ns ||
                last.connector != sample.connector || last.crtc != sample.crtc)
        {
            return Err(invalid());
        }
        self.samples.push(sample);
        Ok(())
    }

    /// Emit only once the diagnostic has restored the console successfully.
    pub(super) fn emit(self, mut out: impl Write) -> io::Result<()> {
        if self.samples.is_empty() {
            return Err(io::Error::other("verified scene timeline is empty"));
        }
        for s in &self.samples {
            writeln!(out, "MELANIA_NATIVE_SCENE_PRESENTATION frame={} monotonic_ns={} connector={} crtc={} fb={} vblank={}",
                s.frame, s.time_ns, s.connector, s.crtc, s.fb, s.vblank)?;
        }
        writeln!(out, "MELANIA_NATIVE_SCENE_TIMELINE_CLOCK=CLOCK_MONOTONIC samples={}", self.samples.len())
    }
}

fn monotonic_ns() -> io::Result<u64> {
    let mut stamp = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    // CLOCK_MONOTONIC is the clock used by the Linux /proc sampler.
    if unsafe { libc::clock_gettime(libc::CLOCK_MONOTONIC, &mut stamp) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let invalid = || io::Error::other("monotonic timestamp is out of range");
    let seconds = u64::try_from(stamp.tv_sec).map_err(|_| invalid())?;
    let nanos = u64::try_from(stamp.tv_nsec).map_err(|_| invalid())?;
    if nanos >= 1_000_000_000 { return Err(invalid()); }
    seconds.checked_mul(1_000_000_000)
        .and_then(|seconds| seconds.checked_add(nanos)).ok_or_else(invalid)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_legacy_modeset_and_unordered_or_reassigned_samples() {
        let mut t = Timeline::new();
        assert!(t.record_at(1,2,3,4,0,9).is_err());
        t.record_at(2,2,3,4,0,90).unwrap();
        assert!(t.record_at(2,2,3,5,0,91).is_err());
        assert!(t.record_at(3,2,3,5,0,90).is_err());
        assert!(t.record_at(3,2,9,5,0,91).is_err());
        assert!(t.record_at(3,0,3,5,0,91).is_err());
        t.record_at(3,2,3,5,0,91).unwrap();
        let mut text = vec![];
        t.emit(&mut text).unwrap();
        let log = String::from_utf8(text).unwrap();
        assert!(log.contains("frame=3 monotonic_ns=91 connector=2 crtc=3 fb=5 vblank=0"));
        assert!(log.ends_with("CLOCK_MONOTONIC samples=2\n"));
    }

    #[test]
    fn bounded_buffer_refuses_overflow_and_empty_output() {
        assert!(Timeline::new().emit(io::sink()).is_err());
        let mut t=Timeline::new();
        for n in 2..=(CAPACITY as u64 + 1) {
            t.record_at(n,2,3,4,0,n).unwrap();
        }
        assert!(t.record_at(CAPACITY as u64+2,2,3,4,0,CAPACITY as u64+2).is_err());
        assert_eq!(t.samples.len(),CAPACITY);
        assert!(monotonic_ns().unwrap()>0);
    }
}
