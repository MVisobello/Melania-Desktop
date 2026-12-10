//! QEMU preview endpoint. It uses the compositor's bounded nonblocking
//! transport and checks kernel peer credentials in addition to filesystem
//! permissions. No production session currently publishes this socket.
use crate::{control_io::NativeControlPoller,native_mode_preview::{ModePreviewEpoch,NativeModePreview,PreviewState}};
use melania_control::{display_catalog::{CatalogCommand,CatalogReply},display_mode::{ModeCommand,ModeReply}};
use std::{io,os::{fd::AsRawFd,unix::{fs::{MetadataExt,PermissionsExt},net::{UnixListener,UnixStream}}},
    path::PathBuf,time::Instant};

#[derive(Clone,Copy)]
pub(crate) enum LiveModeChoice { Revert(Instant), Keep(Instant) }

pub struct QemuPreviewSocket {
    listener:UnixListener,
    cleanup:SocketPath,
    poller:NativeControlPoller,
    uid:u32,
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
enum DisplayRequest { Catalog(CatalogCommand), Mode(ModeCommand) }

impl DisplayRequest {
    fn parse(line:&str)->Option<Self> {
        if line.starts_with("DISP ") {CatalogCommand::parse(line).map(Self::Catalog)}
        else {ModeCommand::parse(line).map(Self::Mode)}
    }
}

struct SocketPath(PathBuf);
impl Drop for SocketPath {
    fn drop(&mut self) {let _=std::fs::remove_file(&self.0);}
}

fn peer_uid(stream:&UnixStream)->Option<u32> {
    let mut creds=libc::ucred{uid:0,gid:0,pid:0};
    let mut size=std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let rc=unsafe {libc::getsockopt(stream.as_raw_fd(),libc::SOL_SOCKET,libc::SO_PEERCRED,
        (&mut creds as *mut libc::ucred).cast(),&mut size)};
    (rc==0 && size as usize==std::mem::size_of::<libc::ucred>() && creds.pid>0)
        .then_some(creds.uid)
}

impl QemuPreviewSocket {
    pub fn open()->io::Result<Self> {
        let runtime=PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(||
            io::Error::other("QEMU preview needs XDG_RUNTIME_DIR"))?);
        let uid=unsafe {libc::geteuid()};
        let meta=std::fs::symlink_metadata(&runtime)?;
        if !runtime.is_absolute() || !meta.file_type().is_dir() || meta.uid()!=uid ||
            meta.permissions().mode()&0o777!=0o700 {
            return Err(io::Error::other("QEMU preview needs a private runtime directory"));
        }
        let path=runtime.join(format!("melania-{}-display-preview.sock",std::process::id()));
        let listener=UnixListener::bind(&path)?;
        let cleanup=SocketPath(path);
        std::fs::set_permissions(&cleanup.0,std::fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        Ok(Self{listener,cleanup,poller:NativeControlPoller::new(),uid})
    }

    pub fn announce(&self) {
        println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET={}",self.cleanup.0.display());
    }

    pub(crate) fn announce_live_timeout_fixture(&self) {
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SOCKET={}",self.cleanup.0.display());
    }

    fn pump_display(&mut self,mut reply:impl FnMut(DisplayRequest)->String)->io::Result<()> {
        let uid=self.uid;
        self.poller.pump_typed(&self.listener,DisplayRequest::parse,||ModeReply::Rejected.wire(),
            |stream|peer_uid(stream)==Some(uid),|command|reply(command))
    }

