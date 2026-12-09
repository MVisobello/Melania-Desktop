//! Only the disposable ordinary-lock bridge may instantiate this gate.
//! A PAM receipt is not a desktop-presented receipt or unlock.
use melania_native::native_wake_auth::{Password,ScopedAttemptStatus,ScopedAuthSupervisor,ScopedReceipt};
use std::{error::Error,fs::File,io::{Read,Error as IoError},num::NonZeroU64,
    os::{fd::{AsRawFd,FromRawFd},unix::fs::FileTypeExt},
    sync::atomic::{AtomicU64,Ordering},time::{Duration,Instant}};
use super::qemu_ordinary_lock_gate::Front;

static NEXT_ORDINARY_LOCK:AtomicU64=AtomicU64::new(1);

#[derive(Copy,Clone,Debug,Eq,PartialEq)]
struct OrdinaryScope<L> {
    instance:NonZeroU64,
    lease:L,
    owner_uid:u32,
}

#[derive(Copy,Clone,PartialEq,Eq)]
enum Phase { Black, Staged, VerifiedDesktop, Fault }

struct Gate<L,M> {
    scope:OrdinaryScope<L>,
    black:Front<M>,
    phase:Phase,
    desktop:Option<(Front<M>,Option<NonZeroU64>,Instant)>,
}
impl<L:Copy+Eq,M:Copy+Eq> Gate<L,M> {
    fn new(lease:L,black:Front<M>,owner_uid:u32)->Option<Self> {
        if owner_uid==0 || black.fb==0 || black.crtc==0 || black.connector==0 || black.encoder==0 {
            return None;
        }
        let id=NEXT_ORDINARY_LOCK.fetch_update(Ordering::AcqRel,Ordering::Acquire,|n|n.checked_add(1)).ok()?;
        Some(Self{scope:OrdinaryScope{instance:NonZeroU64::new(id)?,lease,owner_uid},
            black,phase:Phase::Black,desktop:None})
    }

    fn fail(&mut self)->bool {
        self.phase=Phase::Fault;
        self.desktop=None;
        false
    }

    fn scope_on_black(&self,lease:L,front:Front<M>,owner:u32)->Option<OrdinaryScope<L>> {
        (self.phase==Phase::Black && self.scope.lease==lease && self.scope.owner_uid==owner &&
            self.black==front).then_some(self.scope)
    }

    fn stage(&mut self,auth:&mut ScopedAuthSupervisor<OrdinaryScope<L>>,receipt:ScopedReceipt<OrdinaryScope<L>>,
        lease:L,black:Front<M>,uid:u32,desktop:Front<M>,now:Instant)->bool {
        if self.scope_on_black(lease,black,uid)!=Some(self.scope) ||
            desktop.fb==0 || desktop.fb==black.fb || (Front{fb:black.fb,..desktop})!=black ||
            !auth.consume(receipt,self.scope) {
            return self.fail();
        }
        let Some(until)=now.checked_add(Duration::from_secs(2)) else {return self.fail()};
        self.phase=Phase::Staged;
        self.desktop=Some((desktop,None,until));
        true
    }

    // Only the future KMS presenter may call with its actual routed fresh
    // flip and verified FB/mode readback. The PAM-only probe never invokes it.
    fn confirm_desktop(&mut self,lease:L,front:Front<M>,flip:NonZeroU64,now:Instant)->bool {
        if self.scope.lease!=lease || self.phase!=Phase::Staged ||
            !self.desktop.is_some_and(|(wanted,event,until)|wanted==front && event==Some(flip) && now<until) {
            return self.fail();
        }
        self.phase=Phase::VerifiedDesktop;
        true
    }

    fn release_allowed(&self,lease:L,front:Front<M>)->bool {
        self.scope.lease==lease && self.phase==Phase::VerifiedDesktop &&
            self.desktop.is_some_and(|(expected,_,_)|expected==front)
    }
}

