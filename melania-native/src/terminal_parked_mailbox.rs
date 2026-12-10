//! Dormant private worker mailbox. No receipt constructor may be exposed to
//! runtime until the external root witness and kernel proofs are wired.
//! The bridge side must use try_send so seat/udev dispatch never waits on the
//! parked worker. Only the exclusive worker will poll (never block) here.
#![allow(dead_code)]
use std::{sync::mpsc::{self,Receiver,SyncSender,TryRecvError},time::Instant};
use std::num::{NonZeroU32,NonZeroU64};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Pin {
    pid:NonZeroU32,
    session:NonZeroU32,
    lease:NonZeroU64,
    topology:NonZeroU64,
}

#[derive(Debug)]
struct RootStartup {
    pin:Pin,
    token:NonZeroU64,
    deadline:Instant,
}
#[derive(Debug)]
struct ExactAlternate {
    pin:Pin,
    startup:NonZeroU64,
    kernel_cookie:NonZeroU64,
}
#[derive(Debug)]
struct RootReturn {
    pin:Pin,
    startup:NonZeroU64,
    alternate_cookie:NonZeroU64,
    token:NonZeroU64,
    deadline:Instant,
}

enum Phase {
    Parked,
    Forward(RootStartup),
    Alternate {startup:NonZeroU64,cookie:NonZeroU64},
    Returning,
    Contained,
}
struct ParkedWorker {
    pin:Pin,
    hard_deadline:Instant,
    phase:Phase,
    startup:Receiver<RootStartup>,
    restore:Receiver<RootReturn>,
}
struct BridgeSender {
    startup:SyncSender<RootStartup>,
    restore:SyncSender<RootReturn>,
}
fn mailbox(pin:Pin,hard_deadline:Instant)->(BridgeSender,ParkedWorker) {
    let (s, startup)=mpsc::sync_channel(1);
    let (r, restore)=mpsc::sync_channel(1);
    (BridgeSender{startup:s,restore:r},
     ParkedWorker{pin,hard_deadline,phase:Phase::Parked,startup,restore})
}

