//! Test-only evidence adapter: no listener, child spawn, secret FD, lock event
//! or normal session entry is created by these functions. The compositor
//! would have to own the private accept path and process lifetime exclusively.
//! Scope: amd64 with SO_PEERPIDFD (Linux 6.5+). Stock Debian Bookworm 6.1
//! therefore cannot use this candidate; a separate equivalently proven path
//! would be required, never a silent integer-PID fallback. Pidfds attest
//! lifetime, not the executable's trust or permission to pass a socket;
//! reviewed launcher policy and owned socket lifetime must precede any use.
use super::{Admission, OwnedSpawn, Peer, PrivatePeer};
use smithay::reexports::wayland_server::{
    backend::{ClientData, ClientId, DisconnectReason},
    Client, DisplayHandle,
};
use std::{
    io,
    num::{NonZeroU32, NonZeroU64},
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::net::UnixStream,
    },
    process::Child,
    sync::{
        atomic::{AtomicBool, AtomicU64, Ordering},
        Arc,
    },
    time::Instant,
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

static NEXT: AtomicU64 = AtomicU64::new(1);
fn serial() -> Result<NonZeroU64> {
    let mut current = NEXT.load(Ordering::Relaxed);
    loop {
        let next = current.checked_add(1).ok_or("locker witness exhausted")?;
        match NEXT.compare_exchange_weak(current, next, Ordering::Relaxed, Ordering::Relaxed) {
            Ok(_) => {
                return NonZeroU64::new(current).ok_or_else(|| "invalid locker witness".into())
            }
            Err(actual) => current = actual,
        }
    }
}

fn alive(fd: &OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: fd.as_raw_fd(),
        events: libc::POLLIN,
        revents: 0,
    };
    // SAFETY: poll refers to the one initialized stack element; zero timeout.
    (unsafe { libc::poll(&mut poll, 1, 0) }) == 0 && poll.revents == 0
}

struct OwnedProcess<'a> {
    child: &'a mut Child,
    fd: OwnedFd,
    pid: NonZeroU32,
    birth: NonZeroU64,
}
impl<'a> OwnedProcess<'a> {
    fn pin(child: &'a mut Child) -> Result<Self> {
        let pid = NonZeroU32::new(child.id())
            .filter(|v| v.get() > 1)
            .ok_or("invalid spawned locker PID")?;
        if child.try_wait()?.is_some() {
            return Err("locker child already exited".into());
        }
        // SAFETY: numeric checked PID, reserved flags zero, returned descriptor is owned.
        let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid.get(), 0) };
        if fd < 0 {
            return Err(io::Error::last_os_error().into());
        }
        let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
        let mut process = Self {
            child,
            fd,
            pid,
            birth: serial()?,
        };
        process.require_live()?;
        Ok(process)
    }
    fn require_live(&mut self) -> Result<()> {
        if self.child.try_wait()?.is_some() || !alive(&self.fd) {
            return Err("spawned locker no longer live".into());
        }
        Ok(())
    }
}

// Linux amd64 SO_PEERPIDFD from the socket UAPI, not child fd access.
// Unlike numeric PID alone, this retains the identity stored on connection.
// Refuse on older kernels; never accept an old/reused PID fallback here.
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
fn kernel_peer(stream: &UnixStream) -> Result<(NonZeroU32, NonZeroU32, OwnedFd)> {
    const SO_PEERPIDFD: libc::c_int = 77;
    let mut creds = libc::ucred {
        pid: 0,
        uid: 0,
        gid: 0,
    };
    let mut len = std::mem::size_of_val(&creds) as libc::socklen_t;
    // SAFETY: output storage and both size pointers have the exact Linux structures.
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            (&mut creds as *mut libc::ucred).cast(),
            &mut len,
        )
    };
    if status != 0 || len as usize != std::mem::size_of_val(&creds) {
        return Err("no kernel peer credentials".into());
    }
    let pid = u32::try_from(creds.pid)
        .ok()
        .and_then(NonZeroU32::new)
        .filter(|p| p.get() > 1)
        .ok_or("invalid peer PID")?;
    let uid = NonZeroU32::new(creds.uid).ok_or("root peer prohibited")?;
    let mut raw: libc::c_int = -1;
    let mut len = std::mem::size_of_val(&raw) as libc::socklen_t;
    let status = unsafe {
        libc::getsockopt(
            stream.as_raw_fd(),
            libc::SOL_SOCKET,
            SO_PEERPIDFD,
            (&mut raw as *mut libc::c_int).cast(),
            &mut len,
        )
    };
    if status != 0 || raw < 0 {
        return Err("kernel did not provide peer pidfd".into());
    }
    // SAFETY: Linux allocated this fd for the successful SO_PEERPIDFD operation.
    let fd = unsafe { OwnedFd::from_raw_fd(raw) };
    if len as usize != std::mem::size_of_val(&raw) {
        return Err("invalid peer pidfd response".into());
    }
    let flags = unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) };
    if flags < 0 || flags & libc::FD_CLOEXEC == 0 || !alive(&fd) {
        return Err("peer pidfd is not a live private witness".into());
    }
    Ok((pid, uid, fd))
}
#[cfg(not(all(target_os = "linux", target_arch = "x86_64")))]
fn kernel_peer(_: &UnixStream) -> Result<(NonZeroU32, NonZeroU32, OwnedFd)> {
    Err("peer pidfd UAPI unsupported by this adapter".into())
}

