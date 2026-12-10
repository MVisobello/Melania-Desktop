//! Sealed disposable lock-keyboard editor. No source, Wayland seat or PAM caller.
#![allow(dead_code)]
use crate::native_wake_auth::Password;
use std::{num::NonZeroU64 as Id,time::Instant};

const LEN:usize=48;

#[derive(Clone,Copy,PartialEq,Eq)]
struct Source { node:Id, addition:Id }

#[derive(Clone,Copy,PartialEq,Eq)]
struct Scope { source:Source, reader:Id, cookie:Id, deadline:Instant }

// No constructor: a future same-logind source must prove known neutral
// hardware state and exact live role, protected scanout and optical witness.
struct Arm { scope:Scope, drained:Id }

struct Edge { source:Source, reader:Id, cookie:Id, sequence:Id, code:u16, down:bool, repeat:bool }

fn wipe(bytes:&mut [u8]) {
    for byte in bytes {
        // SAFETY: this is a uniquely owned writable byte.
        unsafe {std::ptr::write_volatile(byte,0);}
    }
    std::sync::atomic::compiler_fence(std::sync::atomic::Ordering::SeqCst);
}

struct Editor { scope:Scope, latest:Id, buffer:Box<[u8]>, len:usize, held:Option<u16>, closed:bool }

enum Key { Char(u8), Backspace, Submit, Cancel }

// Linux input-event-codes.h KEY_* UAPI; fixed fixture alphabet only.
// Z is an impossible canary for the exact lowercase hex fixture credential.
fn key(code:u16)->Option<Key>{
    Some(match code {
        2..=10=>Key::Char(b'1'+(code-2) as u8),11=>Key::Char(b'0'),
        30=>Key::Char(b'a'),48=>Key::Char(b'b'),46=>Key::Char(b'c'),
        32=>Key::Char(b'd'),18=>Key::Char(b'e'),33=>Key::Char(b'f'),44=>Key::Char(b'z'),
        14=>Key::Backspace,28=>Key::Submit,1=>Key::Cancel,_=>return None,
    })
}

impl Editor {
    fn from_arm(arm:Arm)->Self{Self::empty(arm.scope,arm.drained)}
    fn empty(scope:Scope,latest:Id)->Self{
        Self{scope,latest,buffer:vec![0;LEN].into_boxed_slice(),len:0,held:None,closed:false}
    }
    fn close(&mut self){
        wipe(&mut self.buffer); self.len=0; self.held=None; self.closed=true;
    }
    fn edge(&mut self,e:Edge,now:Instant)->Option<Password>{
        if self.closed{return None;}
        if now>=self.scope.deadline || e.reader!=self.scope.reader || e.cookie!=self.scope.cookie {
            self.close();return None;
        }
        if e.source!=self.scope.source || e.sequence<=self.latest{return None;}
        if self.latest.get().checked_add(1)!=Some(e.sequence.get()){self.close();return None;}
        self.latest=e.sequence;
        if e.repeat{return None;}
        let Some(key)=key(e.code) else{self.close();return None;};
        if e.down{
            if self.held.is_some(){self.close();}else{self.held=Some(e.code);}
            return None;
        }
        if self.held.take()!=Some(e.code){self.close();return None;}
        match key{
            Key::Char(byte) if self.len<LEN=>{self.buffer[self.len]=byte;self.len+=1;},
            Key::Backspace if self.len!=0=>{self.len-=1;wipe(&mut self.buffer[self.len..self.len+1]);},
            Key::Submit if self.len==LEN=>{
                self.closed=true;self.len=0;
                // Transfer the allocation without copying secret bytes.
                return Password::from_owned(std::mem::take(&mut self.buffer));
            },
            Key::Char(_) | Key::Cancel | Key::Submit=>self.close(),
            Key::Backspace=>{},
        }
        None
    }
}
impl Drop for Editor{fn drop(&mut self){self.close();}}

