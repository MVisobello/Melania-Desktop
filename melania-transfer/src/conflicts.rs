//! Review all local destination conflicts before mutation. No overwrite or
//! replacement is offered. Each completed output is published atomically from
//! a private stage (COPY) or by same-filesystem no-replace rename (MOVE).
use crate::{background,source_identity,SourceIdentity};
use std::{collections::HashSet,ffi::OsString,fs,io,path::{Path,PathBuf},
    sync::atomic::{AtomicBool,AtomicU64,Ordering},time::{Duration,SystemTime,UNIX_EPOCH}};
const MAX_ITEMS:usize=256;
const MAX_NAME:usize=255;
const MAX_SUFFIX:u32=10_000;
static NEXT_STAGE:AtomicU64=AtomicU64::new(0);

fn invalid(message:&str)->io::Error{io::Error::new(io::ErrorKind::InvalidInput,message)}
fn conflict(message:&str)->io::Error{io::Error::new(io::ErrorKind::AlreadyExists,message)}
fn exists(path:&Path)->io::Result<bool>{
    match fs::symlink_metadata(path){Ok(_)=>Ok(true),Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(false),Err(e)=>Err(e)}
}
fn canonical_source(path:&Path)->io::Result<PathBuf>{
    let name=path.file_name().ok_or_else(||invalid("Origine senza nome"))?;
    let parent=path.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or_else(||Path::new(".")).canonicalize()?;
    Ok(parent.join(name))
}
#[derive(Clone,Debug,Eq,PartialEq)]
struct DirectoryStamp{
    #[cfg(unix)] dev:u64,
    #[cfg(unix)] ino:u64,
    #[cfg(not(unix))] path:PathBuf,
}
fn directory_stamp(path:&Path)->io::Result<DirectoryStamp>{
    let metadata=fs::symlink_metadata(path)?;
    if !metadata.is_dir()||metadata.file_type().is_symlink(){return Err(invalid("Cartella di destinazione non valida"));}
    #[cfg(unix)] {use std::os::unix::fs::MetadataExt;Ok(DirectoryStamp{dev:metadata.dev(),ino:metadata.ino()})}
    #[cfg(not(unix))] {Ok(DirectoryStamp{path:path.to_path_buf()})}
}
#[derive(Clone,Debug)]
pub struct Row{
    pub source:PathBuf,
    pub target:PathBuf,
    pub conflict:bool,
    pub same_path:bool,
    real_source:PathBuf,
    stamp:SourceIdentity,
}
#[derive(Clone,Debug)]
pub struct Review{
    pub rows:Vec<Row>,
    pub moving:bool,
    directory:PathBuf,
    directory_stamp:DirectoryStamp,
}
#[derive(Clone,Debug,Eq,PartialEq)]
pub enum Choice{Normal,Skip,KeepBoth,Rename(String)}
#[derive(Clone,Debug)]
pub struct Planned{
    pub source:PathBuf,
    pub target:PathBuf,
    real_source:PathBuf,
    stamp:SourceIdentity,
}
#[derive(Clone,Debug)]
pub struct Plan{
    pub entries:Vec<Planned>,
    pub skipped:Vec<PathBuf>,
    pub moving:bool,
    directory:PathBuf,
    directory_stamp:DirectoryStamp,
}
pub fn review(sources:&[PathBuf],destination:&Path,moving:bool)->io::Result<Review>{
    if sources.is_empty()||sources.len()>MAX_ITEMS{return Err(invalid("Selezione vuota o superiore a 256 elementi"));}
    let directory=destination.canonicalize()?;
    let stamp=directory_stamp(&directory)?;
    let mut rows:Vec<Row>=Vec::new();let mut reserved=HashSet::new();let mut origins=HashSet::new();
    for source in sources{
        let real_source=canonical_source(source)?;
        let metadata=fs::symlink_metadata(&real_source)?;
        if !(metadata.is_file()||metadata.is_dir()||metadata.file_type().is_symlink()){
            return Err(invalid("Tipo di file non supportato"));
        }
        if metadata.is_dir()&&directory.starts_with(&real_source){return Err(invalid("Impossibile trasferire una cartella dentro se stessa"));}
        if !origins.insert(real_source.clone()){return Err(invalid("Origine ripetuta"));}
        let target=directory.join(real_source.file_name().ok_or_else(||invalid("Origine senza nome"))?);
        let same_path=target==real_source;
        let has_conflict=exists(&target)?||!reserved.insert(target.clone())||same_path;
        // Reserve even occupied targets so all later rows see them.
        reserved.insert(target.clone());
        rows.push(Row{source:source.clone(),target,conflict:has_conflict,same_path,stamp:source_identity(&real_source)?,real_source});
    }
    for (i,row) in rows.iter().enumerate(){
        if rows.iter().enumerate().any(|(j,other)|i!=j&&other.real_source.starts_with(&row.real_source)){
            return Err(invalid("La selezione contiene una cartella e un elemento al suo interno"));
        }
    }
    Ok(Review{rows,moving,directory,directory_stamp:stamp})
}
fn valid_source(row:&Planned)->io::Result<()>{
    if canonical_source(&row.source)?!=row.real_source||source_identity(&row.real_source)?!=row.stamp{
        return Err(invalid("Un'origine è cambiata dopo la revisione del trasferimento"));
    }
    Ok(())
}
fn check_directory(directory:&Path,stamp:&DirectoryStamp)->io::Result<()>{
    if directory_stamp(directory)?!=*stamp{return Err(invalid("La cartella di destinazione è cambiata"));}
    Ok(())
}
fn safe_name(name:&str)->io::Result<OsString>{
    if name.is_empty()||name.trim()!=name||matches!(name,"."|"..")||name.contains('/')||name.contains('\0')||
        name.chars().any(char::is_control)||name.len()>MAX_NAME{
        return Err(invalid("Nome non valido: scegli un singolo nome di file"));
    }
    Ok(OsString::from(name))
}
fn keep_both(row:&Row,directory:&Path,reserved:&HashSet<PathBuf>)->io::Result<PathBuf>{
    let name=row.target.file_name().ok_or_else(||invalid("Nome mancante"))?;
    let path=Path::new(name);
    let stem=path.file_stem().unwrap_or(name);
    for n in 1..=MAX_SUFFIX{
        let mut candidate=stem.to_os_string();
        candidate.push(if n==1{" (copia)".to_owned()}else{format!(" (copia {n})")});
        if let Some(ext)=path.extension(){candidate.push(".");candidate.push(ext);}
        if candidate.len()>MAX_NAME{return Err(invalid("Nome troppo lungo: usa Rinomina"));}
        let path=directory.join(candidate);
        if !reserved.contains(&path)&&!exists(&path)?{return Ok(path);}
    }
    Err(conflict("Troppe copie omonime: usa Rinomina"))
}
impl Review{
    pub fn has_conflicts(&self)->bool{self.rows.iter().any(|row|row.conflict)}
    pub fn matches_expected(&self,expected:&[SourceIdentity])->bool{
        expected.len()==self.rows.len()&&self.rows.iter().zip(expected).all(|(row,stamp)|row.stamp==*stamp)
    }
    pub fn resolve(&self,choices:&[Choice])->io::Result<Plan>{
        if choices.len()!=self.rows.len(){return Err(invalid("Revisione incompleta"));}
        check_directory(&self.directory,&self.directory_stamp)?;
        // Reserve the original non-conflicting targets before generating
        // alternative names; no choice may steal a later row's name.
        let originals:HashSet<_>=self.rows.iter().map(|row|row.target.clone()).collect();
        let mut reserved=originals.clone();let mut chosen=HashSet::new();let mut entries=Vec::new();let mut skipped=Vec::new();
        for (row,choice) in self.rows.iter().zip(choices){
            let target=match choice{
                Choice::Skip=>{skipped.push(row.source.clone());continue;},
                Choice::Normal if !row.conflict=>row.target.clone(),
                Choice::Normal=>return Err(conflict("Controlla ogni conflitto prima di continuare")),
                Choice::KeepBoth if !self.moving||!row.same_path=>keep_both(row,&self.directory,&reserved)?,
                Choice::Rename(name) if !self.moving||!row.same_path=>{
                    let candidate=self.directory.join(safe_name(name)?);
                    if reserved.contains(&candidate){return Err(conflict("Il nuovo nome è già riservato da un altro elemento"));}
                    candidate
                },
                _=>return Err(invalid("Un elemento già nella sua cartella può essere soltanto saltato nello spostamento")),
            };
            if exists(&target)?||!chosen.insert(target.clone()){
                return Err(conflict("Un nome di destinazione è già occupato; rivedi la scelta"));
            }
            reserved.insert(target.clone());
            let item=Planned{source:row.source.clone(),target,real_source:row.real_source.clone(),stamp:row.stamp.clone()};
            valid_source(&item)?;entries.push(item);
        }
        Ok(Plan{entries,skipped,moving:self.moving,directory:self.directory.clone(),directory_stamp:self.directory_stamp.clone()})
    }
}
/// Atomic same-filesystem rename with no replacement. Both paths are internal
/// canonical parents and an already-reviewed single-component name.
pub(crate) fn rename_noreplace(source:&Path,target:&Path)->io::Result<()>{
    #[cfg(target_os="linux")] {
        use std::{ffi::CString,os::{raw::{c_char,c_int,c_uint},unix::ffi::OsStrExt}};
        unsafe extern "C"{fn renameat2(oldfd:c_int,oldpath:*const c_char,newfd:c_int,newpath:*const c_char,flags:c_uint)->c_int;}
        let old=CString::new(source.as_os_str().as_bytes()).map_err(|_|invalid("Origine non valida"))?;
        let new=CString::new(target.as_os_str().as_bytes()).map_err(|_|invalid("Destinazione non valida"))?;
        if unsafe{renameat2(-100,old.as_ptr(),-100,new.as_ptr(),1)}!=0{return Err(io::Error::last_os_error());}
        Ok(())
    }
    #[cfg(not(target_os="linux"))] {let _=(source,target);Err(io::Error::new(io::ErrorKind::Unsupported,"Trasferimento atomico disponibile solo su Linux"))}
}
fn new_stage(directory:&Path)->io::Result<(PathBuf,DirectoryStamp)>{
    let nanos=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let path=directory.join(format!(".melania-transfer-{}-{nanos}-{}",std::process::id(),NEXT_STAGE.fetch_add(1,Ordering::Relaxed)));
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)] {use std::os::unix::fs::DirBuilderExt;builder.mode(0o700);}
    builder.create(&path)?;
    let stamp=directory_stamp(&path)?;
    Ok((path,stamp))
}
fn remove_stage(path:&Path,stamp:&DirectoryStamp){
    if directory_stamp(path).is_ok_and(|current|current==*stamp){let _=fs::remove_dir_all(path);}
}
fn copy_item(item:&Planned,plan:&Plan,stop:&AtomicBool,on_progress:&mut impl FnMut(background::Progress))->io::Result<Option<SourceIdentity>>{
    let (stage,stamp)=new_stage(&plan.directory)?;
    let result=(||{
        let job=background::start_copy(vec![item.real_source.clone()],stage.clone())?;
        let created=loop{
            if stop.load(Ordering::Acquire){job.cancel();}
            match job.events.recv_timeout(Duration::from_millis(50)){
                Ok(background::Event::Progress(p))=>on_progress(p),
                Ok(background::Event::Finished(created))=>break created,
                Ok(background::Event::Cancelled)=>return Err(io::Error::new(io::ErrorKind::Interrupted,"Copia annullata")),
                Ok(background::Event::Failed(message))=>return Err(io::Error::other(message)),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)=>{},
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected)=>return Err(io::Error::other("Copia interrotta")),
            }
        };
        if stop.load(Ordering::Acquire){return Err(io::Error::new(io::ErrorKind::Interrupted,"Copia annullata"));}
        if created.len()!=1||created[0]!=stage.join(item.real_source.file_name().ok_or_else(||invalid("Origine senza nome"))?){
            return Err(invalid("Risultato temporaneo non valido"));
        }
        valid_source(item)?;
        check_directory(&plan.directory,&plan.directory_stamp)?;
        check_directory(&stage,&stamp)?;
        let stamped=source_identity(&created[0])?;
        rename_noreplace(&created[0],&item.target)?;
        Ok(source_identity(&item.target).ok().filter(|current|current==&stamped))
    })();
    remove_stage(&stage,&stamp);
    result
}
#[derive(Clone,Debug)]
pub struct VerifiedPair{
    pub source:PathBuf,pub target:PathBuf,
    pub source_version:SourceIdentity,pub target_version:SourceIdentity,
}
#[derive(Debug)]
pub struct Outcome{
    pub completed:Vec<(PathBuf,PathBuf)>,
    pub receipts:Vec<VerifiedPair>,
    pub remaining:Vec<PathBuf>,
    pub skipped:Vec<PathBuf>,
    pub error:Option<String>,
    pub cancelled:bool,
    pub removable_synced:bool,
}
impl Plan{
    /// Preflight the COMPLETE reviewed plan before any mutation; then publish
    /// each result atomically. If a race/cancellation occurs after successful
    /// publication, completed outputs stay intact and are reported separately.
    pub fn execute(&self,stop:&AtomicBool,on_progress:impl FnMut(background::Progress))->Outcome{
        self.execute_with_sync_status(stop,on_progress,||{})
    }
    pub fn execute_with_sync_status(&self,stop:&AtomicBool,mut on_progress:impl FnMut(background::Progress),mut on_sync:impl FnMut())->Outcome{
        let mut result=Outcome{completed:Vec::new(),receipts:Vec::new(),remaining:Vec::new(),skipped:self.skipped.clone(),error:None,cancelled:false,removable_synced:false};
        let checked=(||{
            check_directory(&self.directory,&self.directory_stamp)?;
            for item in &self.entries{valid_source(item)?;if exists(&item.target)?{return Err(conflict("Destinazione occupata dopo la revisione"));}}
            Ok::<_,io::Error>(())
        })();
        if let Err(e)=checked{
            result.error=Some(e.to_string());result.remaining=self.entries.iter().map(|item|item.source.clone()).collect();return result;
        }
        // Hold the real destination throughout the transfer, independently of
        // the UI tab. The mount interlock includes unclassified local volumes.
        let mut write=match crate::durability::WriteGuard::begin(&self.directory){
            Ok(guard)=>guard,
            Err(error)=>{
                result.error=Some(error.to_string());result.remaining=self.entries.iter().map(|item|item.source.clone()).collect();return result;
            }
        };
        for (index,item) in self.entries.iter().enumerate(){
            if stop.load(Ordering::Acquire){
                result.cancelled=true;result.remaining.extend(self.entries[index..].iter().map(|item|item.source.clone()));break;
            }
            let operation=(||{
                valid_source(item)?;check_directory(&self.directory,&self.directory_stamp)?;write.verify()?;
                if self.moving{
                    rename_noreplace(&item.real_source,&item.target)?;
                    Ok(source_identity(&item.target).ok().filter(|current|current==&item.stamp))
                }else{copy_item(item,self,stop,&mut on_progress)}
            })();
            match operation{
                Ok(stamp)=>{
                    result.completed.push((item.source.clone(),item.target.clone()));
                    if let Some(target_version)=stamp{
                        result.receipts.push(VerifiedPair{source:item.source.clone(),target:item.target.clone(),
                            source_version:item.stamp.clone(),target_version});
                    }
                },
                Err(e)=>{
                    result.cancelled=e.kind()==io::ErrorKind::Interrupted;
                    if !result.cancelled{result.error=Some(e.to_string());}
                    result.remaining.extend(self.entries[index..].iter().map(|item|item.source.clone()));break;
                }
            }
        }
        // Once published, never delete successful destinations on a sync
        // failure or cancellation. Report them, but do not claim durable data
        // or allow the history to pretend a failed transfer succeeded.
        if write.requires_flush()&&!self.entries.is_empty(){
            on_sync();
            match write.flush(){
                Ok(verified)=>result.removable_synced=verified,
                Err(error)=>{
                    let warning=format!("Sincronizzazione non confermata: {error}. Non scollegare il dispositivo.");
                    result.error=Some(match result.error.take(){Some(previous)=>format!("{previous}; {warning}"),None=>warning});
                    result.receipts.clear();
                }
            }
        }
        result
    }
}
#[cfg(test)]
mod tests{
    use super::*;
    struct Temp(PathBuf);
    impl Temp{
        fn new()->Self{
            let nanos=SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos();
            let root=std::env::temp_dir().join(format!("melania-conflicts-{}-{nanos}",std::process::id()));fs::create_dir(&root).unwrap();Self(root)
        }
    }
    impl Drop for Temp{fn drop(&mut self){let _=fs::remove_dir_all(&self.0);}}
    #[test]fn keeps_both_skips_and_renames_without_overwriting(){
        let t=Temp::new();let src=t.0.join("src");let dest=t.0.join("dest");fs::create_dir(&src).unwrap();fs::create_dir(&dest).unwrap();
        for name in ["a.txt","b.txt","c.txt"]{fs::write(src.join(name),format!("new {name}")).unwrap();fs::write(dest.join(name),format!("old {name}")).unwrap();}
        fs::write(dest.join("a (copia).txt"),b"occupied").unwrap();
        let sources=vec![src.join("a.txt"),src.join("b.txt"),src.join("c.txt")];
        let r=review(&sources,&dest,false).unwrap();assert!(r.has_conflicts());
        assert!(r.resolve(&[Choice::Normal,Choice::Skip,Choice::Skip]).is_err());
        assert!(r.resolve(&[Choice::KeepBoth,Choice::Skip,Choice::Rename("../escape".into())]).is_err());
        let p=r.resolve(&[Choice::KeepBoth,Choice::Skip,Choice::Rename("C-nuovo.txt".into())]).unwrap();
        let result=p.execute(&AtomicBool::new(false),|_|{});assert!(result.error.is_none());assert_eq!(result.completed.len(),2);
        assert_eq!(result.skipped,vec![src.join("b.txt")]);
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(),b"old a.txt");
        assert_eq!(fs::read(dest.join("a (copia 2).txt")).unwrap(),b"new a.txt");
        assert_eq!(fs::read(dest.join("C-nuovo.txt")).unwrap(),b"new c.txt");
        assert!(sources.iter().all(|p|p.exists()));
    }
    #[test]fn move_alternative_preserves_existing_and_refuses_race(){
        let t=Temp::new();let src=t.0.join("source");let dest=t.0.join("target");fs::create_dir(&src).unwrap();fs::create_dir(&dest).unwrap();
        let file=src.join("a.txt");fs::write(&file,b"new").unwrap();fs::write(dest.join("a.txt"),b"old").unwrap();
        let r=review(&[file.clone()],&dest,true).unwrap();let p=r.resolve(&[Choice::Rename("alt.txt".into())]).unwrap();
        fs::write(dest.join("alt.txt"),b"race").unwrap();let outcome=p.execute(&AtomicBool::new(false),|_|{});
        assert!(outcome.error.is_some());assert!(file.exists());assert_eq!(fs::read(dest.join("alt.txt")).unwrap(),b"race");
        let p=r.resolve(&[Choice::KeepBoth]).unwrap();let result=p.execute(&AtomicBool::new(false),|_|{});
        assert!(result.error.is_none());assert!(!file.exists());assert_eq!(fs::read(dest.join("a (copia).txt")).unwrap(),b"new");
        assert_eq!(fs::read(dest.join("a.txt")).unwrap(),b"old");
    }
    #[test]fn same_directory_and_duplicate_source_names(){
        let t=Temp::new();let a=t.0.join("a");let b=t.0.join("b");let dest=t.0.join("dest");
        for p in [&a,&b,&dest]{fs::create_dir(p).unwrap();fs::write(p.join("same.txt"),p.file_name().unwrap().as_encoded_bytes()).unwrap();}
        let r=review(&[a.join("same.txt"),b.join("same.txt")],&dest,false).unwrap();
        let p=r.resolve(&[Choice::KeepBoth,Choice::KeepBoth]).unwrap();
        assert_ne!(p.entries[0].target,p.entries[1].target);
        let single=review(&[dest.join("same.txt")],&dest,true).unwrap();
        assert!(single.resolve(&[Choice::KeepBoth]).is_err());assert!(single.resolve(&[Choice::Skip]).unwrap().entries.is_empty());
    }
    #[test]fn source_changes_after_review_are_refused(){
        let t=Temp::new();let src=t.0.join("x");let dest=t.0.join("dest");fs::create_dir(&dest).unwrap();fs::write(&src,b"before").unwrap();
        let r=review(&[src.clone()],&dest,false).unwrap();let p=r.resolve(&[Choice::Normal]).unwrap();
        fs::write(&src,b"modified contents").unwrap();
        assert!(p.execute(&AtomicBool::new(false),|_|{}).error.is_some());assert!(!dest.join("x").exists());
    }
}
