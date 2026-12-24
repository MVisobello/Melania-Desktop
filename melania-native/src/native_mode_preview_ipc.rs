//! QEMU preview endpoint. It uses the compositor's bounded nonblocking
//! transport and checks kernel peer credentials in addition to filesystem
//! permissions. No production session currently publishes this socket.
use crate::{control_io::NativeControlPoller,native_mode_preview::{ModePreviewEpoch,NativeModePreview,PreviewState}};
use melania_control::{display_catalog::{CatalogCommand,CatalogReply,ScaleCommand,ScaleReply},
    display_mode::{ModeCommand,ModeReply}};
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
pub enum DisplayRequest { Catalog(CatalogCommand), Mode(ModeCommand), Scale(ScaleCommand) }

/// The full installed compositor owns one admission state machine for all
/// three public command families. A mismatched reply fails closed.
#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum InstalledDisplayReply { Catalog(CatalogReply), Mode(ModeReply), Scale(ScaleReply) }

impl DisplayRequest {
    fn parse(line:&str)->Option<Self> {
        if line.starts_with("DISP ") {CatalogCommand::parse(line).map(Self::Catalog)}
        else if line.starts_with("SCALE ") {ScaleCommand::parse(line).map(Self::Scale)}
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

    pub fn path(&self)->&std::path::Path {&self.cleanup.0}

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

    /// Same-user installed diagnostic decision lane. Catalog requests
    /// remain rejected and the handler owns the actual verified policy.
    pub fn pump_mode_handler(&mut self,handler:impl FnMut(ModeCommand)->ModeReply)->io::Result<()> {
        self.pump_installed_handlers(handler,|_|ScaleReply::Rejected)
    }
    pub fn pump_installed_handlers(&mut self,mut mode:impl FnMut(ModeCommand)->ModeReply,
        mut scale:impl FnMut(ScaleCommand)->ScaleReply)->io::Result<()> {
        self.pump_display(|request|match request {
            DisplayRequest::Mode(command)=>mode(command).wire(),
            DisplayRequest::Catalog(_)=>CatalogReply::Rejected.wire(),
            DisplayRequest::Scale(command)=>scale(command).wire(),
        })
    }

    /// One same-user authenticated socket, one common owner. A catalog
    /// and scale request cannot race through separate state machines;
    /// the caller decides both from the same fenced scene state.
    pub fn pump_installed_request(&mut self,mut handler:impl FnMut(DisplayRequest)->InstalledDisplayReply)->io::Result<()> {
        self.pump_display(|request|match (request,handler(request)) {
            (DisplayRequest::Catalog(_),InstalledDisplayReply::Catalog(reply))=>reply.wire(),
            (DisplayRequest::Mode(_),InstalledDisplayReply::Mode(reply))=>reply.wire(),
            (DisplayRequest::Scale(_),InstalledDisplayReply::Scale(reply))=>reply.wire(),
            (DisplayRequest::Catalog(_),_)=>CatalogReply::Rejected.wire(),
            (DisplayRequest::Mode(_),_)=>ModeReply::Rejected.wire(),
            (DisplayRequest::Scale(_),_)=>ScaleReply::Rejected.wire(),
        })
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

    /// Reuse the existing same-user endpoint for the selected refresh
    /// status and decisions. Catalog Try is closed while a preview owns
    /// the device; the compositor timer must advance it independently.
    #[allow(dead_code)]
    pub(crate) fn pump_selected_refresh(
        &mut self,
        owner:&mut crate::native_refresh_confirmation::RefreshConfirmation,
        active:Option<(ModePreviewEpoch,crate::native_output_dispatch::MultiOutputScanoutEpoch)>,
    )->io::Result<()> {
        self.pump_display(|request|match request {
            DisplayRequest::Mode(command)=>owner.request(active,command,Instant::now()).wire(),
            DisplayRequest::Catalog(_)=>CatalogReply::Rejected.wire(),
            DisplayRequest::Scale(_)=>ScaleReply::Rejected.wire(),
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
            DisplayRequest::Scale(_)=>ScaleReply::Rejected.wire(),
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
