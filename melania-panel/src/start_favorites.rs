//! Small, ordered, per-user Start list. Desktop IDs are data, never commands.
use std::{fs,io::{self,Write},os::unix::fs::OpenOptionsExt,path::{Path,PathBuf}};

pub const LIMIT:usize=8;
const SEEDS:&[&str]=&["melania-files","melania-settings","org.mozilla.firefox.desktop",
    "firefox.desktop","org.gnome.Calculator.desktop","org.gnome.Terminal.desktop",
    "org.xfce.Terminal.desktop","xed.desktop","org.gnome.TextEditor.desktop"];

fn path()->Option<PathBuf>{melania_config::config_path().ok().map(|p|p.with_file_name("start-favorites"))}
fn read(path:&Path)->Option<Vec<String>>{
    if fs::metadata(path).ok()?.len()>4096 {return Some(Vec::new());}
    let mut ids=Vec::new();
    for id in fs::read_to_string(path).ok()?.lines().filter(|id|crate::start_history::valid_id(id)){
        if !ids.iter().any(|entry|entry==id){ids.push(id.to_owned());}
        if ids.len()==LIMIT {break;}
    }
    Some(ids)
}

pub fn load(resolve:impl Fn(&str)->bool)->Vec<String>{
    if let Some(ids)=path().as_deref().and_then(read){
        return ids.into_iter().filter(|id|resolve(id)).collect();
    }
    SEEDS.iter().copied().filter(|id|resolve(id)).take(6).map(str::to_owned).collect()
}
pub fn persist(ids:&[String])->io::Result<()>{
    let path=path().ok_or_else(||io::Error::new(io::ErrorKind::NotFound,"Preferenze non disponibili"))?;
    if let Some(dir)=path.parent(){fs::create_dir_all(dir)?;}
    let temp=path.with_extension(format!("tmp-{}",std::process::id()));
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&temp)?;
    let result=(||{
        for id in ids.iter().take(LIMIT).filter(|id|crate::start_history::valid_id(id)){
            writeln!(file,"{id}")?;
        }
        file.sync_all()?;
        drop(file);
        fs::rename(&temp,&path)
    })();
    if result.is_err(){let _=fs::remove_file(&temp);}
    result
}

pub fn move_by(ids:&mut [String],id:&str,delta:isize)->bool{
    let Some(index)=ids.iter().position(|x|x==id) else{return false;};
    let Some(other)=index.checked_add_signed(delta) else{return false;};
    if other>=ids.len(){return false;}
    ids.swap(index,other);
    true
}

// Menu groups from Linux Mint Cinnamon's cinnamon-applications.menu.
// Category indexes also identify the bits in an application's group mask.
pub const CATEGORIES:&[(&str,&str)]=&[
    ("Tutte le app","view-grid-symbolic"),
    ("Accessori","applications-accessories"),
    ("Accesso universale","preferences-desktop-accessibility"),
    ("Programmazione","applications-development"),
    ("Istruzione","applications-education"),
    ("Giochi","applications-games"),
    ("Grafica","applications-graphics"),
    ("Internet","applications-internet"),
    ("Audio e video","applications-multimedia"),
    ("Ufficio","applications-office"),
    ("Scienza","applications-science"),
    ("Strumenti di sistema","applications-system"),
    ("Altro","applications-other"),
    ("Wine","wine"),
    ("Preferenze","preferences-system"),
    ("Amministrazione","system-software-update"),
    ("Recenti","document-open-recent-symbolic"),
];
pub const RECENT_CATEGORY:usize=16;
pub const SYSTEM_TOOLS:usize=1<<11;
pub const PREFERENCES:usize=1<<14;

pub fn category(value:&str,id:Option<&str>)->usize{
    let keys=value.split(';');
    let has=|key:&str|keys.clone().any(|token|token==key);
    let accessibility=has("Accessibility");
    let settings=has("Settings");
    let system=has("System");
    let science=has("Science");
    let groups=[
        (1,has("Utility") && !accessibility && !system),
        (2,accessibility && !settings),
        (3,has("Development") || id==Some("emacs.desktop")),
        (4,has("Education") && !science),
        (5,has("Game")),
        (6,has("Graphics")),
        (7,has("Network")),
        (8,has("AudioVideo") || has("Audio") || has("Video")),
        (9,has("Office")),
        (10,science),
        (13,has("Wine")),
        (14,settings && !system),
        (15,system),
    ];
    let mask=groups.into_iter().fold(0,|mask,(index,active)| if active {mask|(1<<index)}else{mask});
    if mask==0 && !has("Core") && !settings && !has("Screensaver") {1<<12} else {mask}
}

#[cfg(test)]
mod tests{
    use super::*;
    #[test] fn reorder_stays_bounded(){
        let mut ids=["a".to_owned(),"b".to_owned(),"c".to_owned()];
        assert!(!move_by(&mut ids,"a",-1));
        assert!(move_by(&mut ids,"b",1));
        assert_eq!(ids,["a","c","b"]);
        assert!(!move_by(&mut ids,"b",1));
        assert!(!move_by(&mut ids,"missing",-1));
    }
    #[test] fn category_tokens_are_exact(){
        assert_eq!(category("GTK;AudioVideo;Player;",None),1<<8);
        assert_eq!(category("System;Settings;",None),1<<15);
        assert_eq!(category("NoNetwork;",None),1<<12);
        assert_eq!(category("",None),1<<12);
        assert_eq!(category("Core;Screensaver;",None),0);
    }
    #[test] fn cinnamon_exclusions_and_multiple_groups(){
        assert_eq!(category("Utility;Accessibility;",None),1<<2);
        assert_eq!(category("Education;Science;Graphics;",None),(1<<10)|(1<<6));
        assert_eq!(category("Utility;",Some("emacs.desktop")),(1<<1)|(1<<3));
        assert_eq!(category("Settings;Accessibility;",None),PREFERENCES);
        assert_eq!(CATEGORIES[RECENT_CATEGORY].0,"Recenti");
    }
}
