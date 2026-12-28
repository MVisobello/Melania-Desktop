//! Private, bounded last-window locations. This is separate from view memory
//! and from recently closed tabs. Never reopen providers, archives or URIs.
use std::{fs,io::{self,Read,Write},path::{Component,Path,PathBuf},os::unix::{ffi::{OsStrExt,OsStringExt},fs::{OpenOptionsExt,MetadataExt,DirBuilderExt}},sync::atomic::{AtomicU64,Ordering}};
pub const MAX_TABS:usize=8;
const MAX_PATH:usize=2048;
const MAX_BYTES:u64=MAX_TABS as u64*(MAX_PATH as u64*4+10)+128;
const MAX_MOUNTINFO:u64=4*1024*1024;
static NEXT_TEMP:AtomicU64=AtomicU64::new(0);

#[derive(Clone,Debug,Eq,PartialEq)]
pub struct StoredTab { pub path:PathBuf, mount:PathBuf }
#[derive(Clone,Debug,Default,Eq,PartialEq)]
pub struct Session { pub enabled:bool, pub tabs:Vec<StoredTab>, pub active:usize }

fn safe_path(path:&Path)->bool{
    path.is_absolute() && path.as_os_str().as_bytes().len()<=MAX_PATH &&
        path.to_str().is_some_and(|s|!s.contains("://")&&!s.contains('\0')) &&
        path.components().all(|part|matches!(part,Component::RootDir|Component::Normal(_))) &&
        path.components().count()<=64
}
fn hex(path:&Path)->String{path.as_os_str().as_bytes().iter().map(|b|format!("{b:02x}")).collect()}
fn unhex(value:&str)->Option<PathBuf>{
    if value.len()>MAX_PATH*2||value.len()%2!=0{return None;}
    let bytes=value.as_bytes().chunks_exact(2).map(|p|u8::from_str_radix(std::str::from_utf8(p).ok()?,16).ok()).collect::<Option<Vec<_>>>()?;
    let path=PathBuf::from(std::ffi::OsString::from_vec(bytes));
    safe_path(&path).then_some(path)
}
impl Session {
    pub fn encode(&self)->Vec<u8>{
        let mut out=format!("MELANIA_FILES_TABS_V1\n{}\n{}\n",self.enabled as u8,self.active);
        if self.enabled {for tab in self.tabs.iter().take(MAX_TABS){out.push_str(&format!("{}\t{}\n",hex(&tab.path),hex(&tab.mount)));}}
        out.into_bytes()
    }
    pub fn decode(bytes:&[u8])->Self{
        if bytes.len() as u64>MAX_BYTES{return Self::default();}
        let Ok(text)=std::str::from_utf8(bytes) else{return Self::default();};
        let mut lines=text.lines();
        if lines.next()!=Some("MELANIA_FILES_TABS_V1"){return Self::default();}
        let enabled=match lines.next(){Some("1")=>true,Some("0")=>false,_=>return Self::default()};
        if !enabled{return Self::default();}
        let Some(active)=lines.next().and_then(|line|line.parse::<usize>().ok()).filter(|n|*n<MAX_TABS) else{return Self::default();};
        let mut result=Self{enabled,..Default::default()};
        for (index,line) in lines.take(MAX_TABS).enumerate(){
            let Some((path,mount))=line.split_once('\t') else{continue;};
            let (Some(path),Some(mount))=(unhex(path),unhex(mount)) else{continue;};
            if !path.starts_with(&mount){continue;}
            if index<=active{result.active=result.tabs.len();}
            result.tabs.push(StoredTab{path,mount});
        }
        result.active=result.active.min(result.tabs.len().saturating_sub(1));
        result
    }
}
#[derive(Clone,Debug)]
struct Mount { id:u64, point:PathBuf, local:bool }
fn mount_path(bytes:&[u8])->Option<PathBuf>{
    let mut decoded=Vec::with_capacity(bytes.len());let mut i=0;
    while i<bytes.len(){
        if bytes[i]==b'\\'{
            let digits=bytes.get(i+1..i+4)?;
            if digits.iter().any(|b|!(b'0'..=b'7').contains(b)){return None;}
            let n=u16::from(digits[0]-b'0')*64+u16::from(digits[1]-b'0')*8+u16::from(digits[2]-b'0');
            if n==0||n>255{return None;}decoded.push(n as u8);i+=4;
        }else{if bytes[i]==0{return None;}decoded.push(bytes[i]);i+=1;}
    }
    Some(PathBuf::from(std::ffi::OsString::from_vec(decoded)))
}
fn parse_mounts(bytes:&[u8])->Vec<Mount>{
    bytes.split(|&b|b==b'\n').filter_map(|line|{
        let split=line.windows(3).position(|w|w==b" - ")?;
        let mut fields=line[..split].split(|&b|b==b' ');
        let id=std::str::from_utf8(fields.next()?).ok()?.parse().ok()?;
        let point=mount_path(fields.nth(3)?)?;
        let kind=line[split+3..].split(|&b|b==b' ').next()?;
        if !point.is_absolute(){return None;}
        let local=matches!(kind,b"ext2"|b"ext3"|b"ext4"|b"btrfs"|b"xfs"|b"f2fs"|b"zfs"|b"tmpfs"|b"overlay"|b"bcachefs"|b"jfs"|b"nilfs2"|b"reiserfs"|b"vfat"|b"exfat"|b"ntfs3");
        Some(Mount{id,point,local})
    }).collect()
}
fn mount_snapshot()->io::Result<Vec<Mount>>{
    let mut bytes=Vec::new();fs::File::open("/proc/self/mountinfo")?.take(MAX_MOUNTINFO+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64>MAX_MOUNTINFO{return Err(io::Error::other("Elenco volumi troppo grande"));}
    let mounts=parse_mounts(&bytes);
    if mounts.is_empty(){return Err(io::Error::other("Elenco volumi non verificabile"));}
    Ok(mounts)
}
fn local_mount<'a>(path:&Path,mounts:&'a[Mount])->Option<&'a Mount>{
    let depth=mounts.iter().filter(|m|path.starts_with(&m.point)).map(|m|m.point.components().count()).max()?;
    let mut matching=mounts.iter().filter(|m|path.starts_with(&m.point)&&m.point.components().count()==depth);
    let first=matching.next()?;
    // Stacked or ambiguous mountpoints are not safe restart targets.
    if !first.local||matching.next().is_some(){return None;}Some(first)
}
#[cfg(target_os="linux")]
fn directory_mount_id(path:&Path)->Option<u64>{
    let path=std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat=std::mem::MaybeUninit::<libc::statx>::zeroed();
    // Check each component separately; AT_NO_AUTOMOUNT prevents a terminal
    // autofs trigger, and AT_SYMLINK_NOFOLLOW rejects links.
    let result=unsafe{libc::statx(libc::AT_FDCWD,path.as_ptr(),libc::AT_NO_AUTOMOUNT|libc::AT_SYMLINK_NOFOLLOW,
        libc::STATX_TYPE|libc::STATX_MNT_ID,stat.as_mut_ptr())};
    if result!=0{return None;}
    let stat=unsafe{stat.assume_init()};
    if stat.stx_mask&(libc::STATX_TYPE|libc::STATX_MNT_ID)!=(libc::STATX_TYPE|libc::STATX_MNT_ID)
       ||u32::from(stat.stx_mode)&libc::S_IFMT!=libc::S_IFDIR{return None;}
    Some(stat.stx_mnt_id)
}
#[cfg(not(target_os="linux"))]
fn directory_mount_id(_:&Path)->Option<u64>{None}
fn valid_tab(path:&Path,mounts:&[Mount])->Option<StoredTab>{
    if !safe_path(path){return None;}
    // Reject known non-local ancestors before making any path probe.
    let mut prefix=PathBuf::from("/");
    if path.components().any(|c|match c {Component::RootDir=>local_mount(&prefix,mounts).is_none(),
        Component::Normal(name)=>{prefix.push(name);local_mount(&prefix,mounts).is_none()},_=>true}){return None;}
    let mut prefix=PathBuf::from("/");
    for component in path.components(){
        if let Component::Normal(name)=component{prefix.push(name);}
        let expected=local_mount(&prefix,mounts)?;
        if directory_mount_id(&prefix)!=Some(expected.id){return None;}
    }
    Some(StoredTab{path:path.to_path_buf(),mount:local_mount(path,mounts)?.point.clone()})
}
fn select_tabs<I,F>(items:I,selected:usize,mut accept:F)->Session
where I:IntoIterator<Item=(usize,PathBuf)>,F:FnMut(PathBuf)->Option<StoredTab>{
    let mut session=Session{enabled:true,..Default::default()};
    for (index,path) in items.into_iter().take(MAX_TABS*4){
        if let Some(tab)=accept(path){
            if index<=selected{session.active=session.tabs.len();}
            session.tabs.push(tab);
            if session.tabs.len()==MAX_TABS{break;}
        }
    }
    session
}
/// Only paths, not contents, are recorded. Recheck the mount before storing.
pub fn collect(paths:Vec<(usize,PathBuf)>,active:usize)->Session{
    let Ok(mounts)=mount_snapshot() else{return Session{enabled:true,..Default::default()};};
    select_tabs(paths,active,|path|valid_tab(&path,&mounts))
}
/// Before reopening, reject disappeared mounts, stale dirs, links and network providers.
pub fn revalidate(session:&Session)->Session{
    if !session.enabled{return Session::default();}
    let Ok(mounts)=mount_snapshot() else{return Session{enabled:true,..Default::default()};};
    // Keep saved index mapping when an earlier tab is invalid.
    select_tabs(session.tabs.iter().enumerate().map(|(i,tab)|(i,tab.path.clone())),session.active,
       |path|valid_tab(&path,&mounts).filter(|tab|session.tabs.iter().any(|old|old==tab)))
}
pub fn state_path()->Option<PathBuf>{
    let root=std::env::var_os("XDG_STATE_HOME").filter(|p|!p.is_empty())
        .map(PathBuf::from).or_else(||std::env::var_os("HOME").map(|h|PathBuf::from(h).join(".local/state")))?;
    root.is_absolute().then(||root.join("melania/files-session/session.v1"))
}
fn private_parent(path:&Path,create:bool)->io::Result<&Path>{
    let parent=path.parent().ok_or_else(||io::Error::other("Percorso di stato non valido"))?;
    if create&&!parent.exists(){let mut builder=fs::DirBuilder::new();builder.recursive(true).mode(0o700).create(parent)?;}
    let meta=fs::symlink_metadata(parent)?;
    if !meta.file_type().is_dir()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0{
        return Err(io::Error::other("Directory dello stato non privata"));
    }
    Ok(parent)
}
pub fn load(path:&Path)->Session{
    if private_parent(path,false).is_err(){return Session::default();}
    let Ok(file)=fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(path) else{return Session::default();};
    let Ok(meta)=file.metadata() else{return Session::default();};
    if !meta.is_file()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0||meta.len()>MAX_BYTES{return Session::default();}
    let mut bytes=Vec::new();if file.take(MAX_BYTES+1).read_to_end(&mut bytes).is_err(){return Session::default();}
    Session::decode(&bytes)
}
pub fn save(path:&Path,session:&Session)->io::Result<()>{
    let parent=private_parent(path,true)?;
    let temp=parent.join(format!(".session-{}-{}.tmp",std::process::id(),NEXT_TEMP.fetch_add(1,Ordering::Relaxed)));
    let result=(||{let mut file=fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
        file.write_all(&session.encode())?;file.sync_all()?;fs::rename(&temp,path)?;fs::File::open(parent)?.sync_all()})();
    if result.is_err(){let _=fs::remove_file(temp);}result
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn state_codec_and_bounds(){
        let path=PathBuf::from("/home/prova/Spazio è");
        let s=Session{enabled:true,tabs:vec![StoredTab{path,mount:PathBuf::from("/")}],active:0};
        assert_eq!(Session::decode(&s.encode()),s);
        assert_eq!(Session::decode(b"MELANIA_FILES_TABS_V1\n0\n0\n74657374\t2f\n"),Session::default());
        assert_eq!(Session::decode(&vec![b'x';MAX_BYTES as usize+1]),Session::default());
        assert!(!safe_path(Path::new("sftp://server/cartella")));assert!(!safe_path(Path::new("/x/../y")));
    }
    #[test]fn mount_parse_fail_closed(){
        let mounts=parse_mounts(b"1 0 0:1 / / rw - ext4 /dev/x rw\n2 1 0:2 / /tmp/remote\\040space rw - nfs srv rw\n3 1 0:3 / /autofs rw - autofs automount rw\n");
        assert_eq!(local_mount(Path::new("/tmp/local"),&mounts).unwrap().id,1);
        assert!(local_mount(Path::new("/tmp/remote space/file"),&mounts).is_none());
        assert!(local_mount(Path::new("/autofs/test"),&mounts).is_none());
    }
    #[test]fn select_keeps_relative_order_and_active_mapping(){
        let paths=(0..12).map(|i|(i,PathBuf::from(format!("/tmp/test{i}"))));
        let result=select_tabs(paths,4,|p|if p.ends_with("test2"){None}else{Some(StoredTab{path:p,mount:"/".into()})});
        assert_eq!(result.tabs.len(),MAX_TABS);assert_eq!(result.active,3);assert!(result.tabs[3].path.ends_with("test4"));
    }
    #[test]fn private_state_and_stale_paths(){
        let root=std::env::temp_dir().join(format!("melania-files-tab-test-{}",std::process::id()));
        let _=fs::remove_dir_all(&root);fs::create_dir(&root).unwrap();
        let dir=root.join("one");fs::create_dir(&dir).unwrap();
        let path=root.join("private/session.v1");
        let tabs=collect(vec![(0,dir.clone()),(1,root.join("missing"))],0);
        assert_eq!(tabs.tabs.len(),1,"local temporary directory is eligible");
        save(&path,&tabs).unwrap();assert_eq!(load(&path),tabs);
        assert_eq!(fs::metadata(&path).unwrap().mode()&0o777,0o600);
        fs::remove_dir(&dir).unwrap();assert!(revalidate(&tabs).tabs.is_empty());
        save(&path,&Session{enabled:true,..Default::default()}).unwrap();
        assert!(load(&path).enabled);assert!(load(&path).tabs.is_empty());
        let target=root.join("link-target");fs::write(&target,b"keep").unwrap();fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&target,&path).unwrap();assert_eq!(load(&path),Session::default());
        assert_eq!(fs::read(&target).unwrap(),b"keep");
        fs::remove_dir_all(&root).unwrap();
    }
}
