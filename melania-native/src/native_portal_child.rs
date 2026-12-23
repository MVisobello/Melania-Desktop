//! Draft: process ownership and bounded retirement for native vendor portals.
//! Not wired into the compositor. Call only after verified login, socket and
//! absent well-known bus name, then track the exact child in peer admission.
//! Linux pidfds ensure that retirement cannot signal a recycled PID.
use std::{
    io, os::fd::{AsRawFd, FromRawFd, OwnedFd},
    process::{Child, Command, ExitStatus},
    time::{Duration, Instant},
};

const GRACE: Duration = Duration::from_secs(2);
const FORCE_WAIT: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Retiring {
    Running,
    Graceful(Instant),
    Forced(Instant),
}

pub(super) enum Retirement {
    Waiting,
    Reaped(ExitStatus),
    // Do not launch the fallback on a timeout or claim release of the name.
    DeadlineExceeded,
}

pub(super) struct OwnedNativePortal {
    child: Option<Child>,
    pidfd: OwnedFd,
    retirement: Retiring,
    exit: Option<ExitStatus>,
}

fn open_pidfd(pid: u32) -> io::Result<OwnedFd> {
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid as libc::pid_t, 0u32) };
    if fd < 0 { return Err(io::Error::last_os_error()); }
    // SAFETY: successful pidfd_open returns a newly owned descriptor.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as i32) })
}

fn signal_pidfd(fd: &OwnedFd, signal: libc::c_int) -> io::Result<()> {
    let rc = unsafe {
        libc::syscall(libc::SYS_pidfd_send_signal, fd.as_raw_fd(), signal,
            std::ptr::null::<libc::siginfo_t>(), 0u32)
    };
    if rc == 0 { return Ok(()); }
    let err = io::Error::last_os_error();
    // ESRCH means the exact process is no longer signalable. It still must
    // be reaped by the owning Child; do not treat this as proof of retirement.
    if err.raw_os_error() == Some(libc::ESRCH) { Ok(()) } else { Err(err) }
}

impl OwnedNativePortal {
    /// This does not authorize a launch. The verified session controller
    /// provides an immutable vendor Command, checks bus ownership before and
    /// after actual spawn, and pumps the Wayland event loop throughout.
    pub(super) fn spawn(command: &mut Command) -> io::Result<Self> {
        let mut child = command.spawn()?;
        let pidfd = match open_pidfd(child.id()) {
            Ok(fd) => fd,
            Err(e) => {
                // Still our unreaped direct child; never a PID from a bus
                // reply. Do not retain an untracked child on missing pidfd.
                let _ = child.kill();
                let _ = child.wait();
                return Err(e);
            }
        };
        Ok(Self { child: Some(child), pidfd, retirement: Retiring::Running, exit: None })
    }

    pub(super) fn live_pid(&mut self) -> io::Result<Option<u32>> {
        if self.retirement != Retiring::Running || self.reap_nonblocking()?.is_some() {
            return Ok(None);
        }
        Ok(self.child.as_ref().map(Child::id))
    }

    fn reap_nonblocking(&mut self) -> io::Result<Option<ExitStatus>> {
        if let Some(exit) = self.exit { return Ok(Some(exit)); }
        let Some(child) = self.child.as_mut() else { return Ok(None) };
        if let Some(exit) = child.try_wait()? {
            self.child = None;
            self.exit = Some(exit);
            return Ok(Some(exit));
        }
        Ok(None)
    }

    /// Stop accepting this child's new privileged peers immediately before
    /// calling; do not touch any foreign well-known name owner.
    pub(super) fn begin_retirement(&mut self, now: Instant) -> io::Result<()> {
        if self.retirement != Retiring::Running || self.reap_nonblocking()?.is_some() {
            return Ok(());
        }
        signal_pidfd(&self.pidfd, libc::SIGTERM)?;
        self.retirement = Retiring::Graceful(now + GRACE);
        Ok(())
    }

    /// Nonblocking; call from the existing event-loop timer while processing
    /// DRM, client disconnections and D-Bus observations. Reaped is not
    /// enough for fallback: separately verify release of this service name.
    pub(super) fn poll_retirement(&mut self, now: Instant) -> io::Result<Retirement> {
        if let Some(exit) = self.reap_nonblocking()? {
            return Ok(Retirement::Reaped(exit));
        }
        match self.retirement {
            Retiring::Running => Err(io::Error::new(io::ErrorKind::InvalidInput,
                "portal retirement has not begun")),
            Retiring::Graceful(deadline) if now >= deadline => {
                signal_pidfd(&self.pidfd, libc::SIGKILL)?;
                self.retirement = Retiring::Forced(now + FORCE_WAIT);
                Ok(Retirement::Waiting)
            }
            Retiring::Forced(deadline) if now >= deadline => Ok(Retirement::DeadlineExceeded),
            _ => Ok(Retirement::Waiting),
        }
    }
}

impl Drop for OwnedNativePortal {
    fn drop(&mut self) {
        // Normal lifecycle reaps via poll_retirement; last-resort cleanup is
        // only for unwinding and never signals a process by a D-Bus supplied PID.
        if self.child.is_none() { return; }
        let _ = signal_pidfd(&self.pidfd, libc::SIGKILL);
        if let Some(mut child) = self.child.take() {
            // Do not block the compositor event loop during unwinding.
            // If spawning the reaper fails, the process is still signaled;
            // session teardown must not claim that it has been reaped.
            let _ = std::thread::Builder::new().name("melania-portal-reaper".into())
                .spawn(move || { let _ = child.wait(); });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_owned_child_is_signalled_and_reaped() {
        let mut other = Command::new("/bin/sleep").arg("30").spawn().unwrap();
        let mut command = Command::new("/bin/sleep");
        command.arg("30");
        let mut owned = OwnedNativePortal::spawn(&mut command).unwrap();
        assert_ne!(owned.live_pid().unwrap(), Some(other.id()));
        owned.begin_retirement(Instant::now()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let now=Instant::now();
            match owned.poll_retirement(now).unwrap() {
                Retirement::Reaped(_) => break,
                Retirement::DeadlineExceeded => panic!("owned child did not retire"),
                Retirement::Waiting if now < deadline => std::thread::sleep(Duration::from_millis(10)),
                Retirement::Waiting => panic!("retirement did not finish in bound"),
            }
        }
        assert!(other.try_wait().unwrap().is_none());
        other.kill().unwrap();
        other.wait().unwrap();
    }
}
