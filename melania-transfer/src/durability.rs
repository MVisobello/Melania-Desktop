//! Track local copy destinations and, on detectable removable block-backed
//! mounts, hold and sync the exact mount before reporting the write complete.
//! This is not a hardware power-loss guarantee: safe removal still requires
//! successful non-forced unmount/eject by the system.
use std::{collections::BTreeMap,fs::{self,File,OpenOptions},io::{self,Read},
    path::{Path,PathBuf},sync::{Mutex,OnceLock}};
use std::os::{fd::AsRawFd,unix::{ffi::{OsStrExt,OsStringExt},fs::{OpenOptionsExt,MetadataExt}}};

const MAX_MOUNTINFO:u64=4*1024*1024;
#[derive(Default)]
struct Registry{
    writes:BTreeMap<PathBuf,(usize,usize)>,
    releasing:std::collections::BTreeSet<PathBuf>,
}
static REGISTRY:OnceLock<Mutex<Registry>>=OnceLock::new();
fn registry()->&'static Mutex<Registry>{REGISTRY.get_or_init(||Mutex::new(Registry::default()))}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum State{Idle,Writing,Flushing,Releasing}
/// The GIO mount root is absolute; a registered path under it means a local
/// transfer is still writing or flushing. No disk I/O on the UI thread.
pub fn state(root:&Path)->State{
    let registry=registry().lock().unwrap_or_else(|e|e.into_inner());let mut active=false;
    for (path,(n,flushing)) in registry.writes.iter(){
        if path.starts_with(root)&&*n>0{if *flushing>0{return State::Flushing;}active=true;}
    }
    if active{State::Writing}else if registry.releasing.iter().any(|p|p.starts_with(root)||root.starts_with(p)){State::Releasing}else{State::Idle}
}