impl ParkedWorker {
    fn validate_live(&mut self,current:Option<Pin>,now:Instant)->Result<(),&'static str> {
        if current!=Some(self.pin) || now>=self.hard_deadline || matches!(self.phase,Phase::Contained) {
            self.phase=Phase::Contained;
            Err("terminal mailbox lost its live scope or deadline")
        } else {Ok(())}
    }

    fn poll_startup(&mut self,current:Option<Pin>,now:Instant)->Result<Option<NonZeroU64>,&'static str> {
        self.validate_live(current,now)?;
        if !matches!(self.phase,Phase::Parked) || !matches!(self.restore.try_recv(),Err(TryRecvError::Empty)) {
            self.phase=Phase::Contained;
            return Err("terminal startup was repeated or return arrived early");
        }
        match self.startup.try_recv() {
            Ok(receipt) if receipt.pin==self.pin && now<receipt.deadline &&
                receipt.deadline<=self.hard_deadline=>{
                let token=receipt.token;
                self.phase=Phase::Forward(receipt);
                Ok(Some(token))
            },
            Err(TryRecvError::Empty)=>Ok(None),
            _=>{self.phase=Phase::Contained;Err("terminal startup receipt refused")},
        }
    }

    fn prove_alternate(&mut self,current:Option<Pin>,now:Instant,proof:ExactAlternate)->Result<(),&'static str> {
        self.validate_live(current,now)?;
        match &self.phase {
            Phase::Forward(start) if proof.pin==start.pin && proof.startup==start.token &&
                now<start.deadline && matches!(self.startup.try_recv(),Err(TryRecvError::Empty)) &&
                matches!(self.restore.try_recv(),Err(TryRecvError::Empty))=>{
                self.phase=Phase::Alternate{startup:start.token,cookie:proof.kernel_cookie};
                Ok(())
            },
            _=>{self.phase=Phase::Contained;Err("terminal alternate proof refused")},
        }
    }

    fn poll_return(&mut self,current:Option<Pin>,now:Instant)->Result<Option<NonZeroU64>,&'static str> {
        self.validate_live(current,now)?;
        match (&self.phase,self.startup.try_recv()) {
            (Phase::Alternate{startup,cookie},Err(TryRecvError::Empty))=>match self.restore.try_recv() {
                Ok(receipt) if receipt.pin==self.pin && receipt.startup==*startup &&
                    receipt.alternate_cookie==*cookie && receipt.token!=*startup &&
                    now<receipt.deadline && receipt.deadline<=self.hard_deadline=>{
                    self.phase=Phase::Returning;
                    Ok(Some(receipt.token))
                },
                Err(TryRecvError::Empty)=>Ok(None),
                _=>{self.phase=Phase::Contained;Err("terminal return receipt refused")},
            },
            _=>{self.phase=Phase::Contained;Err("terminal return is unordered or repeated")},
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    fn id(x:u64)->NonZeroU64{NonZeroU64::new(x).unwrap()}
    fn pin()->Pin{Pin{pid:NonZeroU32::new(15).unwrap(),session:NonZeroU32::new(2).unwrap(),
        lease:id(3),topology:id(4)}}
    fn setup()->(Instant,Instant,Pin,BridgeSender,ParkedWorker){
        let now=Instant::now();let deadline=now+Duration::from_secs(2);let p=pin();
        let (tx,rx)=mailbox(p,deadline); (now,deadline,p,tx,rx)
    }
    #[test]
    fn polls_nonblocking_and_distinguishes_startup_proof_and_separate_return() {
        let (now,deadline,p,tx,mut rx)=setup();
        assert_eq!(rx.poll_startup(Some(p),now),Ok(None));
        tx.startup.try_send(RootStartup{pin:p,token:id(20),deadline}).unwrap();
        assert!(tx.startup.try_send(RootStartup{pin:p,token:id(21),deadline}).is_err());
        assert_eq!(rx.poll_startup(Some(p),now),Ok(Some(id(20))));
        rx.prove_alternate(Some(p),now,ExactAlternate{pin:p,startup:id(20),kernel_cookie:id(50)}).unwrap();
        assert_eq!(rx.poll_return(Some(p),now),Ok(None));
        tx.restore.try_send(RootReturn{pin:p,startup:id(20),alternate_cookie:id(50),token:id(21),deadline}).unwrap();
        assert_eq!(rx.poll_return(Some(p),now),Ok(Some(id(21))));
        assert!(rx.poll_return(Some(p),now).is_err());
    }
    #[test]
    fn refuses_foreign_revoked_expired_unordered_and_replayed_receipts() {
        for case in 0..9 {
            let (now,deadline,p,tx,mut rx)=setup();
            let foreign=Pin{topology:id(17),..p};
            if case==0 {tx.restore.try_send(RootReturn{pin:p,startup:id(20),alternate_cookie:id(50),
                token:id(21),deadline}).unwrap();}
            tx.startup.try_send(RootStartup{pin:if case==1 {foreign}else{p},token:id(20),
                deadline:if case==2 {now}else{deadline}}).unwrap();
            if case<4 {
                assert!(rx.poll_startup(if case==3 {None}else{Some(p)},now).is_err());
                assert!(rx.poll_startup(Some(p),now).is_err());continue;
            }
            assert!(rx.poll_startup(Some(p),now).is_ok());
            if case==4 {tx.startup.try_send(RootStartup{pin:p,token:id(20),deadline}).unwrap();}
            let result=rx.prove_alternate(Some(p),now,
                ExactAlternate{pin:p,startup:id(if case==5{99}else{20}),kernel_cookie:id(50)});
            if case<=5 {assert!(result.is_err());continue;}
            result.unwrap();
            tx.restore.try_send(RootReturn{pin:p,startup:id(20),alternate_cookie:id(if case==6{51}else{50}),
                token:id(if case==7{20}else{21}),deadline}).unwrap();
            assert!(rx.poll_return(Some(p),if case==8{deadline}else{now}).is_err());
            assert!(rx.poll_return(Some(p),now).is_err());
        }
    }
}

