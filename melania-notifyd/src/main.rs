//! Freedesktop D-Bus notification server. Run only in a Melania test session.
//! We intentionally do not steal org.freedesktop.Notifications from another DE.
use std::{collections::HashMap, error::Error, sync::{Arc, Mutex}};
use melania_notify_core::{publish, snapshot_path, Store};
use melania_notify_core::app_rules::{executable_for_process, ordinary_notification, read_rules, rules_path};
use zbus::{blocking::connection::Builder, interface, message::Header, object_server::SignalEmitter, zvariant::OwnedValue, Connection, Proxy};

#[derive(Clone, Default)]
struct Notifications { state: Arc<Mutex<Store>>, owners: Arc<Mutex<HashMap<u32,String>>> }

/// The session bus assigns unique sender names and returns kernel credentials.
/// No app_name, desktop-entry hint, PID supplied by the caller or shell command
/// participates in policy. Double-check that the connection still owns its PID
/// after inspecting procfs; if identity is unavailable, deliver normally.
async fn verified_sender(connection:&Connection,sender:&str)->Option<String>{
    let bus=Proxy::new(connection,"org.freedesktop.DBus","/org/freedesktop/DBus","org.freedesktop.DBus").await.ok()?;
    let uid:u32=bus.call("GetConnectionUnixUser",&(sender,)).await.ok()?;
    let pid:u32=bus.call("GetConnectionUnixProcessID",&(sender,)).await.ok()?;
    let executable=executable_for_process(pid,uid)?;
    let rechecked:u32=bus.call("GetConnectionUnixProcessID",&(sender,)).await.ok()?;
    (pid==rechecked).then_some(executable)
}

fn ordinary_hints(mut hints:HashMap<String,OwnedValue>)->bool{
    let urgency=match hints.remove("urgency"){
        Some(value)=>match u8::try_from(value){Ok(value)=>Some(value),Err(_)=>return false},
        None=>None,
    };
    let category=match hints.remove("category"){
        Some(value)=>match String::try_from(value){Ok(value)=>Some(value),Err(_)=>return false},
        None=>None,
    };
    ordinary_notification(urgency,category.as_deref())
}


/// Private Melania API; applications use org.freedesktop.Notifications unchanged.
#[derive(Clone)]
struct NotificationCenter { state: Arc<Mutex<Store>> }

fn save_store(store: &Store) {
    if let Ok(path) = snapshot_path() {
        if let Err(error) = publish(&path, &store.snapshot()) {
            eprintln!("Melania notifyd: {error}");
        }
    }
}

#[interface(name = "org.melaniadesktop.NotificationCenter1")]
impl NotificationCenter {
    /// A read acknowledgment does NOT close a notification and emits no
    /// NotificationClosed signal. The original application owns its lifecycle.
    fn mark_all_read(&self) -> u32 {
        let mut store = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let changed = store.mark_all_read();
        if changed != 0 { save_store(&store); }
        changed
    }

    fn unread_count(&self) -> u32 {
        let store = self.state.lock().unwrap_or_else(|e| e.into_inner());
        store.unread_count() as u32
    }
}

#[interface(name = "org.freedesktop.Notifications")]
impl Notifications {
    fn get_capabilities(&self) -> Vec<String> {
        // No declared action or persistence support until those are implemented.
        vec!["body".into()]
    }
    fn get_server_information(&self) -> (String, String, String, String) {
        ("Melania Notifications".into(),"Melania Desktop".into(),"0.17".into(),"1.2".into())
    }
    async fn notify(&self, app_name: &str, replaces_id: u32, _app_icon: &str,
              summary: &str, body: &str, _actions: Vec<String>,
              hints: HashMap<String, OwnedValue>, _expire_timeout: i32,
              #[zbus(header)] header:Header<'_>,
              #[zbus(connection)] connection:&Connection,
              #[zbus(signal_emitter)] emitter:SignalEmitter<'_>) -> u32 {
        let sender=header.sender().map(|name|name.as_str().to_owned());
        let identity=match sender.as_deref(){
            Some(sender)=>verified_sender(connection,sender).await,
            None=>None,
        };
        let ordinary=ordinary_hints(hints);
        let blocked=ordinary && identity.as_ref().is_some_and(|identity|
            rules_path().and_then(|path|read_rules(&path)).ok()
                .is_some_and(|rules|rules.is_blocked(identity,true)));
        let id={
            let mut store=self.state.lock().unwrap_or_else(|e|e.into_inner());
            let mut observed=false;
            if ordinary {
                if let Some(ref identity)=identity {observed=store.observe_application(identity);}
            }
            if blocked{
                let id=store.discard_notification();
                // Do not touch existing notifications, including critical
                // notices from the same app. Only catalogue changes publish.
                if observed{save_store(&store);}
                id
            }else{
                let owner=identity.as_ref().map(|key|format!("exe:{key}"))
                    .or_else(||sender.as_ref().map(|key|format!("bus:{key}")));
                let mut owners=self.owners.lock().unwrap_or_else(|e|e.into_inner());
                // Cross-application replacement is rejected even when an app
                // spoofs another application's name or desktop-entry hint.
                let replacement=if owner.as_ref().is_some_and(|key|owners.get(&replaces_id)==Some(key)){
                    replaces_id
                }else{0};
                let id=store.notify_verified(replacement,app_name,summary,body,identity.as_deref());
                if let Some(owner)=owner {owners.insert(id,owner);}
                let snapshot=store.snapshot();
                owners.retain(|key,_|snapshot.notifications.iter().any(|entry|entry.id==*key));
                save_store(&store);
                id
            }
        };
        // The user explicitly dismissed this sender's ordinary notices via
        // their rule. Return a real fresh ID and close it with reason 2.
        if blocked {let _=Self::notification_closed(&emitter,id,2).await;}
        id
    }
    async fn close_notification(&self, id: u32, #[zbus(signal_emitter)] emitter: SignalEmitter<'_>) -> zbus::fdo::Result<()> {
        let changed = {
            let mut store = self.state.lock().unwrap_or_else(|e|e.into_inner());
            let changed = store.close(id);
            if changed {
                self.owners.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
                save_store(&store);
            }
            changed
        };
        if changed {
            Self::notification_closed(&emitter, id, 3).await.map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        }
        Ok(())
    }
    #[zbus(signal)]
    async fn notification_closed(emitter: &SignalEmitter<'_>, id: u32, reason: u32) -> zbus::Result<()>;
}

fn main() -> Result<(),Box<dyn Error>> {
    let state = Notifications::default();
    if let Ok(path) = snapshot_path() {publish(&path,&state.state.lock().unwrap().snapshot())?;}
    let center = NotificationCenter { state: state.state.clone() };
    let _conn = Builder::session()?
        .serve_at("/org/melaniadesktop/NotificationCenter",center)?
        .serve_at("/org/freedesktop/Notifications",state)?
        .name("org.freedesktop.Notifications")?
        .build()?;
    println!("Melania notifications: org.freedesktop.Notifications attivo");
    // Keep connection alive; the zbus internal executor dispatches requests.
    loop {std::thread::park();}
}
