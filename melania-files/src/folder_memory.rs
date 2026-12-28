//! Per-directory view preferences, local to the current user's XDG state.
//! Bounded cache, no directory contents, no network indexing, no file mutation.
use gtk::glib;
use melania_config::FilesViewMode;
use melania_files_core::SortBy;
use std::{cell::{Cell,RefCell},collections::VecDeque,fs,io::{Read,Write},path::{Path,PathBuf},
    rc::Rc,sync::{atomic::{AtomicU64,Ordering},mpsc},time::Duration};

const MAX_FOLDERS:usize=128;
const MAX_PATH_BYTES:usize=2048;
const MAX_STATE_BYTES:u64=600_000;
const MAX_SCROLL:u32=20_000_000;
static NEXT_TEMP:AtomicU64=AtomicU64::new(0);

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct ViewState {
    pub mode:FilesViewMode,
    pub sort:SortBy,
    pub reverse:bool,
    pub scroll:u32,
}
impl ViewState{
    pub fn fallback(mode:FilesViewMode)->Self{Self{mode,sort:SortBy::Name,reverse:false,scroll:0}}
    pub fn from_scroll(mode:FilesViewMode,sort:SortBy,reverse:bool,scroll:f64)->Self{
        Self{mode,sort,reverse,scroll:if scroll.is_finite(){scroll.round().clamp(0.,MAX_SCROLL as f64) as u32}else{0}}
    }
    pub fn sort_index(self)->u32{match self.sort{SortBy::Name=>0,SortBy::Modified=>1,SortBy::Size=>2,SortBy::Type=>3}}
}

#[derive(Default)]
struct Cache(VecDeque<(PathBuf,ViewState)>);
impl Cache {
    fn get(&self,path:&Path)->Option<ViewState>{
        self.0.iter().find(|(p,_)|p==path).map(|(_,state)|*state)
    }
    fn put(&mut self,path:PathBuf,state:ViewState)->bool{
        if !path.is_absolute()||path_bytes(&path).len()>MAX_PATH_BYTES{return false;}
        if self.0.back().is_some_and(|(p,s)|p==&path&&s==&state){return false;}
        self.0.retain(|(p,_)|p!=&path);
        self.0.push_back((path,state));
        while self.0.len()>MAX_FOLDERS{self.0.pop_front();}
        true
    }
    fn remove(&mut self,path:&Path)->bool{
        let previous=self.0.len();self.0.retain(|(p,_)|p!=path);self.0.len()!=previous
    }
    fn encode(&self)->Vec<u8>{
        let mut out=String::from("MELANIA_FOLDER_VIEWS_V1\n");
        for (path,state) in &self.0{
            let hex=path_bytes(path).iter().map(|b|format!("{b:02x}")).collect::<String>();
            out.push_str(&format!("{hex}\t{}\t{}\t{}\t{}\n",state.mode.key(),state.sort_index(),state.reverse as u8,state.scroll));
        }
        out.into_bytes()
    }
    fn decode(bytes:&[u8])->Self{
        if bytes.len() as u64>MAX_STATE_BYTES{return Self::default();}
        let Ok(text)=std::str::from_utf8(bytes) else{return Self::default();};
        let mut lines=text.lines();
        if lines.next()!=Some("MELANIA_FOLDER_VIEWS_V1"){return Self::default();}
        let mut cache=Self::default();
        for line in lines.take(MAX_FOLDERS*2){
            let mut fields=line.split('\t');
            let (Some(path),Some(mode),Some(sort),Some(reverse),Some(scroll))=(fields.next(),fields.next(),fields.next(),fields.next(),fields.next())else{continue;};
            if fields.next().is_some()||path.len()>MAX_PATH_BYTES*2||path.len()%2!=0{continue;}
            let Some(bytes)=path.as_bytes().chunks_exact(2).map(|pair|
                std::str::from_utf8(pair).ok().and_then(|part|u8::from_str_radix(part,16).ok()))
                .collect::<Option<Vec<_>>>() else{continue;};
            if bytes.contains(&0){continue;}
            let Some(path)=decode_path(bytes)else{continue;};
            let Some(mode)=FilesViewMode::from_key(mode)else{continue;};
            let Ok(sort)=sort.parse::<u32>()else{continue;};
            let reverse=match reverse{"0"=>false,"1"=>true,_=>continue};
            let Ok(scroll)=scroll.parse::<u32>()else{continue;};
            if sort>3||scroll>MAX_SCROLL{continue;}
            cache.put(path,ViewState{mode,sort:SortBy::from_index(sort),reverse,scroll});
        }
        cache
    }
}
#[cfg(unix)]
fn path_bytes(path:&Path)->&[u8]{
    use std::os::unix::ffi::OsStrExt;path.as_os_str().as_bytes()
}
#[cfg(not(unix))]
fn path_bytes(path:&Path)->&[u8]{path.to_str().unwrap_or("").as_bytes()}
#[cfg(unix)]
fn decode_path(bytes:Vec<u8>)->Option<PathBuf>{
    use std::os::unix::ffi::OsStringExt;Some(PathBuf::from(std::ffi::OsString::from_vec(bytes)))
}
#[cfg(not(unix))]
fn decode_path(bytes:Vec<u8>)->Option<PathBuf>{String::from_utf8(bytes).ok().map(PathBuf::from)}

