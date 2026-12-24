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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum NativePortalName { Gtk, Frontend }

impl NativePortalName {
    fn bus_name(self) -> &'static str {
        match self {
            Self::Gtk => "org.freedesktop.impl.portal.desktop.gtk",
            Self::Frontend => "org.freedesktop.portal.Desktop",
        }
    }
}

/// Witness created only from the authenticated login and verified live child.
pub struct NativePortalOwner {
    name: NativePortalName,
    unique: String,
    pid: u32,
    uid: u32,
    broker_guid: String,
}
impl NativePortalOwner {
    pub fn same_connection(&self, other: &Self) -> bool {
        self.name == other.name && self.unique == other.unique &&
            self.pid == other.pid && self.uid == other.uid &&
            self.broker_guid == other.broker_guid
    }
}
/// Fresh read from the pinned bus. Pending is distinct from a collision or
/// a transport error; only Pending authorizes a bounded retry while starting.
pub enum NativePortalObservation {
    Pending,
    Owned(NativePortalOwner),
    Foreign,
}
fn valid_unique_name(value: &str) -> bool {
    value.starts_with(':') && value.len() > 2 && value.len() <= 255 &&
        value[1..].contains('.') &&
        value[1..].bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_' || c == b'-' || c == b'.')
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

    async fn check_broker_current(&self) -> Result<()> {
        if path_stamp(&self.runtime, self.login.uid())? != self.stamp ||
            broker_id(&self.connection).await? != self.guid ||
            path_stamp(&self.runtime, self.login.uid())? != self.stamp {
            return Err("native user bus changed during login scope".into());
        }
        Ok(())
    }

    pub async fn check_current(&self, login: &NativeLoginSnapshot) -> Result<()> {
        login.check_current().await?;
        if login.identity() != &self.login {
            return Err("native login identity changed".into());
        }
        self.check_broker_current().await?;
        login.check_current().await
    }

    /// Read-only preflight for one fixed vendor name. This is not a
    /// lock or reservation; recheck after spawn and never replace an owner.
    pub async fn portal_name_absent(
        &self, login: &NativeLoginSnapshot, name: NativePortalName,
    ) -> Result<bool> {
        self.check_current(login).await?;
        let proxy = Proxy::new(&self.connection, "org.freedesktop.DBus",
            "/org/freedesktop/DBus", "org.freedesktop.DBus").await?;
        let first: bool = proxy.call("NameHasOwner", &(name.bus_name(),)).await?;
        let second: bool = proxy.call("NameHasOwner", &(name.bus_name(),)).await?;
        self.check_current(login).await?;
        Ok(!first && !second)
    }

    /// The caller checks the exact owned live child before and after this
    /// read. A name match or same-user PID alone is not launch authorization.
    pub async fn observe_portal_owner(
        &self, login: &NativeLoginSnapshot, name: NativePortalName, child_pid: u32,
    ) -> Result<NativePortalObservation> {
        self.check_current(login).await?;
        let result=observe_portal_owner_on(&self.connection, name, child_pid,
            self.login.uid(), &self.guid).await?;
        self.check_current(login).await?;
        Ok(result)
    }

    /// Check only a previously witnessed live child on the pinned original
    /// broker. No new witness, no name acquisition, no startup permission.
    /// The caller still verifies exact pidfd-backed child before and after.
    pub async fn retained_portal_healthy(
        &self, login: &NativeLoginSnapshot, witness: &NativePortalOwner, live_pid:u32,
    ) -> Result<bool> {
        if login.identity()!=&self.login || witness.uid!=self.login.uid() ||
            witness.broker_guid!=self.guid || witness.pid!=live_pid ||
            !valid_unique_name(&witness.unique) {
            return Err("retained portal witness is not this login's exact child".into());
        }
        // The system logind and pinned user broker are independent
        // connections. Complete BOTH fresh checks before observing the
        // owner and BOTH again afterwards; overlap only the independent
        // reads, never the before/after identity brackets.
        let (login_before,broker_before)=futures_lite::future::zip(
            login.check_existing_portal_scope(),self.check_broker_current()).await;
        login_before?;
        broker_before?;
        let healthy=retained_portal_healthy_on(&self.connection,witness).await?;
        let (login_after,broker_after)=futures_lite::future::zip(
            login.check_existing_portal_scope(),self.check_broker_current()).await;
        login_after?;
        broker_after?;
        Ok(healthy)
    }

    /// Conservative retirement check for a reaped child with no observed name.
    /// No well-known owner may remain on either fresh read. The controller
    /// must never use this as a substitute for reaping the exact child.
    pub async fn unwitnessed_portal_absent(&self, name: NativePortalName) -> Result<bool> {
        self.check_broker_current().await?;
        let proxy = Proxy::new(&self.connection, "org.freedesktop.DBus",
            "/org/freedesktop/DBus", "org.freedesktop.DBus").await?;
        let first: bool = proxy.call("NameHasOwner", &(name.bus_name(),)).await?;
        let second: bool = proxy.call("NameHasOwner", &(name.bus_name(),)).await?;
        self.check_broker_current().await?;
        Ok(!first && !second)
    }

    /// Read-only retirement proof, scoped to the original broker and witnessed
    /// unique connection. May run after logind has closed the original session.
    /// The caller MUST first reap the exact child. A fresh foreign owner is
    /// preserved; loss/replacement of the broker is not proof of release.
    pub async fn portal_owner_released(
        &self, witness: &NativePortalOwner, reaped_pid: u32,
    ) -> Result<bool> {
        if witness.uid != self.login.uid() || witness.broker_guid != self.guid ||
            witness.pid != reaped_pid || !valid_unique_name(&witness.unique) {
            return Err("native portal retirement witness is not this session's child".into());
        }
        self.check_broker_current().await?;
        let result=portal_owner_released_on(&self.connection, witness).await?;
        self.check_broker_current().await?;
        Ok(result)
    }

}