#[derive(Default)]
struct ClientMarker {
    disconnected: AtomicBool,
}
impl ClientData for ClientMarker {
    fn disconnected(&self, _: ClientId, _: DisconnectReason) {
        self.disconnected.store(true, Ordering::Release);
    }
}

struct Adopted<'a> {
    process: OwnedProcess<'a>,
    socket_peer: OwnedFd,
    peer: Peer,
    client: ClientId,
    marker: Arc<ClientMarker>,
}

impl<'a> Adopted<'a> {
    fn from_private_accept(
        mut process: OwnedProcess<'a>,
        stream: UnixStream,
        handle: &mut DisplayHandle,
        uid: NonZeroU32,
    ) -> Result<(Self, Client)> {
        process.require_live()?;
        let (pid, observed_uid, socket_peer) = kernel_peer(&stream)?;
        // Both witnesses must be live, one held since owned spawn and one tied
        // to connect. That prevents treating a stale socket's reused numeric
        // PID as the currently spawned child.
        if pid != process.pid || uid != observed_uid {
            return Err("private peer is not the exact spawned locker".into());
        }
        process.require_live()?;
        let peer = Peer {
            pid,
            uid,
            birth: process.birth,
            connection: serial()?,
        };
        let marker = Arc::new(ClientMarker::default());
        let client = handle.insert_client(stream, marker.clone())?;
        let mut adopted = Self {
            process,
            socket_peer,
            peer,
            client: client.id(),
            marker,
        };
        adopted.check(&client, handle)?;
        Ok((adopted, client))
    }

    fn check(&mut self, client: &Client, handle: &DisplayHandle) -> Result<()> {
        self.process.require_live()?;
        if !alive(&self.socket_peer)
            || self.marker.disconnected.load(Ordering::Acquire)
            || client.id() != self.client
            || !client
                .get_data::<ClientMarker>()
                .is_some_and(|m| std::ptr::eq(m, &*self.marker))
        {
            return Err("wrong, disconnected or dead Wayland locker client".into());
        }
        let trusted = client
            .get_credentials(handle)
            .map_err(|_| "Wayland client retired")?;
        if u32::try_from(trusted.pid).ok() != Some(self.peer.pid.get())
            || trusted.uid != self.peer.uid.get()
        {
            return Err("Wayland backend peer disagreed with accepted socket".into());
        }
        self.process.require_live()?;
        if !alive(&self.socket_peer) {
            return Err("Wayland peer died during check".into());
        }
        Ok(())
    }

    /// A real Request handler would pass its actual Client and, separately,
    /// bind its ext-lock resource and all-output role proof. No such wiring here.
    async fn observe(
        &mut self,
        client: &Client,
        handle: &DisplayHandle,
        launch: &Admission<'_>,
    ) -> Result<(OwnedSpawn, PrivatePeer)> {
        self.check(client, handle)?;
        let session = launch.peer_session(self.peer.pid, self.peer.uid).await?;
        self.check(client, handle)?;
        let now = Instant::now();
        if !launch.fresh_at(now) {
            return Err("launch proof expired during locker sample".into());
        }
        let observed = PrivatePeer {
            peer: self.peer,
            observed: now,
            session,
        };
        if !observed.current(self.peer, launch.identity(), now) {
            return Err("Wayland locker moved to another login session".into());
        }
        Ok((OwnedSpawn(self.peer), observed))
    }
}

#[cfg(all(test, target_os = "linux", target_arch = "x86_64"))]
mod tests {
    use super::*;
    use smithay::reexports::wayland_server::Display;
    use std::{
        fs,
        io::Read,
        os::unix::{fs::DirBuilderExt, net::UnixListener},
        path::PathBuf,
        process::{Command, Stdio},
        time::Duration,
    };

