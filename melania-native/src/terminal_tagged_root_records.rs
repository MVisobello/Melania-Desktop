//! Distinct disposable Greetd tagged scope, not the parked read-only lane.
//! Root (not the compositor process) owns the phase directory. Both phase
//! files must be separate, no-overwrite publications after independent
//! pidfd/logind/device/no-listener audits. The reverse consumer additionally
//! ties the record to the actual in-process tagged forward receipt.
#![allow(dead_code)]
use std::{io::Read,num::NonZeroU64,os::unix::fs::{MetadataExt,OpenOptionsExt},path::Path,time::Instant};
const ISO:&str="/mnt/melania-native-package";
const PROFILE:&str="login-terminal-tagged-operation-profile";
const PROFILE_BYTES:&[u8]=b"greetd-terminal-tagged-operation-v1\n";
const WIRE_PROFILE:&str="login-terminal-private-lock-wire-profile";
const WIRE_PROFILE_BYTES:&[u8]=b"greetd-terminal-private-lock-wire-v1\n";
const OPTICAL_PROFILE:&str="login-private-wire-optical-echo-profile";
const OPTICAL_PROFILE_BYTES:&[u8]=b"greetd-private-wire-optical-echo-v1\n";
const OPTICAL:&str="greetd-terminal-wire-optics-consumed-witness";
const BASE:&str="/run/melania-native-login";
const START:&str="greetd-terminal-tagged-start";
const RETURN:&str="greetd-terminal-tagged-return";
const RETIRE:&str="greetd-terminal-tagged-retire";
const WRONG_PHASE_FILES:&[&str]=&["greetd-terminal-stop","greetd-terminal-parked-start",
    "greetd-terminal-parked-return","greetd-terminal-parked-stop"];
const WRONG_PROFILES:&[&str]=&["login-terminal-admission-profile","login-terminal-parked-profile","login-dual-prepare-profile"];

pub(crate) struct TagStart {
    pub(crate) reader:NonZeroU64,
    pub(crate) cookie:NonZeroU64,
    pub(crate) deadline:Instant,
}
pub(crate) struct TagReturn {
    pub(crate) reader:NonZeroU64,
    pub(crate) forward:NonZeroU64,
    pub(crate) cookie:NonZeroU64,
    pub(crate) deadline:Instant,
}

pub(crate) struct TaggedRecords {
    session:String,
    pid:u32,
    uid:u32,
    deadline:Instant,
    private_wire:bool,
    optical_witness:bool,
}

fn trusted_record(parent:&str,name:&str,immutable:bool)->Result<Option<Vec<u8>>,String> {
    use rustix::fs::{fstatvfs,StatVfsMountFlags};
    let parent=Path::new(parent);
    let meta=std::fs::symlink_metadata(parent).map_err(|e|e.to_string())?;
    if !meta.is_dir() || meta.uid()!=0 || meta.mode()&0o022!=0 {
        return Err("untrusted tagged root record directory".into());
    }
    let file=match std::fs::OpenOptions::new().read(true)
        .custom_flags(libc::O_NONBLOCK|libc::O_NOFOLLOW|libc::O_CLOEXEC).open(parent.join(name)) {
            Ok(f)=>f,
            Err(e) if e.kind()==std::io::ErrorKind::NotFound=>return Ok(None),
            Err(e)=>return Err(e.to_string()),
        };
    let meta=file.metadata().map_err(|e|e.to_string())?;
    if !meta.is_file() || meta.uid()!=0 || meta.mode()&0o777!=0o444 ||
        (immutable && !fstatvfs(&file).map_err(|e|e.to_string())?.f_flag.contains(StatVfsMountFlags::RDONLY)) {
        return Err("untrusted tagged root record".into());
    }
    let mut bytes=Vec::new();
    file.take(193).read_to_end(&mut bytes).map_err(|e|e.to_string())?;
    if bytes.len()>192 {return Err("oversized tagged root record".into());}
    Ok(Some(bytes))
}

