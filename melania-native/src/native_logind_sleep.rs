//! Subscription to the system logind sleep authority and an optional
//! delay inhibitor. Nothing here initiates or permanently blocks sleep,
//! touches DRM, or grants input permission after wake.
use crate::native_system_sleep::SleepClockSample;
use futures_lite::{future,StreamExt};
use std::time::Duration;
use zbus::{
    fdo::DBusProxy,message::Type,names::{BusName,OwnedUniqueName},
    zvariant::{OwnedFd,OwnedValue},Connection,MatchRule,MessageStream,Proxy,
};

const LOGIN:&str="org.freedesktop.login1";
const PATH:&str="/org/freedesktop/login1";
const MANAGER:&str="org.freedesktop.login1.Manager";
const PROPERTIES:&str="org.freedesktop.DBus.Properties";
const SYSTEM_BUS:&str="unix:path=/run/dbus/system_bus_socket";

type Result<T>=std::result::Result<T,Box<dyn std::error::Error+Send+Sync>>;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct LogindSleepNotice {
    pub preparing:bool,
    pub clock:Option<SleepClockSample>,
}

/// An FD-backed delay lock. No descriptor escapes and there is no block
/// lock. Closing (including on error/unwind) lets logind suspend early.
#[must_use = "retain the inhibitor until the compositor has quiesced"]
pub struct LogindSleepDelay {
    fd:OwnedFd,
    budget:Duration,
}

impl LogindSleepDelay {
    /// Conservative upper bound for local drain work, not the remaining
    /// time on logind's timer. The caller must handle late signals.
    pub fn drain_budget(&self)->Duration {self.budget}

    /// Release after admission, input, and KMS have been quiesced.
    pub fn release(self) {drop(self.fd);}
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

    /// Optional and never automatic. Use while awake, before waiting for
    /// PrepareForSleep. Only the pinned and continuously owned authority
    /// can grant this descriptor. Reacquire after a completed sleep cycle.
    pub async fn acquire_delay(&mut self)->Result<LogindSleepDelay> {
        if !self.trusted {return Err("system logind sleep authority invalidated".into());}
        let result=self.acquire_delay_trusted().await;
        if result.is_err() {self.trusted=false;}
        result
    }

    async fn acquire_delay_trusted(&mut self)->Result<LogindSleepDelay> {
        self.check_authority().await?;
        let properties=Proxy::new(&self.connection,self.owner.as_str(),PATH,PROPERTIES).await?;
        let preparing:OwnedValue=properties.call("Get",&(MANAGER,"PreparingForSleep")).await?;
        if bool::try_from(preparing)? {
            return Err("system sleep preparation already in progress".into());
        }
        let max:OwnedValue=properties.call("Get",&(MANAGER,"InhibitDelayMaxUSec")).await?;
        // Reserve time for message delivery/release and cap local drain
        // work even if the system administrator sets a large delay.
        let budget=Duration::from_micros(u64::try_from(max)?)
            .saturating_sub(Duration::from_millis(100)).min(Duration::from_secs(2));
        if budget.is_zero() {
            return Err("logind sleep delay budget is too short".into());
        }
        let manager=Proxy::new(&self.connection,self.owner.as_str(),PATH,MANAGER).await?;
        let fd:OwnedFd=manager.call("Inhibit",&(
            "sleep","Melania Desktop","Quiesce native graphics before suspend","delay",
        )).await?;
        let preparing:OwnedValue=properties.call("Get",&(MANAGER,"PreparingForSleep")).await?;
        drop(manager);
        drop(properties);
        self.check_authority().await?;
        if bool::try_from(preparing)? {
            return Err("system sleep preparation began during inhibitor acquisition".into());
        }
        Ok(LogindSleepDelay{fd,budget})
    }

