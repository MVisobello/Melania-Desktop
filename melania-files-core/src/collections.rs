//! User-defined, read-only virtual collections. Store definitions, never file
//! contents or index results. Scanner is bounded, local and descriptor-relative.
use std::{ffi::{CString,OsStr},fs,io::{self,Read,Write},os::{fd::{AsRawFd,FromRawFd,OwnedFd},unix::{ffi::{OsStrExt,OsStringExt},fs::{OpenOptionsExt,MetadataExt,DirBuilderExt}}},path::{Component,Path,PathBuf},
    sync::atomic::{AtomicBool,AtomicU64,Ordering},time::{Duration,Instant}};
use super::{hex_encode,hex_decode,path_bytes,path_from_bytes};
pub const MAX_COLLECTIONS:usize=16;
pub const MAX_ROOTS:usize=4;
pub const MAX_RESULTS:usize=256;
const MAX_NAME:usize=96;
const MAX_PATH:usize=2048;
const MAX_DIRS:usize=1800;
const MAX_VISITED:usize=24_000;
const MAX_DEPTH:usize=12;
const MAX_SCAN_TIME:Duration=Duration::from_secs(8);
const MAX_BYTES:u64=(MAX_COLLECTIONS*(MAX_ROOTS*MAX_PATH*2+MAX_NAME*2+100)+128) as u64;
const MAX_MOUNTINFO:u64=4*1024*1024;
static NEXT_TEMP:AtomicU64=AtomicU64::new(0);

