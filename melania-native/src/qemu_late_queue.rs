use std::sync::mpsc::{Receiver,SyncSender,TryRecvError,RecvTimeoutError};
use std::time::{Duration,Instant};
use std::error::Error;
use std::io;
use std::os::unix::net::UnixStream;
use crate::{continuous_kms_stream::DirectGpuFrame,native_presentation_guard::PresentationToken,
    native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch}};
use smithay::backend::drm::DrmDeviceFd;
use rustix::event::{poll,PollFd,PollFlags};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LateQueueKey(pub PresentationToken);

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LateQueueCommand { Park(LateQueueKey), Return(LateQueueKey) }

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LateQueueReceipt { Parked(LateQueueKey), Returned(LateQueueKey) }

pub struct LateQueueWorker {
    pub commands:Receiver<LateQueueCommand>,
    pub receipts:SyncSender<LateQueueReceipt>,
}

pub(super) fn check_inputs(stream:&UnixStream,card:&DrmDeviceFd,gpu:&Receiver<DirectGpuFrame>)
    ->Result<(),Box<dyn Error>>{
    let mut fds=[PollFd::new(stream,PollFlags::IN),PollFd::new(card,PollFlags::IN)];
    poll(&mut fds,0).map_err(io::Error::from)?;
    if fds.iter().any(|fd|!fd.revents().is_empty()) {
        return Err("late queue has pending or failed stream/DRM input".into());
    }
    if !matches!(gpu.try_recv(),Err(TryRecvError::Empty)) {
        return Err("late queue has pending or closed GPU input; abort without presenting".into());
    }
    Ok(())
}

pub(super) fn exercise(card:&DrmDeviceFd,stream:&UnixStream,gpu:&Receiver<DirectGpuFrame>,
    lane:&LateQueueWorker,key:LateQueueKey,mut guard:impl FnMut()->Result<(),String>)
    ->Result<(),Box<dyn Error>>{
    let deadline=Instant::now()+Duration::from_secs(2);
    guard()?;
    check_inputs(stream,card,gpu)?;
    let before=inspect_stable_active_outputs_with_timings(card)?;
    if before.0.active.len()!=2 {return Err("late queue requires the original two fronts".into());}
    guard()?;
    check_inputs(stream,card,gpu)?;
    lane.receipts.try_send(LateQueueReceipt::Parked(key))?;
    loop {
        guard()?;
        if Instant::now()>=deadline {return Err("late queue return expired".into());}
        match lane.commands.recv_timeout(Duration::from_millis(5)) {
            Ok(LateQueueCommand::Return(received)) if received==key=>break,
            Ok(_)=>return Err("late queue duplicate or foreign return".into()),
            Err(RecvTimeoutError::Disconnected)=>return Err("late queue bridge disconnected".into()),
            Err(RecvTimeoutError::Timeout)=>{},
        }
    }
    guard()?;
    let after=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&before.0,&before.1,&after.0,&after.1)?;
    check_inputs(stream,card,gpu)?;
    guard()?;
    if Instant::now()>=deadline {return Err("late queue return readback expired".into());}
    lane.receipts.try_send(LateQueueReceipt::Returned(key))?;
    println!("MELANIA_NATIVE_QEMU_LATE_QUEUE_NO_WRITE_RETURN=front_ids:{:?}",
        after.0.active.iter().map(|r|u32::from(r.original_fb)).collect::<Vec<_>>());
    Ok(())
}