fn state_path()->Option<PathBuf>{
    let base=std::env::var_os("XDG_STATE_HOME").filter(|p|!p.is_empty()).map(PathBuf::from)
        .or_else(||std::env::var_os("HOME").map(|h|PathBuf::from(h).join(".local/state")))?;
    base.is_absolute().then(||base.join("melania/files-folder-views.v1"))
}
fn load(path:&Path)->Cache{
    let meta=match fs::symlink_metadata(path){Ok(meta)=>meta,Err(_)=>return Cache::default()};
    if !meta.file_type().is_file()||meta.len()>MAX_STATE_BYTES{return Cache::default();}
    let mut bytes=Vec::new();
    if fs::File::open(path).and_then(|file|file.take(MAX_STATE_BYTES+1).read_to_end(&mut bytes)).is_err(){
        return Cache::default();
    }
    Cache::decode(&bytes)
}
fn atomic_write(path:&Path,bytes:&[u8])->std::io::Result<()>{
    let parent=path.parent().ok_or_else(||std::io::Error::other("Percorso di stato non valido"))?;
    fs::create_dir_all(parent)?;
    let temp=parent.join(format!(".files-folder-views-{}-{}.tmp",std::process::id(),NEXT_TEMP.fetch_add(1,Ordering::Relaxed)));
    let mut options=fs::OpenOptions::new();options.create_new(true).write(true);
    #[cfg(unix)] {use std::os::unix::fs::OpenOptionsExt; options.mode(0o600);}
    let result=(||{let mut file=options.open(&temp)?;file.write_all(bytes)?;file.sync_all()?;fs::rename(&temp,path)})();
    if result.is_err(){let _=fs::remove_file(&temp);}
    result
}
enum Message{Save(Vec<u8>),Flush(Vec<u8>,mpsc::SyncSender<()>)}
pub struct Store{
    cache:RefCell<Cache>,enabled:Cell<bool>,pending:Cell<bool>,
    writer:Option<mpsc::SyncSender<Message>>,
}
thread_local!{static SERVICE:RefCell<Option<Rc<Store>>>=const{RefCell::new(None)};}
impl Store {
    fn new(enabled:bool)->Self{
        let path=state_path();
        let cache=path.as_deref().map(load).unwrap_or_default();
        let writer=path.map(|path|{
            let (tx,rx)=mpsc::sync_channel::<Message>(4);
            std::thread::spawn(move ||while let Ok(message)=rx.recv(){
                let (snapshot,ack)=match message{Message::Save(s)=>(s,None),Message::Flush(s,ack)=>(s,Some(ack))};
                // Paths are deliberately never logged.
                if atomic_write(&path,&snapshot).is_err(){eprintln!("Melania Files: salvataggio memoria cartelle non riuscito.");}
                if let Some(ack)=ack{let _=ack.send(());}
            });
            tx
        });
        Self{cache:RefCell::new(cache),enabled:Cell::new(enabled),pending:Cell::new(false),writer}
    }
    pub fn shared()->Rc<Self>{
        SERVICE.with(|slot|slot.borrow_mut().get_or_insert_with(||Rc::new(Self::new(
            melania_config::load().unwrap_or_default().files_remember_folders))).clone())
    }
    pub fn enabled(&self)->bool{self.enabled.get()}
    pub fn enable(&self,value:bool){self.enabled.set(value);}
    pub fn get(&self,path:&Path)->Option<ViewState>{
        if self.enabled(){self.cache.borrow().get(path)}else{None}
    }
    pub fn remember(self:&Rc<Self>,path:&Path,state:ViewState){
        if self.enabled()&&self.cache.borrow_mut().put(path.to_path_buf(),state){self.schedule();}
    }
    pub fn forget(self:&Rc<Self>,path:&Path){
        if self.cache.borrow_mut().remove(path){self.schedule();}
    }
    fn schedule(self:&Rc<Self>){
        if self.writer.is_none()||self.pending.replace(true){return;}
        let store=self.clone();
        glib::timeout_add_local_once(Duration::from_millis(300),move ||{
            store.pending.set(false);
            if let Some(writer)=&store.writer{
                if matches!(writer.try_send(Message::Save(store.cache.borrow().encode())),
                    Err(mpsc::TrySendError::Full(_))){store.schedule();}
            }
        });
    }
    /// Last bounded flush on normal application shutdown; no unbounded wait on
    /// a failed or remote state volume. The worker serializes all snapshots.
    pub fn flush(){
        SERVICE.with(|slot|{
            let Some(store)=slot.borrow().clone()else{return;};
            let Some(writer)=&store.writer else{return;};
            let (tx,rx)=mpsc::sync_channel(1);
            let mut message=Message::Flush(store.cache.borrow().encode(),tx);
            for _ in 0..10{
                match writer.try_send(message){
                    Ok(())=>{let _=rx.recv_timeout(Duration::from_secs(1));return;}
                    Err(mpsc::TrySendError::Full(returned))=>{message=returned;std::thread::sleep(Duration::from_millis(20));}
                    Err(mpsc::TrySendError::Disconnected(_))=>return,
                }
            }
        });
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn bounded_round_trip_invalid_and_lru(){
        let mut cache=Cache::default();
        let state=ViewState::from_scroll(FilesViewMode::LargeIcons,SortBy::Size,true,327.5);
        let path=PathBuf::from("/tmp/tricky\tline\n");
        assert!(cache.put(path.clone(),state));
        assert_eq!(Cache::decode(&cache.encode()).get(&path),Some(state));
        let bad=b"MELANIA_FOLDER_VIEWS_V1\n2f746d70\tunknown\t0\t0\t0\n";
        assert!(Cache::decode(bad).0.is_empty());
        for n in 0..MAX_FOLDERS{cache.put(PathBuf::from(format!("/tmp/folder{n}")),state);}
        assert_eq!(cache.0.len(),MAX_FOLDERS);
        assert!(cache.get(&path).is_none());
        assert_eq!(ViewState::from_scroll(FilesViewMode::Details,SortBy::Name,false,f64::NAN).scroll,0);
    }
    #[test] fn private_atomic_state_roundtrip(){
        let root=std::env::temp_dir().join(format!("melania-folder-state-test-{}",std::process::id()));
        let target=root.join("views");
        let mut cache=Cache::default();
        let state=ViewState::from_scroll(FilesViewMode::MediumIcons,SortBy::Modified,true,108.);
        cache.put(PathBuf::from("/tmp/music"),state);
        atomic_write(&target,&cache.encode()).unwrap();
        assert_eq!(load(&target).get(Path::new("/tmp/music")),Some(state));
        #[cfg(unix)]{
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode()&0o777,0o600);
        }
        fs::remove_dir_all(root).unwrap();
    }
}