/// One private inherited guest-only pipe, two equal ephemeral PAM passwords,
/// bounded and never exposed on Wayland, argv, logs, or the host's QMP port.
pub(super) fn credentials()->Result<(Password,Password),Box<dyn Error>> {
    let fd=std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_PAM_FD")?.parse::<i32>()?;
    if !(3..=1024).contains(&fd) {return Err("unexpected private credential descriptor".into());}
    // Validate the inherited fd before taking its unique ownership.
    let flags=unsafe{libc::fcntl(fd,libc::F_GETFL)};
    if flags<0 || flags&libc::O_ACCMODE!=libc::O_RDONLY {return Err("invalid credential descriptor".into());}
    let mut pipe=unsafe{File::from_raw_fd(fd)};
    if !pipe.metadata()?.file_type().is_fifo() ||
        unsafe{libc::fcntl(pipe.as_raw_fd(),libc::F_SETFL,flags|libc::O_NONBLOCK)}<0 ||
        unsafe{libc::fcntl(pipe.as_raw_fd(),libc::F_SETFD,libc::FD_CLOEXEC)}<0 {
        return Err("untrusted private credential pipe".into());
    }
    let mut a=vec![0;64].into_boxed_slice();
    let mut b=vec![0;64].into_boxed_slice();
    let valid=pipe.read_exact(&mut a).is_ok() && pipe.read_exact(&mut b).is_ok() &&
        a==b && a.iter().all(u8::is_ascii_hexdigit) && matches!(pipe.read(&mut [0u8]),Ok(0));
    // Transfer both allocations to the zeroizing type on all paths.
    let a=Password::from_owned(a);
    let b=Password::from_owned(b);
    if !valid {return Err("invalid private ordinary PAM credential frame".into());}
    Ok((a.ok_or("invalid first credential")?,b.ok_or("invalid second credential")?))
}

pub(super) struct DesktopStage<L,M>(Gate<L,M>);
impl<L:Copy+Eq,M:Copy+Eq> DesktopStage<L,M> {
    pub(super) fn arm_next_flip(&mut self,lease:L,black:Front<M>,previous_flip:NonZeroU64)->bool {
        let Some((front,None,until))=self.0.desktop else {return false;};
        let Some(next)=previous_flip.get().checked_add(1).and_then(NonZeroU64::new) else {return self.0.fail();};
        if self.0.phase!=Phase::Staged || self.0.scope.lease!=lease || self.0.black!=black ||
            Instant::now()>=until {return self.0.fail();}
        self.0.desktop=Some((front,Some(next),until));
        true
    }

    pub(super) fn verify_fresh_front(&mut self,lease:L,front:Front<M>,flip:NonZeroU64)->bool {
        self.0.confirm_desktop(lease,front,flip,Instant::now())
    }
}

