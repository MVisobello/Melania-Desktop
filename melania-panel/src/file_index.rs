//! Optional, bounded, in-memory filename index. No file contents, no hidden
//! entries, no symlink traversal, no mounts/remote providers and no telemetry.
use std::{ffi::OsString,fs,io,path::{Component,Path,PathBuf},time::{Duration,Instant}};
#[cfg(unix)]use std::os::unix::{ffi::{OsStrExt,OsStringExt},fs::MetadataExt};
const MAX_ENTRIES:usize=30_000;
const MAX_DIRS:usize=3_000;
const MAX_VISITED:usize=100_000;
const MAX_DEPTH:usize=12;
const MAX_PATH:usize=2048;
const MAX_MATCHES:usize=30;
const MAX_MOUNTINFO:u64=4*1024*1024;
const MAX_USER_DIRS:u64=64*1024;
const MAX_SCAN_TIME:Duration=Duration::from_secs(12);

#[derive(Clone,Copy,Debug,Eq,PartialEq,Default)]
pub struct Policy{pub enabled:bool,pub mask:u8,pub revision:u32}
impl Policy{
    pub fn from_preferences(p:&melania_config::Preferences)->Self{Self{enabled:p.start_file_search,mask:p.start_file_scopes&63,revision:p.start_file_index_revision}}
    pub fn active(self)->bool{self.enabled&&self.mask!=0}
}
#[derive(Clone,Debug)]
struct Mount{point:PathBuf,local:bool}
fn local_fs(name:&[u8])->bool{
    // Deliberately fail closed on network/FUSE/pseudo and unknown filesystems.
    matches!(name,b"ext2"|b"ext3"|b"ext4"|b"btrfs"|b"xfs"|b"f2fs"|b"zfs"|b"tmpfs"|b"overlay"|b"bcachefs"|b"jfs"|b"nilfs2"|b"reiserfs")
}
fn unescape_mount(value:&[u8])->Option<PathBuf>{
    let mut decoded=Vec::with_capacity(value.len());let mut i=0;
    while i<value.len(){
        if value[i]==b'\\'{
            let digits=value.get(i+1..i+4)?;
            if digits.iter().any(|b|!(b'0'..=b'7').contains(b)){return None;}
            let n=(u16::from(digits[0]-b'0')*64+u16::from(digits[1]-b'0')*8+u16::from(digits[2]-b'0')) as u16;
            if n==0||n>255{return None;}decoded.push(n as u8);i+=4;
        }else{if value[i]==0{return None;}decoded.push(value[i]);i+=1;}
    }
    #[cfg(unix)]let path=PathBuf::from(OsString::from_vec(decoded));
    #[cfg(not(unix))]let path=PathBuf::from(String::from_utf8(decoded).ok()?);
    path.is_absolute().then_some(path)
}
fn parse_mounts(bytes:&[u8])->Vec<Mount>{
    bytes.split(|&b|b==b'\n').filter_map(|line|{
        let separator=line.windows(3).position(|w|w==b" - ")?;
        let point=line[..separator].split(|&b|b==b' ').nth(4)?;
        let filesystem=line[separator+3..].split(|&b|b==b' ').next()?;
        Some(Mount{point:unescape_mount(point)?,local:local_fs(filesystem)})
    }).collect()
}
fn mount_snapshot()->io::Result<Vec<Mount>>{
    use io::Read;
    let mut data=Vec::new();fs::File::open("/proc/self/mountinfo")?.take(MAX_MOUNTINFO+1).read_to_end(&mut data)?;
    if data.len() as u64>MAX_MOUNTINFO{return Err(io::Error::other("Elenco dei mount oltre il limite"));}
    let mounts=parse_mounts(&data);if mounts.is_empty(){return Err(io::Error::other("Impossibile verificare i mount locali"));}
    Ok(mounts)
}
#[cfg(target_os="linux")]
fn mount_id(path:&Path)->io::Result<u64>{
    let name=std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_|io::Error::other("Percorso non valido"))?;
    let mut stat=std::mem::MaybeUninit::<libc::statx>::zeroed();
    // Read mount identity from the kernel for each path, including bind
    // mounts on the same filesystem and mounts added after our snapshot.
    let result=unsafe{libc::statx(libc::AT_FDCWD,name.as_ptr(),libc::AT_SYMLINK_NOFOLLOW|libc::AT_NO_AUTOMOUNT,
        libc::STATX_MNT_ID,stat.as_mut_ptr())};
    if result!=0{return Err(io::Error::last_os_error());}
    let stat=unsafe{stat.assume_init()};
    if stat.stx_mask&libc::STATX_MNT_ID==0{return Err(io::Error::other("Identità mount non verificabile"));}
    Ok(stat.stx_mnt_id)
}
#[cfg(not(target_os="linux"))]
fn mount_id(_:&Path)->io::Result<u64>{Err(io::Error::other("Verifica mount disponibile solo su Linux"))}
struct Scope{home:PathBuf,device:u64,mount_id:u64,boundaries:Vec<PathBuf>,roots:Vec<PathBuf>}
impl Scope{
    fn with_mounts(home:&Path,candidates:&[PathBuf],mounts:&[Mount])->io::Result<Self>{
        let real_home=home.canonicalize()?;
        if real_home==Path::new("/")||!real_home.is_dir(){return Err(io::Error::other("Cartella personale non valida"));}
        let deepest=mounts.iter().filter(|mount|real_home.starts_with(&mount.point)).map(|m|m.point.components().count()).max()
            .ok_or_else(||io::Error::other("Mount della cartella personale non verificabile"))?;
        if mounts.iter().filter(|mount|real_home.starts_with(&mount.point)&&mount.point.components().count()==deepest).any(|mount|!mount.local){
            return Err(io::Error::other("Indice non disponibile su una cartella personale non locale"));
        }
        #[cfg(unix)]let device=fs::metadata(&real_home)?.dev();
        #[cfg(not(unix))]let device=0;
        let boundaries=mounts.iter().filter(|mount|mount.point!=real_home&&mount.point.starts_with(&real_home))
            .map(|mount|mount.point.clone()).collect::<Vec<_>>();
        let mount_id=mount_id(&real_home)?;
        let mut scope=Scope{home:real_home,device,mount_id,boundaries,roots:Vec::new()};
        for candidate in candidates{
            let Ok(relative)=candidate.strip_prefix(home).or_else(|_|candidate.strip_prefix(&scope.home))else{continue;};
            if relative.as_os_str().is_empty()||!relative.components().all(|c|matches!(c,Component::Normal(_))){continue;}
            let mut path=scope.home.clone();let mut safe=true;
            for part in relative.components(){
                path.push(part.as_os_str());
                if !scope.allowed(&path)||!scope.metadata(&path).is_some_and(|m|m.is_dir()){safe=false;break;}
            }
            if safe&&path.canonicalize().is_ok_and(|p|p==path)&&!scope.roots.iter().any(|root|path.starts_with(root)){
                scope.roots.retain(|root|!root.starts_with(&path));scope.roots.push(path);
            }
        }
        Ok(scope)
    }
    fn allowed(&self,path:&Path)->bool{
        let Ok(relative)=path.strip_prefix(&self.home)else{return false;};
        if relative.as_os_str().is_empty()||path.as_os_str().len()>MAX_PATH{return false;}
        if !relative.components().all(|component|matches!(component,Component::Normal(name) if !name.to_string_lossy().starts_with('.'))){return false;}
        !self.boundaries.iter().any(|point|path.starts_with(point))
    }
    fn metadata(&self,path:&Path)->Option<fs::Metadata>{
        if !self.allowed(path){return None;}
        let meta=fs::symlink_metadata(path).ok()?;
        if meta.file_type().is_symlink()||!(meta.is_file()||meta.is_dir()){return None;}
        #[cfg(unix)]if meta.dev()!=self.device{return None;}
        if mount_id(path).ok()!=Some(self.mount_id){return None;}
        Some(meta)
    }
    fn verify(&self,path:&Path)->Option<fs::Metadata>{
        if !self.roots.iter().any(|root|path.starts_with(root)){return None;}
        let meta=self.metadata(path)?;
        // Reject even a symlink introduced in an ancestor after indexing.
        if path.canonicalize().ok()?.as_path()!=path{return None;}
        Some(meta)
    }
}
/// Read the XDG user-directory preference as data, never source a shell file
/// or run a command. Only conventional quoted absolute paths and literal
/// $HOME prefixes are accepted; everything is still checked against Scope.
fn configured_dir(text:&str,kind:&str,home:&Path)->Option<PathBuf>{
    let key=format!("XDG_{kind}_DIR=");
    let raw=text.lines().filter_map(|line|line.trim().strip_prefix(&key)).last()?;
    let quoted=raw.strip_prefix('"')?.strip_suffix('"')?;
    let (base,tail)=if quoted=="$HOME"{return Some(home.to_path_buf());}
        else if let Some(tail)=quoted.strip_prefix("$HOME/"){(Some(home),tail)}
        else if quoted.starts_with('/'){(None,quoted)}else{return None;};
    let mut decoded=String::new();let mut chars=tail.chars();
    while let Some(c)=chars.next(){
        if c=='\\'{
            let next=chars.next()?;
            if !matches!(next,'\\'|'"'|'$'|'`'){return None;}
            decoded.push(next);
        }else if c=='"'||c.is_control(){return None;}else{decoded.push(c);}
    }
    let path=if let Some(base)=base{base.join(decoded)}else{PathBuf::from(decoded)};
    path.is_absolute().then_some(path)
}
fn selected_paths(mask:u8,home:&Path)->Vec<PathBuf>{
    use io::Read;
    let config=std::env::var_os("XDG_CONFIG_HOME").filter(|p|!p.is_empty()).map(PathBuf::from)
        .filter(|p|p.is_absolute()).unwrap_or_else(||home.join(".config")).join("user-dirs.dirs");
    let mut text=String::new();
    if fs::symlink_metadata(&config).is_ok_and(|m|m.is_file()&&m.len()<=MAX_USER_DIRS){
        if fs::File::open(&config).and_then(|file|file.take(MAX_USER_DIRS+1).read_to_string(&mut text)).is_err()||text.len() as u64>MAX_USER_DIRS{text.clear();}
    }
    melania_config::START_FILE_SCOPES.iter().filter(|(_,_,bit)|mask&bit!=0)
        .filter_map(|(_,kind,_)|{
            if let Some(path)=configured_dir(&text,kind,home){return Some(path);}
            let names:&[&str]=match *kind{
                "DOCUMENTS"=>&["Documenti","Documents"],"DOWNLOAD"=>&["Scaricati","Download","Downloads"],
                "DESKTOP"=>&["Scrivania","Desktop"],"PICTURES"=>&["Immagini","Pictures"],
                "MUSIC"=>&["Musica","Music"],"VIDEOS"=>&["Video","Videos"],_=>&[],
            };
            names.iter().map(|name|home.join(name)).find(|path|fs::symlink_metadata(path).is_ok_and(|meta|meta.is_dir()))
        }).collect()
}
fn scope_for(policy:Policy)->io::Result<Scope>{
    if !policy.active(){return Err(io::Error::other("Indice file disattivato"));}
    let home=std::env::var_os("HOME").map(PathBuf::from).ok_or_else(||io::Error::other("Cartella personale assente"))?;
    Scope::with_mounts(&home,&selected_paths(policy.mask,&home),&mount_snapshot()?)
}
#[derive(Clone,Debug)]
pub struct Hit{pub path:PathBuf,pub name:String,pub folder:bool}
struct Indexed{hit:Hit,normalized:String}
pub struct Index{entries:Vec<Indexed>,pub limited:bool,pub roots:usize}
struct Limits{entries:usize,dirs:usize,visited:usize,depth:usize,time:Duration}
impl Default for Limits{fn default()->Self{Self{entries:MAX_ENTRIES,dirs:MAX_DIRS,visited:MAX_VISITED,depth:MAX_DEPTH,time:MAX_SCAN_TIME}}}
fn interrupted()->io::Error{io::Error::new(io::ErrorKind::Interrupted,"Indice annullato")}
fn build_scope(scope:&Scope,limits:&Limits,mut cancel:impl FnMut()->bool)->io::Result<Index>{
    let start=Instant::now();let mut entries=Vec::new();let mut visited=0usize;let mut directories=0usize;let mut limited=false;
    let mut pending=scope.roots.iter().cloned().map(|root|(root,0usize)).collect::<Vec<_>>();
    'walk: while let Some((directory,depth))=pending.pop(){
        if cancel(){return Err(interrupted());}
        if depth>limits.depth{limited=true;continue;}
        if directories>=limits.dirs||start.elapsed()>limits.time{limited=true;break;}
        if !scope.verify(&directory).is_some_and(|m|m.is_dir()){continue;}
        directories+=1;
        let Ok(children)=fs::read_dir(&directory)else{continue;};
        for next in children{
            if cancel(){return Err(interrupted());}
            if entries.len()>=limits.entries||visited>=limits.visited||start.elapsed()>limits.time{limited=true;break 'walk;}
            visited+=1;
            let Ok(next)=next else{continue;};
            let path=next.path();
            let Some(meta)=scope.metadata(&path)else{continue;};
            let name=next.file_name().to_string_lossy().into_owned();
            let normalized=super::start_search::normalize(&name);
            if normalized.is_empty(){continue;}
            let folder=meta.is_dir();entries.push(Indexed{hit:Hit{path:path.clone(),name,folder},normalized});
            if folder&&depth<limits.depth{
                if pending.len().saturating_add(directories)<limits.dirs{pending.push((path,depth+1));}
                else{limited=true;}
            }else if folder{limited=true;}
        }
    }
    entries.sort_by(|a,b|a.normalized.cmp(&b.normalized).then_with(||a.hit.path.cmp(&b.hit.path)));
    Ok(Index{entries,limited,roots:scope.roots.len()})
}
pub fn build(policy:Policy,cancel:impl FnMut()->bool)->io::Result<Index>{
    build_scope(&scope_for(policy)?,&Limits::default(),cancel)
}
impl Index{
    pub fn len(&self)->usize{self.entries.len()}
    pub fn matches(&self,query:&str,mut cancel:impl FnMut()->bool)->io::Result<Vec<Hit>>{
        let term=super::start_search::normalize(query);
        if term.chars().count()<2{return Ok(Vec::new());}
        let mut results=Vec::new();
        for entry in &self.entries{
            if cancel(){return Err(interrupted());}
            if let Some(rank)=super::start_search::rank_normalized(&term,&entry.normalized,""){
                results.push((rank,entry));
            }
        }
        results.sort_unstable_by(|(a_rank,a),(b_rank,b)|a_rank.cmp(b_rank).then_with(||a.normalized.cmp(&b.normalized)).then_with(||a.hit.path.cmp(&b.hit.path)));
        Ok(results.into_iter().take(MAX_MATCHES).map(|(_,entry)|entry.hit.clone()).collect())
    }
}
pub enum OpenAction{Directory(PathBuf),File(PathBuf)}
pub fn validate_activation(policy:Policy,path:&Path)->io::Result<OpenAction>{
    let scope=scope_for(policy)?;
    let meta=scope.verify(path).ok_or_else(||io::Error::other("Il risultato non è più disponibile nelle cartelle autorizzate"))?;
    if meta.is_dir(){return Ok(OpenAction::Directory(path.to_path_buf()));}
    #[cfg(unix)]let executable=meta.mode()&0o111!=0;
    #[cfg(not(unix))]let executable=false;
    let extension=path.extension().and_then(|s|s.to_str()).unwrap_or("").to_ascii_lowercase();
    // Opening executable or launcher from a search result is intentionally
    // conservative: reveal its containing folder instead of running anything.
    if executable||matches!(extension.as_str(),"desktop"|"appimage"|"run"|"sh"|"exe"|"bat"|"command"){
        return Ok(OpenAction::Directory(path.parent().ok_or_else(||io::Error::other("Cartella non disponibile"))?.to_path_buf()));
    }
    Ok(OpenAction::File(path.to_path_buf()))
}
#[cfg(test)]
mod tests{
    use super::*;
    struct Temp(PathBuf);
    impl Temp{fn new()->Self{
        let root=std::env::temp_dir().join(format!("melania-file-index-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();Self(root)
    }}
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    #[test]fn scope_excludes_hidden_symlinks_mounts_and_other_home_folders(){
        let t=Temp::new();let docs=t.0.join("Documents");let other=t.0.join("Private");let hidden=docs.join(".hidden");let mount=docs.join("mounted");
        for p in [&docs,&other,&hidden,&mount]{fs::create_dir(p).unwrap();}
        fs::write(docs.join("Caffè relazione.txt"),"not indexed content").unwrap();
        fs::write(other.join("outside.txt"),"x").unwrap();fs::write(hidden.join("secret.txt"),"x").unwrap();fs::write(mount.join("remote.txt"),"x").unwrap();
        #[cfg(unix)]std::os::unix::fs::symlink(&other,docs.join("shortcut")).unwrap();
        let mounts=vec![Mount{point:PathBuf::from("/"),local:true},Mount{point:mount,local:false}];
        let scope=Scope::with_mounts(&t.0,&[docs.clone()],&mounts).unwrap();
        let index=build_scope(&scope,&Limits::default(),||false).unwrap();
        assert_eq!(index.matches("caffe",||false).unwrap()[0].name,"Caffè relazione.txt");
        for q in ["outside","secret","remote","shortcut","indexed content"]{assert!(index.matches(q,||false).unwrap().is_empty());}
        assert!(Scope::with_mounts(&t.0,&[t.0.clone()],&mounts).unwrap().roots.is_empty());
    }
    #[test]fn user_directory_preferences_are_not_executable(){
        let home=Path::new("/home/test");
        assert_eq!(configured_dir("XDG_DOCUMENTS_DIR=\"$HOME/La cartella\"", "DOCUMENTS",home),Some(home.join("La cartella")));
        assert_eq!(configured_dir("XDG_DOCUMENTS_DIR=\"$HOME\"", "DOCUMENTS",home),Some(home.to_path_buf()));
        assert!(configured_dir("XDG_DOCUMENTS_DIR=\"$(touch /tmp/not-run)\"", "DOCUMENTS",home).is_none());
    }
    #[test]fn bounded_cancel_and_mountinfo_parsing(){
        let t=Temp::new();let docs=t.0.join("Documents");fs::create_dir(&docs).unwrap();
        for i in 0..10{fs::write(docs.join(format!("document-{i}.txt")),"x").unwrap();}
        let mounts=parse_mounts(b"1 0 0:1 / / rw - ext4 /dev/test rw\n2 1 0:2 / /tmp/remote\\040files rw - nfs server:/test rw\n");
        assert_eq!(mounts.len(),2);assert!(!mounts[1].local);assert_eq!(mounts[1].point,PathBuf::from("/tmp/remote files"));
        let scope=Scope::with_mounts(&t.0,&[docs],&mounts).unwrap();
        let index=build_scope(&scope,&Limits{entries:3,..Limits::default()},||false).unwrap();
        assert_eq!(index.len(),3);assert!(index.limited);
        assert!(build_scope(&scope,&Limits::default(),||true).err().is_some_and(|e|e.kind()==io::ErrorKind::Interrupted));
        assert!(Scope::with_mounts(&t.0,&[],&[Mount{point:PathBuf::from("/"),local:false}]).is_err());
    }
}
