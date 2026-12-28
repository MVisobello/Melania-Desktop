//! Safe local ZIP browsing and cancellable streaming operations. No archive
//! path is executed, no archive is mounted, and no existing output is replaced.
use std::{collections::{BTreeMap,BTreeSet}, fs, io::{self,Read,Seek,SeekFrom,Write},
    path::{Component,Path,PathBuf}, sync::atomic::{AtomicBool,AtomicU64,Ordering},time::SystemTime};
use zip::{ZipArchive,ZipWriter,CompressionMethod,write::SimpleFileOptions};

const MAX_COMPRESSED:u64=512*1024*1024;
const MAX_TOTAL:u64=1024*1024*1024;
const MAX_MEMBER:u64=256*1024*1024;
const MAX_CENTRAL:u64=32*1024*1024;
const MAX_ENTRIES:usize=10_000;
const MAX_PATH:usize=4096;
const MAX_DEPTH:usize=32;
static NEXT_STAGE:AtomicU64=AtomicU64::new(0);
fn new_output(output:&Path)->io::Result<(PathBuf,String)>{
    let parent=output.parent().ok_or_else(||invalid("Destinazione non valida"))?.canonicalize()?;
    let name=output.file_name().and_then(|name|name.to_str()).filter(|name|!name.is_empty()&&name.trim()==*name&&
        !matches!(*name,"."|"..")).ok_or_else(||invalid("Nome destinazione non valido"))?.to_owned();
    match fs::symlink_metadata(parent.join(&name)){
        Ok(_)=>return Err(io::Error::new(io::ErrorKind::AlreadyExists,"La destinazione esiste già")),
        Err(error) if error.kind()!=io::ErrorKind::NotFound=>return Err(error),
        _=>{}
    }
    let nanos=SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_nanos();
    let stage=parent.join(format!(".melania-zip-{}-{nanos}-{}",std::process::id(),NEXT_STAGE.fetch_add(1,Ordering::Relaxed)));
    Ok((stage,name))
}
fn publish(stage:&Path,name:&str,created:&Stamp,stop:&AtomicBool)->io::Result<()>{
    cancelled(stop)?;
    if !created.same_object(&Stamp::new(&fs::symlink_metadata(stage)?)){
        return Err(invalid("Destinazione temporanea modificata"));
    }
    // Existing Linux renameat2(RENAME_NOREPLACE) primitive. The incomplete
    // output remains hidden until all bytes and CRC checks have succeeded.
    melania_transfer::rename_local(stage,name).map(|_|())
}