pub(super) fn prove<L:Copy+Eq,M:Copy+Eq>(
    lease:L,black:Front<M>,desktop_candidate_fb:u32,
    verify:&mut dyn FnMut()->Result<(),Box<dyn Error>>,
    mut observe:impl FnMut(&str)->Result<(),Box<dyn Error>>,
)->Result<DesktopStage<L,M>,Box<dyn Error>> {
    let uid=unsafe{libc::getuid()};
    if uid==0 || uid!=unsafe{libc::geteuid()} {return Err("ordinary PAM fixture must be non-root".into());}
    let mut gate=Gate::new(lease,black,uid).ok_or("invalid ordinary PAM gate")?;
    let (poison,correct)=credentials()?;
    let scope=|| gate.scope_on_black(lease,black,uid).ok_or("lost ordinary lock auth scope");
    let mut auth=ScopedAuthSupervisor::default();
    let wrong=Password::from_owned(vec![b'z';64].into_boxed_slice()).ok_or("missing denial canary")?;
    verify()?;
    auth.begin(scope()?,wrong)?;
    if await_receipt(&mut auth,scope()?,verify)?.is_some() {
        return Err("wrong ordinary PAM credential accepted".into());
    }
    println!("MELANIA_NATIVE_ORDINARY_PAM_DENIED_WITH_BLACK=true");
    observe("pam-denied")?;
    verify()?;
    auth.begin(scope()?,poison)?;
    let revoked=await_receipt(&mut auth,scope()?,verify)?.ok_or("PAM did not issue poison-test receipt")?;
    auth.revoke();
    if auth.consume(revoked,scope()?) {
        return Err("ordinary PAM accepted revoked receipt".into());
    }
    println!("MELANIA_NATIVE_ORDINARY_PAM_REVOKED_RECEIPT_REJECTED=true");
    observe("pam-poison")?;
    verify()?;
    auth.begin(scope()?,correct)?;
    let allowed=await_receipt(&mut auth,scope()?,verify)?.ok_or("PAM denied correct ordinary credential")?;
    verify()?;
    let desktop=Front{fb:desktop_candidate_fb,..black};
    if !gate.stage(&mut auth,allowed,lease,black,uid,desktop,Instant::now()) ||
        gate.release_allowed(lease,black) || gate.release_allowed(lease,desktop) {
        return Err("ordinary PAM did not stage a strictly non-authorizing restore".into());
    }
    println!("MELANIA_NATIVE_ORDINARY_PAM_STAGED_NO_RELEASE=true");
    observe("pam-staged")?;
    verify()?;
    Ok(DesktopStage(gate))
}

pub(super) fn await_receipt<S:Copy+Eq>(auth:&mut ScopedAuthSupervisor<S>,scope:S,
    verify:&mut dyn FnMut()->Result<(),Box<dyn Error>>)->Result<Option<ScopedReceipt<S>>,Box<dyn Error>> {
    let end=Instant::now()+Duration::from_secs(8);
    loop {
        if let Err(error)=verify() {auth.revoke();return Err(error);}
        if Instant::now()>=end {auth.revoke();return Err(IoError::new(std::io::ErrorKind::TimedOut,"ordinary PAM proof").into());}
        match auth.poll(scope) {
            ScopedAttemptStatus::Waiting=>std::thread::sleep(Duration::from_millis(12)),
            ScopedAttemptStatus::Denied=>return Ok(None),
            ScopedAttemptStatus::Verified(receipt)=>{verify()?;return Ok(Some(receipt));},
            ScopedAttemptStatus::Idle=>return Err("ordinary PAM attempt missing".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const BLACK:Front<u32>=Front{connector:1,encoder:2,crtc:3,fb:4,timing:5};
    #[test]
    fn only_a_current_fresh_desktop_front_can_release() {
        let now=Instant::now();
        let wanted=Front{fb:7,..BLACK};
        for (lease,front,flip,at,expected) in [
            (100,wanted,1,now,true),(101,wanted,1,now,false),
            (100,BLACK,1,now,false),(100,wanted,2,now,false),
            (100,wanted,1,now+Duration::from_secs(2),false),
        ] {
            let mut gate=Gate::new(100,BLACK,1000).unwrap();
            assert!(!gate.release_allowed(100,wanted));
            assert!(gate.scope_on_black(101,BLACK,1000).is_none());
            assert!(gate.scope_on_black(100,BLACK,1001).is_none());
            assert!(gate.scope_on_black(100,wanted,1000).is_none());
            gate.phase=Phase::Staged;
            gate.desktop=Some((wanted,None,now+Duration::from_secs(2)));
            assert!(!gate.release_allowed(100,wanted));
            // Simulate registration of a real queued event for this pure reducer.
            gate.desktop=Some((wanted,Some(NonZeroU64::MIN),now+Duration::from_secs(2)));
            assert!(!gate.release_allowed(100,wanted));
            assert_eq!(gate.confirm_desktop(lease,front,NonZeroU64::new(flip).unwrap(),at),expected);
            assert_eq!(gate.release_allowed(100,wanted),expected);
            assert!(!gate.release_allowed(100,BLACK));
        }
    }
}
