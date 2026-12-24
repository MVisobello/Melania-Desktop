//! Read-only identity of the caller's active local Wayland login.
//!
//! This is an admission *input* for a future native launcher, not a
//! readiness flag or permission to acquire DRM/input. The caller does
//! not supply a session, seat, user, or bus address.
use std::collections::HashMap;
use zbus::{
    fdo::DBusProxy, names::{BusName, OwnedUniqueName},
    zvariant::{OwnedObjectPath, OwnedValue}, Connection, Proxy,
};

const LOGIN: &str = "org.freedesktop.login1";
const PATH: &str = "/org/freedesktop/login1";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const SYSTEM_BUS: &str = "unix:path=/run/dbus/system_bus_socket";

type Result<T> = std::result::Result<T, Box<dyn std::error::Error + Send + Sync>>;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct NativeLoginIdentity {
    id: String,
    uid: u32,
    seat: String,
    vt: u32,
}

impl NativeLoginIdentity {
    pub fn session_id(&self) -> &str { &self.id }
    pub fn uid(&self) -> u32 { self.uid }
    pub fn seat(&self) -> &str { &self.seat }
    pub fn vt(&self) -> u32 { self.vt }
}

pub struct NativeLoginSnapshot {
    bus: Connection,
    provider: OwnedUniqueName,
    path: OwnedObjectPath,
    identity: NativeLoginIdentity,
}

impl NativeLoginSnapshot {
    pub async fn read_current() -> Result<Self> {
        let uid = current_uid()?;
        let bus = zbus::connection::Builder::address(SYSTEM_BUS)?.build().await?;
        let provider = logind_owner(&bus).await?;
        let (path, identity) = observe(&bus, &provider, uid, LoginCheck::Active).await?;
        let snapshot = Self { bus, provider, path, identity };
        snapshot.check_current().await?;
        Ok(snapshot)
    }

    pub fn identity(&self) -> &NativeLoginIdentity { &self.identity }

    /// Re-read instead of reusing a readiness bit. This check is not a
    /// replacement for continuous libseat lifecycle and input revocation.
    pub async fn check_current(&self) -> Result<()> {
        self.check_mode(LoginCheck::Active).await
    }

    /// Retention of already-owned portal children only. A local login may
    /// be online but not foreground during a VT transition or protected
    /// resume. This must NEVER authorize a launch, unlock, input or DRM.
    pub async fn check_existing_portal_scope(&self) -> Result<()> {
        // This is an already witnessed login, never a new launch admission.
        // Query the current PID mapping and the exact pinned session in
        // parallel, with the original provider bracket intact. Both must
        // still describe the original unprivileged local session.
        if logind_owner(&self.bus).await? != self.provider {
            return Err("system logind owner changed during retained session observation".into());
        }
        let uid=current_uid()?;
        let mapping=async {
            let manager=Proxy::new(&self.bus,self.provider.as_str(),PATH,MANAGER).await?;
            let path:OwnedObjectPath=manager.call("GetSessionByPID",&std::process::id()).await?;
            Ok::<_,Box<dyn std::error::Error+Send+Sync>>(path)
        };
        let properties=async {
            let proxy=Proxy::new(&self.bus,self.provider.as_str(),self.path.as_str(),PROPERTIES).await?;
            let values:HashMap<String,OwnedValue>=proxy.call("GetAll",&(SESSION,)).await?;
            decode_mode(values,uid,LoginCheck::ExistingPortal)
        };
        let (path,identity)=futures_lite::future::zip(mapping,properties).await;
        if path? != self.path || identity? != self.identity ||
            logind_owner(&self.bus).await? != self.provider {
            return Err("local login identity changed during retained session observation".into());
        }
        Ok(())
    }

    async fn check_mode(&self, mode: LoginCheck) -> Result<()> {
        if logind_owner(&self.bus).await? != self.provider {
            return Err("system logind owner changed during session observation".into());
        }
        let (path, identity) = observe(&self.bus, &self.provider, current_uid()?, mode).await?;
        if path != self.path || identity != self.identity || logind_owner(&self.bus).await? != self.provider {
            return Err("local login identity changed during session observation".into());
        }
        Ok(())
    }
}

fn current_uid() -> Result<u32> {
    // SAFETY: these libc functions have no arguments or side effects.
    let (uid, euid) = unsafe { (libc::getuid(), libc::geteuid()) };
    if uid == 0 || uid != euid { return Err("native login must be unprivileged".into()); }
    Ok(uid)
}

async fn logind_owner(bus: &Connection) -> Result<OwnedUniqueName> {
    Ok(DBusProxy::new(bus).await?.get_name_owner(BusName::try_from(LOGIN)?).await?)
}

#[derive(Clone, Copy)]
enum LoginCheck { Active, ExistingPortal }

