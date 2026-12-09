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
        can_keep:bool,requested:&std::cell::Cell<Option<LiveModeChoice>>,
        decision:Option<&crate::qemu_preview_decision::SharedPreviewDecision>,
    )->io::Result<()> {
        self.pump_display(|request|Self::live_status_reply(
            request,generation,deadline,can_keep,requested,decision,Instant::now()))
    }

    fn live_status_reply(request:DisplayRequest,generation:u64,deadline:Instant,
        can_keep:bool,requested:&std::cell::Cell<Option<LiveModeChoice>>,
        decision:Option<&crate::qemu_preview_decision::SharedPreviewDecision>,now:Instant,
    )->String {
        let DisplayRequest::Mode(command)=request else {return CatalogReply::Rejected.wire();};
        let remaining=deadline.saturating_duration_since(now);
        let live=generation!=0 && !remaining.is_zero() && requested.get().is_none();
        let admitted=||decision.is_none_or(|gate|gate.claim_explicit_decision(generation,now));
        match command {
            ModeCommand::Status if live && decision.is_none_or(|gate|gate.can_offer_status(generation,now))=>
                ModeReply::Preview{generation,remaining_ms:remaining.as_nanos().div_ceil(1_000_000) as u64},
            ModeCommand::Status=>ModeReply::Idle,
            ModeCommand::Revert(id) if live && id==generation && admitted()=>{
                requested.set(Some(LiveModeChoice::Revert(now)));
                ModeReply::Accepted
            },
            ModeCommand::Keep(id) if live && can_keep && id==generation && admitted()=>{
                requested.set(Some(LiveModeChoice::Keep(now)));
                ModeReply::Accepted
            },
            _=>ModeReply::Rejected,
        }.wire()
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
    fn quarantined_preview_cannot_report_accepted_keep_or_revert_to_the_old_peer() {
        use crate::qemu_preview_decision::{HotplugAdmission,PreviewFingerprint,SharedPreviewDecision};
        let gate=SharedPreviewDecision::new();
        let key=PreviewFingerprint{device:226,catalog:8,survivor:36,departing:43};
        let now=Instant::now();
        let deadline=now+std::time::Duration::from_secs(50);
        let requested=std::cell::Cell::new(None);
        assert!(gate.open(key,now,deadline));
        let reply=|wire|ModeReply::parse(&QemuPreviewSocket::live_status_reply(
            DisplayRequest::parse(wire).unwrap(),8,deadline,true,&requested,Some(&gate),now));
        assert!(matches!(reply("MODE STATUS\n"),Some(ModeReply::Preview{generation:8,..})));
        assert!(matches!(gate.device_changed(key.device,true,now),HotplugAdmission::Check(_, _)));
        assert_eq!(reply("MODE STATUS\n"),Some(ModeReply::Idle));
        assert_eq!(reply("MODE KEEP 8\n"),Some(ModeReply::Rejected));
        assert_eq!(reply("MODE REVERT 8\n"),Some(ModeReply::Rejected));
        assert!(requested.get().is_none());
    }
    #[test]
    fn credentials_are_from_the_kernel_not_the_request() {
        let (left,right)=UnixStream::pair().unwrap();
        let uid=unsafe {libc::geteuid()};
        assert_eq!(peer_uid(&left),Some(uid));
        assert_eq!(peer_uid(&right),Some(uid));
    }
}
