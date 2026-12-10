//! Separate endpoint for a future disposable installed Greetd lock fixture.
//! No listening socket, wl_seat, ordinary surfaces, or normal publication.
//! It must not be added to the existing parked/tagged success profile.
#![allow(dead_code)]
use smithay::reexports::wayland_server::{backend::ClientId,Client,Display,Resource};
use smithay::wayland::session_lock::{LockSurface,SessionLocker,SessionLockHandler,SessionLockManagerState};
use smithay::reexports::wayland_server::protocol::{wl_output::WlOutput};
use std::{io,num::NonZeroU64,os::unix::net::UnixStream,time::{Duration,Instant}};
use crate::native_wake_auth::{DiagnosticAttemptStatus,ScopedAuthSupervisor};
use crate::terminal_installed_pam_frame::{PostOpticalAuthPermit,read_scoped_inherited_pipe};
use std::os::fd::OwnedFd;
use crate::terminal_tagged_worker::InstalledHeldBlack;
use smithay::reexports::wayland_protocols::ext::session_lock::v1::server::ext_session_lock_v1::ExtSessionLockV1;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct AuthScope {
    uid:u32,
    request:Instant,
    reader:NonZeroU64,
    cookie:NonZeroU64,
}
pub(crate) enum InstalledAuthOutcome { Waiting, WrongPassword, Rejected, AcceptedProtected }


/// Transport authorization is stronger than SO_PEERCRED on a pre-spawn
/// socketpair. The future trusted launcher must prove exclusive inherited
/// endpoint ownership and exact child lifetime; no production constructor.
pub(crate) struct AdmittedLockerPeer {
    fd:UnixStream,
}

struct LockOnlyDisplay {
    manager:Option<SessionLockManagerState>,
    owner:Option<ClientId>,
    pending:Option<(Instant,SessionLocker)>,
    acknowledged:bool,
    locked_resource:Option<ExtSessionLockV1>,
    denied_unlock:bool,
}

impl SessionLockHandler for LockOnlyDisplay {
    fn lock_state(&mut self)->&mut SessionLockManagerState {
        self.manager.as_mut().expect("private lock manager initialized before dispatch")
    }
    fn lock(&mut self,confirmation:SessionLocker) {
        let real=confirmation.ext_session_lock().client().map(|client|client.id());
        if self.owner.is_some() && self.owner==real && self.pending.is_none() && !self.acknowledged {
            self.pending=Some((Instant::now(),confirmation));
        }
    }
    fn new_surface(&mut self,_surface:LockSurface,_output:WlOutput) {
        // This opaque diagnostic exposes no wl_output or surface global;
        // it cannot admit user content in its compositor-owned black route.
        self.denied_unlock=true;
    }
    fn unlock(&mut self) {
        // Even a protocol unlock request must not drop isolation or grant
        // access. Only the separately bound PAM/retirement authority acts.
        self.denied_unlock=true;
    }
}
smithay::delegate_session_lock!(LockOnlyDisplay);

pub(crate) struct InstalledPrivateLock {
    display:Display<LockOnlyDisplay>,
    state:LockOnlyDisplay,
    held_auth:Option<AuthScope>,
    auth:ScopedAuthSupervisor<AuthScope>,
    accepted:bool,
}

impl InstalledPrivateLock {
    pub(crate) fn new(transport:AdmittedLockerPeer)->io::Result<Self> {
        let display=Display::new().map_err(io::Error::other)?;
        let mut handle=display.handle();
        let owner=handle.insert_client(transport.fd,std::sync::Arc::new(()))?.id();
        let visibility=owner.clone();
        let manager=SessionLockManagerState::new::<LockOnlyDisplay,_>(&handle,
            move |client:&Client|client.id()==visibility);
        Ok(Self{display,state:LockOnlyDisplay{manager:Some(manager),owner:Some(owner),pending:None,
            acknowledged:false,locked_resource:None,denied_unlock:false},
            held_auth:None,auth:ScopedAuthSupervisor::default(),accepted:false})
    }

    pub(crate) fn pump(&mut self)->io::Result<()> {
        self.display.dispatch_clients(&mut self.state)?;
        self.display.flush_clients()
    }

    pub(crate) fn pending_live_request(&self)->Option<Instant>{
        let (at,pending)=self.state.pending.as_ref()?;
        let lock=pending.ext_session_lock();
        (lock.is_alive() && lock.client().map(|p|p.id())==self.state.owner &&
         !self.state.acknowledged && !self.state.denied_unlock).then_some(*at)
    }