impl TaggedRecords {
    pub(crate) fn checked_disposable(session:&str,deadline:Instant)->Result<Self,String> {
        // SAFETY: query only our effective uid.
        let uid=unsafe {libc::geteuid()};
        let pid=std::process::id();
        let product=std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
        let vendor=std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
        if uid<1000 || pid<=1 || ![ "QEMU","Bochs","KVM" ].iter().any(|m|product.contains(*m)||vendor.contains(*m)) ||
            !(1..=64).contains(&session.len()) || !session.bytes().all(|c|c.is_ascii_alphanumeric()) ||
            std::env::var("XDG_SESSION_ID").as_deref()!=Ok(session) ||
            std::env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") ||
            std::env::var("MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ADMISSION").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
            std::fs::read_link("/proc/self/fd/0").map_err(|e|e.to_string())?!=Path::new("/dev/tty1") {
            return Err("tagged root records require dedicated nonroot disposable logind seat".into());
        }
        let private_wire=match trusted_record(ISO,WIRE_PROFILE,true)?.as_deref() {
            None=>false, Some(WIRE_PROFILE_BYTES)=>true,
            _=>return Err("unexpected private lock wire immutable scope".into()),
        };
        let optical_witness=match trusted_record(ISO,OPTICAL_PROFILE,true)?.as_deref(){
            None=>false, Some(OPTICAL_PROFILE_BYTES) if private_wire=>true,
            _=>return Err("unexpected private optics immutable scope".into()),
        };
        let this=Self{session:session.into(),pid,uid,deadline,private_wire,optical_witness};
        this.ensure_scope()?;
        if trusted_record(BASE,START,false)?.is_some() || trusted_record(BASE,RETURN,false)?.is_some() || trusted_record(BASE,RETIRE,false)?.is_some() ||
            trusted_record(BASE,OPTICAL,false)?.is_some() {
            return Err("stale root phase file existed before nomination".into());
        }
        Ok(this)
    }

    pub(crate) fn deadline(&self)->Instant {self.deadline}
    pub(crate) fn private_wire_scope(&self)->bool {self.private_wire}
    pub(crate) fn process_identity(&self)->(&str,u32) {(&self.session,self.pid)}

    fn ensure_scope(&self)->Result<(),String> {
        if Instant::now()>=self.deadline ||
            trusted_record(ISO,PROFILE,true)?.as_deref()!=Some(PROFILE_BYTES) ||
            trusted_record(BASE,"native-observed",false)?.as_deref()!=Some(format!("{}\n",self.session).as_bytes()) {
            return Err("tagged root profile, exact logind pin, or deadline lost".into());
        }
        let wire=trusted_record(ISO,WIRE_PROFILE,true)?;
        if wire.as_deref()!=(if self.private_wire {Some(WIRE_PROFILE_BYTES)} else {None}) {
            return Err("immutable private wire scope changed".into());
        }
        if trusted_record(ISO,OPTICAL_PROFILE,true)?.as_deref()!=
            (if self.optical_witness {Some(OPTICAL_PROFILE_BYTES)} else {None}) ||
            (!self.optical_witness && trusted_record(BASE,OPTICAL,false)?.is_some()) {
            return Err("immutable optics witness scope changed or unexpected root witness".into());
        }
        for file in WRONG_PROFILES {
            if trusted_record(ISO,file,true)?.is_some() {return Err("mixed-tagged profiles forbidden".into());}
        }
        for file in WRONG_PHASE_FILES {
            if trusted_record(BASE,file,false)?.is_some() {return Err("mixed root operation files forbidden".into());}
        }
        Ok(())
    }

    pub(crate) fn check_wire_held(&self)->Result<(),String> {
        self.ensure_scope()?;
        if !self.private_wire || trusted_record(BASE,RETURN,false)?.is_some() ||
            trusted_record(BASE,RETIRE,false)?.is_some() {
            return Err("private lock wire cannot admit return or retirement".into());
        }
        Ok(())
    }

    pub(crate) fn waits_for_optical_witness(&self)->bool { self.optical_witness }