// Only private helpers. Production callers still require the authenticated
// login, pinned broker and exact owned-child liveness.
async fn observe_portal_owner_on(connection: &Connection, name: NativePortalName,
    child_pid: u32, uid: u32, guid: &str) -> Result<NativePortalObservation> {
        let proxy = Proxy::new(connection, "org.freedesktop.DBus",
            "/org/freedesktop/DBus", "org.freedesktop.DBus").await?;
        if child_pid <= 1 { return Err("invalid owned child PID".into()); }
        let occupied: bool = proxy.call("NameHasOwner", &(name.bus_name(),)).await?;
        if !occupied {
            return Ok(NativePortalObservation::Pending);
        }
        let unique: String = proxy.call("GetNameOwner", &(name.bus_name(),)).await?;
        if !valid_unique_name(&unique) {
            return Err("native portal unique owner is invalid".into());
        }
        let (pid,observed_uid) = futures_lite::future::zip(
            proxy.call("GetConnectionUnixProcessID", &(&unique,)),
            proxy.call("GetConnectionUnixUser", &(&unique,))).await;
        let pid:u32=pid?;
        let observed_uid:u32=observed_uid?;
        let repeat: String = proxy.call("GetNameOwner", &(name.bus_name(),)).await?;
        if repeat != unique {
            return Err("native portal owner changed during observation".into());
        }
        if pid != child_pid || observed_uid != uid {
            return Ok(NativePortalObservation::Foreign);
        }
        Ok(NativePortalObservation::Owned(NativePortalOwner {
            name, unique, pid, uid, broker_guid: guid.to_owned()
        }))
}

async fn retained_portal_healthy_on(connection:&Connection,witness:&NativePortalOwner) -> Result<bool> {
    // Unique names are connection-specific on this already pinned broker.
    // Read credentials of exactly the witnessed unique connection in
    // parallel with the initial well-known owner lookup; then independently
    // repeat the well-known owner. Never accept fresh replacement credentials.
    let proxy=Proxy::new(connection,"org.freedesktop.DBus","/org/freedesktop/DBus",
        "org.freedesktop.DBus").await?;
    let owner=async {
        let occupied:bool=proxy.call("NameHasOwner",&(witness.name.bus_name(),)).await?;
        if !occupied {return Ok::<_,Box<dyn std::error::Error+Send+Sync>>(None);}
        let unique:String=proxy.call("GetNameOwner",&(witness.name.bus_name(),)).await?;
        if !valid_unique_name(&unique) {return Err("native portal unique owner is invalid".into());}
        Ok(Some(unique))
    };
    let unique_arg=(&witness.unique,);
    let credentials=futures_lite::future::zip(
        proxy.call("GetConnectionUnixProcessID",&unique_arg),
        proxy.call("GetConnectionUnixUser",&unique_arg));
    let (observed,(pid,uid))=futures_lite::future::zip(owner,credentials).await;
    if observed?.as_deref()!=Some(witness.unique.as_str()) {return Ok(false);}
    let pid:u32=pid?;
    let uid:u32=uid?;
    let repeat:String=proxy.call("GetNameOwner",&(witness.name.bus_name(),)).await?;
    Ok(repeat==witness.unique && pid==witness.pid && uid==witness.uid)
}