async fn observe(bus: &Connection, provider: &OwnedUniqueName, uid: u32, mode: LoginCheck)
    -> Result<(OwnedObjectPath, NativeLoginIdentity)> {
    let manager = Proxy::new(bus, provider.as_str(), PATH, MANAGER).await?;
    let path: OwnedObjectPath = manager.call("GetSessionByPID", &std::process::id()).await?;
    let properties = Proxy::new(bus, provider.as_str(), path.as_str(), PROPERTIES).await?;
    let values: HashMap<String, OwnedValue> = properties.call("GetAll", &(SESSION,)).await?;
    Ok((path.clone(), decode_mode(values, uid, mode)?))
}

#[cfg(test)]
fn decode(values: HashMap<String, OwnedValue>, uid: u32) -> Result<NativeLoginIdentity> {
    decode_mode(values, uid, LoginCheck::Active)
}

fn decode_mode(mut values: HashMap<String, OwnedValue>, uid: u32, mode: LoginCheck)
    -> Result<NativeLoginIdentity> {
    let mut take = |name| values.remove(name).ok_or("missing logind session property");
    let id = String::try_from(take("Id")?)?;
    let (owner, _path): (u32, OwnedObjectPath) = take("User")?.try_into()?;
    let (seat, _path): (String, OwnedObjectPath) = take("Seat")?.try_into()?;
    let vt = u32::try_from(take("VTNr")?)?;
    let active = bool::try_from(take("Active")?)?;
    let state = String::try_from(take("State")?)?;
    let valid_state = match mode {
        LoginCheck::Active => active && state == "active",
        LoginCheck::ExistingPortal => (active && state == "active") ||
            (!active && state == "online"),
    };
    if uid == 0 || uid != owner || id.is_empty() || id.len() > 64 ||
        !id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_') ||
        !seat.strip_prefix("seat").is_some_and(|s| !s.is_empty() && s.len() <= 60 &&
            s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')) ||
        !(1..=63).contains(&vt) || !valid_state || bool::try_from(take("Remote")?)? ||
        String::try_from(take("Type")?)? != "wayland" || String::try_from(take("Class")?)? != "user" {
        return Err("not an active local Wayland user login".into());
    }
    Ok(NativeLoginIdentity { id, uid, seat, vt })
}

#[cfg(test)]
mod tests {
    use super::*;
    use zbus::zvariant::Value;

    fn owned<'a>(value: impl Into<Value<'a>>) -> OwnedValue {
        OwnedValue::try_from(value.into()).unwrap()
    }

    fn session() -> HashMap<String, OwnedValue> {
        let path = OwnedObjectPath::try_from("/org/freedesktop/login1").unwrap();
        HashMap::from([
            ("Id".into(), owned("c4")),
            ("User".into(), owned((1001u32, path.clone()))),
            ("Seat".into(), owned(("seat0", path))),
            ("VTNr".into(), owned(1u32)),
            ("Active".into(), owned(true)),
            ("Remote".into(), owned(false)),
            ("Type".into(), owned("wayland")),
            ("Class".into(), owned("user")),
            ("State".into(), owned("active")),
        ])
    }

    #[test]
    fn exact_local_login_and_uid_required() {
        let identity = decode(session(), 1001).unwrap();
        assert_eq!((identity.session_id(), identity.uid(), identity.seat(), identity.vt()),
            ("c4", 1001, "seat0", 1));
        assert!(decode(session(), 0).is_err());
        assert!(decode(session(), 1000).is_err());
    }

    #[test]
    fn existing_portal_scope_is_not_active_login_authorization() {
        let active = decode(session(), 1001).unwrap();
        let online_session=|| {
            let mut props=session();
            props.insert("Active".into(),owned(false));
            props.insert("State".into(),owned("online"));
            props
        };
        assert!(decode(online_session(),1001).is_err());
        assert_eq!(decode_mode(online_session(),1001,LoginCheck::ExistingPortal).unwrap(),active);
        // Closing, inconsistent state, remote, wrong UID/seat and greeter
        // must not be interpreted as a retained local session.
        for (field, replacement) in [
            ("State",owned("closing")),("State",owned("active")),
            ("Remote",owned(true)),("Class",owned("greeter")),("Type",owned("tty")),
            ("VTNr",owned(0u32)),("Active",owned(true)),
        ] {
            let mut props=online_session();
            props.insert(field.into(),replacement);
            assert!(decode_mode(props,1001,LoginCheck::ExistingPortal).is_err(), "{field}");
        }
        assert!(decode_mode(online_session(),1000,LoginCheck::ExistingPortal).is_err());
    }

    #[test]
    fn reject_remote_inactive_non_user_and_missing_seat() {
        for (field, replacement) in [
            ("Remote", owned(true)), ("Active", owned(false)),
            ("Type", owned("tty")), ("Class", owned("greeter")),
            ("VTNr", owned(0u32)), ("State", owned("closing")),
        ] {
            let mut props = session();
            props.insert(field.into(), replacement);
            assert!(decode(props, 1001).is_err(), "{field}");
        }
        let mut props = session();
        props.remove("Seat");
        assert!(decode(props, 1001).is_err());
    }
}