#[cfg(test)]
mod tests{
    use super::*;
    fn n(x:u64)->Id{Id::new(x).unwrap()}
    fn setup()->(Editor,Instant){
        let now=Instant::now();
        (Editor::empty(Scope{source:Source{node:n(7),addition:n(3)},reader:n(9),cookie:n(11),
            deadline:now+std::time::Duration::from_secs(8)},n(1)),now)
    }
    fn edge(s:u64,code:u16,down:bool)->Edge{
        Edge{source:Source{node:n(7),addition:n(3)},reader:n(9),cookie:n(11),
            sequence:n(s),code,down,repeat:false}
    }
    fn press(ed:&mut Editor,now:Instant,code:u16)->Option<Password>{
        let id=ed.latest.get();
        assert!(ed.edge(edge(id+1,code,true),now).is_none());
        ed.edge(edge(id+2,code,false),now)
    }
    fn clean(ed:&Editor)->bool{
        ed.closed && ed.len==0 && ed.held.is_none() && ed.buffer.iter().all(|v|*v==0)
    }
    #[test]
    fn exact_single_submit_after_release_ignores_repeat(){
        let (mut ed,now)=setup();
        for _ in 0..LEN {assert!(press(&mut ed,now,44).is_none());}
        let seq=ed.latest.get();
        assert!(ed.edge(edge(seq+1,28,true),now).is_none());
        let mut repeat=edge(seq+2,28,true);repeat.repeat=true;
        assert!(ed.edge(repeat,now).is_none());
        let password=ed.edge(edge(seq+3,28,false),now);
        assert!(password.is_some() && clean(&ed) && ed.buffer.is_empty());
        assert!(press(&mut ed,now,28).is_none());
        drop(password);
    }
    #[test]
    fn replaced_foreign_or_replayed_source_cannot_edit_or_submit(){
        let (mut ed,now)=setup();
        for source in [Source{node:n(7),addition:n(4)},Source{node:n(8),addition:n(3)}]{
            let mut foreign=edge(2,28,true);foreign.source=source;
            assert!(ed.edge(foreign,now).is_none());
            assert!(ed.held.is_none() && ed.latest==n(1));
        }
        assert!(press(&mut ed,now,30).is_none());
        assert!(ed.edge(edge(2,30,true),now).is_none());
        assert_eq!(ed.len,1);
        assert!(press(&mut ed,now,14).is_none());
        assert_eq!(ed.len,0);
        assert_eq!(ed.buffer[0],0);
    }
    #[test]
    fn invalid_scope_order_deadline_or_overflow_closes_and_wipes(){
        for scenario in 0..9 {
            let (mut ed,now)=setup();
            press(&mut ed,now,30);
            match scenario {
                0=>{let mut e=edge(4,30,true);e.cookie=n(12);ed.edge(e,now);},
                1=>{let deadline=ed.scope.deadline;ed.edge(edge(4,30,true),deadline);},
                2=>{ed.edge(edge(5,30,true),now);},
                3=>{ed.edge(edge(4,30,false),now);},
                4=>{press(&mut ed,now,1);},
                5=>{press(&mut ed,now,28);},
                6=>{ed.edge(edge(4,42,true),now);},
                7=>{for _ in 0..LEN{press(&mut ed,now,30);}},
                8=>{ed.edge(edge(4,30,true),now);ed.edge(edge(5,30,true),now);},
                _=>unreachable!(),
            }
            assert!(clean(&ed),"scenario {scenario}");
        }
    }
}

/// Preflight observations, not themselves an arm. The eventual isolated
/// libseat caller must obtain node identity from the same authorized opened
/// character device and the current sysfs record (not from a pathname hint).
struct UsbCandidate<'a>{
    physical_seat:&'a str,
    logical_seat:&'a str,
    sysname:&'a str,
    vendor:u32,
    product:u32,
    keyboard:bool,
    kernel_usb_keyboard_interface:bool,
    node:Id,
    sysfs_node:Id,
}

fn matches_qemu_keyboard(e:&UsbCandidate<'_>,terminal_seat:&str,bound:Source)->bool{
    terminal_seat=="seat0" && e.physical_seat==terminal_seat && e.logical_seat=="default" &&
        e.sysname.strip_prefix("event").is_some_and(|suffix|!suffix.is_empty() && suffix.len()<=8 &&
            suffix.bytes().all(|b|b.is_ascii_digit())) &&
        e.vendor==0x0627 && e.product==0x0001 && e.keyboard && e.kernel_usb_keyboard_interface &&
        e.node==e.sysfs_node && e.node==bound.node
}

/// Source-local editor adapter for an eventual no-listener QEMU lane only.
/// Owns a reference to the exact original libinput Device (pointer identity
/// pins its addition; sysname/rdev alone cannot substitute a reopened one).
/// No source is created here and no path reaches ordinary bridge dispatch.
struct ProtectedCapture {
    device:smithay::reexports::input::Device,
    editor:Editor,
    consumed:u16,
}