    /// Revert is an authenticated request to stop at the next complete
    /// frame boundary. It neither owns the clock nor reports that KMS
    /// already finished restoring. Keep is likewise a queued decision;
    /// the compositor must still adopt the owned live buffers.
    pub(crate) fn pump_live_status(&mut self,generation:u64,deadline:Instant,
        can_keep:bool,requested:&std::cell::Cell<Option<LiveModeChoice>>)->io::Result<()> {
        self.pump_display(|request|{
                let DisplayRequest::Mode(command)=request else {return CatalogReply::Rejected.wire();};
                let now=Instant::now();
                let remaining=deadline.saturating_duration_since(now);
                let live=generation!=0 && !remaining.is_zero() && requested.get().is_none();
                match command {
                    ModeCommand::Status if live=>{
                        ModeReply::Preview{generation,remaining_ms:remaining.as_nanos().div_ceil(1_000_000) as u64}
                    },
                    ModeCommand::Status=>ModeReply::Idle,
                    ModeCommand::Revert(id) if live && id==generation=>{
                        requested.set(Some(LiveModeChoice::Revert(now)));
                        ModeReply::Accepted
                    },
                    ModeCommand::Keep(id) if live && can_keep && id==generation=>{
                        requested.set(Some(LiveModeChoice::Keep(now)));
                        ModeReply::Accepted
                    },
                    _=>ModeReply::Rejected,
                }.wire()
            })
    }

    /// Read exact modes and queue one explicitly selected request without
    /// blocking Wayland or letting a second request race this preview.
    pub(crate) fn pump_catalog(
        &mut self,catalog:&crate::native_display_catalog::NativeDisplayCatalog,
        epoch:Option<ModePreviewEpoch>,
        queued:&mut Option<melania_control::display_catalog::DisplayChoice>,
        mut admit:impl FnMut(melania_control::display_catalog::DisplayChoice)->bool,
    )->io::Result<()> {
        self.pump_display(|request|match request {
            DisplayRequest::Mode(ModeCommand::Status) if epoch.is_some() && queued.is_some()=>
                ModeReply::Pending.wire(),
            DisplayRequest::Mode(ModeCommand::Status)=>ModeReply::Idle.wire(),
            DisplayRequest::Mode(_)=>ModeReply::Rejected.wire(),
            DisplayRequest::Catalog(CatalogCommand::Try(choice)) if queued.is_none() &&
                catalog.select_rendered(epoch,choice).is_some() && admit(choice)=>{
                *queued=Some(choice);
                CatalogReply::Queued.wire()
            },
            DisplayRequest::Catalog(ask)=>catalog.describe(epoch,ask).wire(),
        })
    }

    pub fn pump<M:Eq>(&mut self,preview:&mut NativeModePreview<M>,epoch:Option<ModePreviewEpoch>,
        requested_revert:&mut bool,
    )->io::Result<()> {
        self.pump_display(|request|{
                let DisplayRequest::Mode(request)=request else {return CatalogReply::Rejected.wire();};
                let now=Instant::now();
                match request {
                    ModeCommand::Status=>match preview.confirmation_window(epoch,now) {
                        Some((generation,remaining))=>{
                            let ms=remaining.as_nanos().div_ceil(1_000_000) as u64;
                            ModeReply::Preview{generation,remaining_ms:ms}
                        },
                        _=>ModeReply::Idle,
                    },
                    ModeCommand::Keep(id)=>if preview.confirm(id,epoch,now).is_ok() {
                        ModeReply::Accepted
                    } else {ModeReply::Rejected},
                    ModeCommand::Revert(id)=>if
                        matches!(preview.tick(epoch,now),PreviewState::AwaitingConfirmation(_)) &&
                        preview.request_revert(id,epoch,now).is_ok() {
                        *requested_revert=true;
                        ModeReply::Accepted
                    } else {ModeReply::Rejected},
                }.wire()
            })
    }
}

/// Single request adapter for the already isolated retained-refresh fixture.
pub struct QemuRetainedRefreshSelection {
    socket:QemuPreviewSocket,
    catalog:crate::native_display_catalog::NativeDisplayCatalog,
    epoch:ModePreviewEpoch,
    selected:drm::control::connector::Handle,
    target:drm::control::Mode,
    queued:Option<melania_control::display_catalog::DisplayChoice>,
    consumed:bool,
}

#[doc(hidden)]
pub enum QemuRetainedModeDecision { Revert(Instant), Keep(Instant) }

impl QemuRetainedRefreshSelection {
    pub fn open(
        card:&impl drm::control::Device,epoch:ModePreviewEpoch,selected:drm::control::connector::Handle,
        mut guard:impl FnMut()->Result<(),String>,
    )->Result<Self,Box<dyn std::error::Error>> {
        use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (base,timings)=inspect_stable_active_outputs_with_timings(card)?;
        if base.active.len()!=2 {return Err("retained refresh catalogue requires two active outputs".into());}
        let route=*base.active.iter().find(|r|r.connector==selected)
            .ok_or("selected refresh connector absent from live catalogue")?;
        let current=timings.iter().find(|row|row.crtc==route.crtc)
            .ok_or("selected refresh timing absent from live catalogue")?.mode;
        let target=crate::native_atomic_output_test::guardless_exact_r0_pair(card,route,current)?;
        let catalogue=crate::native_display_catalog::NativeDisplayCatalog::inspect_admitted(
            card,epoch,None,|id,mode|id==selected && mode==target,&mut guard)?;
        guard()?;
        let (after,after_timings)=inspect_stable_active_outputs_with_timings(card)?;
        verify_unchanged_scanout_epoch(&base,&timings,&after,&after_timings)?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let socket=QemuPreviewSocket::open()?;
        Ok(Self{socket,catalog:catalogue,epoch,selected,target,queued:None,consumed:false})
    }

