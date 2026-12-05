//! Read-only subscription to the system logind sleep authority.
//! No call here initiates sleep, acquires an inhibitor, touches DRM, or
//! authorizes old input to resume. Consumers must keep those gates separate.
use crate::native_system_sleep::SleepClockSample;
use futures_lite::{future,StreamExt};
use zbus::{
    fdo::DBusProxy,message::Type,names::{BusName,OwnedUniqueName},
    Connection,MatchRule,MessageStream,Proxy,
};

const LOGIN:&str="org.freedesktop.login1";
const PATH:&str="/org/freedesktop/login1";
const MANAGER:&str="org.freedesktop.login1.Manager";
const SYSTEM_BUS:&str="unix:path=/run/dbus/system_bus_socket";

type Result<T>=std::result::Result<T,Box<dyn std::error::Error+Send+Sync>>;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LogindSleepNotice {
    pub preparing:bool,
    pub clock:Option<SleepClockSample>,
}

/// A replaceable D-Bus service cannot inherit the prior provider's
/// continuity. After any error/disconnect/owner change this instance is
/// permanently untrusted; establish a fresh subscription before proceeding.
pub struct LogindSleepSignals {
    connection:Connection,
    owner:OwnedUniqueName,
    ownership:MessageStream,
    sleep:MessageStream,
    initial:LogindSleepNotice,
    trusted:bool,
}

impl LogindSleepSignals {
    pub async fn connect_system()->Result<Self> {
        // Do not accept a session-bus or per-process override for the
        // source that will eventually gate native graphics/input.
        let bus=zbus::connection::Builder::address(SYSTEM_BUS)?.build().await?;
        Self::connect_on(bus).await
    }

    async fn connect_on(connection:Connection)->Result<Self> {
        let dbus=DBusProxy::new(&connection).await?;
        // Subscribe to ownership changes before taking the snapshot.
        let rule=MatchRule::builder().msg_type(Type::Signal)
            .sender("org.freedesktop.DBus")?.path("/org/freedesktop/DBus")?
            .interface("org.freedesktop.DBus")?.member("NameOwnerChanged")?.arg(0,LOGIN)?.build();
        let ownership=MessageStream::for_match_rule(rule,&connection,Some(16)).await?;
        let owner=dbus.get_name_owner(BusName::try_from(LOGIN)?).await?;
        let rule=MatchRule::builder().msg_type(Type::Signal)
            .sender(owner.as_str())?.path(PATH)?.interface(MANAGER)?.member("PrepareForSleep")?.build();
        let sleep=MessageStream::for_match_rule(rule,&connection,Some(16)).await?;
        let manager=Proxy::new(&connection,owner.as_str(),PATH,MANAGER).await?;
        let preparing=manager.get_property::<bool>("PreparingForSleep").await?;
        if dbus.get_name_owner(BusName::try_from(LOGIN)?).await?!=owner {
            return Err("system logind owner changed during sleep subscription".into());
        }
        let initial=LogindSleepNotice{preparing,clock:SleepClockSample::read().ok()};
        drop(manager);
        drop(dbus);
        Ok(Self{connection,owner,ownership,sleep,initial,trusted:true})
    }

    /// Take this snapshot before allowing normal work; if already
    /// preparing, do not wait for another signal before quiescing.
    pub fn initial(&self)->LogindSleepNotice {self.initial}

    pub async fn next(&mut self)->Result<LogindSleepNotice> {
        if !self.trusted {return Err("system logind sleep authority invalidated".into());}
        let result=self.next_trusted().await;
        if result.is_err() {self.trusted=false;}
        result
    }

    async fn next_trusted(&mut self)->Result<LogindSleepNotice> {
        let sleep=&mut self.sleep;
        let ownership=&mut self.ownership;
        let (from_owner_stream,message)=future::or(
            async {(true,ownership.next().await)},
            async {(false,sleep.next().await)},
        ).await;
        if from_owner_stream {
            return Err("system logind changed owner; sleep authority invalidated".into());
        }
        let message=message.ok_or("system logind sleep signal stream disconnected")??;
        if message.header().sender().map(|name|name.as_str())!=Some(self.owner.as_str()) {
            return Err("sleep signal did not come from the pinned logind owner".into());
        }
        // Cover a racing NameOwnerChanged even if this signal became
        // readable first. Never return the old provider's wake as current.
        let dbus=DBusProxy::new(&self.connection).await?;
        if dbus.get_name_owner(BusName::try_from(LOGIN)?).await?!=self.owner {
            return Err("system logind owner changed before the sleep event".into());
        }
        // A provider can release and reclaim its name using the same
        // unique connection. Do not ignore that continuity break either.
        if future::poll_once(self.ownership.next()).await.is_some() {
            return Err("system logind ownership stream changed during sleep dispatch".into());
        }
        let preparing=message.body().deserialize::<bool>()?;
        Ok(LogindSleepNotice{preparing,clock:SleepClockSample::read().ok()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead,BufReader},process::{Child,Command,Stdio},time::Duration};

    struct PrivateBus(Child);
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _=self.0.kill();
            let _=self.0.wait();
        }
    }

    struct TestLogind(bool);
    #[zbus::interface(name="org.freedesktop.login1.Manager")]
    impl TestLogind {
        #[zbus(property)]
        fn preparing_for_sleep(&self)->bool {self.0}
    }

    #[test]
    fn actual_bus_pins_sender_and_fails_closed_after_logind_owner_change() {
        let child=match Command::new("dbus-daemon").args(["--session","--nofork","--print-address=1"])
            .stdout(Stdio::piped()).stderr(Stdio::null()).spawn() {
            Ok(child)=>child,
            Err(error) if error.kind()==std::io::ErrorKind::NotFound=>{
                eprintln!("real logind wire test skipped: missing dbus-daemon");
                return;
            },
            Err(error)=>panic!("private D-Bus startup: {error}"),
        };
        let mut bus=PrivateBus(child);
        let mut address=String::new();
        BufReader::new(bus.0.stdout.take().unwrap()).read_line(&mut address).unwrap();
        assert!(address.starts_with("unix:"));
        let address=address.trim();
        async_io::block_on(async {
            let result=future::or(async {
                let provider=zbus::connection::Builder::address(address)?
                    .serve_at(PATH,TestLogind(false))?.name(LOGIN)?.build().await?;
                let observer=zbus::connection::Builder::address(address)?.build().await?;
                let other=zbus::connection::Builder::address(address)?.build().await?;
                let mut watch=LogindSleepSignals::connect_on(observer).await?;
                assert!(!watch.initial().preparing);
                // An unrelated process on the same bus cannot publish the
                // real service's signal, despite matching path/interface.
                other.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&false).await?;
                provider.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&true).await?;
                let freeze=watch.next().await?;
                assert!(freeze.preparing);
                provider.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&false).await?;
                assert!(!watch.next().await?.preparing);
                assert!(provider.release_name(LOGIN).await?);
                assert!(watch.next().await.is_err());
                assert!(watch.next().await.is_err());
                Ok::<(),Box<dyn std::error::Error+Send+Sync>>(())
            },async {
                async_io::Timer::after(Duration::from_secs(8)).await;
                Err("private D-Bus logind wire test timed out".into())
            }).await;
            result.unwrap();
        });
    }
}