impl ProtectedCapture {
    fn start(arm:Arm,device:smithay::reexports::input::Device,candidate:&UsbCandidate<'_>,
        terminal_seat:&str)->Option<Self>{
        use smithay::reexports::input::DeviceCapability;
        let seat=device.seat();
        if !matches_qemu_keyboard(candidate,terminal_seat,arm.scope.source) ||
            device.sysname()!=candidate.sysname || seat.physical_name()!=candidate.physical_seat ||
            seat.logical_name()!=candidate.logical_seat || device.id_vendor()!=candidate.vendor ||
            device.id_product()!=candidate.product || !device.has_capability(DeviceCapability::Keyboard)
        {return None;}
        Some(Self {device,editor:Editor::from_arm(arm),consumed:0})
    }

    /// The isolated caller must cancel as soon as the real lease, observer,
    /// bound source or topology is lost, even with no incoming keyboard edge.
    fn cancel(&mut self){self.editor.close();}

    /// Consumes actual libinput events only; the secret has no text, clipboard
    /// or Wayland path. No application event is returned to the caller.
    fn event(&mut self,event:&smithay::reexports::input::Event,now:Instant)->Option<ProtectedSubmission>{
        use smithay::reexports::input::{
            DeviceCapability,Event,
            event::{EventTrait,device::DeviceEvent,keyboard::{KeyboardEvent,KeyboardEventTrait,KeyState}},
        };
        if self.editor.closed{return None;}
        if now>=self.editor.scope.deadline {self.cancel();return None;}
        match event {
            Event::Device(DeviceEvent::Removed(other)) if other.device()==self.device=>{
                self.cancel();None
            },
            Event::Device(DeviceEvent::Added(other))
                if other.device().seat().physical_name()==self.device.seat().physical_name() &&
                    other.device().has_capability(DeviceCapability::Keyboard)=>{
                // Never reselect after a topology/identity change.
                self.cancel();None
            },
            Event::Keyboard(KeyboardEvent::Key(key)) if key.device()==self.device=>{
                // Libinput provides press/release (no generic XKB repeat).
                // More than one held key invalidates our exact single-device
                // neutral/edge contract; it cannot start an editor action.
                let down=match key.key_state(){KeyState::Pressed=>true,KeyState::Released=>false};
                if (down && key.seat_key_count()!=1) || (!down && key.seat_key_count()!=0) {
                    self.cancel();return None;
                }
                let Some(code)=u16::try_from(key.key()).ok() else{self.cancel();return None;};
                // Installed negative-only scenario: only Z may populate
                // the buffer, so it cannot match the lower-hex credential.
                if !matches!(code,44|14|28|1) {self.cancel();return None;}

                if self.consumed>=128 {self.cancel();return None;}
                let Some(sequence)=self.editor.latest.get().checked_add(1).and_then(Id::new)
                    else {self.cancel();return None;};
                self.consumed+=1;
                let scope=self.editor.scope;
                self.editor.edge(Edge{source:scope.source,reader:scope.reader,cookie:scope.cookie,
                    sequence,code,down,repeat:false},now).map(|password|ProtectedSubmission{
                        auth_scope:ChannelScope{reader:scope.reader,cookie:scope.cookie,not_after:scope.deadline},password})

            },
            _=>None,
        }
    }
}

#[cfg(test)]
#[test]
fn rejects_same_product_non_keyboard_foreign_seat_wrong_sysfs_and_replaced_node(){
    let node=Id::new(0x0d04).unwrap();
    let source=Source{node,addition:Id::MIN};
    let exact=UsbCandidate {physical_seat:"seat0",logical_seat:"default",sysname:"event4",vendor:0x0627,
        product:0x0001,keyboard:true,kernel_usb_keyboard_interface:true,node,sysfs_node:node};
    assert!(matches_qemu_keyboard(&exact,"seat0",source));
    for bad in [
        UsbCandidate{keyboard:false,..exact},
        UsbCandidate{kernel_usb_keyboard_interface:false,..exact},
        UsbCandidate{physical_seat:"seat1",..exact},
        UsbCandidate{logical_seat:"guest-apps",..exact},
        UsbCandidate{sysname:"event4/../event5",..exact},
        UsbCandidate{sysname:"event",..exact},
        UsbCandidate{vendor:0x1234,..exact},
        UsbCandidate{product:2,..exact},
        UsbCandidate{sysfs_node:Id::MIN,..exact},
        UsbCandidate{node:Id::MIN,sysfs_node:Id::MIN,..exact},
    ]{
        assert!(!matches_qemu_keyboard(&bad,"seat0",source));
    }
    assert!(!matches_qemu_keyboard(&exact,"seat1",source));
}