    pub(crate) fn acknowledge_actual_black(&mut self,proof:InstalledHeldBlack)->io::Result<()> {
        // SAFETY: reads only the current process's kernel identity.
        let uid=unsafe{libc::getuid()};
        // Same user as the fixed no-setuid verifier, never username/UID
        // selected by a private protocol peer or a supplied password.
        if uid<1000 || uid!=unsafe{libc::geteuid()} {
            return Err(io::Error::other("diagnostic requires real same-owner desktop UID"));
        }
        let (reader,cookie)=proof.scope();
        self.acknowledge_inner(proof.request(),proof.deadline())?;
        self.held_auth=Some(AuthScope{uid,request:proof.request(),reader,cookie});
        Ok(())
    }

    fn actual_auth_scope(&mut self,proof:&InstalledHeldBlack)->Option<AuthScope>{
        let (reader,cookie)=proof.scope();
        let same=self.held_auth.is_some_and(|s|s.request==proof.request() && s.reader==reader && s.cookie==cookie);
        if self.pump().is_err() || !same || Instant::now()>=proof.deadline() || !self.state.acknowledged ||
            self.state.denied_unlock ||
            !self.state.locked_resource.as_ref().is_some_and(|r|r.is_alive() &&
                r.client().map(|p|p.id())==self.state.owner) {
            self.held_auth=None;
            self.auth.revoke();
            return None;
        }
        self.held_auth
    }

    pub(crate) fn begin_stored_probe(&mut self,proof:InstalledHeldBlack,grant:Option<PostOpticalAuthPermit>,
        take_pipe:impl FnOnce()->io::Result<OwnedFd>,wrong:bool)->io::Result<()>{
        if self.accepted {return Err(io::Error::other("installed diagnostic auth already consumed"));}
        let (reader,cookie)=proof.scope();
        let (passwords,expires)=with_post_optical_grant(grant,proof.request(),reader,cookie,proof.deadline(),|permit|{
            // Revalidate the actual private Wayland role and held route before
            // touching the credential descriptor. No fd/credential on refusal.
            self.actual_auth_scope(&proof).ok_or_else(||io::Error::other("missing current held lock scope"))?;
            let expires=permit.expires();
            Ok((read_scoped_inherited_pipe(take_pipe()?,permit)?,expires))
        })?;
        // Pipe validation is bounded, but a peer can disappear mid-operation.
        let scope=self.actual_auth_scope(&proof).ok_or_else(||io::Error::other("missing current held lock scope"))?;
        if Instant::now()>=expires {return Err(io::Error::other("post-optical grant expired before authentication"));}
        self.auth.begin(scope,if wrong {passwords.intentionally_wrong} else {passwords.stored_correct})
    }

    pub(crate) fn poll_password(&mut self,proof:InstalledHeldBlack)->InstalledAuthOutcome {
        let Some(scope)=self.actual_auth_scope(&proof) else {return InstalledAuthOutcome::Rejected;};
        match self.auth.poll_diagnostic(scope) {
            DiagnosticAttemptStatus::Waiting=>InstalledAuthOutcome::Waiting,
            DiagnosticAttemptStatus::WrongPassword=>InstalledAuthOutcome::WrongPassword,
            DiagnosticAttemptStatus::Verified(receipt)=>{
                if self.auth.consume(receipt,scope) {
                    self.accepted=true;
                    InstalledAuthOutcome::AcceptedProtected
                } else {InstalledAuthOutcome::Rejected}
            },
            _=>InstalledAuthOutcome::Rejected,
        }
    }

    fn acknowledge_inner(&mut self,request:Instant,deadline:Instant)->io::Result<()> {
        self.pump()?;
        let now=Instant::now();
        if self.pending_live_request()!=Some(request) || now>=deadline ||
            now.saturating_duration_since(request)>=Duration::from_secs(8) {
            return Err(io::Error::other("private locked event lacks same fresh protected request"));
        }
        let (_,locker)=self.state.pending.take().ok_or_else(||io::Error::other("private lock request lost"))?;
        self.state.locked_resource=Some(locker.ext_session_lock().clone());
        self.state.acknowledged=true;
        locker.lock();
        self.display.flush_clients()
    }
}

