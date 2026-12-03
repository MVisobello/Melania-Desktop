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

pub const CATEGORIES:&[&str]=&["Tutte le categorie","Internet","Ufficio","Grafica",
    "Multimedia","Giochi","Accessori","Sviluppo","Sistema","Altro","Recenti"];
pub const RECENT_CATEGORY:usize=10;

pub fn category(value:&str)->usize{
    let values=value.split(';').collect::<Vec<_>>();
    [(&["Network"][..],1),(&["Office"],2),(&["Graphics"],3),
     (&["AudioVideo","Audio","Video"],4),(&["Game"],5),(&["Utility"],6),
     (&["Development"],7),(&["Settings","System"],8)].into_iter()
        .find_map(|(keys,index)|keys.iter().any(|key|values.contains(key)).then_some(index))
        .unwrap_or(9)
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
        assert_eq!(category("GTK;AudioVideo;Player;"),4);
        assert_eq!(category("System;Settings;"),8);
        assert_eq!(category("NoNetwork;"),9);
        assert_eq!(category(""),9);
    }
}