/// Exact kernel keyboard pick for a dedicated guest; inconclusive discovery
/// is fatal, never retry another keyboard. Preparation is read-only and
/// does not invoke libseat or open evdev.
struct KernelKeyboard {
    sysname:String,
    node:Id,
    major:u32,
    minor:u32,
}

fn event_name(s:&str)->bool{
    s.strip_prefix("event").is_some_and(|x|!x.is_empty() && x.len()<=8 &&
        x.bytes().all(|b|b.is_ascii_digit()))
}

fn sysfs_text(path:&std::path::Path)->std::io::Result<String>{
    use std::io::Read;
    let mut value=String::new();
    std::fs::File::open(path)?.take(65).read_to_string(&mut value)?;
    if value.len()>64{return Err(std::io::Error::other("oversized keyboard attribute"));}
    Ok(value.trim().to_owned())
}

fn kernel_keyboard(class:&std::path::Path,sysname:&str)->std::io::Result<Option<KernelKeyboard>>{
    if !event_name(sysname){return Ok(None);}
    let event=class.join(sysname);
    let id=event.join("device/id");
    if (sysfs_text(&id.join("bustype"))?.as_str(),sysfs_text(&id.join("vendor"))?.as_str(),
        sysfs_text(&id.join("product"))?.as_str())!=("0003","0627","0001"){
        return Ok(None);
    }
    let canonical=std::fs::canonicalize(event.join("device"))?;
    if !canonical.starts_with("/sys/devices"){return Err(std::io::Error::other("untrusted keyboard sysfs ancestry"));}
    // USB HID boot-interface subclass 1 / keyboard protocol 1. The QEMU
    // pointer shares USB vendor/product IDs and cannot satisfy this.
    let mut found=false;
    for ancestor in canonical.ancestors().take(12) {
        let field=ancestor.join("bInterfaceClass");
        if !field.exists(){continue;}
        if (sysfs_text(&field)?.as_str(),sysfs_text(&ancestor.join("bInterfaceSubClass"))?.as_str(),
            sysfs_text(&ancestor.join("bInterfaceProtocol"))?.as_str())!=("03","01","01"){
            return Ok(None);
        }
        let parent=ancestor.parent().ok_or_else(||std::io::Error::other("missing USB keyboard device"))?;
        if sysfs_text(&parent.join("idVendor"))?!="0627" || sysfs_text(&parent.join("idProduct"))?!="0001"{
            return Err(std::io::Error::other("HID and kernel input identities differ"));
        }
        found=true;
        break;
    }
    if !found {return Err(std::io::Error::other("no exact HID keyboard USB ancestor"));}
    let dev=sysfs_text(&event.join("dev"))?;
    let (a,b)=dev.split_once(':').ok_or_else(||std::io::Error::other("invalid sysfs evdev identity"))?;
    let bad=|| std::io::Error::other("invalid sysfs evdev identity");
    let major=a.parse::<u32>().map_err(|_|bad())?;
    let minor=b.parse::<u32>().map_err(|_|bad())?;
    if major!=13 || format!("{major}:{minor}")!=dev {return Err(bad());}
    let node=Id::new(libc::makedev(major,minor)).ok_or_else(bad)?;
    Ok(Some(KernelKeyboard{sysname:sysname.into(),node,major,minor}))
}

fn exclusive_sysfs_qemu_keyboard()->std::io::Result<KernelKeyboard>{
    let class=std::path::Path::new("/sys/class/input");
    let mut picked=None;
    for (index,entry) in std::fs::read_dir(class)?.enumerate(){
        if index>=128 {return Err(std::io::Error::other("too many guest input entries"));}
        let entry=entry?;
        let filename=entry.file_name();
        let name=filename.to_str().ok_or_else(||std::io::Error::other("invalid guest input entry"))?;
        if let Some(keyboard)=kernel_keyboard(class,name)? {
            if picked.replace(keyboard).is_some(){
                return Err(std::io::Error::other("more than one candidate USB keyboard"));
            }
        }
    }
    picked.ok_or_else(||std::io::Error::other("isolated USB keyboard not found"))
}

fn neutral_bits(bits:&[u8])->bool {bits.len()==96 && bits.iter().all(|b|*b==0)}