async fn portal_owner_released_on(connection: &Connection, witness: &NativePortalOwner) -> Result<bool> {
        let proxy = Proxy::new(connection, "org.freedesktop.DBus",
            "/org/freedesktop/DBus", "org.freedesktop.DBus").await?;
        let old_exists: bool = proxy.call("NameHasOwner", &(&witness.unique,)).await?;
        if old_exists { return Ok(false); }
        let occupied: bool = proxy.call("NameHasOwner", &(witness.name.bus_name(),)).await?;
        if occupied {
            let current: String = proxy.call("GetNameOwner", &(witness.name.bus_name(),)).await?;
            if !valid_unique_name(&current) || current == witness.unique { return Ok(false); }
        }
        let repeat: bool = proxy.call("NameHasOwner", &(&witness.unique,)).await?;
        Ok(!repeat)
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
    fn only_valid_unique_names_are_accepted() {
        assert!(valid_unique_name(":1.42"));
        assert!(!valid_unique_name("org.freedesktop.portal.Desktop"));
        assert!(!valid_unique_name(":"));
        assert!(!valid_unique_name(":1/42"));
        assert!(!valid_unique_name(":1"));
        assert_ne!(NativePortalName::Gtk.bus_name(), NativePortalName::Frontend.bus_name());
    }

    #[test]
    fn peer_uses_kernel_identity_not_an_environment_uid() {
        let (client, _server) = UnixStream::pair().unwrap();
        let uid = unsafe { libc::geteuid() };
        assert!(verify_peer(&client, uid).is_ok());
        assert!(verify_peer(&client, uid ^ 1).is_err());
    }

    struct PrivateBroker(std::process::Child);
    impl Drop for PrivateBroker {
        fn drop(&mut self) { let _=self.0.kill(); let _=self.0.wait(); }
    }

    #[test]
    #[ignore = "requires an isolated dbus-daemon executable"]
    fn actual_private_broker_refuses_foreign_and_proves_exact_release() {
        let temp=TemporaryRuntime::new("broker");
        let sock=temp.0.join("bus");
        let address=format!("unix:path={}",sock.display());
        let mut broker=PrivateBroker(std::process::Command::new("dbus-daemon")
            .args(["--session","--nofork","--nopidfile","--address",&address])
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .stdout(std::process::Stdio::null())
            .spawn().expect("dbus-daemon must be installed for this test"));
        let end=std::time::Instant::now()+std::time::Duration::from_secs(5);
        while !sock.exists() {
            assert!(broker.0.try_wait().unwrap().is_none(),"private broker exited");
            assert!(std::time::Instant::now()<end,"private broker did not start");
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let uid=unsafe{libc::geteuid()};
        let pid=std::process::id();
        futures_lite::future::block_on(async {
            let (observer,stamp,guid)=open_owned_bus(&temp.0,uid).await.unwrap();
            let name=NativePortalName::Gtk;
            let name_str=name.bus_name();
            assert!(matches!(observe_portal_owner_on(&observer,name,pid,uid,&guid).await.unwrap(),
                NativePortalObservation::Pending));
            let (old,_,_)=open_owned_bus(&temp.0,uid).await.unwrap();
            old.request_name(name_str).await.unwrap();
            assert!(matches!(observe_portal_owner_on(&observer,name,pid+1,uid,&guid).await.unwrap(),
                NativePortalObservation::Foreign));
            assert!(matches!(observe_portal_owner_on(&observer,name,pid,uid^1,&guid).await.unwrap(),
                NativePortalObservation::Foreign));
            let NativePortalObservation::Owned(w)=observe_portal_owner_on(&observer,name,pid,uid,&guid).await.unwrap()
                else {panic!("could not witness real owned connection")};
            assert!(retained_portal_healthy_on(&observer,&w).await.unwrap());
            assert!(!portal_owner_released_on(&observer,&w).await.unwrap());
            assert!(old.release_name(name_str).await.unwrap());
            assert!(!retained_portal_healthy_on(&observer,&w).await.unwrap());
            // Even after the well-known name disappears, the old unique
            // connection must still prevent a clean retirement receipt.
            assert!(!portal_owner_released_on(&observer,&w).await.unwrap());
            let (replacement,_,_)=open_owned_bus(&temp.0,uid).await.unwrap();
            replacement.request_name(name_str).await.unwrap();
            assert!(!retained_portal_healthy_on(&observer,&w).await.unwrap());
            let NativePortalObservation::Owned(new)=observe_portal_owner_on(&observer,name,pid,uid,&guid).await.unwrap()
                else {panic!("replacement connection missing")};
            assert!(!w.same_connection(&new));
            assert!(!portal_owner_released_on(&observer,&w).await.unwrap());
            old.close().await.unwrap();
            let deadline=std::time::Instant::now()+std::time::Duration::from_secs(3);
            loop {
                if portal_owner_released_on(&observer,&w).await.unwrap() { break; }
                assert!(std::time::Instant::now()<deadline,"old private connection did not retire");
                async_io::Timer::after(std::time::Duration::from_millis(10)).await;
            }
            assert!(matches!(observe_portal_owner_on(&observer,name,pid,uid,&guid).await.unwrap(),
                NativePortalObservation::Owned(ref found) if found.same_connection(&new)));
            assert_eq!(path_stamp(&temp.0,uid).unwrap(),stamp);
            assert_eq!(broker_id(&observer).await.unwrap(),guid);
            replacement.close().await.unwrap();
            observer.close().await.unwrap();
        });
    }
}