    async fn check_authority(&mut self)->Result<()> {
        let dbus=DBusProxy::new(&self.connection).await?;
        if dbus.get_name_owner(BusName::try_from(LOGIN)?).await?!=self.owner {
            return Err("system logind owner changed during sleep operation".into());
        }
        // A provider can release and reclaim from the same unique
        // connection. A queued ownership event still breaks continuity.
        if future::poll_once(self.ownership.next()).await.is_some() {
            return Err("system logind ownership stream changed during sleep operation".into());
        }
        Ok(())
    }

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
        // A queued or racing owner change also invalidates this notice.
        self.check_authority().await?;
        let preparing=message.body().deserialize::<bool>()?;
        Ok(LogindSleepNotice{preparing,clock:SleepClockSample::read().ok()})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{io::{BufRead,BufReader,Read},os::unix::net::UnixStream,
        process::{Child,Command,Stdio},sync::{Arc,Mutex}};

    struct PrivateBus(Child);
    impl Drop for PrivateBus {
        fn drop(&mut self) {
            let _=self.0.kill();
            let _=self.0.wait();
        }
    }

    struct TestLogind { peer:Arc<Mutex<Option<UnixStream>>> }
    #[zbus::interface(name="org.freedesktop.login1.Manager")]
    impl TestLogind {
        #[zbus(property)]
        fn preparing_for_sleep(&self)->bool {false}

        #[zbus(property, name="InhibitDelayMaxUSec")]
        fn inhibit_delay_max_usec(&self)->u64 {8_000_000}

        fn inhibit(&self,what:&str,who:&str,why:&str,mode:&str)->zbus::fdo::Result<OwnedFd> {
            if (what,who,why,mode)!=(
                "sleep","Melania Desktop","Quiesce native graphics before suspend","delay",
            ) {
                return Err(zbus::fdo::Error::InvalidArgs("expected sleep/delay only".into()));
            }
            let (fd,peer)=UnixStream::pair().map_err(|e|zbus::fdo::Error::Failed(e.to_string()))?;
            peer.set_nonblocking(true).unwrap();
            *self.peer.lock().unwrap()=Some(peer);
            Ok(std::os::fd::OwnedFd::from(fd).into())
        }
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
                let peer=Arc::new(Mutex::new(None));
                let provider=zbus::connection::Builder::address(address)?
                    .serve_at(PATH,TestLogind{peer:peer.clone()})?.name(LOGIN)?.build().await?;
                let observer=zbus::connection::Builder::address(address)?.build().await?;
                let other=zbus::connection::Builder::address(address)?.build().await?;
                let mut watch=LogindSleepSignals::connect_on(observer).await?;
                assert!(!watch.initial().preparing);
                let delay=watch.acquire_delay().await?;
                assert_eq!(delay.drain_budget(),Duration::from_secs(2));
                let mut peer=peer.lock().unwrap().take().unwrap();
                let mut byte=[0];
                assert_eq!(peer.read(&mut byte).unwrap_err().kind(),std::io::ErrorKind::WouldBlock);
                // An unrelated process on the same bus cannot publish the
                // real service's signal, despite matching path/interface.
                other.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&false).await?;
                provider.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&true).await?;
                let freeze=watch.next().await?;
                assert!(freeze.preparing);
                delay.release();
                for _ in 0..40 {
                    match peer.read(&mut byte) {
                        Ok(0) => break,
                        Err(err) if err.kind()==std::io::ErrorKind::WouldBlock => {
                            async_io::Timer::after(Duration::from_millis(5)).await;
                        }
                        other => panic!("unexpected inhibitor peer result {other:?}"),
                    }
                }
                assert_eq!(peer.read(&mut byte)?,0,"D-Bus inhibitor FD was not released");
                provider.emit_signal(None::<&str>,PATH,MANAGER,"PrepareForSleep",&false).await?;
                assert!(!watch.next().await?.preparing);
                assert!(provider.release_name(LOGIN).await?);
                assert!(watch.next().await.is_err());
                assert!(watch.next().await.is_err());
                assert!(watch.acquire_delay().await.is_err());
                Ok::<(),Box<dyn std::error::Error+Send+Sync>>(())
            },async {
                async_io::Timer::after(Duration::from_secs(8)).await;
                Err("private D-Bus logind wire test timed out".into())
            }).await;
            result.unwrap();
        });
    }
}