/// Intended as Libinput::new_with_udev's controlled open/close interface.
/// This stage does not create that context or wire its selection to a profile.
struct ProtectedSeatOpen {
    seat:smithay::backend::session::libseat::LibSeatSession,
    allowed:KernelKeyboard,
    opened:bool,
    revoked:bool,
}

impl smithay::reexports::input::LibinputInterface for ProtectedSeatOpen {
    fn open_restricted(&mut self,path:&std::path::Path,flags:i32)->Result<std::os::fd::OwnedFd,i32>{
        use smithay::backend::session::Session;
        use smithay::reexports::rustix::fs::{fstat,FileType,OFlags};
        use std::{os::fd::AsRawFd,path::Path};
        if path!=Path::new("/dev/input").join(&self.allowed.sysname) {
            return Err(libc::EACCES);
        }
        if self.opened || self.revoked || !self.seat.is_active() || self.seat.seat()!="seat0" ||
                flags&!(libc::O_NONBLOCK|libc::O_CLOEXEC|libc::O_ACCMODE)!=0 ||
                !matches!(flags&libc::O_ACCMODE,libc::O_RDONLY|libc::O_RDWR) {
            self.revoked=true;
            return Err(libc::EPERM);
        }
        // The same already active LibSeatSession owns both graphics and
        // this checked restricted FD. This never uses direct /dev open.
        let fd=self.seat.open(path,OFlags::from_bits_truncate(flags as u32))
            .map_err(|_|libc::EACCES)?;
        let result=(|| {
            let stat=fstat(&fd).map_err(|_|libc::EIO)?;
            if FileType::from_raw_mode(stat.st_mode)!=FileType::CharacterDevice ||
                stat.st_rdev!=self.allowed.node.get() || libc::major(stat.st_rdev)!=self.allowed.major ||
                libc::minor(stat.st_rdev)!=self.allowed.minor || !self.seat.is_active(){
                return Err(libc::EPERM);
            }
            // Linux x86_64 UAPI EVIOCGKEY(96), KEY_MAX 0x2ff. This reads
            // kernel key state only, with initialized bounded storage.
            let mut keys=[0xffu8;96];
            // SAFETY: this is our checked valid evdev FD and writable 96-byte buffer.
            let copied=unsafe{libc::ioctl(fd.as_raw_fd(),0x80604518,keys.as_mut_ptr())};
            if copied!=keys.len() as i32 || !neutral_bits(&keys) {return Err(libc::EBUSY);}
            Ok(())
        })();
        if let Err(errno)=result{
            self.revoked=true;
            let _=self.seat.close(fd);
            return Err(errno);
        }
        self.opened=true;
        Ok(fd)
    }
    fn close_restricted(&mut self,fd:std::os::fd::OwnedFd){
        use smithay::backend::session::Session;
        self.revoked=true;
        let _=self.seat.close(fd);
    }
}

#[cfg(test)]
#[test]
fn evdev_preflight_accepts_only_event_nodes_and_exact_fully_neutral_state(){
    assert!(event_name("event4"));
    for bad in ["event","eventx","event4/../event5","event123456789","/dev/input/event4"]{
        assert!(!event_name(bad));
    }
    let mut key_bits=[0u8;96];
    assert!(neutral_bits(&key_bits));
    assert!(!neutral_bits(&key_bits[..95]));
    key_bits[95]=0x80;
    assert!(!neutral_bits(&key_bits));
}

use std::sync::{Arc,atomic::{AtomicBool,Ordering},mpsc::{self,Receiver,SyncSender,TryRecvError}};

#[derive(Clone,Copy,PartialEq,Eq)]
struct ChannelScope {
    reader:Id,
    cookie:Id,
    not_after:Instant,
}

/// A non-cloneable one-attempt channel, not an auth verdict. The receiver
/// lives with the held KMS proof; the sender belongs to the terminal input
/// owner. Neither side has an IPC pathname, general input or release API.
struct TerminalInputPort {
    auth_scope:ChannelScope,
    send:Option<SyncSender<ProtectedSubmission>>,
    revoked:Arc<AtomicBool>,
}
pub(crate) struct TerminalWorkerPort {
    auth_scope:ChannelScope,
    receive:Receiver<ProtectedSubmission>,
    revoked:Arc<AtomicBool>,
    taken:bool,
}
struct ProtectedSubmission { auth_scope:ChannelScope, password:Password }

