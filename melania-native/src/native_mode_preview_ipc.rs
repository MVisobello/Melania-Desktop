//! QEMU preview endpoint. It uses the compositor's bounded nonblocking
//! transport and checks kernel peer credentials in addition to filesystem
//! permissions. No production session currently publishes this socket.
use crate::{control_io::NativeControlPoller,native_mode_preview::{ModePreviewEpoch,NativeModePreview,PreviewState}};
use melania_control::display_mode::{ModeCommand,ModeReply};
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

    /// Revert is an authenticated request to stop at the next complete
    /// frame boundary. It neither owns the clock nor reports that KMS
    /// already finished restoring. Keep is likewise a queued decision;
    /// the compositor must still adopt the owned live buffers.
    pub(crate) fn pump_live_status(&mut self,generation:u64,deadline:Instant,
        can_keep:bool,requested:&std::cell::Cell<Option<LiveModeChoice>>)->io::Result<()> {
        let uid=self.uid;
        self.poller.pump_typed(&self.listener,ModeCommand::parse,||ModeReply::Rejected.wire(),
            |stream|peer_uid(stream)==Some(uid),|command|{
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
        use melania_control::display_catalog::{CatalogCommand,CatalogReply};
        let uid=self.uid;
        self.poller.pump_typed(&self.listener,CatalogCommand::parse,||CatalogReply::Rejected.wire(),
            |stream|peer_uid(stream)==Some(uid),|command|{
                match command {
                    CatalogCommand::Try(choice) if queued.is_none() &&
                        catalog.select(epoch,choice).is_some() && admit(choice)=>{
                        *queued=Some(choice);
                        CatalogReply::Queued
                    },
                    ask=>catalog.describe(epoch,ask),
                }.wire()
            })
    }

    pub fn pump<M:Eq>(&mut self,preview:&mut NativeModePreview<M>,epoch:Option<ModePreviewEpoch>,
        requested_revert:&mut bool,
    )->io::Result<()> {
        let uid=self.uid;
        self.poller.pump_typed(&self.listener,ModeCommand::parse,||ModeReply::Rejected.wire(),
            |stream|peer_uid(stream)==Some(uid),|request|{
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
    fn credentials_are_from_the_kernel_not_the_request() {
        let (left,right)=UnixStream::pair().unwrap();
        let uid=unsafe {libc::geteuid()};
        assert_eq!(peer_uid(&left),Some(uid));
        assert_eq!(peer_uid(&right),Some(uid));
    }
}
