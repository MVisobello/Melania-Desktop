//! Bounded, process-local undo/redo for verified COPY and same-filesystem
//! MOVE (including rename). No disk history, no permanent deletion, never
//! undo a changed/replaced tree, and never overwrite a restored name.
use crate::{conflicts::{self,Choice,VerifiedPair},source_identity,SourceIdentity};
use sha2::{Digest,Sha256};
use std::{collections::VecDeque,fs,io::{self,Read},path::{Path,PathBuf},
    sync::atomic::{AtomicBool,Ordering}};
const MAX_BATCHES:usize=16;
const MAX_NODES:usize=2048;
const MAX_HASH_BYTES:u64=256*1024*1024;
const MAX_DEPTH:usize=48;
const MAX_PATH:usize=4096;

fn invalid(message:&str)->io::Error{io::Error::other(message)}
fn absent(path:&Path)->io::Result<()>{
    match fs::symlink_metadata(path){Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(()),Ok(_)=>Err(invalid("Il percorso è già occupato; nessun file è stato sostituito")),Err(e)=>Err(e)}
}
fn canonical_leaf(path:&Path)->io::Result<PathBuf>{
    let name=path.file_name().ok_or_else(||invalid("Percorso senza nome"))?;
    Ok(path.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or_else(||Path::new(".")).canonicalize()?.join(name))
}
fn check_cancel(stop:&AtomicBool)->io::Result<()>{
    if stop.load(Ordering::Acquire){Err(io::Error::new(io::ErrorKind::Interrupted,"Operazione annullata"))}else{Ok(())}
}
#[derive(Clone,Debug,Eq,PartialEq)]
struct ParentStamp{
    #[cfg(unix)]dev:u64,#[cfg(unix)]ino:u64,
    #[cfg(not(unix))]path:PathBuf,
}
fn parent_stamp(path:&Path)->io::Result<ParentStamp>{
    let parent=path.parent().ok_or_else(||invalid("Cartella superiore assente"))?;
    let meta=fs::symlink_metadata(parent)?;
    if !meta.is_dir()||meta.file_type().is_symlink(){return Err(invalid("Cartella superiore non valida"));}
    #[cfg(unix)]{use std::os::unix::fs::MetadataExt;Ok(ParentStamp{dev:meta.dev(),ino:meta.ino()})}
    #[cfg(not(unix))]{Ok(ParentStamp{path:parent.to_path_buf()})}
}
#[derive(Clone,Debug,Eq,PartialEq)]
enum Payload{Directory,File([u8;32]),Symlink(PathBuf)}
#[derive(Clone,Debug,Eq,PartialEq)]
struct Node{
    relative:PathBuf,identity:SourceIdentity,mode:u32,
    #[cfg(unix)]changed:(i64,i64),
    payload:Payload,
}
#[derive(Clone,Debug,Eq,PartialEq)]
struct Version(Vec<Node>);
#[derive(Default)]
struct Budget{nodes:usize,bytes:u64}
fn mode(meta:&fs::Metadata)->u32{
    #[cfg(unix)]{use std::os::unix::fs::MetadataExt;meta.mode()}
    #[cfg(not(unix))]{meta.permissions().readonly() as u32}
}
fn metadata_identity_matches(a:&fs::Metadata,b:&fs::Metadata)->bool{
    #[cfg(unix)]{use std::os::unix::fs::MetadataExt;
        a.dev()==b.dev()&&a.ino()==b.ino()&&a.len()==b.len()&&a.mtime()==b.mtime()&&
        a.mtime_nsec()==b.mtime_nsec()&&a.ctime()==b.ctime()&&a.ctime_nsec()==b.ctime_nsec()&&a.mode()==b.mode()}
    #[cfg(not(unix))]{a.len()==b.len()&&a.modified().ok()==b.modified().ok()&&a.is_file()==b.is_file()&&mode(a)==mode(b)}
}
fn scan(root:&Path,path:&Path,depth:usize,budget:&mut Budget,stop:&AtomicBool,out:&mut Vec<Node>)->io::Result<()>{
    check_cancel(stop)?;
    budget.nodes=budget.nodes.checked_add(1).ok_or_else(||invalid("Limite cronologia"))?;
    if budget.nodes>MAX_NODES||depth>MAX_DEPTH||path.as_os_str().len()>MAX_PATH{
        return Err(invalid("Operazione troppo grande per la cronologia sicura"));
    }
    let before=fs::symlink_metadata(path)?;
    let relative=path.strip_prefix(root).map_err(|_|invalid("Percorso fuori dall'elemento"))?.to_path_buf();
    let identity=source_identity(path)?;
    // No target of a symlink is ever opened.
    let payload=if before.file_type().is_symlink(){Payload::Symlink(fs::read_link(path)?)}
        else if before.is_dir(){
            if path.canonicalize()?!=path{return Err(invalid("Cartella modificata durante la verifica"));}
            let mut children=Vec::new();
            for entry in fs::read_dir(path)?{
                check_cancel(stop)?;
                if children.len()>=MAX_NODES.saturating_sub(budget.nodes){return Err(invalid("Troppi elementi per la cronologia"));}
                children.push(entry?.path());
            }
            children.sort();
            for child in children{scan(root,&child,depth+1,budget,stop,out)?;}
            Payload::Directory
        }else if before.is_file(){
            if before.len()>MAX_HASH_BYTES.saturating_sub(budget.bytes){return Err(invalid("Operazione troppo grande per la cronologia sicura"));}
            let mut options=fs::OpenOptions::new();options.read(true);
            #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK);}
            let mut file=options.open(path)?;
            if !metadata_identity_matches(&before,&file.metadata()?){return Err(invalid("Elemento cambiato durante la verifica"));}
            let mut sha=Sha256::new();let mut buffer=[0u8;64*1024];let mut bytes=0u64;
            loop{
                check_cancel(stop)?;let n=file.read(&mut buffer)?;if n==0{break;}
                bytes=bytes.checked_add(n as u64).ok_or_else(||invalid("Dimensioni non valide"))?;
                budget.bytes=budget.bytes.checked_add(n as u64).ok_or_else(||invalid("Dimensioni non valide"))?;
                if budget.bytes>MAX_HASH_BYTES||bytes>before.len(){return Err(invalid("Elemento cambiato o troppo grande"));}
                sha.update(&buffer[..n]);
            }
            if bytes!=before.len()||!metadata_identity_matches(&before,&file.metadata()?){return Err(invalid("Elemento cambiato durante la verifica"));}
            Payload::File(sha.finalize().into())
        }else{return Err(invalid("Tipo non supportato dalla cronologia sicura"));};
    if !metadata_identity_matches(&before,&fs::symlink_metadata(path)?)||source_identity(path)?!=identity{
        return Err(invalid("Elemento cambiato durante la verifica"));
    }
    #[cfg(unix)]use std::os::unix::fs::MetadataExt;
    out.push(Node{relative,identity,mode:mode(&before),#[cfg(unix)]changed:(before.ctime(),before.ctime_nsec()),payload});
    Ok(())
}
fn capture(path:&Path,budget:&mut Budget,stop:&AtomicBool)->io::Result<Version>{
    let mut nodes=Vec::new();scan(path,path,0,budget,stop,&mut nodes)?;
    nodes.sort_by(|a,b|a.relative.cmp(&b.relative));Ok(Version(nodes))
}
fn verify(path:&Path,expected:&Version,budget:&mut Budget,stop:&AtomicBool)->io::Result<()>{
    if capture(path,budget,stop)?!=*expected{return Err(invalid("L'elemento è stato modificato o sostituito: operazione rifiutata"));}
    Ok(())
}
impl Version{
    fn same_content(&self,other:&Self)->bool{
        self.0.len()==other.0.len()&&self.0.iter().zip(&other.0).all(|(a,b)|a.relative==b.relative&&a.payload==b.payload&&a.mode==b.mode)
    }
    // A rename changes ctime of the root. Device/inode, mode and the
    // complete content must still refer to the object we just verified.
    fn same_moved_object(&self,other:&Self)->bool{
        self.same_content(other)&&self.0.iter().zip(&other.0).all(|(a,b)|a.identity==b.identity)
    }
}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Kind{Copy,Move}
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Direction{Undo,Redo}
#[derive(Clone,Debug)]
struct Receipt{
    source:PathBuf,target:PathBuf,source_parent:ParentStamp,target_parent:ParentStamp,
    source_version:Option<Version>,target_version:Option<Version>,
}
#[derive(Clone,Debug)]
struct Batch{kind:Kind,entries:Vec<Receipt>}
#[derive(Default)]
pub struct History{undo:VecDeque<Batch>,redo:VecDeque<Batch>}
#[derive(Clone,Copy,Debug,Default)]
pub struct State{pub undo:bool,pub redo:bool}
#[derive(Debug)]
pub struct Report{pub completed:usize,pub remaining:usize,pub message:Option<String>,pub kind:Option<Kind>}
fn push(stack:&mut VecDeque<Batch>,batch:Batch){
    if batch.entries.is_empty(){return;}
    stack.push_back(batch);while stack.len()>MAX_BATCHES{stack.pop_front();}
}
fn parents(receipt:&Receipt)->io::Result<()>{
    if parent_stamp(&receipt.source)?!=receipt.source_parent||parent_stamp(&receipt.target)?!=receipt.target_parent{
        return Err(invalid("Una cartella superiore è stata sostituita"));
    }Ok(())
}
impl History{
    pub fn state(&self)->State{State{undo:!self.undo.is_empty(),redo:!self.redo.is_empty()}}
    pub fn invalidate_redo(&mut self){self.redo.clear();}
    pub fn barrier(&mut self){self.undo.clear();self.redo.clear();}
    /// A successful copy is recorded only if every explicitly created output
    /// matches the source content. A move requires the source path be absent.
    /// No history entry is written unless the entire batch can be verified.
    pub fn record_verified(&mut self,kind:Kind,pairs:Vec<VerifiedPair>,stop:&AtomicBool)->io::Result<usize>{
        self.invalidate_redo();
        if pairs.is_empty(){return Ok(0);}
        let mut budget=Budget::default();let mut entries=Vec::new();let mut seen=std::collections::HashSet::new();
        for pair in pairs{
            check_cancel(stop)?;
            let source=canonical_leaf(&pair.source)?;let target=canonical_leaf(&pair.target)?;
            if source==target||!seen.insert(target.clone()){return Err(invalid("Percorsi di cronologia non validi"));}
            if source_identity(&target)?!=pair.target_version{return Err(invalid("La destinazione è cambiata dopo il trasferimento"));}
            let target_version=capture(&target,&mut budget,stop)?;
            if source_identity(&target)?!=pair.target_version{return Err(invalid("La destinazione è cambiata durante la verifica"));}
            let source_version=if kind==Kind::Copy{
                if source_identity(&source)?!=pair.source_version{return Err(invalid("L'origine è cambiata dopo il trasferimento"));}
                let version=capture(&source,&mut budget,stop)?;
                if !version.same_content(&target_version)||source_identity(&source)?!=pair.source_version{return Err(invalid("La copia e l'origine non coincidono più"));}
                Some(version)
            }else{
                absent(&source)?;
                if pair.source_version!=pair.target_version{return Err(invalid("L'elemento spostato non corrisponde all'identità iniziale"));}
                None
            };
            entries.push(Receipt{source_parent:parent_stamp(&source)?,target_parent:parent_stamp(&target)?,
                source,target,source_version,target_version:Some(target_version)});
        }
        let count=entries.len();push(&mut self.undo,Batch{kind,entries});Ok(count)
    }
    #[cfg(test)]
    fn record(&mut self,kind:Kind,pairs:Vec<(PathBuf,PathBuf)>,stop:&AtomicBool)->io::Result<usize>{
        let mut verified=Vec::new();
        for (source,target) in pairs{
            let target_version=source_identity(&target)?;
            let source_version=if kind==Kind::Copy{source_identity(&source)?}else{target_version.clone()};
            verified.push(VerifiedPair{source,target,source_version,target_version});
        }
        self.record_verified(kind,verified,stop)
    }
    pub fn apply(&mut self,direction:Direction,stop:&AtomicBool,mut trash:impl FnMut(&Path)->io::Result<()>)->Report{
        let stack=if direction==Direction::Undo{&mut self.undo}else{&mut self.redo};
        let Some(batch)=stack.back()else{return Report{completed:0,remaining:0,message:Some("Nessuna operazione disponibile".into()),kind:None};};
        let kind=batch.kind;let total=batch.entries.len();
        // Preflight every receipt before any change, including both parent
        // directory identities, full content and inode/metadata stamps.
        let mut budget=Budget::default();
        for receipt in &batch.entries{
            if let Err(error)=preflight(receipt,kind,direction,&mut budget,stop){
                return Report{completed:0,remaining:total,message:Some(error.to_string()),kind:Some(kind)};
            }
        }
        let mut batch=stack.pop_back().expect("checked non-empty history");
        let mut opposite=Vec::new();let mut completed=0;let mut message=None;
        while !batch.entries.is_empty(){
            let mut receipt=batch.entries.remove(0);
            let mut budget=Budget::default();
            let result=preflight(&receipt,kind,direction,&mut budget,stop)
                .and_then(|_|apply_one(&mut receipt,kind,direction,stop,&mut trash));
            match result{
                Ok(verified)=>{
                    completed+=1;
                    if verified{opposite.push(receipt);}else{message=Some("Operazione completata, ma non registrabile per la verifica successiva".into());}
                },
                Err(error)=>{batch.entries.insert(0,receipt);message=Some(error.to_string());break;}
            }
        }
        let remaining=batch.entries.len();push(stack,batch);
        let target=if direction==Direction::Undo{&mut self.redo}else{&mut self.undo};
        push(target,Batch{kind,entries:opposite});
        Report{completed,remaining,message,kind:Some(kind)}
    }
}
fn preflight(receipt:&Receipt,kind:Kind,direction:Direction,budget:&mut Budget,stop:&AtomicBool)->io::Result<()>{
    check_cancel(stop)?;parents(receipt)?;
    match (kind,direction){
        (Kind::Copy,Direction::Undo)=>{
            // Refuse to trash the only known copy or a copy edited later.
            verify(&receipt.source,receipt.source_version.as_ref().ok_or_else(||invalid("Versione origine mancante"))?,budget,stop)?;
            verify(&receipt.target,receipt.target_version.as_ref().ok_or_else(||invalid("Versione copia mancante"))?,budget,stop)
        },
        (Kind::Move,Direction::Undo)=>{
            absent(&receipt.source)?;
            verify(&receipt.target,receipt.target_version.as_ref().ok_or_else(||invalid("Versione spostata mancante"))?,budget,stop)
        },
        (_,Direction::Redo)=>{
            absent(&receipt.target)?;
            verify(&receipt.source,receipt.source_version.as_ref().ok_or_else(||invalid("Versione origine mancante"))?,budget,stop)
        },
    }
}
fn apply_one(receipt:&mut Receipt,kind:Kind,direction:Direction,stop:&AtomicBool,trash:&mut impl FnMut(&Path)->io::Result<()>)->io::Result<bool>{
    check_cancel(stop)?;parents(receipt)?;
    match (kind,direction){
        (Kind::Copy,Direction::Undo)=>{
            // The desktop backend is recoverable trash; there is no
            // remove_file/remove_dir_all fallback for an undo operation.
            trash(&receipt.target)?;
            receipt.target_version=None;Ok(true)
        }
        (Kind::Move,Direction::Undo)=>{
            let previous=receipt.target_version.take().ok_or_else(||invalid("Versione mancante"))?;
            if let Err(e)=conflicts::rename_noreplace(&receipt.target,&receipt.source){receipt.target_version=Some(previous);return Err(e);}
            // Data is preserved even if the post-rename scan fails. Do not
            // register a redo unless the moved object is exactly as expected.
            match capture(&receipt.source,&mut Budget::default(),stop){
                Ok(current) if previous.same_moved_object(&current)=>{receipt.source_version=Some(current);Ok(true)},
                _=>Ok(false),
            }
        }
        (Kind::Move,Direction::Redo)=>{
            let previous=receipt.source_version.take().ok_or_else(||invalid("Versione mancante"))?;
            if let Err(e)=conflicts::rename_noreplace(&receipt.source,&receipt.target){receipt.source_version=Some(previous);return Err(e);}
            match capture(&receipt.target,&mut Budget::default(),stop){
                Ok(current) if previous.same_moved_object(&current)=>{receipt.target_version=Some(current);Ok(true)},
                _=>Ok(false),
            }
        }
        (Kind::Copy,Direction::Redo)=>{
            let directory=receipt.target.parent().ok_or_else(||invalid("Cartella di destinazione non valida"))?;
            let reviewed=conflicts::review(&[receipt.source.clone()],directory,false)?;
            let desired=receipt.target.file_name().ok_or_else(||invalid("Nome destinazione mancante"))?;
            let choice=if desired==receipt.source.file_name().unwrap_or_default(){Choice::Normal}
                else{Choice::Rename(desired.to_str().ok_or_else(||invalid("Nome alternativo non UTF-8"))?.to_owned())};
            let plan=reviewed.resolve(&[choice])?;
            let result=plan.execute(stop,|_|{});
            if result.completed.len()!=1||result.completed[0].1!=receipt.target{
                return Err(invalid(result.error.as_deref().unwrap_or("Copia non ripristinata")));
            }
            match capture(&receipt.target,&mut Budget::default(),stop){
                Ok(version) if receipt.source_version.as_ref().is_some_and(|source|source.same_content(&version))=>{
                    receipt.target_version=Some(version);Ok(true)
                },_=>Ok(false),
            }
        }
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    struct Temp(PathBuf);
    impl Temp{fn new()->Self{
        let root=std::env::temp_dir().join(format!("melania-file-history-{}-{}",std::process::id(),std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos()));
        fs::create_dir(&root).unwrap();Self(root)
    }}
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    #[test]fn copy_undo_to_recoverable_trash_and_redo_exact(){
        let t=Temp::new();let source=t.0.join("original.txt");let target=t.0.join("copy.txt");let trash=t.0.join("trash.txt");
        fs::write(&source,b"contents").unwrap();fs::copy(&source,&target).unwrap();
        let stop=AtomicBool::new(false);let mut history=History::default();
        assert_eq!(history.record(Kind::Copy,vec![(source.clone(),target.clone())],&stop).unwrap(),1);
        assert_eq!(history.apply(Direction::Undo,&stop,|path|fs::rename(path,&trash)).completed,1);
        assert!(!target.exists());assert_eq!(fs::read(&trash).unwrap(),b"contents");
        assert_eq!(history.apply(Direction::Redo,&stop,|_|panic!("redo never trashes")).completed,1);
        assert_eq!(fs::read(&target).unwrap(),b"contents");assert_eq!(fs::read(&source).unwrap(),b"contents");
    }
    #[test]fn move_undo_redo_and_occupied_origin_refusal(){
        let t=Temp::new();let source=t.0.join("old.txt");let target=t.0.join("new.txt");fs::write(&target,b"move").unwrap();
        let stop=AtomicBool::new(false);let mut history=History::default();
        history.record(Kind::Move,vec![(source.clone(),target.clone())],&stop).unwrap();
        fs::write(&source,b"new unrelated file").unwrap();
        assert_eq!(history.apply(Direction::Undo,&stop,|_|panic!("move never trashes")).completed,0);
        assert_eq!(fs::read(&source).unwrap(),b"new unrelated file");assert_eq!(fs::read(&target).unwrap(),b"move");
        fs::remove_file(&source).unwrap();
        assert_eq!(history.apply(Direction::Undo,&stop,|_|panic!("move never trashes")).completed,1);
        assert!(source.exists()&&!target.exists());assert!(history.state().redo);
        assert_eq!(history.apply(Direction::Redo,&stop,|_|panic!("move never trashes")).completed,1);
        assert!(!source.exists()&&target.exists());
    }
    #[test]fn nested_edit_refuses_entire_batch_before_trash(){
        let t=Temp::new();let source=t.0.join("source");let target=t.0.join("target");
        for p in [&source,&target]{fs::create_dir(p).unwrap();fs::write(p.join("nested.txt"),b"before").unwrap();}
        let stop=AtomicBool::new(false);let mut history=History::default();
        history.record(Kind::Copy,vec![(source.clone(),target.clone())],&stop).unwrap();
        fs::write(target.join("nested.txt"),b"edited").unwrap();
        assert_eq!(history.apply(Direction::Undo,&stop,|_|panic!("modified copy must never be trashed")).completed,0);
        assert_eq!(fs::read(target.join("nested.txt")).unwrap(),b"edited");
    }
}