#[derive(Clone,Debug)]
struct Mount{ id:u64, major:u32, minor:u32, root:PathBuf }
fn unescape(raw:&[u8])->Option<PathBuf>{
    let mut out=Vec::with_capacity(raw.len());let mut i=0;
    while i<raw.len(){
        if raw[i]==b'\\'{
            let d=raw.get(i+1..i+4)?;
            if d.iter().any(|&b|!(b'0'..=b'7').contains(&b)){return None;}
            let n=u16::from(d[0]-b'0')*64+u16::from(d[1]-b'0')*8+u16::from(d[2]-b'0');
            if n==0||n>255{return None;}out.push(n as u8);i+=4;
        }else{if raw[i]==0{return None;}out.push(raw[i]);i+=1;}
    }
    let path=PathBuf::from(std::ffi::OsString::from_vec(out));
    path.is_absolute().then_some(path)
}
fn parse_mounts(raw:&[u8])->Vec<Mount>{
    raw.split(|&b|b==b'\n').filter_map(|line|{
        let split=line.windows(3).position(|w|w==b" - ")?;
        let mut fields=line[..split].split(|&b|b==b' ');
        let id=std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
        fields.next()?;
        let (maj,min)=std::str::from_utf8(fields.next()?).ok()?.split_once(':')?;
        fields.next()?;
        let root=unescape(fields.next()?)?;
        Some(Mount{id,major:maj.parse().ok()?,minor:min.parse().ok()?,root})
    }).collect()
}
fn snapshot()->io::Result<Vec<Mount>>{
    let mut raw=Vec::new();File::open("/proc/self/mountinfo")?.take(MAX_MOUNTINFO+1).read_to_end(&mut raw)?;
    if raw.len() as u64>MAX_MOUNTINFO{return Err(io::Error::other("Elenco mount troppo grande"));}
    Ok(parse_mounts(&raw))
}
fn stat_mount(fd:i32,path:&[u8],flags:i32)->io::Result<u64>{
    let name=std::ffi::CString::new(path).map_err(|_|io::Error::other("Percorso non valido"))?;
    let mut value=std::mem::MaybeUninit::<libc::statx>::zeroed();
    // Read mount identity from kernel, without following a final symlink or
    // triggering automount. AT_EMPTY_PATH binds the check to our open fd.
    if unsafe{libc::statx(fd,name.as_ptr(),flags|libc::AT_NO_AUTOMOUNT|libc::AT_SYMLINK_NOFOLLOW,
        libc::STATX_MNT_ID,value.as_mut_ptr())}!=0{return Err(io::Error::last_os_error());}
    let value=unsafe{value.assume_init()};
    if value.stx_mask&libc::STATX_MNT_ID==0{return Err(io::Error::other("Identità mount non verificabile"));}
    Ok(value.stx_mnt_id)
}
fn path_mount(path:&Path)->io::Result<u64>{stat_mount(libc::AT_FDCWD,path.as_os_str().as_bytes(),0)}
fn fd_mount(file:&File)->io::Result<u64>{stat_mount(file.as_raw_fd(),b"",libc::AT_EMPTY_PATH)}
fn mount_for(path:&Path)->io::Result<Mount>{
    let id=path_mount(path)?;
    snapshot()?.into_iter().find(|m|m.id==id&&path.starts_with(&m.root))
        .ok_or_else(||io::Error::other("Mount locale non verificabile"))
}
fn removable(m:&Mount)->bool{
    if m.root==Path::new("/"){return false;}
    let Ok(device)=fs::canonicalize(format!("/sys/dev/block/{}:{}",m.major,m.minor))else{return false;};
    if !device.starts_with("/sys/devices"){return false;}
    // USB-attached disks need not call themselves removable; walk only the
    // real kernel device ancestry, and never shell out or access the device.
    device.ancestors().take(24).take_while(|p|p.starts_with("/sys/devices")).any(|p|{
        fs::read_to_string(p.join("removable")).is_ok_and(|s|s.trim()=="1")||
        fs::read_link(p.join("subsystem")).ok().and_then(|p|p.file_name().map(|n|n=="usb")).unwrap_or(false)
    })
}
struct Anchor{root:PathBuf,id:u64,file:File}
impl Anchor{
    fn open(m:&Mount)->io::Result<Self>{
        if m.root==Path::new("/")||m.root.canonicalize()?!=m.root{
            return Err(io::Error::other("Punto di montaggio non verificabile"));
        }
        let file=OpenOptions::new().read(true).custom_flags(libc::O_DIRECTORY|libc::O_NOFOLLOW|libc::O_CLOEXEC).open(&m.root)?;
        let anchor=Self{root:m.root.clone(),id:m.id,file};anchor.verify()?;Ok(anchor)
    }
    fn verify(&self)->io::Result<()>{
        if path_mount(&self.root)?!=self.id||fd_mount(&self.file)?!=self.id{
            return Err(io::Error::other("Il dispositivo non è più montato nella posizione originale"));
        }Ok(())
    }
    fn sync(&self)->io::Result<()>{
        self.verify()?;
        // syncfs is scoped to the held mount fd, not the machine's global
        // cache. The caller runs this off GTK; never claim progress from it.
        if unsafe{libc::syncfs(self.file.as_raw_fd())}!=0{return Err(io::Error::last_os_error());}
        self.verify()
    }
}
/// Reserve the local mount while an explicitly requested GIO unmount/eject
/// runs. A new copy in another tab cannot race the release request.
pub struct ReleaseGuard{roots:Vec<PathBuf>}
impl ReleaseGuard{
    pub fn begin(root:&Path)->io::Result<Self>{Self::begin_many([root.to_path_buf()])}
    /// Reserve every currently mounted partition of a drive in one atomic
    /// operation. No reservation is left behind on a conflicting partition.
    pub fn begin_many(roots:impl IntoIterator<Item=PathBuf>)->io::Result<Self>{
        let roots:std::collections::BTreeSet<_>=roots.into_iter().collect();
        if roots.iter().any(|p|!p.is_absolute()||p==Path::new("/")||p.components().any(|c|matches!(c,std::path::Component::ParentDir))){
            return Err(io::Error::other("Punto di montaggio non valido"));
        }
        let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());
        if roots.iter().any(|root|r.writes.iter().any(|(path,(n,_))|*n>0&&path.starts_with(root))||
            r.releasing.iter().any(|p|p.starts_with(root)||root.starts_with(p))){
            return Err(io::Error::other("Scrittura o rilascio del dispositivo in corso"));
        }
        r.releasing.extend(roots.iter().cloned());
        Ok(Self{roots:roots.into_iter().collect()})
    }
}
impl Drop for ReleaseGuard{
    fn drop(&mut self){
        let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());
        for root in &self.roots{r.releasing.remove(root);}
    }
}
pub struct WriteGuard{path:PathBuf,device:u64,inode:u64,mount_id:Option<u64>,anchor:Option<Anchor>,flushing:bool}
impl WriteGuard{
    pub fn begin(path:&Path)->io::Result<Self>{
        let path=path.canonicalize()?;
        let meta=fs::symlink_metadata(&path)?;
        if !meta.is_dir(){return Err(io::Error::other("La destinazione non è una cartella"));}
        let mount_id=path_mount(&path).ok();
        let anchor=mount_for(&path).ok().filter(removable).map(|m|Anchor::open(&m)).transpose()?;
        // Track all actual local writes for the eject interlock, including
        // unclassified filesystem types; no false claim of sync on those.
        let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());
        if r.releasing.iter().any(|root|path.starts_with(root)){
            return Err(io::Error::other("Espulsione o smontaggio del dispositivo in corso"));
        }
        r.writes.entry(path.clone()).or_default().0+=1;drop(r);
        let guard=Self{path,device:meta.dev(),inode:meta.ino(),mount_id,anchor,flushing:false};
        guard.verify()?;Ok(guard)
    }
    pub fn verify(&self)->io::Result<()>{
        let meta=fs::symlink_metadata(&self.path)?;
        if !meta.is_dir()||meta.dev()!=self.device||meta.ino()!=self.inode||
            self.mount_id.is_some_and(|id|path_mount(&self.path).ok()!=Some(id)){
            return Err(io::Error::other("La destinazione è cambiata durante la scrittura"));
        }
        Ok(())
    }
    pub fn requires_flush(&self)->bool{self.anchor.is_some()}
    pub fn flush(&mut self)->io::Result<bool>{
        let Some(anchor)=self.anchor.as_ref()else{return Ok(false);};
        self.flushing=true;
        {let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());r.writes.entry(self.path.clone()).or_default().1+=1;}
        let result=self.verify().and_then(|_|anchor.sync()).and_then(|_|self.verify());
        {let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());if let Some(v)=r.writes.get_mut(&self.path){v.1=v.1.saturating_sub(1);}}
        self.flushing=false;
        result.map(|_|true)
    }
}
impl Drop for WriteGuard{
    fn drop(&mut self){
        let mut r=registry().lock().unwrap_or_else(|e|e.into_inner());
        if let Some(v)=r.writes.get_mut(&self.path){v.0=v.0.saturating_sub(1);if self.flushing{v.1=v.1.saturating_sub(1);}if v.0==0{r.writes.remove(&self.path);}}
    }
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn mountinfo_ids_and_escaped_paths(){
        let mounts=parse_mounts(b"42 19 8:2 / /media/USB\\040disk rw - ext4 /dev/sdb2 rw\n");
        assert_eq!(mounts.len(),1);assert_eq!(mounts[0].id,42);assert_eq!(mounts[0].major,8);
        assert_eq!(mounts[0].root,Path::new("/media/USB disk"));
    }
    #[test]fn tracked_local_write_and_unrelated_paths(){
        let base=std::env::temp_dir().join(format!("melania-write-registry-{}",std::process::id()));
        fs::create_dir_all(base.join("usb/child")).unwrap();
        let guard=WriteGuard::begin(&base.join("usb/child")).unwrap();
        assert_eq!(state(&base.join("usb")),State::Writing);
        assert_eq!(state(&base.join("other")),State::Idle);
        assert!(ReleaseGuard::begin(&base.join("usb")).is_err());
        drop(guard);assert_eq!(state(&base.join("usb")),State::Idle);
        let other=base.join("other");
        fs::create_dir_all(&other).unwrap();
        let other_write=WriteGuard::begin(&other).unwrap();
        assert!(ReleaseGuard::begin_many([base.join("usb"),other.clone()]).is_err());
        assert_eq!(state(&base.join("usb")),State::Idle);
        drop(other_write);
        assert!(ReleaseGuard::begin_many([PathBuf::from("/")]).is_err());
        let release=ReleaseGuard::begin_many([base.join("usb"),other.clone(),other.clone()]).unwrap();
        assert_eq!(state(&other),State::Releasing);
        assert!(WriteGuard::begin(&other).is_err());
        assert!(WriteGuard::begin(&base.join("usb/child")).is_err());
        drop(release);assert_eq!(state(&other),State::Idle);assert!(WriteGuard::begin(&base.join("usb/child")).is_ok());
        fs::remove_dir_all(&base).unwrap();
    }
    #[test]fn real_disposable_block_mount_sync(){
        // Dedicated CI creates and mounts its own loopback filesystem, never
        // a real user disk. Ordinary unit runs do not have this fixture.
        let Some(path)=std::env::var_os("MELANIA_DISPOSABLE_SYNC_MOUNT")else{return;};
        let path=PathBuf::from(path).canonicalize().unwrap();
        assert!(path.starts_with("/tmp")&&path!=Path::new("/tmp"));
        let m=mount_for(&path).unwrap();assert_eq!(m.root,path);
        assert!(fs::canonicalize(format!("/sys/dev/block/{}:{}",m.major,m.minor)).unwrap().to_string_lossy().contains("/virtual/block/loop"));
        let mut guard=WriteGuard::begin(&path).unwrap();
        // A loop-backed filesystem is deliberately not detected as USB:
        // inject only the already verified real mount anchor in this test.
        guard.anchor=Some(Anchor::open(&m).unwrap());
        assert_eq!(state(&path),State::Writing);
        assert!(ReleaseGuard::begin(&path).is_err());
        let original=vec![0x4bu8;1_048_576];fs::write(path.join("verified.bin"),&original).unwrap();
        assert!(guard.requires_flush());
        assert!(guard.flush().unwrap());
        assert_eq!(fs::read(path.join("verified.bin")).unwrap(),original);
        drop(guard);
        assert_eq!(state(&path),State::Idle);
        let release=ReleaseGuard::begin(&path).unwrap();
        assert!(WriteGuard::begin(&path).is_err());
        drop(release);
        println!("MELANIA_DISPOSABLE_BLOCK_SYNC=PASS");
    }
}
