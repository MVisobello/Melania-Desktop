//! Desktop filesystem and selection model, deliberately independent of GTK.
//! No file is removed or replaced by any operation in this crate.
use std::{collections::BTreeSet, fs, io, path::{Path, PathBuf}};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DesktopItem {
    pub path: PathBuf,
    pub name: String,
    pub is_directory: bool,
    pub is_symlink: bool,
}

/// A non-recursive bounded listing. Symbolic links are never followed here.
pub fn list_desktop(dir: &Path, limit: usize, show_hidden: bool) -> io::Result<Vec<DesktopItem>> {
    if limit == 0 { return Ok(Vec::new()); }
    // Keep only the first N sorted entries, rather than accumulating every
    // item from a potentially enormous user directory in memory.
    let mut items: Vec<DesktopItem> = Vec::with_capacity(limit.min(1024));
    let compare = |a: &DesktopItem, b: &DesktopItem| {
        b.is_directory.cmp(&a.is_directory)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
            .then_with(|| a.name.cmp(&b.name))
    };
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if !show_hidden && name.starts_with('.') { continue; }
        let path = entry.path();
        // Entries can disappear between readdir and metadata during drag/drop.
        let metadata = match fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err),
        };
        let item = DesktopItem {
            path, name, is_directory: metadata.is_dir(),
            is_symlink: metadata.file_type().is_symlink(),
        };
        let index = items.binary_search_by(|other| compare(other, &item))
            .unwrap_or_else(|index| index);
        if index < limit {
            items.insert(index, item);
            if items.len() > limit { items.pop(); }
        }
    }
    Ok(items)
}

/// Creates a new folder using atomic `mkdir`, never overwriting any existing
/// file, symlink or directory with the candidate name. Does not create `dir`.
pub fn create_unique_folder(dir: &Path) -> io::Result<PathBuf> {
    if !dir.is_dir() { return Err(io::Error::new(io::ErrorKind::NotFound, "Cartella Scrivania non disponibile")); }
    for n in 1..=10_000usize {
        let name = if n == 1 { "Nuova cartella".to_owned() } else { format!("Nuova cartella ({n})") };
        let candidate = dir.join(name);
        match fs::create_dir(&candidate) {
            Ok(()) => return Ok(candidate),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists, "Troppe cartelle con lo stesso nome"))
}

/// Selection keys are full paths, not transient indices in the icon grid.
#[derive(Debug, Default, Clone)]
pub struct Selection { selected: BTreeSet<PathBuf> }
impl Selection {
    pub fn select(&mut self, path: PathBuf, additive: bool) {
        if !additive { self.selected.clear(); self.selected.insert(path); }
        else if !self.selected.remove(&path) { self.selected.insert(path); }
    }
    /// Replace the selection with the drag rectangle's hits plus the initial
    /// Ctrl-drag selection. Recomputing from baseline avoids sticky icons.
    pub fn rubberband(&mut self, baseline:&Selection, hits:impl IntoIterator<Item=PathBuf>) {
        self.selected=baseline.selected.clone();
        self.selected.extend(hits);
    }
    pub fn clear(&mut self) { self.selected.clear(); }
    pub fn is_selected(&self, path: &Path) -> bool { self.selected.contains(path) }
    pub fn len(&self) -> usize { self.selected.len() }
    pub fn paths(&self) -> impl Iterator<Item = &PathBuf> { self.selected.iter() }
    pub fn retain_existing(&mut self) { self.selected.retain(|p| p.exists()); }
}

/// Make a local filesystem link without overwriting another desktop item.
/// No shell or desktop-entry command is generated.
#[cfg(unix)]
pub fn create_shortcut(directory:&Path,target:&Path)->io::Result<PathBuf>{
    if !target.is_absolute() || !target.exists(){
        return Err(io::Error::new(io::ErrorKind::NotFound,"Destinazione non disponibile"));
    }
    let name=target.file_name().unwrap_or_else(||std::ffi::OsStr::new("Computer"));
    for n in 1..=1000 {
        let mut filename=name.to_os_string();
        filename.push(if n==1{" - Collegamento".to_owned()}else{format!(" - Collegamento ({n})")});
        let path=directory.join(filename);
        match std::os::unix::fs::symlink(target,&path){
            Ok(())=>return Ok(path),
            Err(error) if error.kind()==io::ErrorKind::AlreadyExists=>continue,
            Err(error)=>return Err(error),
        }
    }
    Err(io::Error::new(io::ErrorKind::AlreadyExists,"Troppi collegamenti"))
}