pub const PDF:u8=1;
pub const SPREADSHEETS:u8=2;
pub const DOCUMENTS:u8=4;
pub const IMAGES:u8=8;
pub const AUDIO:u8=16;
pub const VIDEO:u8=32;
pub const ARCHIVES:u8=64;
pub const ALL_TYPES:u8=127;
#[derive(Clone,Debug,Eq,PartialEq)]
pub struct Collection{pub id:u64,pub name:String,pub roots:Vec<PathBuf>,pub mask:u8}
#[derive(Clone,Debug,Eq,PartialEq)]
pub struct Hit{pub path:PathBuf,pub root:PathBuf,identity:Identity}
#[derive(Clone,Debug,Default)]
pub struct Scan{pub hits:Vec<Hit>,pub limited:bool,pub unavailable:usize}
#[derive(Clone,Debug,Default)]
pub struct Definitions{next:u64,pub items:Vec<Collection>}
fn invalid(message:&str)->io::Error{io::Error::other(message)}
fn cancelled()->io::Error{io::Error::new(io::ErrorKind::Interrupted,"Ricerca annullata")}
fn safe_path(path:&Path)->bool{
    path.is_absolute()&&path.to_str().is_some_and(|s|s.len()<=MAX_PATH&&!s.contains("://")&&!s.contains('\0'))
        &&path.components().count()<=64&&path.components().all(|part|match part{
            Component::RootDir=>true,
            Component::Normal(name)=>!name.as_bytes().starts_with(b"."),
            _=>false,
        })
}
fn valid_root(path:&Path,home:&Path)->bool{
    safe_path(home)&&safe_path(path)&&home!=Path::new("/")&&path!=home&&path.starts_with(home)
}
fn allowed_name(name:&str)->bool{
    !name.is_empty()&&name.len()<=MAX_NAME&&name.trim()==name&&!name.chars().any(|c|c.is_control())
}
fn valid_mask(mask:u8)->bool{mask!=0&&mask&!ALL_TYPES==0}
fn category(path:&Path)->u8{
    let ext=path.extension().and_then(OsStr::to_str).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str(){
        "pdf"=>PDF,
        "xls"|"xlsx"|"ods"|"csv"|"tsv"=>SPREADSHEETS,
        "txt"|"md"|"rtf"|"doc"|"docx"|"odt"=>DOCUMENTS,
        "png"|"jpg"|"jpeg"|"heic"|"webp"|"gif"|"bmp"|"tif"|"tiff"=>IMAGES,
        "wav"|"mp3"|"ogg"|"opus"|"flac"|"m4a"|"aac"=>AUDIO,
        "mp4"|"mkv"|"webm"|"mov"|"avi"|"mpeg"|"mpg"=>VIDEO,
        "zip"|"tar"|"gz"|"xz"|"bz2"|"7z"|"rar"=>ARCHIVES,
        _=>0,
    }
}
impl Definitions{
    pub fn add(&mut self,home:&Path,name:String,mut roots:Vec<PathBuf>,mask:u8)->io::Result<u64>{
        let name=name.trim().to_owned();
        if !allowed_name(&name)||!valid_mask(mask){return Err(invalid("Inserisci un nome e almeno un tipo di file."));}
        if self.items.len()>=MAX_COLLECTIONS{return Err(invalid("Limite di 16 raccolte raggiunto."));}
        if self.items.iter().any(|item|item.name.to_lowercase()==name.to_lowercase()){return Err(invalid("Esiste già una raccolta con questo nome."));}
        if roots.is_empty()||roots.len()>MAX_ROOTS||roots.iter().any(|path|!valid_root(path,home)){
            return Err(invalid("Scegli da una a quattro sottocartelle locali della cartella personale, non nascoste."));
        }
        let scope=Scope::new(home)?;
        for path in &roots{scope.directory(path).map_err(|_|invalid("Una delle cartelle scelte non è disponibile o non è locale."))?;}
        // Collapse overlapping explicit roots; never expand beyond one chosen
        // directory. The scanner visits each subtree at most once.
        roots.sort_by_key(|path|path.components().count());
        let mut distinct:Vec<PathBuf>=Vec::new();
        for path in roots{if !distinct.iter().any(|root|path.starts_with(root)){distinct.push(path);}}
        let id=self.next.checked_add(1).ok_or_else(||invalid("Identificativi delle raccolte esauriti."))?;
        self.next=id; self.items.push(Collection{id,name,roots:distinct,mask});
        Ok(id)
    }
    pub fn remove(&mut self,id:u64)->bool{let len=self.items.len();self.items.retain(|item|item.id!=id);self.items.len()!=len}
    pub fn get(&self,id:u64)->Option<&Collection>{self.items.iter().find(|item|item.id==id)}
    fn encode(&self)->Vec<u8>{
        let mut out=format!("MELANIA_FILES_COLLECTIONS_V1\n{}\n",self.next);
        for item in &self.items{
            out.push_str(&format!("{}\t{}\t{}",item.id,hex_encode(item.name.as_bytes()),item.mask));
            for root in &item.roots{if let Some(bytes)=path_bytes(root){out.push('\t');out.push_str(&hex_encode(&bytes));}}
            out.push('\n');
        }
        out.into_bytes()
    }
    fn decode(bytes:&[u8],home:&Path)->Self{
        if bytes.len() as u64>MAX_BYTES{return Self::default();}
        let Ok(text)=std::str::from_utf8(bytes) else{return Self::default();};
        let mut lines=text.lines();
        if lines.next()!=Some("MELANIA_FILES_COLLECTIONS_V1"){return Self::default();}
        let Some(next)=lines.next().and_then(|line|line.parse::<u64>().ok()) else{return Self::default();};
        let mut store=Self{next,items:Vec::new()};
        for line in lines.take(MAX_COLLECTIONS){
            let mut fields=line.split('\t');
            let (Some(id),Some(name),Some(mask))=(fields.next().and_then(|s|s.parse::<u64>().ok()),
                fields.next().filter(|s|s.len()<=MAX_NAME*2).and_then(hex_decode).and_then(|b|String::from_utf8(b).ok()),
                fields.next().and_then(|s|s.parse::<u8>().ok()))else{continue;};
            if id==0||id>next||!allowed_name(&name)||!valid_mask(mask)||store.items.iter().any(|item|item.id==id||item.name.to_lowercase()==name.to_lowercase()){continue;}
            let roots=fields.take(MAX_ROOTS+1).map(|s|if s.len()<=MAX_PATH*2{
                hex_decode(s).and_then(path_from_bytes).filter(|path|valid_root(path,home))
            }else{None}).collect::<Option<Vec<_>>>();
            let Some(mut roots)=roots else{continue;};
            if roots.is_empty()||roots.len()>MAX_ROOTS{continue;}
            roots.sort_by_key(|path|path.components().count());
            let mut distinct:Vec<PathBuf>=Vec::new();
            for path in roots{if !distinct.iter().any(|root|path.starts_with(root)){distinct.push(path);}}
            store.items.push(Collection{id,name,roots:distinct,mask});
        }
        store
    }
    pub fn load(path:&Path,home:&Path)->Self{
        if private_parent(path,false).is_err(){return Self::default();}
        let Ok(file)=fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(path) else{return Self::default();};
        let Ok(meta)=file.metadata() else{return Self::default();};
        if !meta.is_file()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0||meta.len()>MAX_BYTES{return Self::default();}
        let mut data=Vec::new();
        if file.take(MAX_BYTES+1).read_to_end(&mut data).is_err(){return Self::default();}
        Self::decode(&data,home)
    }
    pub fn save(&self,path:&Path)->io::Result<()>{
        let parent=private_parent(path,true)?;
        let temp=parent.join(format!(".collections-{}-{}.tmp",std::process::id(),NEXT_TEMP.fetch_add(1,Ordering::Relaxed)));
        let result=(||{let mut file=fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&temp)?;
            file.write_all(&self.encode())?;file.sync_all()?;fs::rename(&temp,path)?;fs::File::open(parent)?.sync_all()})();
        if result.is_err(){let _=fs::remove_file(temp);}result
    }
}
pub fn state_path()->Option<PathBuf>{
    let root=std::env::var_os("XDG_STATE_HOME").filter(|p|!p.is_empty())
        .map(PathBuf::from).or_else(||std::env::var_os("HOME").map(|h|PathBuf::from(h).join(".local/state")))?;
    root.is_absolute().then(||root.join("melania/files-collections/definitions.v1"))
}
fn private_parent(path:&Path,create:bool)->io::Result<&Path>{
    let parent=path.parent().ok_or_else(||invalid("Percorso di stato non valido"))?;
    if create&&!parent.exists(){fs::DirBuilder::new().recursive(true).mode(0o700).create(parent)?;}
    let meta=fs::symlink_metadata(parent)?;
    if !meta.file_type().is_dir()||meta.uid()!=unsafe{libc::geteuid()}||meta.mode()&0o077!=0{
        return Err(invalid("Directory delle raccolte non privata"));
    }
    Ok(parent)
}