fn private_input_pair(scope:ChannelScope)->(TerminalInputPort,TerminalWorkerPort){
    let (send,receive)=mpsc::sync_channel(1);
    let revoked=Arc::new(AtomicBool::new(false));
    (TerminalInputPort{auth_scope:scope,send:Some(send),revoked:Arc::clone(&revoked)},
        TerminalWorkerPort{auth_scope:scope,receive,revoked,taken:false})
}

impl TerminalInputPort {
    fn revoke(&mut self){
        self.revoked.store(true,Ordering::Release);
        self.send.take();
    }

    /// Only a completed protected editor can produce this packet, not an
    /// arbitrary Password or an asserted "closed" flag.
    fn submit_once(&mut self,submission:ProtectedSubmission,now:Instant)->bool{
        if submission.auth_scope!=self.auth_scope || now>=self.auth_scope.not_after ||
            self.revoked.load(Ordering::Acquire){
            self.revoke();
            return false;
        }
        let Some(send)=self.send.take() else{return false;};
        if send.try_send(submission).is_err(){
            self.revoke();
            return false;
        }
        true
    }
}
impl Drop for TerminalInputPort{fn drop(&mut self){self.revoke();}}

impl TerminalWorkerPort {
    fn revoke(&mut self){
        self.revoked.store(true,Ordering::Release);
        self.taken=true;
        // The channel is capacity one. Dropping queued data wipes it via Password.
        drop(self.receive.try_recv());
    }

    pub(crate) fn take_for_current(&mut self,current:&crate::terminal_tagged_worker::InstalledHeldBlack,now:Instant)
        ->Option<Password>{
        let (reader,cookie)=current.scope();
        self.take_after_verified_pair(ChannelScope{reader,cookie,not_after:current.deadline()},now)
    }

    fn take_after_verified_pair(&mut self,current:ChannelScope,now:Instant)->Option<Password>{
        if self.taken || current!=self.auth_scope || now>=current.not_after ||
            self.revoked.load(Ordering::Acquire){
            self.revoke();
            return None;
        }
        match self.receive.try_recv(){
            Ok(submission) if submission.auth_scope==current && !self.revoked.load(Ordering::Acquire)=>{
                self.taken=true;
                Some(submission.password)
            },
            Err(TryRecvError::Empty)=>None,
            _=>{self.revoke();None},
        }
    }
}
impl Drop for TerminalWorkerPort{fn drop(&mut self){self.revoke();}}

#[cfg(test)]
#[test]
fn bounded_transport_refuses_foreign_expired_closed_and_reused_submissions(){
    let now=Instant::now();
    let scope=ChannelScope {reader:Id::MIN,cookie:Id::new(2).unwrap(),
        not_after:now+std::time::Duration::from_secs(8)};
    let fake=|auth_scope|ProtectedSubmission{auth_scope,password:Password::from_owned(vec![b'z';LEN].into_boxed_slice()).unwrap()};
    let (mut bridge,mut worker)=private_input_pair(scope);
    assert!(worker.take_after_verified_pair(scope,now).is_none());
    assert!(bridge.submit_once(fake(scope),now));
    assert!(!bridge.submit_once(fake(scope),now));
    assert!(worker.take_after_verified_pair(scope,now).is_some());
    assert!(worker.take_after_verified_pair(scope,now).is_none());
    for (present,at,closed) in [(ChannelScope{cookie:Id::new(3).unwrap(),..scope},now,false),
            (scope,scope.not_after,false),(scope,now,true)]{
        let (mut bridge,mut worker)=private_input_pair(scope);
        assert!(bridge.submit_once(fake(scope),now));
        if closed{drop(bridge);}
        assert!(worker.take_after_verified_pair(present,at).is_none());
        assert!(worker.take_after_verified_pair(scope,now).is_none());
    }
    let(mut bridge,mut worker)=private_input_pair(scope);
    assert!(!bridge.submit_once(fake(ChannelScope{cookie:Id::new(4).unwrap(),..scope}),now));
    assert!(worker.take_after_verified_pair(scope,now).is_none());
}

/// Owns the restricted same-seat source, never an ordinary event queue.
/// The capability can only be moved from the actual current worker witness.
pub(crate) struct TerminalKeyboardSource {
    context:smithay::reexports::input::Libinput,
    capture:ProtectedCapture,
    port:TerminalInputPort,
}