    fn parse_wire_optics<'a>(&self,bytes:&'a [u8],reader:NonZeroU64,cookie:NonZeroU64)
        ->Result<&'a str,String>{
        let cols=self.fields(bytes,"wire-optical-witness-v1",8)?;
        let nonce=cols[7];
        if hex(cols[5])?!=reader || hex(cols[6])?!=cookie || reader==cookie ||
            nonce.len()!=64 || nonce.bytes().all(|b|b==b'0') ||
            !nonce.bytes().all(|b|b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err("optical witness does not match exact live paired route".into());
        }
        Ok(nonce)
    }

    /// Does not mint an authentication permit. The held worker consumes this
    /// sealed root witness only once after revalidating its actual KMS fronts.
    pub(crate) fn read_current_optical_witness(&self,reader:NonZeroU64,cookie:NonZeroU64)
        ->Result<Option<String>,String>{
        self.check_wire_held()?;
        if !self.optical_witness { return Err("optics witness not enabled".into()); }
        let start=trusted_record(BASE,START,false)?.ok_or("lost root start before optical witness")?;
        let original=self.parse_start(&start)?;
        if original.reader!=reader || original.cookie!=cookie {
            return Err("root start no longer matches held optical pair".into());
        }
        let result=trusted_record(BASE,OPTICAL,false)?.as_deref()
            .map(|value|self.parse_wire_optics(value,reader,cookie).map(str::to_owned)).transpose()?;
        self.check_wire_held()?;
        Ok(result)
    }

    pub(crate) fn protected_keyboard_denial_selected(&self)->Result<bool,String>{
        let selected=trusted_record(ISO,"login-terminal-protected-pam-denial-profile",true)?.is_some();
        if selected { self.check_protected_keyboard_denial()?; }
        Ok(selected)
    }

    pub(crate) fn check_protected_keyboard_denial(&self)->Result<(),String>{
        self.check_wire_held()?;
        if !self.optical_witness ||
            trusted_record(ISO,"login-terminal-protected-pam-denial-profile",true)?.as_deref()!=
                Some(b"greetd-terminal-protected-pam-denial-v1\n") {
            return Err("immutable protected keyboard denial profile absent".into());
        }
        Ok(())
    }

    fn fields<'a>(&self,bytes:&'a [u8],phase:&str,count:usize)->Result<Vec<&'a str>,String> {
        let line=std::str::from_utf8(bytes).map_err(|_|"root phase is not UTF-8")?
            .strip_suffix('\n').ok_or("root phase not exactly one complete line")?;
        let parts:Vec<_>=line.split(' ').collect();
        if parts.len()!=count || parts[0]!=phase || parts[1]!=self.session ||
            parts[2]!=self.pid.to_string() || parts[3]!=self.uid.to_string() || parts[4]!="card0" {
            return Err("root phase is for another session, pid, uid or card".into());
        }
        Ok(parts)
    }

    fn parse_start(&self,bytes:&[u8])->Result<TagStart,String> {
        let p=self.fields(bytes,"tagged-start-v1",7)?;
        let reader=hex(p[5])?;
        let cookie=hex(p[6])?;
        if reader==cookie {return Err("root reader generation and transaction cookie must differ".into());}
        Ok(TagStart{reader,cookie,deadline:self.deadline})
    }

    fn parse_return(&self,bytes:&[u8],observed_reader:NonZeroU64,observed_cookie:NonZeroU64)
        ->Result<TagReturn,String> {
        let p=self.fields(bytes,"tagged-return-v1",8)?;
        let reader=hex(p[5])?; let forward=hex(p[6])?; let cookie=hex(p[7])?;
        if reader!=observed_reader || forward!=observed_cookie || cookie==forward || cookie==reader {
            return Err("root return does not match the actual held forward or reuses cookie".into());
        }
        Ok(TagReturn{reader,forward,cookie,deadline:self.deadline})
    }

    pub(crate) fn read_start(&self)->Result<Option<TagStart>,String> {
        self.ensure_scope()?;
        if trusted_record(BASE,RETURN,false)?.is_some() || trusted_record(BASE,RETIRE,false)?.is_some() {return Err("root return before tagged forward".into());}
        let result=trusted_record(BASE,START,false)?.as_deref().map(|b|self.parse_start(b)).transpose()?;
        self.ensure_scope()?;
        Ok(result)
    }

    pub(crate) fn observe_generation(&self)->Result<Option<NonZeroU64>,String>{
        self.ensure_scope()?;
        let original=trusted_record(BASE,START,false)?.as_deref().map(|b|self.parse_start(b)).transpose()?;
        self.ensure_scope()?;
        Ok(original.map(|root|root.reader))
    }

    pub(crate) fn read_return(&self,observed_reader:NonZeroU64,observed_cookie:NonZeroU64)
        ->Result<Option<TagReturn>,String> {
        if self.private_wire {return Err("wire-only protected lock has no return authority".into());}
        self.ensure_scope()?;
        let start=trusted_record(BASE,START,false)?.ok_or("tagged root startup lost before return")?;
        let prior=self.parse_start(&start)?;
        if prior.reader!=observed_reader || prior.cookie!=observed_cookie {
            return Err("tagged root startup and held forward differ".into());
        }
        let result=trusted_record(BASE,RETURN,false)?.as_deref()
            .map(|b|self.parse_return(b,observed_reader,observed_cookie)).transpose()?;
        self.ensure_scope()?;
        Ok(result)
    }
    fn parse_retirement(&self,bytes:&[u8],reader:NonZeroU64,forward:NonZeroU64,returned:NonZeroU64)
        ->Result<(),String> {
        let p=self.fields(bytes,"tagged-retire-v1",8)?;
        if hex(p[5])?!=reader || hex(p[6])?!=forward || hex(p[7])?!=returned ||
            reader==forward || reader==returned || forward==returned {
            return Err("retirement record differs from actual two tagged transactions".into());
        }
        Ok(())
    }

    pub(crate) fn read_retirement(&self,reader:NonZeroU64,forward:NonZeroU64,returned:NonZeroU64)
        ->Result<bool,String> {
        if self.private_wire {return Err("wire-only protected lock has no retirement authority".into());}
        self.ensure_scope()?;
        let original=trusted_record(BASE,START,false)?.ok_or("lost root start at retirement")?;
        let reverse=trusted_record(BASE,RETURN,false)?.ok_or("lost root return at retirement")?;
        let start=self.parse_start(&original)?;
        let turn=self.parse_return(&reverse,reader,forward)?;
        if start.reader!=reader || start.cookie!=forward || turn.cookie!=returned {
            return Err("root control chain changed before terminal retirement".into());
        }
        let Some(record)=trusted_record(BASE,RETIRE,false)? else {return Ok(false);};
        self.parse_retirement(&record,reader,forward,returned)?;
        self.ensure_scope()?;
        Ok(true)
    }

}