fn with_post_optical_grant<T>(grant:Option<PostOpticalAuthPermit>,request:Instant,reader:NonZeroU64,
    cookie:NonZeroU64,deadline:Instant,action:impl FnOnce(PostOpticalAuthPermit)->io::Result<T>)->io::Result<T>{
    let permit=grant.filter(|permit|permit.matches(request,reader,cookie,deadline,Instant::now()))
        .ok_or_else(||io::Error::other("missing live post-optical grant"))?;
    action(permit)
}

mod local_client {
    use super::*;
    use wayland_client::{Connection,Dispatch,QueueHandle,EventQueue,protocol::{wl_callback,wl_registry}};
    use wayland_protocols::ext::session_lock::v1::client::{ext_session_lock_manager_v1 as manager,ext_session_lock_v1 as lock};
    #[derive(Default)]
    pub(super) struct ClientState{pub(super) globals:Vec<String>,pub(super) manager:Option<manager::ExtSessionLockManagerV1>,pub(super) locked:usize,pub(super) synced:usize}
    impl Dispatch<wl_registry::WlRegistry,()> for ClientState{
        fn event(s:&mut Self,r:&wl_registry::WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>) {
            if let wl_registry::Event::Global{name,interface,..}=e {
                if interface=="ext_session_lock_manager_v1" {s.manager=Some(r.bind(name,1,q,()));}
                s.globals.push(interface);
            }
        }
    }
    impl Dispatch<wl_callback::WlCallback,()> for ClientState{
        fn event(s:&mut Self,_:&wl_callback::WlCallback,e:wl_callback::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
            if matches!(e,wl_callback::Event::Done{..}){s.synced+=1;}
        }
    }
    wayland_client::delegate_noop!(ClientState: ignore manager::ExtSessionLockManagerV1);
    impl Dispatch<lock::ExtSessionLockV1,()> for ClientState{
        fn event(s:&mut Self,_:&lock::ExtSessionLockV1,e:lock::Event,_:&(),_:&Connection,_:&QueueHandle<Self>){
            if matches!(e,lock::Event::Locked){s.locked+=1;}
        }
    }


    pub(super) fn pump(a:&mut InstalledPrivateLock,c:&Connection,q:&mut EventQueue<ClientState>,s:&mut ClientState)
        ->io::Result<()> {
        c.flush().map_err(io::Error::other)?; a.pump()?;
        if let Some(read)=q.prepare_read() {
            if let Err(e)=read.read() {
                if !matches!(&e,wayland_client::backend::WaylandError::Io(e) if e.kind()==io::ErrorKind::WouldBlock){
                    return Err(io::Error::other(e));
                }
            }
        }
        q.dispatch_pending(s).map_err(io::Error::other)?;
        Ok(())
    }
}

pub(crate) struct ProcessLocalWire {
    server:InstalledPrivateLock,
    client:wayland_client::Connection,
    queue:wayland_client::EventQueue<local_client::ClientState>,
    state:local_client::ClientState,
    _registry:wayland_client::protocol::wl_registry::WlRegistry,
    request:Option<wayland_protocols::ext::session_lock::v1::client::ext_session_lock_v1::ExtSessionLockV1>,
}

impl ProcessLocalWire {
    pub(crate) fn open(root:&crate::terminal_tagged_root_records::TaggedRecords)->io::Result<Self> {
        root.check_wire_held().map_err(io::Error::other)?;
        let (a,b)=UnixStream::pair()?;
        let server=InstalledPrivateLock::new(AdmittedLockerPeer{fd:a})?;
        let client=wayland_client::Connection::from_socket(b).map_err(io::Error::other)?;
        let queue=client.new_event_queue();
        let registry=client.display().get_registry(&queue.handle(),());
        Ok(Self{server,client,queue,state:local_client::ClientState::default(),_registry:registry,request:None})
    }