    #[test]
    #[ignore = "private child entry for the explicit pidfd integration fixture"]
    fn child_connector() {
        let Some(path) = std::env::var_os("MELANIA_TEST_PRIVATE_WAYLAND_PEER") else {
            return;
        };
        let mut stream = UnixStream::connect(path).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(8)))
            .unwrap();
        let mut b = [0u8; 1];
        let _ = stream.read(&mut b);
    }

    struct Scratch(PathBuf);
    impl Scratch {
        fn new() -> Self {
            let path = std::env::temp_dir().join(format!(
                "melania-peer-{}-{}",
                std::process::id(),
                serial().unwrap()
            ));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    struct ChildGuard(Child);
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[ignore = "requires ordinary Linux amd64 user and kernel support for SO_PEERPIDFD"]
    fn actual_private_wayland_client_and_pidfds_revoke_on_child_exit() {
        let (_, uid) = super::super::super::credentials().unwrap();
        let scratch = Scratch::new();
        let socket = scratch.0.join("sock");
        let listener = UnixListener::bind(&socket).unwrap();
        listener.set_nonblocking(true).unwrap();
        let child = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "ordinary_lock_seat_adapter::verifier_binding::locker_peer::tests::child_connector",
            ])
            .env_clear()
            .env("MELANIA_TEST_PRIVATE_WAYLAND_PEER", socket)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut child = ChildGuard(child);
        let process = OwnedProcess::pin(&mut child.0).unwrap();
        let end = Instant::now() + Duration::from_secs(3);
        let stream = loop {
            match listener.accept() {
                Ok((stream, _)) => break stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && Instant::now() < end => {
                    std::thread::sleep(Duration::from_millis(2))
                }
                Err(e) => panic!("private child accept: {e}"),
            }
        };
        verify_owned_client(process, stream, uid);
    }

    fn verify_owned_client(process: OwnedProcess<'_>, stream: UnixStream, uid: NonZeroU32) {
        let display = Display::<()>::new().unwrap();
        let mut handle = display.handle();
        let (mut adopted, client) =
            Adopted::from_private_accept(process, stream, &mut handle, uid).unwrap();
        let actual = client;
        adopted.check(&actual, &handle).unwrap();
        assert_eq!(adopted.peer.pid.get(), adopted.process.child.id());
        let (other_server, _other_peer) = UnixStream::pair().unwrap();
        let foreign = handle.insert_client(other_server, Arc::new(())).unwrap();
        assert!(adopted.check(&foreign, &handle).is_err());
        // Terminate only the owned synthetic test process; no user process.
        adopted.process.child.kill().unwrap();
        adopted.process.child.wait().unwrap();
        assert!(!alive(&adopted.process.fd));
        assert!(!alive(&adopted.socket_peer));
        assert!(adopted.check(&actual, &handle).is_err());
    }

    #[test]
    #[ignore = "private byte and dummy Unix socket fixture child; never a product protocol"]
    fn child_anonymous_fixture_endpoint() {
        use smithay::reexports::rustix::{
            self,
            net::{sendmsg, SendAncillaryBuffer, SendAncillaryMessage, SendFlags},
        };
        use std::{
            io::IoSlice,
            os::fd::{AsFd, BorrowedFd},
        };
        // SAFETY: the fixture's parent gives this exact test child a private
        // anonymous Unix control endpoint as stdin. No credentials flow.
        let control = unsafe { BorrowedFd::borrow_raw(0) };
        let (send, mut peer) = UnixStream::pair().unwrap();
        let mut ancillary = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut message = SendAncillaryBuffer::new(&mut ancillary);
        let fd = [send.as_fd()];
        assert!(message.push(SendAncillaryMessage::ScmRights(&fd)));
        assert_eq!(
            sendmsg(
                control,
                &[IoSlice::new(b"T")],
                &mut message,
                SendFlags::empty()
            )
            .unwrap(),
            1
        );
        drop(send);
        peer.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
        let _ = peer.read(&mut [0u8; 1]);
    }

    #[test]
    #[ignore = "explicit real anonymous Unix/Wayland client test; requires kernel peer pidfd"]
    fn actual_anonymous_child_wayland_client_and_pidfds() {
        use smithay::reexports::rustix::{
            self,
            net::{recvmsg, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags},
        };
        use std::io::IoSliceMut;
        let (_, uid) = super::super::super::credentials().unwrap();
        let (control, child_control) = UnixStream::pair().unwrap();
        control
            .set_read_timeout(Some(Duration::from_secs(3)))
            .unwrap();
        let child=Command::new(std::env::current_exe().unwrap())
            .args(["--ignored","--exact","ordinary_lock_seat_adapter::verifier_binding::locker_peer::tests::child_anonymous_fixture_endpoint"])
            .env_clear().stdin(Stdio::from(OwnedFd::from(child_control)))
            .stdout(Stdio::null()).stderr(Stdio::null()).spawn().unwrap();
        let mut child = ChildGuard(child);
        let process = OwnedProcess::pin(&mut child.0).unwrap();
        let mut ancillary = [std::mem::MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(1))];
        let mut message = RecvAncillaryBuffer::new(&mut ancillary);
        let mut tag = [0u8; 1];
        let reply = recvmsg(
            &control,
            &mut [IoSliceMut::new(&mut tag)],
            &mut message,
            RecvFlags::CMSG_CLOEXEC,
        )
        .unwrap();
        assert_eq!(tag, *b"T");
        assert_eq!(reply.bytes, 1);
        assert!(!reply
            .flags
            .intersects(ReturnFlags::CTRUNC | ReturnFlags::TRUNC));
        let mut data = message.drain();
        let Some(RecvAncillaryMessage::ScmRights(mut fds)) = data.next() else {
            panic!("missing test-only Unix endpoint");
        };
        let stream = UnixStream::from(fds.next().expect("one owned test endpoint"));
        assert!(fds.next().is_none() && data.next().is_none());
        let (pid, _, _) = kernel_peer(&stream).unwrap();
        assert_eq!(pid, process.pid);
        assert_ne!(pid.get(), std::process::id());
        verify_owned_client(process, stream, uid);
    }
}