#[derive(Clone,Debug)]
struct Mount{id:u64,point:PathBuf,local:bool}
fn mount_path(bytes:&[u8])->Option<PathBuf>{
    let mut decoded=Vec::with_capacity(bytes.len());let mut i=0;
    while i<bytes.len(){
        if bytes[i]==b'\\'{
            let d=bytes.get(i+1..i+4)?;
            if d.iter().any(|b|!(b'0'..=b'7').contains(b)){return None;}
            let n=u16::from(d[0]-b'0')*64+u16::from(d[1]-b'0')*8+u16::from(d[2]-b'0');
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
        let local=matches!(kind,b"ext2"|b"ext3"|b"ext4"|b"btrfs"|b"xfs"|b"f2fs"|b"zfs"|b"tmpfs"|b"overlay"|b"bcachefs"|b"jfs"|b"nilfs2"|b"reiserfs");
        Some(Mount{id,point,local})
    }).collect()
}
fn mount_snapshot()->io::Result<Vec<Mount>>{
    let mut bytes=Vec::new();fs::File::open("/proc/self/mountinfo")?.take(MAX_MOUNTINFO+1).read_to_end(&mut bytes)?;
    if bytes.len() as u64>MAX_MOUNTINFO{return Err(invalid("Elenco volumi troppo grande"));}
    let mounts=parse_mounts(&bytes);
    if mounts.is_empty(){return Err(invalid("Elenco volumi non verificabile"));}
    Ok(mounts)
}
fn local_mount<'a>(path:&Path,mounts:&'a[Mount])->Option<&'a Mount>{
    let depth=mounts.iter().filter(|m|path.starts_with(&m.point)).map(|m|m.point.components().count()).max()?;
    let mut matching=mounts.iter().filter(|m|path.starts_with(&m.point)&&m.point.components().count()==depth);
    let first=matching.next()?;
    if !first.local||matching.next().is_some(){return None;}Some(first)
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Identity{mount:u64,inode:u64,major:u32,minor:u32}
struct Meta{identity:Identity,mode:u32}
impl Meta{
    fn dir(&self)->bool{self.mode&libc::S_IFMT==libc::S_IFDIR}
    fn regular_nonexec(&self)->bool{self.mode&libc::S_IFMT==libc::S_IFREG&&self.mode&0o111==0}
}
fn metadata(fd:&OwnedFd)->io::Result<Meta>{
    let mut stat=std::mem::MaybeUninit::<libc::statx>::zeroed();
    let mask=libc::STATX_TYPE|libc::STATX_MODE|libc::STATX_INO|libc::STATX_MNT_ID;
    let result=unsafe{libc::statx(fd.as_raw_fd(),c"".as_ptr(),libc::AT_EMPTY_PATH|libc::AT_SYMLINK_NOFOLLOW|libc::AT_NO_AUTOMOUNT,mask,stat.as_mut_ptr())};
    if result!=0{return Err(io::Error::last_os_error());}
    let stat=unsafe{stat.assume_init()};
    if stat.stx_mask&mask!=mask{return Err(invalid("Identità del volume non verificabile"));}
    Ok(Meta{identity:Identity{mount:stat.stx_mnt_id,inode:stat.stx_ino,major:stat.stx_dev_major,minor:stat.stx_dev_minor},mode:u32::from(stat.stx_mode)})
}
/// O_PATH + O_NOFOLLOW never reads data or starts an automount. Each component
/// is opened from its pinned parent, not re-resolved by an arbitrary URI.
fn child(parent:&OwnedFd,name:&OsStr,expected:u64)->io::Result<(OwnedFd,Meta)>{
    let name=CString::new(name.as_bytes()).map_err(|_|invalid("Nome non valido"))?;
    let raw=unsafe{libc::openat(parent.as_raw_fd(),name.as_ptr(),libc::O_PATH|libc::O_NOFOLLOW|libc::O_CLOEXEC)};
    if raw<0{return Err(io::Error::last_os_error());}
    let fd=unsafe{OwnedFd::from_raw_fd(raw)};
    let meta=metadata(&fd)?;
    if meta.identity.mount!=expected{return Err(invalid("Attraversamento di volume escluso"));}
    Ok((fd,meta))
}
struct Scope{home:PathBuf,fd:OwnedFd,mount:u64}
impl Scope{
    fn new(home:&Path)->io::Result<Self>{
        if !safe_path(home)||home==Path::new("/"){return Err(invalid("Cartella personale non valida"));}
        let mounts=mount_snapshot()?;
        let mut prefix=PathBuf::from("/");
        // Reject non-local ancestors before probing any of the paths.
        for part in home.components(){
            if let Component::Normal(name)=part{prefix.push(name);}
            if local_mount(&prefix,&mounts).is_none(){return Err(invalid("Cartella personale non locale"));}
        }
        let raw=unsafe{libc::open(c"/".as_ptr(),libc::O_PATH|libc::O_NOFOLLOW|libc::O_CLOEXEC|libc::O_DIRECTORY)};
        if raw<0{return Err(io::Error::last_os_error());}
        let mut fd=unsafe{OwnedFd::from_raw_fd(raw)};
        let mut prefix=PathBuf::from("/");
        let root_mount=local_mount(&prefix,&mounts).ok_or_else(||invalid("Volume radice non locale"))?.id;
        if metadata(&fd)?.identity.mount!=root_mount{return Err(invalid("Volume radice cambiato"));}
        for part in home.components(){if let Component::Normal(name)=part{
            prefix.push(name);
            let expected=local_mount(&prefix,&mounts).ok_or_else(||invalid("Volume non locale"))?.id;
            let (next,meta)=child(&fd,name,expected)?;
            if !meta.dir(){return Err(invalid("Cartella personale non verificabile"));}
            fd=next;
        }}
        let mount=metadata(&fd)?.identity.mount;
        Ok(Self{home:home.to_path_buf(),fd,mount})
    }
    fn directory(&self,path:&Path)->io::Result<OwnedFd>{
        if !valid_root(path,&self.home){return Err(invalid("Cartella fuori ambito"));}
        let relative=path.strip_prefix(&self.home).map_err(|_|invalid("Cartella fuori ambito"))?;
        let mut current=self.fd.try_clone()?;
        for component in relative.components(){
            let Component::Normal(name)=component else{return Err(invalid("Percorso non valido"));};
            let (next,meta)=child(&current,name,self.mount)?;
            if !meta.dir(){return Err(invalid("Collegamento o cartella non valida"));}
            current=next;
        }
        Ok(current)
    }
    fn file(&self,root:&Path,path:&Path)->io::Result<Meta>{
        if !safe_path(path)||path==root||!path.starts_with(root){return Err(invalid("File fuori ambito"));}
        let parent=path.parent().ok_or_else(||invalid("Cartella non valida"))?;
        let dir=self.directory(parent)?;
        let (_fd,meta)=child(&dir,path.file_name().ok_or_else(||invalid("File non valido"))?,self.mount)?;
        if !meta.regular_nonexec(){return Err(invalid("File non disponibile o eseguibile"));}
        Ok(meta)
    }
}
struct Budget<'a>{start:Instant,visited:usize,dirs:usize,cancel:&'a AtomicBool,result:Scan,mask:u8,mount:u64}
impl Budget<'_>{
    fn available(&mut self)->io::Result<bool>{
        if self.cancel.load(Ordering::Acquire){return Err(cancelled());}
        if self.start.elapsed()>=MAX_SCAN_TIME||self.visited>=MAX_VISITED||self.dirs>=MAX_DIRS||self.result.hits.len()>=MAX_RESULTS{
            self.result.limited=true;return Ok(false);
        }Ok(true)
    }
    fn walk(&mut self,dir:&OwnedFd,path:&Path,root:&Path,depth:usize)->io::Result<()>{
        if !self.available()?{return Ok(());}
        self.dirs+=1;
        // A procfs FD points to our verified directory. It cannot turn into
        // an unrelated link or newly mounted path while this descriptor lives.
        let entries=match fs::read_dir(format!("/proc/self/fd/{}",dir.as_raw_fd())){
            Ok(entries)=>entries,Err(_)=>{self.result.unavailable+=1;return Ok(());}
        };
        for entry in entries{
            if !self.available()?{break;}
            self.visited+=1;
            let Ok(entry)=entry else{continue;};
            let name=entry.file_name();
            if name.as_bytes().starts_with(b".")||name.to_str().is_none(){continue;}
            let location=path.join(&name);
            if !safe_path(&location){continue;}
            let Ok((fd,meta))=child(dir,&name,self.mount) else{continue;};
            if meta.dir(){
                if depth<MAX_DEPTH{self.walk(&fd,&location,root,depth+1)?;}
                else{self.result.limited=true;}
            }else if meta.regular_nonexec()&&category(&location)&self.mask!=0{
                self.result.hits.push(Hit{path:location,root:root.to_path_buf(),identity:meta.identity});
            }
        }
        Ok(())
    }
}
pub fn scan(collection:&Collection,home:&Path,cancel:&AtomicBool)->io::Result<Scan>{
    if !valid_mask(collection.mask)||collection.roots.is_empty()||collection.roots.len()>MAX_ROOTS{return Err(invalid("Definizione non valida"));}
    if cancel.load(Ordering::Acquire){return Err(cancelled());}
    let scope=Scope::new(home)?;
    let mut budget=Budget{start:Instant::now(),visited:0,dirs:0,cancel,result:Scan::default(),mask:collection.mask,mount:scope.mount};
    for root in &collection.roots{
        if !budget.available()?{break;}
        match scope.directory(root){Ok(fd)=>budget.walk(&fd,root,root,0)?,Err(_)=>budget.result.unavailable+=1}
    }
    budget.result.hits.sort_by(|a,b|a.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()
        .cmp(&b.path.file_name().unwrap_or_default().to_string_lossy().to_lowercase()).then(a.path.cmp(&b.path)));
    budget.result.hits.dedup_by(|a,b|a.path==b.path);
    Ok(budget.result)
}
/// The explicit action revalidates the original scope, type and inode before
/// handing the real path to a local file opener. Hidden, replaced and executable
/// files cannot be opened from a stale collection hit.
pub fn validate_hit(collection:&Collection,home:&Path,hit:&Hit)->io::Result<PathBuf>{
    if !collection.roots.contains(&hit.root)||!valid_root(&hit.root,home)||category(&hit.path)&collection.mask==0{
        return Err(invalid("Risultato fuori dall’ambito scelto"));
    }
    let scope=Scope::new(home)?;
    let meta=scope.file(&hit.root,&hit.path)?;
    if meta.identity!=hit.identity{return Err(invalid("Il file è cambiato; aggiorna la raccolta."));}
    Ok(hit.path.clone())
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn private_definitions_and_local_scope(){
        let base=std::env::temp_dir().join(format!("melania-collection-{}",std::process::id()));
        let _=fs::remove_dir_all(&base);let home=base.join("home");let a=home.join("ProgettoA");let b=home.join("ProgettoB");let outside=home.join("Outside");
        for dir in [&a,&b,&outside,&a.join(".hidden")]{fs::create_dir_all(dir).unwrap();}
        for path in [a.join("Alfa.pdf"),b.join("Beta.PDF"),a.join("Tabella.ods"),a.join(".segreto.pdf"),
            a.join(".hidden/file.pdf"),outside.join("Esterno.pdf"),a.join("script.pdf"),a.join("ignora.txt")]{fs::write(path,b"fixture").unwrap();}
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(a.join("script.pdf"),fs::Permissions::from_mode(0o700)).unwrap();
        std::os::unix::fs::symlink(outside.join("Esterno.pdf"),a.join("Link.pdf")).unwrap();
        std::os::unix::fs::symlink(&outside,b.join("link-dir")).unwrap();
        let mut defs=Definitions::default();
        assert!(defs.add(&home,"Tutti".into(),vec![home.clone()],PDF).is_err());
        assert!(defs.add(&home,"Link".into(),vec![b.join("link-dir")],PDF).is_err());
        let id=defs.add(&home,"Progetto".into(),vec![a.clone(),b.clone()],PDF|SPREADSHEETS).unwrap();
        let result=scan(defs.get(id).unwrap(),&home,&AtomicBool::new(false)).unwrap();
        assert!(!result.limited);assert_eq!(result.unavailable,0);
        let names=result.hits.iter().map(|h|h.path.file_name().unwrap().to_string_lossy().into_owned()).collect::<Vec<_>>();
        assert_eq!(names,["Alfa.pdf","Beta.PDF","Tabella.ods"]);
        let hit=&result.hits[0];assert_eq!(validate_hit(defs.get(id).unwrap(),&home,hit).unwrap(),a.join("Alfa.pdf"));
        fs::rename(&hit.path,a.join("old.txt")).unwrap();fs::write(&hit.path,b"new").unwrap();
        assert!(validate_hit(defs.get(id).unwrap(),&home,hit).is_err());
        let state=base.join("private/definitions.v1");defs.save(&state).unwrap();
        assert_eq!(fs::metadata(&state).unwrap().permissions().mode()&0o777,0o600);
        let mut restored=Definitions::load(&state,&home);assert_eq!(restored.items,defs.items);
        assert!(restored.remove(id));restored.save(&state).unwrap();
        assert!(Definitions::load(&state,&home).items.is_empty());
        assert!(a.join("Alfa.pdf").is_file()&&b.join("Beta.PDF").is_file());
        assert!(scan(&defs.items[0],&home,&AtomicBool::new(true)).is_err());
        fs::remove_dir_all(base).unwrap();
    }
    #[test]fn mount_and_type_policy(){
        let mounts=parse_mounts(b"1 0 0:1 / / rw - ext4 /dev/x rw\n2 1 0:2 / /tmp/remote\\040space rw - nfs server rw\n3 1 0:3 / /automount rw - autofs automount rw\n");
        assert_eq!(local_mount(Path::new("/tmp/local"),&mounts).unwrap().id,1);
        assert!(local_mount(Path::new("/tmp/remote space/file"),&mounts).is_none());
        assert!(local_mount(Path::new("/automount/dir"),&mounts).is_none());
        assert_eq!(category(Path::new("x.desktop")),0);assert_eq!(category(Path::new("x.EXE")),0);
        assert_eq!(category(Path::new("budget.XLSX")),SPREADSHEETS);
    }
}