// Cross-thread *liveness only*, not a root grant. Release/acquire pairs the
// real bridge dispatch result with the worker's checks on its borrowed FD.
use std::sync::{Arc,atomic::{AtomicU8,Ordering}};
const WAITING:u8=0;
const LIVE:u8=1;
const VERIFIED_READBACK:u8=2;
const CLEANUP_REQUESTED:u8=3;
const REVOKED:u8=4;
pub struct ParkedLeaseObserver(Arc<AtomicU8>);
pub struct ParkedWorkerLease(Arc<AtomicU8>);

impl ParkedLeaseObserver {
    pub fn note_dispatched_lifecycle(&self,active:bool,gpu_unchanged:bool) {
        if active && gpu_unchanged {
            let _=self.0.compare_exchange(WAITING,LIVE,Ordering::AcqRel,Ordering::Acquire);
        } else {
            self.0.store(REVOKED,Ordering::Release);
        }
    }
}
impl ParkedLeaseObserver {
    pub fn confirmed_readback(&self)->bool {
        self.0.load(Ordering::Acquire)==VERIFIED_READBACK
    }
    pub fn request_read_only_cleanup(&self)->Result<(), &'static str> {
        self.0.compare_exchange(VERIFIED_READBACK,CLEANUP_REQUESTED,Ordering::AcqRel,Ordering::Acquire)
            .map(|_|()).map_err(|_|"out-of-order, stale or revoked parked cleanup")
    }
}
impl Drop for ParkedLeaseObserver {
    fn drop(&mut self) { self.0.store(REVOKED,Ordering::Release); }
}

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
pub fn open_disposable_tagged_observer(session:&str,deadline:Instant)
    ->Result<(ParkedLeaseObserver,ParkedWorkerLease,impl Fn()->Result<Option<NonZeroU64>,String>),String>{
    // Tagged never borrows the scope of the existing read-only ISO profile.
    let records=crate::terminal_tagged_root_records::TaggedRecords::checked_disposable(session,deadline)?;
    let (a,b)=lease_channel();
    Ok((a,b,move||records.observe_generation()))
}

impl ParkedWorkerLease {
    pub(crate) fn tagged_live(&self)->Result<(),String> {
        if self.0.load(Ordering::Acquire)==LIVE {Ok(())}
        else {Err("tagged bridge seat dispatch lease is not live".into())}
    }