/// Store only the ordering of filenames, never executable commands or
/// absolute paths. Hex encoding preserves arbitrary Unix filenames.
#[cfg(unix)]
pub fn save_icon_order(path:&Path, directory:&Path, order:&[PathBuf])->io::Result<()>{
    use std::{io::Write,os::unix::{ffi::OsStrExt,fs::OpenOptionsExt}};
    if let Some(parent)=path.parent(){fs::create_dir_all(parent)?;}
    let temp=path.with_extension(format!("tmp-{}",std::process::id()));
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&temp)?;
    let result=(||{
        for item in order.iter().take(72){
            if item.parent()!=Some(directory){continue;}
            if let Some(name)=item.file_name(){
                for byte in name.as_bytes(){write!(file,"{byte:02x}")?;}
                writeln!(file)?;
            }
        }
        file.sync_all()?;drop(file);fs::rename(&temp,path)
    })();
    if result.is_err(){let _=fs::remove_file(&temp);}
    result
}
#[cfg(unix)]
pub fn load_icon_order(path:&Path,directory:&Path)->Vec<PathBuf>{
    use std::{io::Read,os::unix::ffi::OsStringExt};
    let Ok(file)=fs::File::open(path) else{return Vec::new()};
    let mut bytes=Vec::new();
    if file.take(40_001).read_to_end(&mut bytes).is_err()||bytes.len()>40_000{return Vec::new();}
    let Ok(text)=String::from_utf8(bytes) else{return Vec::new()};
    let mut seen=BTreeSet::new();
    text.lines().take(72).filter_map(|line|{
        if line.is_empty()||line.len()>510||line.len()%2!=0||!line.is_ascii(){return None;}
        let name=(0..line.len()).step_by(2).map(|i|u8::from_str_radix(&line[i..i+2],16)).collect::<Result<Vec<_>,_>>().ok()?;
        if name.contains(&0)||name.contains(&b'/')||name==b"."||name==b".."{return None;}
        let item=directory.join(std::ffi::OsString::from_vec(name));
        seen.insert(item.clone()).then_some(item)
    }).collect()
}

/// Logical pixel positions, relative to the desktop's icon area.
pub type IconPositions=std::collections::BTreeMap<PathBuf,(i32,i32)>;
pub fn clamp_icon_position(x:i32,y:i32,width:i32,height:i32)->(i32,i32){
    (x.clamp(0,width.saturating_sub(116).max(0)),y.clamp(0,height.saturating_sub(118).max(0)))
}
/// Translate a selection as a rigid group, clamping the whole bounding
/// rectangle rather than individual icons. Reject collisions atomically.
pub fn translate_icon_group(visible:&IconPositions,group:&BTreeSet<PathBuf>,anchor:&Path,
    target:(i32,i32),width:i32,height:i32)->Option<IconPositions>{
    if group.is_empty()||group.len()>72||!group.contains(anchor){return None;}
    let &(ax,ay)=visible.get(anchor)?;
    let points=group.iter().map(|p|visible.get(p).copied()).collect::<Option<Vec<_>>>()?;
    let min_x=points.iter().map(|p|p.0).min()?;let max_x=points.iter().map(|p|p.0).max()?;
    let min_y=points.iter().map(|p|p.1).min()?;let max_y=points.iter().map(|p|p.1).max()?;
    let max_dx=width.saturating_sub(116).max(0)-max_x;
    let max_dy=height.saturating_sub(118).max(0)-max_y;
    if -min_x>max_dx||-min_y>max_dy{return None;}
    let dx=target.0.saturating_sub(ax).clamp(-min_x,max_dx);
    let dy=target.1.saturating_sub(ay).clamp(-min_y,max_dy);
    let mut result=visible.clone();
    for p in group{
        let &(x,y)=visible.get(p)?;
        let dest=(x+dx,y+dy);
        if visible.iter().any(|(other,&(a,b))|!group.contains(other)&&(a-dest.0).abs()<116&&(b-dest.1).abs()<118){return None;}
        result.insert(p.clone(),dest);
    }
    Some(result)
}

