//! Identity evidence only; never gives X11 rendering, focus or clipboard authority.
use super::{BridgeState,WlSurface,X11Surface,XwmId};
use smithay::reexports::wayland_server::{backend::ClientId, Resource};
use std::{error::Error,fs,os::unix::fs::MetadataExt,path::Path};

#[derive(Debug,PartialEq)]
struct ProcessIdentity { pid:u32, start:u64 }

fn pin_process(pid:u32,application:bool)->Result<ProcessIdentity,Box<dyn Error>> {
    let proc=format!("/proc/{pid}");
    if pid==0 || fs::metadata(&proc)?.uid()!=unsafe {libc::geteuid()} {
        return Err("unexpected isolated X11 fixture process owner".into());
    }
    let exe=fs::read_link(format!("{proc}/exe"))?;
    let expected=if application {
        exe.file_name().and_then(|n|n.to_str())==Some("gtk-client") &&
        exe.parent().is_some_and(|p|p.parent()==Some(Path::new("/run")) &&
            p.file_name().and_then(|n|n.to_str()).is_some_and(|n|n.starts_with("melania-dual-sleep.")))
    } else {exe==Path::new("/usr/bin/Xwayland")};
    if !expected {return Err("unexpected isolated X11 fixture executable".into());}
    let stat=fs::read_to_string(format!("{proc}/stat"))?;
    let (begin,fields)=stat.rsplit_once(") ").ok_or("malformed fixture process record")?;
    let Some((id,_))=begin.split_once(" (") else {return Err("missing fixture process id".into());};
    if id.parse::<u32>()?!=pid || fields.split_whitespace().next()==Some("Z") {
        return Err("dead or replaced fixture process".into());
    }
    let start=fields.split_whitespace().nth(19).ok_or("missing fixture process start")?.parse()?;
    if start==0 {return Err("invalid fixture process start".into());}
    Ok(ProcessIdentity{pid,start})
}

#[derive(PartialEq)]
pub(super) struct Identity {
    server:ProcessIdentity,
    gtk:ProcessIdentity,
    role:WlSurface,
    window:X11Surface,
    xwm:XwmId,
    xclient:ClientId,
    xid:u32,
}

pub(super) fn mapped_role<'a>(state:&'a BridgeState,slot:u64,role:&WlSurface)->Option<&'a X11Surface> {
    if !state.qemu_x11_sleep_identity || slot!=2 || !role.is_alive() ||
        state.native_x11_roles.len()!=1 || state.native_x11_clipboard_loop.is_none() ||
        state.direct_gpu_layout.is_visible(slot)!=Some(true) {
        return None;
    }
    let (known,window)=state.native_x11_roles.first()?;
    let xwm=state.native_xwm.as_ref()?.id();
    (known==role && window.alive() && window.is_mapped() && !window.is_override_redirect() &&
        window.xwm_id()==Some(xwm) && window.wl_surface().as_ref()==Some(role) &&
        role.client().is_some_and(|c|c.get_data::<smithay::xwayland::XWaylandClientData>().is_some()))
        .then_some(window)
}

pub(super) fn capture(state:&BridgeState)->Result<Identity,Box<dyn Error>> {
    let role=state.known_window_surfaces.get(2).ok_or("missing retained X11 role")?;
    let window=mapped_role(state,2,role).ok_or("missing original mapped X11 role")?;
    // The X11 PID is only a hint: corroborate it with the guest process
    // table, pinned executable, mapped XID and the independent GTK log.
    let gtk=pin_process(window.pid().ok_or("missing GTK X11 window process id")?,true)?;
    let own=std::process::id();
    let children=fs::read_to_string(format!("/proc/{own}/task/{own}/children"))?;
    let mut servers=children.split_whitespace().filter_map(|p|p.parse().ok())
        .filter_map(|pid|pin_process(pid,false).ok());
    let server=servers.next().ok_or("no original XWayland child process")?;
    if servers.next().is_some() || server.pid==gtk.pid {
        return Err("ambiguous original XWayland child".into());
    }
    Ok(Identity{server,gtk,role:role.clone(),window:window.clone(),
        xwm:window.xwm_id().ok_or("missing mapped X11 WM")?,
        xclient:role.client().ok_or("missing XWayland client")?.id(),
        xid:window.window_id()})
}

pub(super) fn fixture_process_start(pid:u32)->Result<u64,Box<dyn Error>> {Ok(pin_process(pid,true)?.start)}
impl Identity {
    pub(super) fn gtk_owner(&self)->(u32,u64,u32) {(self.gtk.pid,self.gtk.start,self.xid)}
    pub(super) fn gtk_executable(&self)->Result<std::path::PathBuf,Box<dyn Error>> {
        if pin_process(self.gtk.pid,true)?!=self.gtk {return Err("original GTK executable changed".into());}
        Ok(fs::read_link(format!("/proc/{}/exe",self.gtk.pid))?)
    }
    pub(super) fn report(&self,phase:&str) {
        println!("MELANIA_NATIVE_X11_SLEEP_{phase} gtk={} gtk_start={} xid=0x{:x} xwayland={} xwayland_start={}",
            self.gtk.pid,self.gtk.start,self.xid,self.server.pid,self.server.start);
    }
}

// Only the dedicated GTK fixture paints this deterministic full-color
// window. The independent dual-head QMP capture still proves scanout.
pub(super) fn original_gtk_paint(source:&melania_native::owned_shm::RetainedShmPixels)->bool {
    gtk_paint(source,[36,59,214])
}

pub(super) fn original_gtk_wake_paint(source:&melania_native::owned_shm::RetainedShmPixels)->bool {
    gtk_paint(source,[88,201,94])
}

fn gtk_paint(source:&melania_native::owned_shm::RetainedShmPixels,bgr:[u8;3])->bool {
    source.dimensions()==(280,180) && [(70,45),(140,90),(210,135)].into_iter().all(|(x,y)|{
        let pixel=4*(y*280+x);
        source.bytes().get(pixel..pixel+3)==Some(&bgr[..])
    })
}

pub(super) fn matches_optional(state:&BridgeState,expected:Option<&Identity>)->bool {
    expected.is_none_or(|pin|capture(state).as_ref().is_ok_and(|actual|actual==pin))
}
