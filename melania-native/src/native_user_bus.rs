//! Read-only user bus evidence for the authenticated native login.
//! This is an input to shell startup, not authorization to launch a
//! compositor, unlock a session, activate a service, or use PolicyKit.
use crate::native_logind_session::{NativeLoginIdentity, NativeLoginSnapshot};
use std::fs;
use std::os::fd::AsRawFd;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use zbus::{Connection, Proxy};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Stamp {
    dev: u64,
    ino: u64,
}
impl Stamp {
    fn new(info: &fs::Metadata) -> Self {
        Self { dev: info.dev(), ino: info.ino() }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct BusPathStamp {
    runtime: Stamp,
    socket: Stamp,
}

fn path_stamp(runtime: &Path, uid: u32) -> Result<BusPathStamp> {
    let dir = fs::symlink_metadata(runtime)?;
    if !dir.is_dir() || dir.uid() != uid || dir.mode() & 0o777 != 0o700 {
        return Err("native user runtime directory is not private and owned".into());
    }
    let socket = fs::symlink_metadata(runtime.join("bus"))?;
    if !socket.file_type().is_socket() || socket.uid() != uid {
        return Err("native user bus is not an owned Unix socket".into());
    }
    Ok(BusPathStamp { runtime: Stamp::new(&dir), socket: Stamp::new(&socket) })
}

fn verify_peer(stream: &UnixStream, uid: u32) -> Result<()> {
    let mut credentials = libc::ucred { pid: 0, uid: libc::uid_t::MAX, gid: libc::gid_t::MAX };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    // SAFETY: stream owns a valid fd and both output areas are writable.
    let result = unsafe {
        libc::getsockopt(stream.as_raw_fd(), libc::SOL_SOCKET, libc::SO_PEERCRED,
            (&mut credentials as *mut libc::ucred).cast(), &mut len)
    };
    if result != 0 { return Err(std::io::Error::last_os_error().into()); }
    if len as usize != std::mem::size_of::<libc::ucred>() ||
        credentials.uid != uid || credentials.pid <= 0 {
        return Err("native user bus peer does not belong to the authenticated user".into());
    }
    Ok(())
}

async fn broker_id(connection: &Connection) -> Result<String> {
    let proxy = Proxy::new(connection, "org.freedesktop.DBus", "/org/freedesktop/DBus",
        "org.freedesktop.DBus").await?;
    let guid: String = proxy.call("GetId", &()).await?;
    if guid.len() != 32 || !guid.bytes().all(|c| c.is_ascii_hexdigit()) {
        return Err("native user bus did not return a valid broker identity".into());
    }
    Ok(guid)
}

/// The D-Bus connection uses the very socket whose peer UID was checked.
/// PATH, XDG_RUNTIME_DIR, and DBUS_SESSION_BUS_ADDRESS are not trusted as
/// evidence, and no global activation environment is modified here.
pub struct NativeUserBus {
    connection: Connection,
    login: NativeLoginIdentity,
    runtime: PathBuf,
    stamp: BusPathStamp,
    guid: String,
}
impl NativeUserBus {
    pub async fn read_for_login(login: &NativeLoginSnapshot) -> Result<Self> {
        login.check_current().await?;
        let identity = login.identity().clone();
        let runtime = PathBuf::from("/run/user").join(identity.uid().to_string());
        let (connection, stamp, guid) = open_owned_bus(&runtime, identity.uid()).await?;
        let observed = Self { connection, login: identity, runtime, stamp, guid };
        observed.check_current(login).await?;
        Ok(observed)
    }

    pub async fn check_current(&self, login: &NativeLoginSnapshot) -> Result<()> {
        login.check_current().await?;
        if login.identity() != &self.login ||
            path_stamp(&self.runtime, self.login.uid())? != self.stamp ||
            broker_id(&self.connection).await? != self.guid ||
            path_stamp(&self.runtime, self.login.uid())? != self.stamp {
            return Err("native user bus changed during login scope".into());
        }
        login.check_current().await
    }
}

async fn open_owned_bus(runtime: &Path, uid: u32) -> Result<(Connection, BusPathStamp, String)> {
    let stamp = path_stamp(runtime, uid)?;
    let socket = UnixStream::connect(runtime.join("bus"))?;
    verify_peer(&socket, uid)?;
    if path_stamp(runtime, uid)? != stamp {
        return Err("native user bus socket changed during connection".into());
    }
    let connection = zbus::connection::Builder::unix_stream(socket).build().await?;
    let guid = broker_id(&connection).await?;
    if path_stamp(runtime, uid)? != stamp {
        return Err("native user bus socket changed during handshake".into());
    }
    Ok((connection, stamp, guid))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt, symlink};
    use std::os::unix::net::UnixListener;

    struct TemporaryRuntime(PathBuf);
    impl TemporaryRuntime {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "melania-user-bus-{}-{name}", std::process::id()));
            fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for TemporaryRuntime {
        fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
    }

    #[test]
    fn path_rejects_replaced_socket_symlink_and_non_private_runtime() {
        let temp = TemporaryRuntime::new("paths");
        let p = temp.0.join("bus");
        let uid = unsafe { libc::geteuid() };
        let listener = UnixListener::bind(&p).unwrap();
        let old = path_stamp(&temp.0, uid).unwrap();
        assert!(path_stamp(&temp.0, uid ^ 1).is_err());
        let backup = temp.0.join("backup");
        fs::rename(&p, &backup).unwrap();
        symlink(&backup, &p).unwrap();
        assert!(path_stamp(&temp.0, uid).is_err());
        fs::remove_file(&p).unwrap();
        let _replacement = UnixListener::bind(&p).unwrap();
        assert_ne!(path_stamp(&temp.0, uid).unwrap(), old);
        fs::set_permissions(&temp.0, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(path_stamp(&temp.0, uid).is_err());
        drop(listener);
    }

    #[test]
    fn peer_uses_kernel_identity_not_an_environment_uid() {
        let (client, _server) = UnixStream::pair().unwrap();
        let uid = unsafe { libc::geteuid() };
        assert!(verify_peer(&client, uid).is_ok());
        assert!(verify_peer(&client, uid ^ 1).is_err());
    }
}
