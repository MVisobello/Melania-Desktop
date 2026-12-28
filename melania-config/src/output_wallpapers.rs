//! Optional monitor wallpaper settings, stored separately from shell preferences.
//! Output keys refer to connector plus reported hardware information, never list
//! position. Without an unambiguous connector, use the common wallpaper.
use std::{collections::BTreeMap, fs, io::{self, Read, Write}, path::Path};
use std::os::unix::fs::OpenOptionsExt;

pub const MAX_OUTPUTS: usize = 8;
const MAX_CONFIG: u64 = 24 * 1024;
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode { #[default] Common, PerOutput, Span }
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OutputWallpapers { pub mode: Mode, pub images: BTreeMap<String, String> }

/// Key is connector-bound, not an EDID serial or an immutable hardware ID.
pub fn output_key(connector: Option<&str>, manufacturer: Option<&str>, model: Option<&str>, mm: (i32,i32)) -> Option<String> {
    let c = connector.filter(|s| !s.is_empty())?;
    let key = format!("{c}\0{}\0{}\0{}x{}", manufacturer.unwrap_or(""), model.unwrap_or(""), mm.0, mm.1);
    if key.len() > 200 { return None; }
    Some(key.as_bytes().iter().map(|b| format!("{b:02x}")).collect())
}
pub fn valid_key(key: &str) -> bool {
    !key.is_empty() && key.len() <= 400 && key.len() % 2 == 0 &&
        key.bytes().all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(&c))
}
pub fn valid_image_path(path: &str) -> bool {
    !path.is_empty() && path.len() <= 1024 && path.trim()==path &&
        Path::new(path).is_absolute() && !path.chars().any(char::is_control) &&
        Path::new(path).extension().and_then(|s|s.to_str()).is_some_and(|ext|
            matches!(ext.to_ascii_lowercase().as_str(),"png"|"jpg"|"jpeg"|"webp"|"bmp"))
}
impl OutputWallpapers {
    pub fn from_text(text: &str) -> Self {
        let mut result = Self::default();
        for line in text.lines() {
            if let Some(value) = line.strip_prefix("mode=") {
                result.mode = match value { "per-output"=>Mode::PerOutput, "span"=>Mode::Span, _=>Mode::Common };
            } else if let Some((key,value)) = line.strip_prefix("output.").and_then(|s| s.split_once('=')) {
                if valid_key(key) && valid_image_path(value) &&
                    (result.images.contains_key(key) || result.images.len()<MAX_OUTPUTS) {
                    result.images.insert(key.into(),value.into());
                }
            }
        }
        result
    }
    pub fn to_text(&self) -> String {
        let mut text = format!("# Melania monitor wallpapers v1\nmode={}\n", match self.mode {
            Mode::Common=>"common", Mode::PerOutput=>"per-output", Mode::Span=>"span"
        });
        for (key,value) in self.images.iter().filter(|(k,v)|valid_key(k)&&valid_image_path(v)).take(MAX_OUTPUTS) {
            text.push_str(&format!("output.{key}={value}\n"));
        }
        text
    }
}
pub fn load() -> io::Result<OutputWallpapers> {
    let path=super::config_path()?.with_file_name("wallpaper-outputs.conf");
    match fs::symlink_metadata(&path){
        Ok(m) if m.is_file()&&!m.file_type().is_symlink()&&m.len()<=MAX_CONFIG=>{},
        Err(e) if e.kind()==io::ErrorKind::NotFound=>return Ok(OutputWallpapers::default()),
        _=>return Err(io::Error::other("invalid monitor wallpaper configuration")),
    }
    match fs::File::open(path) {
        Ok(file) => {
            if !file.metadata()?.is_file() { return Err(io::Error::other("not a file")); }
            let mut text=String::new();
            file.take(MAX_CONFIG+1).read_to_string(&mut text)?;
            if text.len() as u64>MAX_CONFIG { return Err(io::Error::other("wallpaper settings too large")); }
            Ok(OutputWallpapers::from_text(&text))
        },
        Err(e) if e.kind()==io::ErrorKind::NotFound=>Ok(OutputWallpapers::default()),
        Err(e)=>Err(e)
    }
}
pub fn save(config:&OutputWallpapers)->io::Result<()> {
    let path=super::config_path()?.with_file_name("wallpaper-outputs.conf");
    if let Some(parent)=path.parent(){fs::create_dir_all(parent)?;}
    let tmp=path.with_extension(format!("tmp.{}",std::process::id()));
    let mut file=fs::OpenOptions::new().create_new(true).write(true).mode(0o600).open(&tmp)?;
    let result=(||{file.write_all(config.to_text().as_bytes())?;file.sync_all()?;fs::rename(&tmp,path)})();
    if result.is_err(){let _=fs::remove_file(tmp);}
    result
}
#[cfg(feature="gtk-font")]
pub fn monitor_key(monitor:&gtk::gdk::Monitor)->Option<String> {
    use gtk::prelude::*;
    output_key(monitor.connector().as_deref(),monitor.manufacturer().as_deref(),monitor.model().as_deref(),(monitor.width_mm(),monitor.height_mm()))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rect { pub x:i32,pub y:i32,pub width:i32,pub height:i32 }
impl Rect {
    pub fn valid(self)->bool { self.width>0 && self.height>0 && self.width<=8192 && self.height<=8192 && self.x.unsigned_abs()<=32768 && self.y.unsigned_abs()<=32768 }
}
/// Logical desktop union, supporting negative origins and different scales.
pub fn bounds(rects:&[Rect])->Option<Rect> {
    if rects.is_empty() || rects.len()>MAX_OUTPUTS || rects.iter().any(|r|!r.valid()) ||
        rects.iter().map(|r|i64::from(r.width)*i64::from(r.height)).sum::<i64>()>32_000_000 {return None;}
    let left=rects.iter().map(|r|r.x).min()?;
    let top=rects.iter().map(|r|r.y).min()?;
    let right=rects.iter().map(|r|r.x+r.width).max()?;
    let bottom=rects.iter().map(|r|r.y+r.height).max()?;
    let out=Rect{x:left,y:top,width:right-left,height:bottom-top};
    (out.valid() && i64::from(out.width)*i64::from(out.height)<=32_000_000).then_some(out)
}
/// Transform from source image coordinates to the entire logical desktop.
/// For each output subtract its origin from the resulting offsets.
pub fn span_transform(bounds:Rect, image:(i32,i32), fit:&str)->Option<(f64,f64,f64,f64)> {
    if !bounds.valid()||image.0<=0||image.1<=0 {return None;}
    let sx=f64::from(bounds.width)/f64::from(image.0);
    let sy=f64::from(bounds.height)/f64::from(image.1);
    let (sx,sy)=match fit{"fill"=>(sx,sy),"contain"=>(sx.min(sy),sx.min(sy)),_=>(sx.max(sy),sx.max(sy))};
    Some((sx,sy,f64::from(bounds.x)+(f64::from(bounds.width)-f64::from(image.0)*sx)/2.0,
        f64::from(bounds.y)+(f64::from(bounds.height)-f64::from(image.1)*sy)/2.0))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test] fn key_uses_connector_not_position() {
        let a=output_key(Some("HDMI-A-1"),Some("ACME"),Some("Monitor"),(300,200)).unwrap();
        let b=output_key(Some("DP-1"),Some("ACME"),Some("Monitor"),(300,200)).unwrap();
        assert_ne!(a,b); assert!(valid_key(&a)); assert!(output_key(None,None,None,(0,0)).is_none());
    }
    #[test] fn persistence_and_limits() {
        let key=output_key(Some("DP-1"),None,None,(0,0)).unwrap();
        let config=OutputWallpapers{mode:Mode::Span,images:BTreeMap::from([(key,"/home/test/pano = photo.png".into())])};
        assert_eq!(OutputWallpapers::from_text(&config.to_text()),config);
        assert!(OutputWallpapers::from_text("mode=other\noutput.12=../../test.png\noutput.x=/abc.jpg").images.is_empty());
        assert_eq!(OutputWallpapers::default().mode,Mode::Common);
    }
    #[test] fn seam_math() {
        let rects=[Rect{x:-640,y:0,width:640,height:480},Rect{x:0,y:0,width:640,height:480}];
        let b=bounds(&rects).unwrap();
        assert_eq!(b,Rect{x:-640,y:0,width:1280,height:480});
        assert_eq!(span_transform(b,(1280,480),"cover"),Some((1.,1.,-640.,0.)));
        assert_eq!(span_transform(b,(640,480),"contain"),Some((1.,1.,-320.,0.)));
    }
}
