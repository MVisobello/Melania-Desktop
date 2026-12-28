//! Input for the local inspector only. Never pass a URI or an editable path
//! to the media decoder: it receives only a bounded, sealed memory file.
use std::{fs,io::{self,Read,Write},path::{Component,Path,PathBuf},sync::atomic::{AtomicBool,Ordering},time::{Duration,Instant}};
use std::os::unix::{ffi::{OsStrExt,OsStringExt},fs::{OpenOptionsExt,MetadataExt,FileExt},io::{AsRawFd,FromRawFd}};

pub const MAX_MEDIA_BYTES:u64=64*1024*1024;
const MAX_PHOTO_BYTES:usize=1024*1024;
const MAX_MOUNTINFO:u64=4*1024*1024;
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum Kind{Audio,Video,Photo}
pub fn kind(path:&Path)->Option<Kind>{
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str(){
        "wav"|"flac"|"mp3"|"ogg"|"oga"=>Some(Kind::Audio),
        "webm"|"mkv"|"mp4"|"m4v"|"mov"|"ogv"|"avi"=>Some(Kind::Video),
        "jpeg"|"jpg"|"png"=>Some(Kind::Photo),
        _=>None,
    }
}
fn local_fs(fs:&[u8])->bool{
    matches!(fs,b"ext2"|b"ext3"|b"ext4"|b"btrfs"|b"xfs"|b"f2fs"|b"zfs"|b"tmpfs"|b"overlay"|b"bcachefs"|b"jfs"|b"nilfs2"|b"reiserfs"|b"vfat"|b"exfat"|b"ntfs3")
}
fn unescape_mount(value:&[u8])->Option<PathBuf>{
    let mut decoded=Vec::with_capacity(value.len());let mut i=0;
    while i<value.len(){
        if value[i]==b'\\'{
            let d=value.get(i+1..i+4)?;
            if d.iter().any(|b|!(b'0'..=b'7').contains(b)){return None;}
            let n=u16::from(d[0]-b'0')*64+u16::from(d[1]-b'0')*8+u16::from(d[2]-b'0');
            if n==0||n>255{return None;}decoded.push(n as u8);i+=4;
        }else{if value[i]==0{return None;}decoded.push(value[i]);i+=1;}
    }
    let path=PathBuf::from(std::ffi::OsString::from_vec(decoded));
    path.is_absolute().then_some(path)
}
fn local_mount_id(mounts:&[u8],path:&Path)->Option<u64>{
    let mut best:Option<(usize,Option<u64>)>=None;
    for line in mounts.split(|&b|b==b'\n'){
        let Some(sep)=line.windows(3).position(|w|w==b" - ")else{continue;};
        let fields:Vec<_>=line[..sep].split(|&b|b==b' ').take(5).collect();
        let Some(point)=fields.get(4).and_then(|f|unescape_mount(f))else{continue;};
        if !path.starts_with(&point){continue;}
        let depth=point.components().count();
        let filesystem=line[sep+3..].split(|&b|b==b' ').next().unwrap_or_default();
        let id=if local_fs(filesystem){fields.first().and_then(|f|std::str::from_utf8(f).ok()).and_then(|n|n.parse().ok())}else{None};
        // Ambiguous stacked mounts fail closed.
        if best.as_ref().is_none_or(|(d,_)|depth>*d){best=Some((depth,id));}
        else if best.as_ref().is_some_and(|(d,_)|depth==*d){best=Some((depth,None));}
    }
    best.and_then(|(_,id)|id)
}
fn cancelled()->io::Error{io::Error::new(io::ErrorKind::Interrupted,"Anteprima annullata")}
fn stopped(cancel:&AtomicBool,start:Instant)->bool{cancel.load(Ordering::Acquire)||start.elapsed()>Duration::from_secs(8)}
fn open_local(path:&Path)->io::Result<fs::File>{
    if !path.is_absolute()||path.as_os_str().as_bytes().len()>4096||
        !path.components().all(|c|matches!(c,Component::RootDir|Component::Normal(_))){
        return Err(io::Error::other("Percorso non locale"));
    }
    let mut mounts=Vec::new();fs::File::open("/proc/self/mountinfo")?.take(MAX_MOUNTINFO+1).read_to_end(&mut mounts)?;
    if mounts.len() as u64>MAX_MOUNTINFO{return Err(io::Error::other("Mount non verificabili"));}
    let mount=local_mount_id(&mounts,path).ok_or_else(||io::Error::other("Anteprima disponibile solo su volumi locali verificabili"))?;
    // Refuse symlink ancestors as well as symlink leaf. Open no-follow and
    // compare the actual descriptor's mount/identity after opening.
    let mut current=PathBuf::new();
    for component in path.components(){
        current.push(component.as_os_str());
        // Do not probe a known non-local ancestor on the way to a local bind.
        if local_mount_id(&mounts,&current).is_none(){return Err(io::Error::other("Percorso non locale"));}
        let meta=fs::symlink_metadata(&current)?;
        if meta.file_type().is_symlink(){return Err(io::Error::other("Collegamento non supportato"));}
        if current!=path&&!meta.is_dir(){return Err(io::Error::other("Percorso non valido"));}
    }
    let before=fs::symlink_metadata(path)?;
    if !before.is_file(){return Err(io::Error::other("Serve un file regolare"));}
    let file=fs::OpenOptions::new().read(true).custom_flags(libc::O_NOFOLLOW|libc::O_NONBLOCK).open(path)?;
    let actual=file.metadata()?;
    if !actual.is_file()||before.dev()!=actual.dev()||before.ino()!=actual.ino(){
        return Err(io::Error::other("Il file è cambiato"));
    }
    let mut stat=std::mem::MaybeUninit::<libc::statx>::zeroed();
    let result=unsafe{libc::statx(file.as_raw_fd(),c"".as_ptr(),libc::AT_EMPTY_PATH|libc::AT_NO_AUTOMOUNT,libc::STATX_MNT_ID,stat.as_mut_ptr())};
    if result!=0{return Err(io::Error::last_os_error());}
    let stat=unsafe{stat.assume_init()};
    if stat.stx_mask&libc::STATX_MNT_ID==0||stat.stx_mnt_id!=mount{
        return Err(io::Error::other("Mount cambiato o non verificabile"));
    }
    Ok(file)
}
fn supported_signature(data:&[u8],path:&Path)->bool{
    let ext=path.extension().and_then(|x|x.to_str()).unwrap_or_default().to_ascii_lowercase();
    match ext.as_str(){
        "wav"=>data.starts_with(b"RIFF")&&data.get(8..12)==Some(b"WAVE"),
        "avi"=>data.starts_with(b"RIFF")&&data.get(8..12)==Some(b"AVI "),
        "flac"=>data.starts_with(b"fLaC"),
        "mp3"=>data.starts_with(b"ID3")||data.get(..2).is_some_and(|d|d[0]==0xff&&d[1]&0xe0==0xe0),
        "ogg"|"oga"|"ogv"=>data.starts_with(b"OggS"),
        "mkv"|"webm"=>data.starts_with(&[0x1a,0x45,0xdf,0xa3]),
        "mp4"|"m4v"|"mov"=>data.get(4..8)==Some(b"ftyp"),
        _=>false,
    }
}
// ISO media can contain reference movies rather than local samples. Reject
// those boxes and any non-self-contained data references before GTK sees them.
fn atom(file:&fs::File,offset:u64,end:u64)->io::Result<([u8;4],u64,u64)>{
    if end.saturating_sub(offset)<8{return Err(io::Error::other("Struttura video non valida"));}
    let mut header=[0;8];file.read_exact_at(&mut header,offset)?;
    let mut length=u64::from(u32::from_be_bytes(header[..4].try_into().unwrap()));
    let name=header[4..8].try_into().unwrap();
    let mut header_size=8;
    if length==1{
        if end.saturating_sub(offset)<16{return Err(io::Error::other("Struttura video non valida"));}
        let mut extended=[0;8];file.read_exact_at(&mut extended,offset+8)?;
        length=u64::from_be_bytes(extended);header_size=16;
    }else if length==0{length=end-offset;}
    if length<header_size||length>end-offset{return Err(io::Error::other("Struttura video non valida"));}
    Ok((name,offset+header_size,offset+length))
}
fn check_references(file:&fs::File,start:u64,end:u64,budget:&mut usize)->io::Result<()>{
    if end.saturating_sub(start)<8{return Err(io::Error::other("Riferimenti video non validi"));}
    let mut header=[0;8];file.read_exact_at(&mut header,start)?;
    let count=u32::from_be_bytes(header[4..8].try_into().unwrap());
    if count>256{return Err(io::Error::other("Troppi riferimenti video"));}
    let mut position=start+8;
    for _ in 0..count{
        *budget=budget.checked_sub(1).ok_or_else(||io::Error::other("Limite struttura video"))?;
        let (tag,body,next)=atom(file,position,end)?;
        let mut flags=[0;4];if next-body!=4{return Err(io::Error::other("Riferimenti media esterni non supportati"));}
        file.read_exact_at(&mut flags,body)?;
        if tag!=*b"url "||flags!=[0,0,0,1]{return Err(io::Error::other("Riferimenti media esterni non supportati"));}
        position=next;
    }
    if position!=end{return Err(io::Error::other("Riferimenti video non validi"));}
    Ok(())
}
fn check_iso_atoms(file:&fs::File,start:u64,end:u64,depth:u8,budget:&mut usize,has_samples:&mut bool,has_movie:&mut bool)->io::Result<()>{
    if depth>8{return Err(io::Error::other("Limite struttura video"));}
    let mut position=start;
    while position<end{
        *budget=budget.checked_sub(1).ok_or_else(||io::Error::other("Limite struttura video"))?;
        let (tag,body,next)=atom(file,position,end)?;
        match &tag{
            b"rmra"|b"rmda"|b"rdrf"|b"cmov"=>return Err(io::Error::other("Video con riferimenti esterni o intestazione compressa non supportato")),
            b"moov"|b"trak"|b"mdia"|b"minf"|b"dinf"=>{
                if tag==*b"moov"&&depth==0{*has_movie=true;}
                check_iso_atoms(file,body,next,depth+1,budget,has_samples,has_movie)?;
            }
            b"dref"=>check_references(file,body,next,budget)?,
            b"mdat" if depth==0&&next>body=>*has_samples=true,
            _=>(),
        }
        position=next;
    }
    Ok(())
}
fn check_media_structure(file:&fs::File,path:&Path,length:u64)->io::Result<()>{
    let ext=path.extension().and_then(|x|x.to_str()).unwrap_or_default().to_ascii_lowercase();
    if matches!(ext.as_str(),"mp4"|"m4v"|"mov"){
        let mut samples=false;let mut movie=false;let mut budget=16_384;
        check_iso_atoms(file,0,length,0,&mut budget,&mut samples,&mut movie)?;
        if !samples||!movie{return Err(io::Error::other("Il video non contiene campioni locali verificabili"));}
    }
    if ext=="mp3"{
        let mut start=0u64;let mut head=[0;10];
        file.read_exact_at(&mut head,0)?;
        if &head[..3]==b"ID3"{
            if head[6..10].iter().any(|b|b&0x80!=0){return Err(io::Error::other("Intestazione audio non valida"));}
            let size=head[6..10].iter().fold(0u64,|acc,&byte|(acc<<7)|u64::from(byte));
            start=10+size+if head[5]&0x10!=0{10}else{0};
        }
        let mut frame=[0;4];file.read_exact_at(&mut frame,start)?;
        if frame[0]!=0xff||frame[1]&0xe0!=0xe0||frame[1]&0x18==0x08||frame[1]&0x06==0||
            frame[2]&0xf0==0||frame[2]&0xf0==0xf0||frame[2]&0x0c==0x0c{
            return Err(io::Error::other("Nessun fotogramma audio MP3 locale verificabile"));
        }
    }
    Ok(())
}
/// GTK's widely deployed GStreamer backend does not implement input streams.
/// A sealed anonymous Linux file gives the backend a seekable filename
/// without copying user media into a persistent or replaceable path.
/// Copy in bounded chunks directly into the descriptor: no whole-file Vec.
pub fn sealed_snapshot(path:&Path,cancel:&AtomicBool)->io::Result<fs::File>{
    if !matches!(kind(path),Some(Kind::Audio|Kind::Video)){return Err(io::Error::other("Formato non supportato"));}
    let start=Instant::now();
    if stopped(cancel,start){return Err(cancelled());}
    let mut source=open_local(path)?;
    let initial=source.metadata()?;
    if initial.len()==0||initial.len()>MAX_MEDIA_BYTES{return Err(io::Error::other("Limite anteprima: 64 MiB"));}
    let fd=unsafe{libc::memfd_create(c"melania-media".as_ptr(),libc::MFD_CLOEXEC|libc::MFD_ALLOW_SEALING)};
    if fd<0{return Err(io::Error::last_os_error());}
    let mut file=unsafe{fs::File::from_raw_fd(fd)};
    let mut chunk=[0;64*1024];
    let mut copied=0u64;
    loop{
        if stopped(cancel,start){return Err(cancelled());}
        let n=source.read(&mut chunk)?;
        if n==0{break;}
        if copied==0&&!supported_signature(&chunk[..n],path){
            return Err(io::Error::other("Contenuto non riconosciuto come media locale"));
        }
        copied+=n as u64;
        if copied>MAX_MEDIA_BYTES{return Err(io::Error::other("Limite anteprima: 64 MiB"));}
        file.write_all(&chunk[..n])?;
    }
    let after=source.metadata()?;
    if initial.len()!=after.len()||initial.mtime()!=after.mtime()||initial.mtime_nsec()!=after.mtime_nsec()||
        initial.ctime()!=after.ctime()||initial.ctime_nsec()!=after.ctime_nsec()||copied!=after.len(){
        return Err(io::Error::other("Il file è cambiato durante la lettura"));
    }
    check_media_structure(&file,path,copied)?;
    let seals=libc::F_SEAL_WRITE|libc::F_SEAL_SHRINK|libc::F_SEAL_GROW|libc::F_SEAL_SEAL;
    if unsafe{libc::fcntl(file.as_raw_fd(),libc::F_ADD_SEALS,seals)}<0{return Err(io::Error::last_os_error());}
    if stopped(cancel,start){return Err(cancelled());}
    Ok(file)
}
#[derive(Default,Debug,PartialEq,Eq)]
pub struct PhotoInfo{pub dimensions:Option<(u32,u32)>,pub make:Option<String>,pub model:Option<String>,pub taken:Option<String>}
fn ascii(value:&[u8])->Option<String>{
    let s=std::str::from_utf8(value.split(|&b|b==0).next()?).ok()?.trim();
    if s.is_empty()||s.len()>128||s.chars().any(|c|c.is_control()){None}else{Some(s.into())}
}
fn exif(tiff:&[u8],info:&mut PhotoInfo){
    let little=match tiff.get(..2){Some(b"II")=>true,Some(b"MM")=>false,_=>return};
    let read16=|offset:usize|->Option<u16>{let b:[u8;2]=tiff.get(offset..offset.checked_add(2)?)?.try_into().ok()?;Some(if little{u16::from_le_bytes(b)}else{u16::from_be_bytes(b)})};
    let read32=|offset:usize|->Option<u32>{let b:[u8;4]=tiff.get(offset..offset.checked_add(4)?)?.try_into().ok()?;Some(if little{u32::from_le_bytes(b)}else{u32::from_be_bytes(b)})};
    if read16(2)!=Some(42){return;}
    let Some(ifd)=read32(4)else{return;};
    let mut dirs=vec![(ifd as usize,false)];
    while let Some((offset,sub))=dirs.pop(){
        let Some(count)=read16(offset)else{continue;};
        for n in 0..usize::from(count).min(256){
            let Some(entry)=offset.checked_add(2).and_then(|o|o.checked_add(n*12))else{break;};
            let Some(tag)=read16(entry)else{break;};
            let Some(ty)=read16(entry+2)else{break;};
            let Some(len)=read32(entry+4)else{break;};
            if !sub&&tag==0x8769&&ty==4&&len==1{
                if let Some(subifd)=read32(entry+8){dirs.push((subifd as usize,true));}
            }
            if ty!=2||len==0||len>129{continue;}
            let value=if len<=4{entry+8}else{let Some(pointer)=read32(entry+8)else{continue;};pointer as usize};
            let Some(end)=value.checked_add(len as usize)else{continue;};
            let Some(text)=tiff.get(value..end).and_then(ascii)else{continue;};
            match tag{
                0x010f if !sub=>info.make=Some(text),
                0x0110 if !sub=>info.model=Some(text),
                0x9003 if sub=>info.taken=Some(text),
                _=>(),
            }
        }
        // Only one primary directory and one distinct EXIF subdirectory.
        dirs.truncate(1);
    }
}
pub fn inspect_photo(data:&[u8])->PhotoInfo{
    let mut info=PhotoInfo::default();
    if data.starts_with(b"\x89PNG\r\n\x1a\n")&&data.get(12..16)==Some(b"IHDR"){
        if let (Some(w),Some(h))=(data.get(16..20),data.get(20..24)){
            let w=u32::from_be_bytes(w.try_into().unwrap());let h=u32::from_be_bytes(h.try_into().unwrap());
            if w>0&&h>0{info.dimensions=Some((w,h));}
        }
        return info;
    }
    if !data.starts_with(&[0xff,0xd8]){return info;}
    let mut p=2;
    while p+4<=data.len(){
        if data[p]!=0xff{break;}
        while data.get(p)==Some(&0xff){p+=1;}
        let Some(&marker)=data.get(p)else{break;};p+=1;
        if matches!(marker,0xd9|0xda){break;}
        if marker==0x01||(0xd0..=0xd7).contains(&marker){continue;}
        let Some(len)=data.get(p..p+2).map(|d|usize::from(u16::from_be_bytes(d.try_into().unwrap())))else{break;};
        if len<2{break;}
        let Some(segment)=data.get(p+2..p+len)else{break;};
        if marker==0xe1&&segment.starts_with(b"Exif\0\0"){exif(&segment[6..],&mut info);}
        if matches!(marker,0xc0..=0xc3|0xc5..=0xc7|0xc9..=0xcb|0xcd..=0xcf)&&segment.len()>=5 {
            let h=u16::from_be_bytes([segment[1],segment[2]]) as u32;
            let w=u16::from_be_bytes([segment[3],segment[4]]) as u32;
            if w>0&&h>0{info.dimensions=Some((w,h));}
        }
        p+=len;
    }
    info
}
pub fn read_photo(path:&Path,cancel:&AtomicBool)->io::Result<PhotoInfo>{
    if kind(path)!=Some(Kind::Photo)||cancel.load(Ordering::Acquire){return Err(cancelled());}
    let start=Instant::now();let mut file=open_local(path)?;
    let mut bytes=Vec::new();let mut chunk=[0;8192];
    while bytes.len()<MAX_PHOTO_BYTES{
        if stopped(cancel,start){return Err(cancelled());}
        let amount=chunk.len().min(MAX_PHOTO_BYTES-bytes.len());
        let n=file.read(&mut chunk[..amount])?;if n==0{break;}bytes.extend_from_slice(&chunk[..n]);
    }
    Ok(inspect_photo(&bytes))
}
#[cfg(test)]
mod tests{
    use super::*;
    #[test]fn mount_selection_rejects_network_and_unknown(){
        let mounts=b"12 1 0:27 / / rw - ext4 /dev/x rw\n24 12 0:35 / /mnt/remote\\040space rw - nfs server:/foo rw\n";
        assert_eq!(local_mount_id(mounts,Path::new("/home/u/a.mp4")),Some(12));
        assert_eq!(local_mount_id(mounts,Path::new("/mnt/remote space/a.mp4")),None);
    }
    #[test]fn actual_signatures_not_extensions(){
        assert!(!supported_signature(b"#EXTM3U\nhttps://example.invalid",Path::new("x.mp4")));
        assert!(!supported_signature(b"RIFFabcdAVI ",Path::new("x.wav")));
        assert!(supported_signature(b"RIFFabcdWAVE",Path::new("x.wav")));
        assert!(supported_signature(&[0x1a,0x45,0xdf,0xa3],Path::new("x.webm")));
    }
    #[test]fn iso_media_requires_local_samples_and_self_contained_references(){
        fn boxed(name:&[u8;4],payload:&[u8])->Vec<u8>{
            let mut out=((payload.len()+8) as u32).to_be_bytes().to_vec();out.extend(name);out.extend(payload);out
        }
        fn movie(flags:[u8;4])->Vec<u8>{
            let mut references=vec![0,0,0,0,0,0,0,1];
            references.extend(boxed(b"url ",&flags));
            let dref=boxed(b"dref",&references);let dinf=boxed(b"dinf",&dref);
            let minf=boxed(b"minf",&dinf);let mdia=boxed(b"mdia",&minf);
            let trak=boxed(b"trak",&mdia);let moov=boxed(b"moov",&trak);
            let mut file=boxed(b"ftyp",b"isom");file.extend(moov);file.extend(boxed(b"mdat",b"fixture"));file
        }
        let root=std::env::temp_dir().join(format!("melania-media-iso-{}",std::process::id()));
        fs::create_dir(&root).unwrap();let path=root.join("local.mp4");
        fs::write(&path,movie([0,0,0,1])).unwrap();
        assert!(sealed_snapshot(&path,&AtomicBool::new(false)).is_ok());
        fs::write(&path,movie([0,0,0,0])).unwrap();
        assert!(sealed_snapshot(&path,&AtomicBool::new(false)).is_err());
        fs::write(&path,boxed(b"ftyp",b"isom")).unwrap();
        assert!(sealed_snapshot(&path,&AtomicBool::new(false)).is_err());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]fn bounded_photo_metadata_and_malformed_exif(){
        let mut png=b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR".to_vec();png.extend([0,0,0,128,0,0,0,64]);
        assert_eq!(inspect_photo(&png).dimensions,Some((128,64)));
        let mut tiff=b"II*\0\x08\0\0\0\x03\0".to_vec();
        // Three primary tags. Inline strings and a subIFD pointer.
        tiff.extend([0x0f,1,2,0,4,0,0,0,b'A',b'B',b'C',0]);
        tiff.extend([0x10,1,2,0,4,0,0,0,b'C',b'A',b'M',0]);
        tiff.extend([0x69,0x87,4,0,1,0,0,0,46,0,0,0]);
        tiff.extend([1,0,3,0x90,2,0,4,0,0,0,b'1',b'2',b'3',0]);
        let mut info=PhotoInfo::default();exif(&tiff,&mut info);
        assert_eq!(info.make.as_deref(),Some("ABC"));assert_eq!(info.model.as_deref(),Some("CAM"));
        assert_eq!(info.taken.as_deref(),Some("123"));
        for len in 0..tiff.len(){exif(&tiff[..len],&mut PhotoInfo::default());}
    }
    #[test]fn real_local_snapshot_refuses_symlink_and_limit(){
        let root=std::env::temp_dir().join(format!("melania-media-{}",std::process::id()));
        fs::create_dir(&root).unwrap();
        let a=root.join("a.wav");fs::write(&a,b"RIFFabcdWAVE").unwrap();
        let stop=AtomicBool::new(false);
        let mut sealed=sealed_snapshot(&a,&stop).unwrap();
        assert_eq!(fs::read(format!("/proc/self/fd/{}",sealed.as_raw_fd())).unwrap(),b"RIFFabcdWAVE");
        assert!(sealed.write_all(b"changed").is_err());
        let link=root.join("b.wav");std::os::unix::fs::symlink(&a,&link).unwrap();
        assert!(sealed_snapshot(&link,&stop).is_err());
        let large=root.join("large.wav");fs::File::create(&large).unwrap().set_len(MAX_MEDIA_BYTES+1).unwrap();
        assert!(sealed_snapshot(&large,&stop).is_err());
        stop.store(true,Ordering::Release);assert!(sealed_snapshot(&a,&stop).is_err());
        fs::remove_dir_all(root).unwrap();
    }
}
