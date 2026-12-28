//! Private, bounded history of files explicitly opened from Melania Files.
//! No filesystem scans, file contents, remote URIs or hidden folders.
use std::{collections::VecDeque,fs,io::{self,Read,Write},path::{Path,PathBuf},
    sync::atomic::{AtomicU64,Ordering},time::{SystemTime,UNIX_EPOCH}};
use super::{hex_encode,hex_decode,path_bytes,path_from_bytes};
pub const MAX_RECENT:usize=160;
const MAX_PATH:usize=2048;
const MAX_BYTES:u64=700_000;
static NEXT:AtomicU64=AtomicU64::new(0);
#[derive(Clone,Debug,Eq,PartialEq)]
pub struct RecentFile{pub path:PathBuf,pub opened:u64}
#[derive(Clone,Debug,Default)]
pub struct History(VecDeque<RecentFile>);
fn allowed(path:&Path)->bool{
    path.is_absolute()&&path_bytes(path).is_some_and(|bytes|bytes.len()<=MAX_PATH&&!bytes.contains(&0))&&
        path.components().all(|component|match component{
            std::path::Component::RootDir=>true,
            std::path::Component::Normal(name)=>!name.to_string_lossy().starts_with('.'),
            _=>false,
        })
}
fn regular(path:&Path)->bool{fs::symlink_metadata(path).is_ok_and(|meta|meta.is_file()&&!meta.file_type().is_symlink())}
impl History{
    pub fn entries(&self)->&VecDeque<RecentFile>{&self.0}
    /// Called only after a launch succeeds or a ZIP index is actually opened.
    pub fn record(&mut self,path:PathBuf)->bool{
        if !allowed(&path)||!regular(&path){return false;}
        self.put(RecentFile{path,opened:SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()});
        true
    }
    fn put(&mut self,entry:RecentFile){
        self.0.retain(|item|item.path!=entry.path);self.0.push_front(entry);
        while self.0.len()>MAX_RECENT{self.0.pop_back();}
    }
    pub fn forget(&mut self,path:&Path)->bool{
        let len=self.0.len();self.0.retain(|item|item.path!=path);self.0.len()!=len
    }
    pub fn clear(&mut self){self.0.clear();}
    /// The bounded list is revalidated only when explicitly displaying Recents.
    /// Missing or moved entries are discarded. No recursive probing.
    pub fn prune(&mut self){self.0.retain(|item|allowed(&item.path)&&regular(&item.path));}
    fn encode(&self)->Vec<u8>{
        let mut result=String::from("MELANIA_RECENT_FILES_V1\n");
        for item in &self.0{
            if let Some(bytes)=path_bytes(&item.path){result.push_str(&format!("{}\t{}\n",item.opened,hex_encode(&bytes)));}
        }
        result.into_bytes()
    }
    fn decode(bytes:&[u8])->Self{
        if bytes.len() as u64>MAX_BYTES{return Self::default();}
        let Ok(text)=std::str::from_utf8(bytes)else{return Self::default();};
        let mut lines=text.lines();
        if lines.next()!=Some("MELANIA_RECENT_FILES_V1"){return Self::default();}
        let mut history=Self::default();
        for line in lines.take(MAX_RECENT*2){
            let Some((epoch,encoded))=line.split_once('\t')else{continue;};
            let Ok(opened)=epoch.parse::<u64>()else{continue;};
            if encoded.len()>MAX_PATH*2{continue;}
            let Some(path)=hex_decode(encoded).and_then(path_from_bytes)else{continue;};
            if !allowed(&path)||history.0.iter().any(|entry|entry.path==path){continue;}
            history.0.push_back(RecentFile{path,opened});
            if history.0.len()>=MAX_RECENT{break;}
        }
        history
    }
    pub fn load(path:&Path)->Self{
        if !fs::symlink_metadata(path).is_ok_and(|meta|meta.is_file()&&meta.len()<=MAX_BYTES){return Self::default();}
        let mut data=Vec::new();
        if fs::File::open(path).and_then(|file|file.take(MAX_BYTES+1).read_to_end(&mut data)).is_err(){return Self::default();}
        Self::decode(&data)
    }
    pub fn save(&self,path:&Path)->io::Result<()>{
        let parent=path.parent().ok_or_else(||io::Error::other("Percorso di stato non valido"))?;
        fs::create_dir_all(parent)?;
        let temp=parent.join(format!(".recent-files-{}-{}.tmp",std::process::id(),NEXT.fetch_add(1,Ordering::Relaxed)));
        let mut options=fs::OpenOptions::new();options.create_new(true).write(true);
        #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}
        let mut file=options.open(&temp)?;
        let result=(||{file.write_all(&self.encode())?;file.sync_all()?;fs::rename(&temp,path)})();
        if result.is_err(){let _=fs::remove_file(&temp);}
        result
    }
}
pub fn state_path()->Option<PathBuf>{
    let base=std::env::var_os("XDG_STATE_HOME").filter(|p|!p.is_empty()).map(PathBuf::from)
        .or_else(||std::env::var_os("HOME").map(|h|PathBuf::from(h).join(".local/state")))?;
    base.is_absolute().then(||base.join("melania/recent-files.v1"))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn recent_files_private_and_only_explicit_regular_files(){
        let root=std::env::temp_dir().join(format!("melania-recent-test-{}",std::process::id()));fs::create_dir(&root).unwrap();
        let a=root.join("a.txt");let b=root.join("b.pdf");let hidden=root.join(".hidden");
        for path in [&a,&b,&hidden]{fs::write(path,"fixture").unwrap();}
        let mut history=History::default();
        assert!(history.record(a.clone()));assert!(history.record(b.clone()));assert!(history.record(a.clone()));
        assert!(!history.record(hidden));assert!(!history.record(root.clone()));
        assert_eq!(history.entries().iter().map(|entry|entry.path.clone()).collect::<Vec<_>>(),vec![a.clone(),b]);
        let target=root.join("history");history.save(&target).unwrap();
        #[cfg(unix)]{
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(fs::metadata(&target).unwrap().permissions().mode()&0o777,0o600);
        }
        let mut read=History::load(&target);assert_eq!(history.entries(),read.entries());
        fs::remove_file(a).unwrap();read.prune();assert_eq!(read.entries().len(),1);
        read.clear();assert!(read.entries().is_empty());fs::remove_dir_all(root).unwrap();
    }
}
