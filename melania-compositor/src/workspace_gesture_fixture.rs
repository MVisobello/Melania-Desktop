//! An opt-in, compile-time-only synthetic input fixture for the actual nested
//! renderer. Not included in production builds. No host devices are opened,
//! no gestures are inferred from mouse wheels or ordinary pointer motion.
use std::{fs,io,os::unix::{fs::{PermissionsExt},net::UnixDatagram},
    path::{Path,PathBuf},time::{Duration,Instant}};
use melania_workspaces::gesture::{GestureConfig,Preview,WorkspaceSwipe};

pub struct Fixture { socket: UnixDatagram,path:PathBuf, swipe:WorkspaceSwipe,last_input:Instant }
impl Drop for Fixture{
    fn drop(&mut self){let _=fs::remove_file(&self.path);}
}
impl Fixture {
    pub fn open(runtime:&Path)->io::Result<Option<Self>>{
        if std::env::var("MELANIA_WORKSPACE_GESTURE_FIXTURE").ok().as_deref()!=Some("YES_DISPOSABLE_XVFB"){
            return Ok(None);
        }
        let meta=fs::symlink_metadata(runtime)?;
        // A private non-shared runtime is a necessary precondition.
        if !meta.is_dir() || meta.permissions().mode()&0o077!=0 {
            return Err(io::Error::new(io::ErrorKind::PermissionDenied,"Runtime non privato"));
        }
        let path=runtime.join(format!("melania-{}-workspace-gesture-fixture.sock",std::process::id()));
        let socket=UnixDatagram::bind(&path)?;
        if let Err(error)=fs::set_permissions(&path,fs::Permissions::from_mode(0o600)).and_then(|_|socket.set_nonblocking(true)){
            let _=fs::remove_file(&path);return Err(error);
        }
        Ok(Some(Self{socket,path,swipe:WorkspaceSwipe::default(),last_input:Instant::now()}))
    }
    pub fn cancel(&mut self)->bool{self.swipe.cancel()}
    pub fn preview(&self,current:u8)->Option<Preview>{self.swipe.preview(current)}
    /// Returns (redraw, destination). Bounded datagrams and a hard inactivity
    /// timeout ensure no orphaned preview leaves shifted hit testing or pixels.
    pub fn poll(&mut self,current:u8,count:u8,can_begin:bool)->(bool,Option<u8>){
        let mut changed=false;
        if self.swipe.is_active() && self.last_input.elapsed()>Duration::from_secs(8){
            changed=self.cancel();
        }
        let mut bytes=[0u8;129];
        let mut destination=None;
        for _ in 0..8{
            let size=match self.socket.recv(&mut bytes){
                Ok(size)=>size,
                Err(error) if error.kind()==io::ErrorKind::WouldBlock=>break,
                Err(_)=>{changed|=self.cancel();break;},
            };
            self.last_input=Instant::now();
            let command=std::str::from_utf8(&bytes[..size]).ok().filter(|_|size<bytes.len());
            let Some(command)=command else{changed|=self.cancel();continue;};
            let words:Vec<&str>=command.split_ascii_whitespace().collect();
            match words.as_slice(){
                // BEGIN <configured fingers> <actual fingers> <travel>
                //       <commit fraction> <reverse 0|1> <reduce motion 0|1>
                ["BEGIN",configured,actual,travel,threshold,reverse,motion] if can_begin && destination.is_none()=>{
                    let cfg=(||Some(GestureConfig{
                        enabled:true,fingers:configured.parse().ok()?,travel:travel.parse().ok()?,
                        commit_fraction:threshold.parse().ok()?,
                        reverse:flag(reverse)?,reduce_motion:flag(motion)?,
                    }))();
                    let actual=actual.parse::<u8>().ok();
                    changed|=self.cancel();
                    if let (Some(cfg),Some(actual))=(cfg,actual){self.swipe.begin(cfg,current,count,actual);}
                }
                ["DELTA",x,y] if destination.is_none()=>{
                    if let (Ok(x),Ok(y))=(x.parse::<f64>(),y.parse::<f64>()){
                        changed|=self.swipe.is_active();
                        self.swipe.update(x,y);
                    }else{changed|=self.cancel();}
                }
                ["END"] if destination.is_none()=>{
                    changed|=self.swipe.is_active();
                    destination=self.swipe.finish(current,false);
                }
                ["CANCEL"]=>changed|=self.cancel(),
                _=>changed|=self.cancel(),
            }
        }
        (changed,destination)
    }
}
fn flag(value:&str)->Option<bool>{
    match value {"0"=>Some(false),"1"=>Some(true),_=>None}
}