    pub(crate) fn request(&mut self,mut hold:impl FnMut()->Result<(),String>)->io::Result<Instant> {
        let until=Instant::now()+Duration::from_secs(2);
        while Instant::now()<until {
            hold().map_err(io::Error::other)?;
            self.pump()?;
            if self.state.globals!=["ext_session_lock_manager_v1"] && !self.state.globals.is_empty() {
                return Err(io::Error::other("unexpected ordinary lock-fixture globals"));
            }
            if self.request.is_none() {
                if let Some(manager)=self.state.manager.as_ref(){
                    self.request=Some(manager.lock(&self.queue.handle(),()));
                }
            }
            if let Some(at)=self.server.pending_live_request() {
                if self.state.locked!=0 {return Err(io::Error::other("wire ready before fresh black"));}
                return Ok(at);
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        Err(io::Error::other("private wire fixture request deadline"))
    }

    fn pump(&mut self)->io::Result<()> {
        local_client::pump(&mut self.server,&self.client,&mut self.queue,&mut self.state)
    }
    pub(crate) fn ack(&mut self,proof:InstalledHeldBlack)->io::Result<()> {
        self.server.acknowledge_actual_black(proof)?;
        self.pump()?;
        if self.state.locked!=1 {return Err(io::Error::other("private wire did not receive exact LOCKED event"));}
        Ok(())
    }
    pub(crate) fn submit_protected_canary(&mut self,proof:&InstalledHeldBlack,
        password:crate::native_wake_auth::Password)->io::Result<()>{
        let scope=self.server.actual_auth_scope(proof)
            .ok_or_else(||io::Error::other("protected keyboard lost current lock auth scope"))?;
        self.server.auth.begin(scope,password)
    }

    pub(crate) fn poll_protected_canary(&mut self,proof:InstalledHeldBlack)->InstalledAuthOutcome{
        self.server.poll_password(proof)
    }

    pub(crate) fn verify_still_locked(&mut self)->io::Result<()>{
        self.pump()?;
        if self.state.locked!=1 || !self.server.state.acknowledged ||
            self.server.state.denied_unlock {return Err(io::Error::other("private lock no longer held"));}
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use local_client::{ClientState,pump};
    use wayland_client::Connection;
    #[test]
    fn absent_post_optical_grant_cannot_touch_credentials(){
        let id=NonZeroU64::new(1).unwrap();
        let now=Instant::now();
        let error=with_post_optical_grant::<()>(None,now,id,id,now+Duration::from_secs(1),|_|{
            panic!("credentials must not be accessed");
        }).unwrap_err();
        assert_eq!(error.to_string(),"missing live post-optical grant");
    }

    #[test]
    fn second_real_wayland_peer_cannot_see_private_lock_global(){
        let (a,b)=UnixStream::pair().unwrap();
        let mut server=InstalledPrivateLock::new(AdmittedLockerPeer{fd:a}).unwrap();
        let _authorized=Connection::from_socket(b).unwrap();
        let (a,b)=UnixStream::pair().unwrap();
        server.display.handle().insert_client(a,std::sync::Arc::new(())).unwrap();
        let foreign=Connection::from_socket(b).unwrap();
        let mut queue=foreign.new_event_queue();
        let _registry=foreign.display().get_registry(&queue.handle(),());
        let _fence=foreign.display().sync(&queue.handle(),());
        let mut state=ClientState::default();
        let until=Instant::now()+Duration::from_secs(1);
        while state.synced==0 && Instant::now()<until {
            pump(&mut server,&foreign,&mut queue,&mut state).unwrap();
        }
        assert_eq!(state.synced,1);
        assert!(state.globals.is_empty() && state.manager.is_none());
        assert!(server.pending_live_request().is_none());
    }
    #[test]
    fn actual_private_wayland_lock_request_and_event_without_normal_globals(){
        let (a,b)=UnixStream::pair().unwrap();
        let mut server=InstalledPrivateLock::new(AdmittedLockerPeer{fd:a}).unwrap();
        let client=Connection::from_socket(b).unwrap();
        let mut queue=client.new_event_queue();
        let handle=queue.handle();
        let _registry=client.display().get_registry(&handle,());
        let mut state=ClientState::default();
        pump(&mut server,&client,&mut queue,&mut state).unwrap();
        assert_eq!(state.globals,["ext_session_lock_manager_v1"]);
        let lock=state.manager.as_ref().unwrap().lock(&handle,());
        pump(&mut server,&client,&mut queue,&mut state).unwrap();
        let at=server.pending_live_request().unwrap();
        assert_eq!(state.locked,0);
        assert!(server.acknowledge_inner(at,Instant::now()).is_err());
        assert!(server.acknowledge_inner(at-Duration::from_millis(1),Instant::now()+Duration::from_secs(1)).is_err());
        // Test-only gate transition; no actual KMS receipt is made up.
        server.acknowledge_inner(at,Instant::now()+Duration::from_secs(1)).unwrap();
        pump(&mut server,&client,&mut queue,&mut state).unwrap();
        assert_eq!(state.locked,1);
        assert!(server.acknowledge_inner(at,Instant::now()+Duration::from_secs(1)).is_err());
        lock.unlock_and_destroy();
        pump(&mut server,&client,&mut queue,&mut state).unwrap();
        assert!(server.state.acknowledged && server.state.denied_unlock);
    }
}