fn hex(field:&str)->Result<NonZeroU64,String> {
    if field.len()!=16 || !field.bytes().all(|b|b.is_ascii_digit()||(b'a'..=b'f').contains(&b)) {
        return Err("invalid tagged opaque phase id".into());
    }
    u64::from_str_radix(field,16).ok().and_then(NonZeroU64::new).ok_or("zero tagged phase id".into())
}

#[cfg(test)]
#[test]
fn profiles_never_exchange_ordinary_stop_or_static_return_for_a_pass() {
    let scope=TaggedRecords{session:"s3".into(),pid:27,uid:1001,deadline:Instant::now(),private_wire:false,optical_witness:false};
    let forward=b"tagged-start-v1 s3 27 1001 card0 0000000000000001 0000000000000002\n";
    let good=b"tagged-return-v1 s3 27 1001 card0 0000000000000001 0000000000000002 0000000000000003\n";
    let start=scope.parse_start(forward).unwrap();
    let result=scope.parse_return(good,start.reader,start.cookie).unwrap();
    assert_eq!(result.cookie.get(),3);
    for incorrect in [
        b"tagged-return-v1 s3 27 1001 card1 0000000000000001 0000000000000002 0000000000000003\n".as_slice(),
        b"return-v1 s3 27 0000000000000001 0000000000000002 0000000000000003\n",
        b"tagged-return-v1 s3 27 1002 card0 0000000000000001 0000000000000002 0000000000000003\n",
        b"tagged-return-v1 s4 27 1001 card0 0000000000000001 0000000000000002 0000000000000003\n",
        b"tagged-return-v1 s3 28 1001 card0 0000000000000001 0000000000000002 0000000000000003\n",
        b"tagged-return-v1 s3 27 1001 card0 0000000000000001 0000000000000002 0000000000000002\n",
        b"tagged-return-v1 s3 27 1001 card0 0000000000000001 0000000000000003 0000000000000004\n",
        b"tagged-return-v1 s3 27 1001 card0 0000000000000001 0000000000000002 0000000000000003\nextra",
        b"cleanup-v1 s3 27 0000000000000002\n",
    ] {assert!(scope.parse_return(incorrect,start.reader,start.cookie).is_err());}
}

#[cfg(test)]
#[test]
fn terminal_retirement_requires_third_distinct_phase_and_both_kernel_cookies() {
    let scope=TaggedRecords{session:"s3".into(),pid:27,uid:1001,deadline:Instant::now(),private_wire:false,optical_witness:false};
    let id=|n|NonZeroU64::new(n).unwrap();
    let valid=b"tagged-retire-v1 s3 27 1001 card0 0000000000000001 0000000000000002 0000000000000003\n";
    assert!(scope.parse_retirement(valid,id(1),id(2),id(3)).is_ok());
    assert!(scope.parse_retirement(valid,id(1),id(2),id(4)).is_err());
    let return_not_cleanup=b"tagged-return-v1 s3 27 1001 card0 0000000000000001 0000000000000002 0000000000000003\n";
    assert!(scope.parse_retirement(return_not_cleanup,id(1),id(2),id(3)).is_err());
}

#[cfg(test)]
#[test]
fn optical_witness_is_distinct_and_exact_for_current_pair(){
    let scope=TaggedRecords{session:"s3".into(),pid:27,uid:1001,deadline:Instant::now(),
        private_wire:true,optical_witness:true};
    let reader=NonZeroU64::MIN;
    let cookie=NonZeroU64::new(2).unwrap();
    let nonce="abcd".repeat(16);
    let valid=format!("wire-optical-witness-v1 s3 27 1001 card0 0000000000000001 0000000000000002 {nonce}\n");
    assert_eq!(scope.parse_wire_optics(valid.as_bytes(),reader,cookie).unwrap(),nonce);
    for bad in [valid.replace("s3 27","s3 28"),valid.replace("1001","1002"),valid.replace("card0","card1"),
        valid.replace("0000000000000002","0000000000000003"),valid.replace(&nonce,&"0".repeat(64)),
        valid.replace(&nonce,&nonce.to_uppercase()),valid.replace("witness","return"),
        format!("{valid}trailing"),valid.trim_end().to_owned()]{
        assert!(scope.parse_wire_optics(bad.as_bytes(),reader,cookie).is_err());
    }
}