    pub(crate) fn park_read_only(&self,deadline:Instant,mut check:impl FnMut()->Result<(),String>,
        mut exact_boot:impl FnMut()->Result<bool,Box<dyn std::error::Error>>)
        ->Result<(),Box<dyn std::error::Error>> {
        while Instant::now()<deadline {
            match self.0.load(Ordering::Acquire) {
                WAITING=>{},
                LIVE=>{
                    check()?;
                    if !exact_boot()? {return Err("parked candidate lost exact two boot heads".into());}
                    check()?;
                    if self.0.load(Ordering::Acquire)!=LIVE {
                        return Err("parked candidate lease changed around live readback".into());
                    }
                    // No root startup/return transport is wired. This is
                    // deliberately only a readback before the normal queue.
                    return Ok(());
                },
                _=>return Err("parked candidate lease revoked".into()),
            }
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        Err("parked candidate expired awaiting live bridge dispatch".into())
    }
    pub(crate) fn readback_then_wait_for_cleanup(&self,deadline:Instant,
        mut check:impl FnMut()->Result<(),String>,
        mut exact_boot:impl FnMut()->Result<bool,Box<dyn std::error::Error>>)
        ->Result<(),Box<dyn std::error::Error>> {
        self.park_read_only(deadline,&mut check,&mut exact_boot)?;
        if Instant::now()>=deadline ||
            self.0.compare_exchange(LIVE,VERIFIED_READBACK,Ordering::AcqRel,Ordering::Acquire).is_err() {
            return Err("could not publish exact live parked readback".into());
        }
        while Instant::now()<deadline {
            match self.0.load(Ordering::Acquire) {
                VERIFIED_READBACK=>check()?,
                CLEANUP_REQUESTED=>{
                    check()?;
                    if !exact_boot()? {
                        return Err("parked pair changed before separate cleanup".into());
                    }
                    check()?;
                    if Instant::now()>=deadline || self.0.load(Ordering::Acquire)!=CLEANUP_REQUESTED {
                        return Err("parked scope revoked around verified cleanup".into());
                    }
                    return Ok(());
                },
                _=>return Err("parked scope revoked awaiting cleanup".into()),
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Err("parked cleanup deadline expired".into())
    }

}

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
pub fn open_disposable_read_only_lease()
    ->Result<(ParkedLeaseObserver,ParkedWorkerLease),Box<dyn std::error::Error>> {
    use std::{io::Read,os::unix::fs::{MetadataExt,OpenOptionsExt}};
    use rustix::fs::{fstatvfs,StatVfsMountFlags};
    let vendor=std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    // SAFETY: no side effects; reads our effective UID only.
    let uid=unsafe {libc::geteuid()};
    if !["QEMU","Bochs","KVM"].iter().any(|name|vendor.contains(*name)||model.contains(*name)) ||
      std::env::var("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ADMISSION").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
      std::env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") ||
      std::fs::read_link("/proc/self/fd/0")?!=std::path::Path::new("/dev/tty1") || uid<1000 {
        return Err("parked worker needs exact disposable nonroot Greetd lease".into());
    }
    let file=std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK|libc::O_CLOEXEC)
        .open("/mnt/melania-native-package/login-terminal-parked-profile")?;
    let meta=file.metadata()?;
    let mut bytes=Vec::new();
    if !meta.is_file() || meta.uid()!=0 || meta.mode()&0o777!=0o444 ||
        !fstatvfs(&file)?.f_flag.contains(StatVfsMountFlags::RDONLY) {
        return Err("parked worker profile must be root-owned immutable media".into());
    }
    file.take(65).read_to_end(&mut bytes)?;
    if bytes!=b"greetd-terminal-parked-readonly-v1\n" {
        return Err("wrong immutable parked worker profile".into());
    }
    Ok(lease_channel())
}

fn lease_channel()->(ParkedLeaseObserver,ParkedWorkerLease) {
    let shared=Arc::new(AtomicU8::new(WAITING));
    (ParkedLeaseObserver(shared.clone()),ParkedWorkerLease(shared))
}

#[cfg(test)]
#[test]
fn parked_real_thread_shape_checks_readback_and_latches_revocation() {
    let (bridge,worker)=lease_channel();
    let finish=Instant::now()+std::time::Duration::from_secs(1);
    let result=std::thread::scope(|scope|{
        let thread=scope.spawn(||worker.park_read_only(finish,||Ok(()),||Ok(true))
            .map_err(|e|e.to_string()));
        bridge.note_dispatched_lifecycle(true,true);
        thread.join().unwrap()
    });
    assert!(result.is_ok());
    let raced=worker.park_read_only(finish,||Ok(()),||{
        bridge.note_dispatched_lifecycle(false,true);
        Ok(true)
    });
    assert!(raced.is_err());
    bridge.note_dispatched_lifecycle(true,true);
    assert!(worker.park_read_only(finish,||Ok(()),||panic!("revoked lease must not read")).is_err());
    let (bridge,worker)=lease_channel();
    drop(bridge);
    assert!(worker.park_read_only(finish,||Ok(()),||panic!("dropped observer must not read")).is_err());
}

#[cfg(test)]
#[test]
fn parked_readback_does_not_request_its_own_cleanup() {
    use std::sync::atomic::AtomicUsize;
    let (bridge,worker)=lease_channel();
    let deadline=Instant::now()+std::time::Duration::from_secs(1);
    let checks=AtomicUsize::new(0);
    std::thread::scope(|scope|{
        let thread=scope.spawn(||worker.readback_then_wait_for_cleanup(deadline,||Ok(()),||{
            checks.fetch_add(1,Ordering::Relaxed); Ok(true)
        }).map_err(|e|e.to_string()));
        assert!(bridge.request_read_only_cleanup().is_err());
        bridge.note_dispatched_lifecycle(true,true);
        while !bridge.confirmed_readback() && Instant::now()<deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        assert!(bridge.confirmed_readback());
        assert_eq!(checks.load(Ordering::Relaxed),1);
        assert!(!thread.is_finished());
        bridge.request_read_only_cleanup().unwrap();
        assert!(bridge.request_read_only_cleanup().is_err());
        assert!(thread.join().unwrap().is_ok());
        assert_eq!(checks.load(Ordering::Relaxed),2);
    });
}