#[cfg(unix)]
pub fn load_icon_positions(path:&Path,directory:&Path)->IconPositions{
    use std::{io::Read,os::unix::ffi::OsStringExt};
    let Ok(file)=fs::File::open(path) else{return IconPositions::new()};
    let mut text=String::new();
    if file.take(48_001).read_to_string(&mut text).is_err()||text.len()>48_000{return IconPositions::new();}
    text.lines().take(72).filter_map(|line|{
        let mut fields=line.split_whitespace();
        let name=fields.next()?;let x=fields.next()?.parse::<i32>().ok()?;let y=fields.next()?.parse::<i32>().ok()?;
        if fields.next().is_some()||name.is_empty()||name.len()>510||name.len()%2!=0||!name.is_ascii()||
           !(0..=32768).contains(&x)||!(0..=32768).contains(&y){return None;}
        let name=(0..name.len()).step_by(2).map(|i|u8::from_str_radix(&name[i..i+2],16)).collect::<Result<Vec<_>,_>>().ok()?;
        if name.contains(&0)||name.contains(&b'/')||name==b"."||name==b".."{return None;}
        Some((directory.join(std::ffi::OsString::from_vec(name)),(x,y)))
    }).collect()
}
#[cfg(unix)]
pub fn save_icon_positions(path:&Path,directory:&Path,positions:&IconPositions)->io::Result<()>{
    use std::{io::Write,os::unix::{ffi::OsStrExt,fs::OpenOptionsExt}};
    if let Some(parent)=path.parent(){fs::create_dir_all(parent)?;}
    let temp=path.with_extension(format!("tmp-{}",std::process::id()));
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&temp)?;
    let result=(||{
        for (item,(x,y)) in positions.iter().take(72){
            if item.parent()!=Some(directory)||!(0..=32768).contains(x)||!(0..=32768).contains(y){continue;}
            if let Some(name)=item.file_name(){
                for byte in name.as_bytes(){write!(file,"{byte:02x}")?;}
                writeln!(file," {x} {y}")?;
            }
        }
        file.sync_all()?;drop(file);fs::rename(&temp,path)
    })();
    if result.is_err(){let _=fs::remove_file(&temp);}
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    static COUNTER: AtomicUsize = AtomicUsize::new(0);
    struct TestDir(PathBuf);
    impl TestDir { fn new() -> Self {
        let path = std::env::temp_dir().join(format!("melania-desktop-core-{}-{}",std::process::id(),COUNTER.fetch_add(1,Ordering::Relaxed)));
        fs::create_dir(&path).unwrap(); Self(path)
    }}
    impl Drop for TestDir { fn drop(&mut self) { let _=fs::remove_dir_all(&self.0); } }

    #[test] fn group_move_keeps_offsets_and_rejects_collisions(){
        let a=PathBuf::from("/a");let b=PathBuf::from("/b");let c=PathBuf::from("/c");
        let positions=IconPositions::from([(a.clone(),(0,0)),(b.clone(),(0,118)),(c.clone(),(348,0))]);
        let group=BTreeSet::from([a.clone(),b.clone()]);
        let moved=translate_icon_group(&positions,&group,&a,(116,50),600,400).unwrap();
        assert_eq!(moved[&a],(116,50));assert_eq!(moved[&b],(116,168));assert_eq!(moved[&c],(348,0));
        assert!(translate_icon_group(&positions,&group,&a,(348,0),600,400).is_none());
        let clamped=translate_icon_group(&positions,&group,&a,(-100,900),600,400).unwrap();
        assert_eq!(clamped[&b],(0,282));assert_eq!(clamped[&a],(0,164));
        assert!(translate_icon_group(&positions,&group,&a,(0,0),600,200).is_none());
    }
    #[test] fn free_positions_roundtrip_and_clamp(){
        let t=TestDir::new();let path=t.0.join("positions");let item=t.0.join("a b");
        let positions=IconPositions::from([(item.clone(),(400,200))]);
        save_icon_positions(&path,&t.0,&positions).unwrap();
        assert_eq!(load_icon_positions(&path,&t.0),positions);
        assert_eq!(clamp_icon_position(400,200,300,150),(184,32));
        assert_eq!(clamp_icon_position(-9,-1,50,50),(0,0));
        fs::write(&path,"2e2e 1 1\n2f 1 1\n61 -1 1\n").unwrap();
        assert!(load_icon_positions(&path,&t.0).is_empty());
    }
    #[test] fn rubberband_recomputes_from_baseline(){
        let mut selected=Selection::default();selected.select("/a".into(),false);
        let baseline=selected.clone();
        selected.rubberband(&baseline,["/b".into(),"/c".into()]);
        assert_eq!(selected.len(),3);
        selected.rubberband(&baseline,["/b".into()]);
        assert_eq!(selected.len(),2);assert!(!selected.is_selected(Path::new("/c")));
    }
    #[test] fn shortcut_is_unique_and_keeps_target(){
        let t=TestDir::new();let target=t.0.join("original");fs::write(&target,b"keep").unwrap();
        let a=create_shortcut(&t.0,&target).unwrap();let b=create_shortcut(&t.0,&target).unwrap();
        assert_ne!(a,b);assert_eq!(fs::read_link(a).unwrap(),target);assert_eq!(fs::read(target).unwrap(),b"keep");
    }
    #[test] fn order_roundtrips_and_rejects_traversal(){
        let t=TestDir::new();let path=t.0.join("order");let order=vec![t.0.join("second"),t.0.join("first")];
        save_icon_order(&path,&t.0,&order).unwrap();assert_eq!(load_icon_order(&path,&t.0),order);
        fs::write(&path,"2e2e\n2f657463\n6669727374\n6669727374\n").unwrap();
        assert_eq!(load_icon_order(&path,&t.0),vec![t.0.join("first")]);
    }
    #[test] fn makes_folders_without_overwriting_files() {
        let t=TestDir::new(); fs::write(t.0.join("Nuova cartella"), b"important").unwrap();
        let folder=create_unique_folder(&t.0).unwrap();
        assert_eq!(folder.file_name().unwrap().to_str().unwrap(),"Nuova cartella (2)");
        assert!(folder.is_dir()); assert_eq!(fs::read(t.0.join("Nuova cartella")).unwrap(),b"important");
        assert_eq!(create_unique_folder(&t.0).unwrap().file_name().unwrap().to_str().unwrap(),"Nuova cartella (3)");
    }
    #[test] fn simultaneous_creation_never_collides() {
        let t=TestDir::new();
        let jobs=(0..12).map(|_|{let dir=t.0.clone();std::thread::spawn(move||create_unique_folder(&dir).unwrap())}).collect::<Vec<_>>();
        let unique=jobs.into_iter().map(|j|j.join().unwrap()).collect::<BTreeSet<_>>();
        assert_eq!(unique.len(),12); assert!(unique.iter().all(|p|p.is_dir()));
    }
    #[test] fn sorting_is_stable_and_hidden_files_are_hidden() {
        let t=TestDir::new(); fs::create_dir(t.0.join("Z folder")).unwrap();
        fs::write(t.0.join("b.txt"),b"b").unwrap();fs::write(t.0.join("A.txt"),b"a").unwrap();
        fs::write(t.0.join(".secret"),b"private").unwrap();
        let items=list_desktop(&t.0,2,false).unwrap();
        assert_eq!(items.iter().map(|i|i.name.as_str()).collect::<Vec<_>>(),vec!["Z folder","A.txt"]);
        assert_eq!(list_desktop(&t.0,100,true).unwrap().len(),4);
    }
    #[test] fn select_replaces_and_control_click_toggles() {
        let mut s=Selection::default();
        s.select("/tmp/a".into(),false);s.select("/tmp/b".into(),true);
        assert_eq!(s.len(),2);s.select("/tmp/a".into(),true);
        assert_eq!(s.len(),1); assert!(s.is_selected(Path::new("/tmp/b")));
        s.select("/tmp/c".into(),false); assert_eq!(s.len(),1);
        assert!(s.is_selected(Path::new("/tmp/c")));
    }
    #[cfg(unix)]
    #[test] fn symlink_is_not_treated_as_directory() {
        let t=TestDir::new();fs::create_dir(t.0.join("real")).unwrap();
        std::os::unix::fs::symlink(t.0.join("real"),t.0.join("shortcut")).unwrap();
        let items=list_desktop(&t.0,10,false).unwrap();
        let link=items.iter().find(|i|i.name=="shortcut").unwrap();
        assert!(link.is_symlink);assert!(!link.is_directory);
    }
}