    pub fn announce(&self) {
        println!("MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_SOCKET={}",self.socket.cleanup.0.display());
    }

    pub fn poll(
        &mut self,card:&impl drm::control::Device,epoch:Option<ModePreviewEpoch>,
        guard:impl FnMut()->Result<(),String>,
    )->Result<bool,Box<dyn std::error::Error>> {
        if self.consumed || epoch!=Some(self.epoch) {return Err("retained refresh request outside the original catalogue epoch".into());}
        let (catalog,selected,target)=(&self.catalog,self.selected,self.target);
        self.socket.pump_catalog(catalog,epoch,&mut self.queued,|choice|
            catalog.select(epoch,choice)==Some((selected,target)))?;
        let Some(choice)=self.queued.take() else {return Ok(false);};
        if catalog.revalidate_choice(card,epoch,choice,guard)?!=(selected,target) {
            return Err("retained refresh catalogue no longer matches the original timing".into());
        }
        self.consumed=true;
        Ok(true)
    }

    /// Retained-refresh diagnostic only. Keep requires the independently
    /// enabled adoption path; no other caller gets an unsupported control.
    pub fn poll_decision(&mut self,epoch:Option<ModePreviewEpoch>,generation:u64,deadline:Instant,
        can_keep:bool)->io::Result<Option<QemuRetainedModeDecision>>{
        if !self.consumed || epoch!=Some(self.epoch) || generation==0 {
            return Err(io::Error::other("retained choice is outside the published preview"));
        }
        let choice=std::cell::Cell::new(None);
        self.socket.pump_live_status(generation,deadline,can_keep,&choice)?;
        Ok(choice.get().map(|choice|match choice {
            LiveModeChoice::Revert(time)=>QemuRetainedModeDecision::Revert(time),
            LiveModeChoice::Keep(time)=>QemuRetainedModeDecision::Keep(time),
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_session_socket_routes_both_framed_protocols_without_reinterpreting_commands() {
        assert_eq!(DisplayRequest::parse("DISP LIST\n"),Some(DisplayRequest::Catalog(CatalogCommand::List)));
        assert_eq!(DisplayRequest::parse("MODE STATUS\n"),Some(DisplayRequest::Mode(ModeCommand::Status)));
        assert_eq!(DisplayRequest::parse("DISP KEEP 12\n"),None);
        assert_eq!(DisplayRequest::parse("MODE TRY 1 43 2 0\n"),None);
        assert_eq!(DisplayRequest::parse("MODE STATUS\nDISP LIST\n"),None);
        assert_eq!(ModeReply::parse(&ModeReply::Pending.wire()),Some(ModeReply::Pending));
    }
    #[test]
    fn credentials_are_from_the_kernel_not_the_request() {
        let (left,right)=UnixStream::pair().unwrap();
        let uid=unsafe {libc::geteuid()};
        assert_eq!(peer_uid(&left),Some(uid));
        assert_eq!(peer_uid(&right),Some(uid));
    }
}
