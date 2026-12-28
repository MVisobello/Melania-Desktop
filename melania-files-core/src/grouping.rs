//! Stable visual groups derived from listed metadata, never file contents.
use super::Entry;
#[derive(Clone,Copy,Debug,Eq,PartialEq,Ord,PartialOrd)]
pub enum FileGroup {
    Folders,Documents,Spreadsheets,Presentations,Images,Audio,Video,Archives,Links,Other,
}
impl FileGroup{
    pub fn label(self)->&'static str{match self{
        Self::Folders=>"Cartelle",Self::Documents=>"Documenti",Self::Spreadsheets=>"Fogli di calcolo",
        Self::Presentations=>"Presentazioni",Self::Images=>"Immagini",Self::Audio=>"Audio",Self::Video=>"Video",
        Self::Archives=>"Archivi",Self::Links=>"Collegamenti",Self::Other=>"Altri file",
    }}
    pub fn entry(entry:&Entry)->Self{
        if entry.is_directory{return Self::Folders;}
        if entry.is_symlink{return Self::Links;}
        if entry.is_picture{return Self::Images;}
        match entry.path.extension().and_then(|s|s.to_str()).unwrap_or("").to_ascii_lowercase().as_str(){
            "pdf"|"txt"|"md"|"odt"|"doc"|"docx"|"rtf"|"epub"|"djvu"=>Self::Documents,
            "ods"|"xls"|"xlsx"|"csv"|"tsv"=>Self::Spreadsheets,
            "odp"|"ppt"|"pptx"=>Self::Presentations,
            "mp3"|"flac"|"ogg"|"wav"|"m4a"|"aac"|"opus"=>Self::Audio,
            "mp4"|"mkv"|"webm"|"avi"|"mov"|"m4v"=>Self::Video,
            "zip"|"7z"|"tar"|"gz"|"xz"|"rar"|"bz2"|"zst"=>Self::Archives,
            _=>Self::Other,
        }
    }
}
/// Stable grouping preserves the already-chosen Name/Modified/Size/Type
/// ordering and direction within each group. Folders remain first.
pub fn group_by_type(entries:&mut [Entry]){
    entries.sort_by_key(FileGroup::entry);
}
#[cfg(test)]mod tests{
    use super::*;
    use std::path::PathBuf;
    fn entry(name:&str,is_directory:bool,is_picture:bool)->Entry{
        Entry{path:PathBuf::from(name),name:name.to_string(),is_directory,is_picture,is_symlink:false,size:0,modified:None}
    }
    #[test]fn groups_stable_preserve_order(){
        let mut entries=vec![entry("z.pdf",false,false),entry("clip.mp4",false,false),entry("a.docx",false,false),
            entry("foto.jpg",false,true),entry("Home",true,false),entry("notes.zip",false,false)];
        group_by_type(&mut entries);
        let names=entries.iter().map(|e|e.name.as_str()).collect::<Vec<_>>();
        assert_eq!(names,["Home","z.pdf","a.docx","foto.jpg","clip.mp4","notes.zip"]);
    }
}