impl TerminalKeyboardSource {
    pub(crate) fn open_current(witness:crate::terminal_tagged_worker::CurrentKeyboardWitness,
        seat:smithay::backend::session::libseat::LibSeatSession)
        ->std::io::Result<(Self,TerminalWorkerPort)>{
        use smithay::{backend::session::Session,reexports::input::{
            Libinput,DeviceCapability,Event,event::{EventTrait,device::DeviceEvent},
        }};
        let (reader,cookie,deadline)=witness.scope();
        if !seat.is_active() || seat.seat()!="seat0" || Instant::now()>=deadline {
            return Err(std::io::Error::other("protected keyboard cannot acquire current terminal seat"));
        }
        let allowed=exclusive_sysfs_qemu_keyboard()?;
        let source=Source{node:allowed.node,addition:Id::MIN};
        let sysname=allowed.sysname.clone();
        let mut context=Libinput::new_with_udev(ProtectedSeatOpen{seat:seat.clone(),allowed,
            opened:false,revoked:false});
        context.udev_assign_seat("seat0").map_err(|_|std::io::Error::other("protected keyboard seat assignment failed"))?;
        context.dispatch()?;
        let mut selected=None;
        for (i,event) in (&mut context).enumerate(){
            if i>=32 || Instant::now()>=deadline {
                return Err(std::io::Error::other("protected keyboard startup queue exceeded scope"));
            }
            if let Event::Device(DeviceEvent::Added(event))=event {
                let dev=event.device();
                if dev.sysname()!=sysname || !dev.has_capability(DeviceCapability::Keyboard) ||
                        selected.replace(dev).is_some(){
                    return Err(std::io::Error::other("unexpected protected keyboard cohort"));
                }
            } else {
                // Refuse rather than import queued input from before arming.
                return Err(std::io::Error::other("protected input arrived before neutral admission"));
            }
        }
        let device=selected.ok_or_else(||std::io::Error::other("isolated protected keyboard absent"))?;
        let current=kernel_keyboard(std::path::Path::new("/sys/class/input"),&sysname)?
            .ok_or_else(||std::io::Error::other("protected keyboard sysfs route disappeared"))?;
        let scope=Scope{source,reader,cookie,deadline};
        let arm=Arm{scope,drained:Id::MIN};
        let pin=UsbCandidate{physical_seat:"seat0",logical_seat:"default",sysname:&sysname,
            vendor:0x0627,product:0x0001,keyboard:true,kernel_usb_keyboard_interface:true,
            node:source.node,sysfs_node:current.node};
        let capture=ProtectedCapture::start(arm,device,&pin,"seat0")
            .ok_or_else(||std::io::Error::other("actual protected keyboard differs from retained kernel proof"))?;
        if !seat.is_active() || Instant::now()>=deadline {
            return Err(std::io::Error::other("protected keyboard scope changed during admission"));
        }
        let (port,worker)=private_input_pair(ChannelScope{reader,cookie,not_after:deadline});
        Ok((Self{context,capture,port},worker))
    }

    /// Caller supplies its same continuously pumped terminal lifecycle; a
    /// false lease commits permanent cancellation and does not emit input.
    pub(crate) fn drain_private(&mut self,terminal_still_active:bool,now:Instant)->std::io::Result<()>{
        if !terminal_still_active || now>=self.port.auth_scope.not_after {
            self.capture.cancel();self.port.revoke();
            return Err(std::io::Error::other("protected keyboard scope revoked"));
        }
        if let Err(e)=self.context.dispatch(){
            self.capture.cancel();self.port.revoke();
            return Err(e);
        }
        for (index,event) in (&mut self.context).enumerate(){
            use smithay::reexports::input::{DeviceCapability,Event,event::{EventTrait,device::DeviceEvent}};
            let revoked=match &event {
                Event::Device(DeviceEvent::Removed(dev))=>dev.device()==self.capture.device,
                Event::Device(DeviceEvent::Added(dev))=>dev.device().seat().physical_name()=="seat0" &&
                    dev.device().has_capability(DeviceCapability::Keyboard),
                _=>false,
            };
            // Even after the one submission has left the editor, keyboard
            // removal or replacement revokes the outstanding PAM source.
            if revoked {
                self.capture.cancel();self.port.revoke();
                return Err(std::io::Error::other("protected keyboard device authority revoked"));
            }
            if index>=32 {
                self.capture.cancel();self.port.revoke();
                return Err(std::io::Error::other("protected keyboard dispatch budget exceeded"));
            }
            let now=Instant::now();
            if let Some(submission)=self.capture.event(&event,now) {
                if !self.port.submit_once(submission,now) {
                    self.port.revoke();
                    return Err(std::io::Error::other("protected keyboard declined scoped submission"));
                }
            } else if self.capture.editor.closed && self.port.send.is_some(){
                self.port.revoke();
                return Err(std::io::Error::other("protected keyboard cancelled before submission"));
            }
        }
        Ok(())
    }
}