fn invalid(message:&str)->io::Error{io::Error::new(io::ErrorKind::InvalidData,message)}
fn zip_error(error:zip::result::ZipError)->io::Error{io::Error::new(io::ErrorKind::InvalidData,error)}
fn cancelled(stop:&AtomicBool)->io::Result<()>{
    if stop.load(Ordering::Acquire){Err(io::Error::new(io::ErrorKind::Interrupted,"Operazione annullata"))}else{Ok(())}
}
#[derive(Clone,Debug,PartialEq,Eq)]
struct Stamp{
    length:u64,modified:Option<SystemTime>,
    #[cfg(unix)] device:u64,
    #[cfg(unix)] inode:u64,
}
impl Stamp {
    fn new(meta:&fs::Metadata)->Self{
        #[cfg(unix)] use std::os::unix::fs::MetadataExt;
        Self{length:meta.len(),modified:meta.modified().ok(),
            #[cfg(unix)]device:meta.dev(),#[cfg(unix)]inode:meta.ino()}
    }
    fn same_object(&self,other:&Self)->bool{
        #[cfg(unix)] {self.device==other.device&&self.inode==other.inode}
        #[cfg(not(unix))] {self==other}
    }
}
fn regular_file(path:&Path)->io::Result<(fs::File,Stamp)>{
    let meta=fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink()||!meta.is_file(){return Err(invalid("File non regolare o collegamento simbolico"));}
    let stamp=Stamp::new(&meta);
    let file=fs::File::open(path)?;
    if Stamp::new(&file.metadata()?)!=stamp{return Err(invalid("Il file è cambiato durante l'apertura"));}
    Ok((file,stamp))
}
/// Bounded classic EOCD preflight BEFORE ZipArchive allocates central records.
/// Fail closed for split/ZIP64 archives in this lightweight local browser.
fn preflight(file:&mut fs::File)->io::Result<usize>{
    let length=file.metadata()?.len();
    if !(22..=MAX_COMPRESSED).contains(&length){return Err(invalid("Archivio ZIP troppo grande o incompleto (limite 512 MiB)"));}
    let tail_len=length.min(65_557) as usize;
    file.seek(SeekFrom::End(-(tail_len as i64)))?;
    let mut tail=vec![0;tail_len];file.read_exact(&mut tail)?;
    let eocd=(0..=tail_len-22).rev().find(|&i|{
        tail[i..i+4]==[0x50,0x4b,0x05,0x06]&&
        usize::from(u16::from_le_bytes([tail[i+20],tail[i+21]]))==tail_len-i-22
    }).ok_or_else(||invalid("Directory centrale ZIP non valida"))?;
    let word=|offset:usize|u16::from_le_bytes([tail[eocd+offset],tail[eocd+offset+1]]);
    let dword=|offset:usize|u32::from_le_bytes(tail[eocd+offset..eocd+offset+4].try_into().unwrap());
    let count=word(10) as usize;let size=u64::from(dword(12));let start=u64::from(dword(16));
    let end=length-tail_len as u64+eocd as u64;
    if word(4)!=0||word(6)!=0||word(8)!=word(10)||count>MAX_ENTRIES||
        size>MAX_CENTRAL||start.saturating_add(size)>end||
        dword(12)==u32::MAX||dword(16)==u32::MAX{
        return Err(invalid("Archivio ZIP suddiviso, ZIP64 o oltre i limiti di sicurezza"));
    }
    file.seek(SeekFrom::Start(0))?;Ok(count)
}
fn safe_name(path:PathBuf,raw:&[u8])->io::Result<PathBuf>{
    if raw.is_empty()||raw.len()>MAX_PATH||raw[0]==b'/'||raw.contains(&0)||raw.contains(&b'\\')||
        raw.contains(&b':')||raw.iter().any(|&b|b<32||b==127)||raw.split(|&b|b==b'/').any(|p|p==b".."||p==b"."){
        return Err(invalid("Percorso non sicuro nell'archivio"));
    }
    let mut clean=PathBuf::new();let mut depth=0;
    for component in path.components(){
        match component{
            Component::Normal(name)=>{
                depth+=1;if depth>MAX_DEPTH{return Err(invalid("Albero ZIP troppo profondo"));}
                if name.to_string_lossy().contains('\\')||name.to_string_lossy().contains(':')||name.to_string_lossy().chars().any(char::is_control){return Err(invalid("Nome ZIP non sicuro"));}
                clean.push(name);
            }
            _=>return Err(invalid("Percorso ZIP assoluto o relativo non sicuro")),
        }
    }
    if depth==0||clean.as_os_str().len()>MAX_PATH{return Err(invalid("Percorso ZIP vuoto o troppo lungo"));}
    Ok(clean)
}
#[derive(Clone,Debug)]
pub struct Member{pub path:PathBuf,pub directory:bool,pub size:u64,index:usize}
#[derive(Clone,Debug)]
pub struct ArchiveIndex{pub members:Vec<Member>,stamp:Stamp}
#[derive(Clone,Debug)]
pub struct Row{pub path:PathBuf,pub directory:bool,pub size:Option<u64>}
impl ArchiveIndex{
    /// Direct children, including directory names implied by entries.
    pub fn children(&self,prefix:&Path)->Vec<Row>{
        let mut rows=BTreeMap::<PathBuf,Row>::new();
        for entry in &self.members{
            let Ok(relative)=entry.path.strip_prefix(prefix)else{continue;};
            let mut parts=relative.components();
            let Some(Component::Normal(first))=parts.next()else{continue;};
            let path=prefix.join(first);
            let dir=entry.directory||parts.next().is_some();
            let row=Row{path:path.clone(),directory:dir,size:if dir{None}else{Some(entry.size)}};
            rows.entry(path).or_insert(row);
        }
        let mut rows:Vec<_>=rows.into_values().collect();
        rows.sort_by(|a,b|b.directory.cmp(&a.directory).then_with(||a.path.cmp(&b.path)));
        rows
    }
}
fn open_index(path:&Path,stop:&AtomicBool)->io::Result<(ZipArchive<fs::File>,ArchiveIndex)>{
    let (mut file,stamp)=regular_file(path)?;
    let expected_count=preflight(&mut file)?;
    let mut zip=ZipArchive::new(file).map_err(zip_error)?;
    if zip.len()!=expected_count||zip.len()>MAX_ENTRIES||zip.has_duplicate_names()||
        zip.raw_zip64_extensible_data_sector().is_some()||zip.has_overlapping_files().map_err(zip_error)?{
        return Err(invalid("Directory centrale ZIP incoerente, duplicata o sovrapposta"));
    }
    let mut members=Vec::new();let mut files=BTreeSet::<PathBuf>::new();
    let mut inferred_dirs=BTreeSet::<PathBuf>::new();let mut explicit=BTreeSet::<PathBuf>::new();
    let mut total=0u64;
    for index in 0..zip.len(){
        cancelled(stop)?;
        let entry=zip.by_index_raw(index).map_err(zip_error)?;
        let enclosed=entry.enclosed_name().ok_or_else(||invalid("Nome ZIP non consentito"))?;
        let path=safe_name(enclosed,entry.name_raw())?;
        let directory=entry.is_dir();
        if entry.is_symlink()||entry.encrypted()||!matches!(entry.compression(),CompressionMethod::Stored|CompressionMethod::Deflated)||entry.unix_mode().is_some_and(|mode|
            !matches!(mode&0o170000,0|0o040000|0o100000)){
            return Err(invalid("Collegamento, file speciale o cifrato nell'archivio"));
        }
        if !explicit.insert(path.clone()){return Err(invalid("Nomi duplicati nell'archivio"));}
        for parent in path.ancestors().skip(1).filter(|p|!p.as_os_str().is_empty()){
            if files.contains(parent){return Err(invalid("Conflitto fra file e cartella nell'archivio"));}
            inferred_dirs.insert(parent.to_path_buf());
        }
        if directory{inferred_dirs.insert(path.clone());}
        else{
            if inferred_dirs.contains(&path){return Err(invalid("Conflitto fra file e cartella nell'archivio"));}
            files.insert(path.clone());
        }
        let size=entry.size();
        if (directory&&size!=0)||size>MAX_MEMBER{return Err(invalid("Elemento ZIP oltre il limite di sicurezza"));}
        total=total.checked_add(size).ok_or_else(||invalid("Dimensioni ZIP non valide"))?;
        if total>MAX_TOTAL{return Err(invalid("Archivio decompresso oltre 1 GiB"));}
        members.push(Member{path,directory,size,index});
    }
    Ok((zip,ArchiveIndex{members,stamp}))
}
pub fn inspect(path:&Path,stop:&AtomicBool)->io::Result<ArchiveIndex>{open_index(path,stop).map(|(_,index)|index)}
fn stream<R:Read,W:Write>(reader:&mut R,writer:&mut W,expected:u64,stop:&AtomicBool)->io::Result<()>{
    let mut buffer=[0;64*1024];let mut bytes=0u64;
    loop{
        cancelled(stop)?;
        let n=reader.read(&mut buffer)?;
        if n==0{break;}
        bytes=bytes.checked_add(n as u64).ok_or_else(||invalid("Dimensione non valida"))?;
        if bytes>expected||bytes>MAX_MEMBER{return Err(invalid("Dimensione reale diversa da quella dichiarata"));}
        writer.write_all(&buffer[..n])?;
    }
    if bytes!=expected{return Err(invalid("File incompleto"));}
    Ok(())
}
/// Extract into a BRAND NEW private directory, not into existing contents.
/// Selection, if provided, matches safe virtual paths from the current index.
pub fn extract(path:&Path,original:&ArchiveIndex,output:&Path,selection:&[PathBuf],stop:&AtomicBool)->io::Result<()>{
    let (mut zip,index)=open_index(path,stop)?;
    if index.stamp!=original.stamp{return Err(invalid("L'archivio è cambiato; riaprilo"));}
    let selected:Vec<_>=index.members.iter().filter(|m|selection.is_empty()||
        selection.iter().any(|p|m.path==*p||m.path.starts_with(p))).collect();
    if selected.is_empty()&&!selection.is_empty(){return Err(invalid("Selezione non più disponibile"));}
    cancelled(stop)?;
    let (stage,name)=new_output(output)?;
    let mut builder=fs::DirBuilder::new();
    #[cfg(unix)]{use std::os::unix::fs::DirBuilderExt;builder.mode(0o700);}
    builder.create(&stage)?; // private temporary directory, never follows existing links
    let created=Stamp::new(&fs::symlink_metadata(&stage)?);
    let result=(||{
        for member in selected{
            cancelled(stop)?;
            let target=stage.join(&member.path);
            if member.directory{fs::create_dir_all(&target)?;continue;}
            if let Some(parent)=target.parent(){fs::create_dir_all(parent)?;}
            let mut options=fs::OpenOptions::new();options.create_new(true).write(true);
            #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}
            let mut out=options.open(&target)?;
            let mut entry=zip.by_index(member.index).map_err(zip_error)?;
            stream(&mut entry,&mut out,member.size,stop)?;
            out.sync_all()?;
        }
        publish(&stage,&name,&created,stop)
    })();
    if result.is_err()&&fs::symlink_metadata(&stage).is_ok_and(|m|m.is_dir()&&!m.file_type().is_symlink()&&created.same_object(&Stamp::new(&m))){
        let _=fs::remove_dir_all(&stage);
    }
    result
}
#[derive(Clone)]
struct Source{path:PathBuf,name:String,directory:bool,stamp:Stamp,size:u64}
fn gather(path:&Path,root:&Path,name:PathBuf,items:&mut Vec<Source>,total:&mut u64,stop:&AtomicBool)->io::Result<()>{
    cancelled(stop)?;
    if items.len()>=MAX_ENTRIES{return Err(invalid("Troppi elementi da comprimere"));}
    let meta=fs::symlink_metadata(path)?;
    if meta.file_type().is_symlink()||!(meta.is_dir()||meta.is_file()){return Err(invalid("Collegamento o file speciale non compresso"));}
    if !path.canonicalize()?.starts_with(root){return Err(invalid("Origine cambiata o esterna alla cartella selezionata"));}
    let name_text=name.to_str().ok_or_else(||invalid("Nome non UTF-8 nell'archivio"))?.to_owned();
    safe_name(name.clone(),name_text.as_bytes())?;
    let size=if meta.is_file(){meta.len()}else{0};
    *total=total.checked_add(size).ok_or_else(||invalid("Dimensioni troppo grandi"))?;
    if size>MAX_MEMBER||*total>MAX_TOTAL{return Err(invalid("Limite dimensione ZIP superato"));}
    items.push(Source{path:path.to_path_buf(),name:name_text,directory:meta.is_dir(),stamp:Stamp::new(&meta),size});
    if meta.is_dir(){
        // Bounded traversal without following links.
        for child in fs::read_dir(path)?{
            let child=child?;gather(&child.path(),root,name.join(child.file_name()),items,total,stop)?;
        }
    }
    Ok(())
}
/// Compress selected local files or directories into a brand new ZIP. The
/// source tree is never modified, and archive names are validated up front.
pub fn compress(sources:&[PathBuf],output:&Path,stop:&AtomicBool)->io::Result<()>{
    if sources.is_empty(){return Err(invalid("Nessun elemento da comprimere"));}
    let destination_parent=output.parent().ok_or_else(||invalid("Destinazione non valida"))?.canonicalize()?;
    let mut names=BTreeSet::new();let mut items=Vec::new();let mut total=0;
    for source in sources{
        cancelled(stop)?;
        let name=source.file_name().ok_or_else(||invalid("Nome origine non valido"))?;
        if !names.insert(name.to_os_string()){return Err(invalid("Due origini hanno lo stesso nome"));}
        let root=source.canonicalize()?;
        if fs::symlink_metadata(source)?.is_dir()&&destination_parent.starts_with(&root){
            return Err(invalid("Non creare l'archivio dentro la cartella da comprimere"));
        }
        gather(source,&root,PathBuf::from(name),&mut items,&mut total,stop)?;
    }
    cancelled(stop)?;
    let (stage,name)=new_output(output)?;
    let mut options=fs::OpenOptions::new();options.create_new(true).write(true).read(true);
    #[cfg(unix)]{use std::os::unix::fs::OpenOptionsExt;options.mode(0o600);}
    let file=options.open(&stage)?;
    let created=Stamp::new(&file.metadata()?);
    let result=(||{
        let mut zip=ZipWriter::new(file);
        let options=SimpleFileOptions::default().compression_method(CompressionMethod::Deflated).compression_level(Some(6));
        for source in items{
            cancelled(stop)?;
            let meta=fs::symlink_metadata(&source.path)?;
            if Stamp::new(&meta)!=source.stamp{return Err(invalid("Origine modificata durante la compressione"));}
            if source.directory{
                zip.add_directory(format!("{}/",source.name),options).map_err(zip_error)?;
            }else{
                let (mut file,stamp)=regular_file(&source.path)?;
                if stamp!=source.stamp{return Err(invalid("Origine modificata"));}
                zip.start_file(source.name,options).map_err(zip_error)?;
                stream(&mut file,&mut zip,source.size,stop)?;
                if Stamp::new(&file.metadata()?)!=source.stamp{return Err(invalid("Origine modificata durante la lettura"));}
            }
        }
        let file=zip.finish().map_err(zip_error)?;file.sync_all()?;
        if file.metadata()?.len()>MAX_COMPRESSED{return Err(invalid("ZIP finale oltre 512 MiB"));}
        drop(file);
        publish(&stage,&name,&created,stop)
    })();
    if result.is_err()&&fs::symlink_metadata(&stage).is_ok_and(|m|m.is_file()&&created.same_object(&Stamp::new(&m))){
        let _=fs::remove_file(&stage);
    }
    result
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn safe_path_rejects_traversal_and_windows_paths(){
        for raw in [b"../x".as_slice(),b"/x",b"x/../y",b"C:/x",b"x\\y",b"x\0y"]{
            assert!(safe_name(PathBuf::from("valid"),raw).is_err());
        }
        assert_eq!(safe_name(PathBuf::from("a/b.txt"),b"a/b.txt").unwrap(),PathBuf::from("a/b.txt"));
        assert!(safe_name(PathBuf::from("../x"),b"x").is_err());
    }
    #[test] fn hostile_names_links_duplicates_and_conflicts_are_rejected(){
        // Produce an ordinary stored ZIP with deliberately hostile central
        // directory records without depending on the safe writer accepting them.
        fn fixture(entries:&[(&str,u32,u32)])->Vec<u8>{
            fn u16(out:&mut Vec<u8>,n:u16){out.extend(n.to_le_bytes());}
            fn u32(out:&mut Vec<u8>,n:u32){out.extend(n.to_le_bytes());}
            let mut out=Vec::new();let mut central=Vec::new();
            for &(name,mode,size) in entries{
                let offset=out.len() as u32;let n=name.as_bytes();
                u32(&mut out,0x04034b50);for x in [20,0,0,0,0]{u16(&mut out,x);}
                for x in [0,0,size]{u32(&mut out,x);}
                u16(&mut out,n.len() as u16);u16(&mut out,0);out.extend(n);
                u32(&mut central,0x02014b50);for x in [0x0314,20,0,0,0,0]{u16(&mut central,x);}
                for x in [0,0,size]{u32(&mut central,x);}
                for x in [n.len() as u16,0,0,0,0]{u16(&mut central,x);}
                u32(&mut central,mode<<16);u32(&mut central,offset);central.extend(n);
            }
            let start=out.len() as u32;let size=central.len() as u32;out.extend(central);
            u32(&mut out,0x06054b50);for x in [0,0,entries.len() as u16,entries.len() as u16]{u16(&mut out,x);}
            u32(&mut out,size);u32(&mut out,start);u16(&mut out,0);out
        }
        let root=std::env::temp_dir().join(format!("melania-zip-hostile-{}",std::process::id()));
        fs::create_dir(&root).unwrap();let stop=AtomicBool::new(false);
        for (i,entries) in [
            vec![("../escape",0o100644,0)],
            vec![("/escape",0o100644,0)],
            vec![("link",0o120777,0)],
            vec![("duplicate",0o100644,0),("duplicate",0o100644,0)],
            vec![("parent",0o100644,0),("parent/child",0o100644,0)],
            vec![("huge",0o100644,MAX_MEMBER as u32+1)],
        ].iter().enumerate(){
            let archive=root.join(format!("{i}.zip"));
            fs::write(&archive,fixture(entries)).unwrap();
            assert!(inspect(&archive,&stop).is_err(),"hostile archive {i} accepted");
        }
        assert!(!root.join("escape").exists());
        fs::remove_dir_all(root).unwrap();
    }
    #[test] fn real_zip_roundtrip_and_existing_output_is_never_replaced(){
        let root=std::env::temp_dir().join(format!("melania-zip-test-{}",std::process::id()));
        fs::create_dir_all(root.join("source/sub")).unwrap();
        fs::write(root.join("source/sub/note.txt"),"test").unwrap();
        let stop=AtomicBool::new(false);let archive=root.join("sample.zip");
        compress(&[root.join("source")],&archive,&stop).unwrap();
        assert!(compress(&[root.join("source")],&archive,&stop).is_err());
        let index=inspect(&archive,&stop).unwrap();
        assert_eq!(index.children(Path::new(""))[0].path,PathBuf::from("source"));
        let target=root.join("extracted");
        extract(&archive,&index,&target,&[],&stop).unwrap();
        assert_eq!(fs::read_to_string(target.join("source/sub/note.txt")).unwrap(),"test");
        assert!(extract(&archive,&index,&target,&[],&stop).is_err());
        stop.store(true,Ordering::Release);
        assert!(extract(&archive,&index,&root.join("cancelled"),&[],&stop).is_err());
        assert!(!root.join("cancelled").exists());
        assert!(!fs::read_dir(&root).unwrap().any(|e|e.unwrap().file_name().to_string_lossy().starts_with(".melania-zip-")));
        fs::remove_dir_all(root).unwrap();
    }
}