/// Private bridge between the VT/logind loop and its existing KMS worker.
/// Both halves remain process-local. Public only to the sibling executable.
pub struct TerminalProtectedBridge {
    requests:Receiver<crate::terminal_tagged_worker::CurrentKeyboardWitness>,
    response:Option<SyncSender<TerminalWorkerPort>>,
    current:Option<TerminalKeyboardSource>,
}
pub struct TerminalProtectedKms {
    request:Option<SyncSender<crate::terminal_tagged_worker::CurrentKeyboardWitness>>,
    responses:Receiver<TerminalWorkerPort>,
    current:Option<TerminalWorkerPort>,
}
pub fn terminal_protected_link()->(TerminalProtectedBridge,TerminalProtectedKms){
    let (request,requests)=mpsc::sync_channel(1);
    let (response,responses)=mpsc::sync_channel(1);
    (TerminalProtectedBridge{requests,response:Some(response),current:None},
        TerminalProtectedKms{request:Some(request),responses,current:None})
}

fn protected_armed_record(reader:u64,cookie:u64)->String{
    format!("MELANIA_NATIVE_QEMU_GREETD_PROTECTED_KEYBOARD_ARMED=reader={reader:016x} cookie={cookie:016x}")
}

#[cfg(test)]
#[test]
fn protected_armed_record_matches_the_strict_root_observer(){
    assert_eq!(protected_armed_record(1,2),
        "MELANIA_NATIVE_QEMU_GREETD_PROTECTED_KEYBOARD_ARMED=reader=0000000000000001 cookie=0000000000000002");
    assert_eq!(protected_armed_record(u64::MAX,0xdead),
        "MELANIA_NATIVE_QEMU_GREETD_PROTECTED_KEYBOARD_ARMED=reader=ffffffffffffffff cookie=000000000000dead");
}

impl TerminalProtectedBridge {
    pub fn dispatch(&mut self,seat:&smithay::backend::session::libseat::LibSeatSession,
        terminal_active:bool)->std::io::Result<()>{
        if !terminal_active{
            self.current.take();
            return Err(std::io::Error::other("protected terminal input lost its original live seat"));
        }
        if let Some(current)=self.current.as_mut(){
            return current.drain_private(true,Instant::now());
        }
        match self.requests.try_recv(){
            Ok(witness)=>{
                let (current,worker)=TerminalKeyboardSource::open_current(witness,seat.clone())?;
                self.response.take().ok_or_else(||std::io::Error::other("protected keyboard can arm once"))?
                    .try_send(worker).map_err(|_|std::io::Error::other("protected keyboard worker lost arm"))?;
                use std::io::Write;
                let scope=current.port.auth_scope;
                println!("{}",protected_armed_record(scope.reader.get(),scope.cookie.get()));
                std::io::stdout().flush()?;
                self.current=Some(current);
            },
            Err(TryRecvError::Empty)=>{},
            Err(TryRecvError::Disconnected)=>{},
        }
        Ok(())
    }
}
impl TerminalProtectedKms {
    pub(crate) fn announce(&mut self,witness:crate::terminal_tagged_worker::CurrentKeyboardWitness)
        ->std::io::Result<()>{
        self.request.take().ok_or_else(||std::io::Error::other("protected keyboard scope already attempted"))?
            .try_send(witness).map_err(|_|std::io::Error::other("protected terminal owner lost witness"))
    }

    pub(crate) fn source_still_live(&self)->bool{
        self.current.as_ref().is_some_and(|port|
            !port.revoked.load(Ordering::Acquire) && Instant::now()<port.auth_scope.not_after)
    }

    pub(crate) fn take_scoped(&mut self,proof:&crate::terminal_tagged_worker::InstalledHeldBlack)
        ->std::io::Result<Option<Password>>{
        if self.current.is_none(){
            match self.responses.try_recv(){
                Ok(worker)=>self.current=Some(worker),
                Err(TryRecvError::Empty)=>return Ok(None),
                Err(TryRecvError::Disconnected)=>return Err(std::io::Error::other("protected terminal owner departed")),
            }
        }
        Ok(self.current.as_mut().and_then(|current|current.take_for_current(proof,Instant::now())))
    }
}
