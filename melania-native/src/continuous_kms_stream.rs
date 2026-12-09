//! Versioned, QEMU-only transport for a future generation-driven KMS loop.
//!
//! This module is deliberately NOT connected to the live native bridge yet.
//! The existing six-frame DRM/KMS proof remains the only active VM transport.
//! The receiver MUST send its ACK only after a verified DRM/KMS presentation;
//! passing the in-memory socket tests below does not prove hardware scanout.
//!
//! Wire frame: "MLF1" + epoch:u64 + sequence:u64 + generation:u64 +
//!             payload_bytes:u32 + exactly 1280*800*4 BGRA bytes.
//! Wire ACK:   "MLA1" + epoch:u64 + sequence:u64 + generation:u64 +
//!             status:u8 (0 means verified presentation).
//! All integers are little-endian. Fixed-size headers avoid framing ambiguity.
use crate::continuous_redraw::PlannedSceneFrame;
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    net::Shutdown,
    sync::{Arc, atomic::{AtomicBool, Ordering}, mpsc::{self, Receiver, SyncSender, TryRecvError, TrySendError}},
    thread,
};

const IMAGE_BYTES: usize = 1280 * 800 * 4;
const HEADER_BYTES: usize = 4 + 8 + 8 + 8 + 4;
const ACK_BYTES: usize = 4 + 8 + 8 + 8 + 1;

/// The actual imported client DMA-BUF stays owned until the KMS worker
/// finishes sampling it. Only its matching ticket may unlock a direct job.
// Some(buffer) replaces GPU-owned content; None removes the actual surface.
// Both operations carry the same presentation ticket and zero CPU pixels.
pub enum DirectGpuUpdate {
    Buffer(smithay::backend::allocator::dmabuf::Dmabuf),
    Shm(crate::owned_shm::RetainedShmPixels),
    /// Validated full-source viewport with a separate logical XDG extent.
    /// The multihead worker alone accepts this immutable geometry.
    ShmLogical {source:crate::owned_shm::RetainedShmPixels,rect:crate::retained_gpu_layout::GpuRect},
    /// Compositor-only first transaction on a fresh isolated seat lease.
    /// No client resource or prior renderer object can be carried here.
    ReplayConfirmedShm(crate::retained_gpu_layout::ConfirmedShmReplay),
    ShmResize {source:crate::owned_shm::RetainedShmPixels,rect:crate::retained_gpu_layout::GpuRect},
    Resize {buffer:smithay::backend::allocator::dmabuf::Dmabuf,rect:crate::retained_gpu_layout::GpuRect},
    Remove,
    Move {x:i32,y:i32},
    Visibility {visible:bool},
    Raise,
}
pub type DirectGpuFrame = (PlannedSceneFrame, u64, DirectGpuUpdate);

/// A source DMA-BUF is no longer sampled once its independently owned
/// retained texture has finished drawing. Keep it alive through the next
/// verified presentation to avoid racing driver image destruction.
/// This queue is local to a single DRM epoch; never carry it across reset.
pub struct GpuImportRetirement<T> {
    confirmed:u64,
    pending:std::collections::VecDeque<(u64,T)>,
}
impl<T> Default for GpuImportRetirement<T> {
    fn default()->Self {Self{confirmed:0,pending:Default::default()}}
}
impl<T> GpuImportRetirement<T> {
    pub fn len(&self)->usize {self.pending.len()}
    pub fn stage(&mut self,sequence:u64,source:T)->Result<(),&'static str> {
        if self.confirmed.checked_add(1)!=Some(sequence) ||
            self.pending.len()>=2 ||
            self.pending.back().is_some_and(|(frame,_)|*frame>=sequence) {
            return Err("invalid GPU import retirement stage");
        }
        self.pending.push_back((sequence,source));
        Ok(())
    }
    /// Caller must establish GPU completion and actual DRM route/FB ACK.
    /// On a failed or missing ACK the queue is untouched until rollback.
    pub fn confirm(&mut self,sequence:u64)->Result<usize,&'static str> {
        self.confirm_with(sequence,drop)
    }
    /// Move retired resources into the caller's context-specific teardown
    /// path. A failed acknowledgement invokes no retirement callback.
    pub fn confirm_with(&mut self,sequence:u64,mut retire:impl FnMut(T))->Result<usize,&'static str> {
        if self.confirmed.checked_add(1)!=Some(sequence) {return Err("invalid GPU retirement ACK");}
        self.confirmed=sequence;
        let mut retired=0;
        while self.pending.front().is_some_and(|(frame,_)|*frame<sequence) {
            let (_,source)=self.pending.pop_front().expect("checked nonempty");
            retire(source);
            retired+=1;
        }
        Ok(retired)
    }
    pub fn clear_after_restore(&mut self) {self.clear_after_restore_with(drop);}
    pub fn clear_after_restore_with(&mut self,mut retire:impl FnMut(T)) {
        while let Some((_,source))=self.pending.pop_front() {retire(source);}
    }
}

#[cfg(test)]
mod gpu_retirement_tests {
    use super::GpuImportRetirement;
    #[test]
    fn long_stream_stays_bounded_and_rejects_stale_or_skipped_confirmation() {
        let mut queue=GpuImportRetirement::default();
        for sequence in 1..=4096 {
            queue.stage(sequence,sequence).unwrap();
            assert!(queue.len()<=2);
            assert!(queue.confirm(sequence-1).is_err());
            assert!(queue.confirm(sequence+1).is_err());
            assert!(queue.stage(sequence,sequence).is_err());
            assert_eq!(queue.confirm(sequence).unwrap(),usize::from(sequence>1));
            assert_eq!(queue.len(),1);
        }
        assert_eq!(queue.confirm(4097).unwrap(),1); // compositor-only frame
        assert_eq!(queue.len(),0);
    }
    #[test]
    fn context_retirement_callback_is_serialized_and_never_called_for_invalid_ack() {
        let mut queue=GpuImportRetirement::default();
        let mut deferred=None;
        for sequence in 1..=4096 {
            queue.stage(sequence,sequence).unwrap();
            assert!(queue.confirm_with(sequence+1, |_| panic!("invalid ACK retired a resource")).is_err());
            let previous=deferred.take();
            let retired=queue.confirm_with(sequence,|source| {
                assert!(deferred.replace(source).is_none());
            }).unwrap();
            assert_eq!(retired,usize::from(sequence>1));
            assert_eq!(previous,sequence.checked_sub(2).filter(|n|*n>0));
            assert!(queue.len()+usize::from(deferred.is_some())<=2);
        }
        let mut final_sources=Vec::new();
        queue.clear_after_restore_with(|source| final_sources.push(source));
        assert_eq!(final_sources,vec![4096]);
        assert_eq!(deferred,Some(4095));
    }
    #[test]
    fn no_ack_keeps_resources_alive_until_explicit_restore() {
        use std::{cell::Cell,rc::Rc};
        struct Source(Rc<Cell<usize>>);
        impl Drop for Source {fn drop(&mut self){self.0.set(self.0.get()+1);}}
        let drops=Rc::new(Cell::new(0));
        let mut queue=GpuImportRetirement::default();
        queue.stage(1,Source(drops.clone())).unwrap();
        queue.confirm(1).unwrap();
        queue.stage(2,Source(drops.clone())).unwrap();
        assert!(queue.confirm(3).is_err());
        assert_eq!(drops.get(),0);
        queue.clear_after_restore();
        assert_eq!(drops.get(),2);
    }
}

#[derive(Debug)]
pub struct ContinuousKmsJob {
    pub planned: PlannedSceneFrame,
    pub pixels: Vec<u8>,
}

#[derive(Debug)]
pub struct ContinuousKmsResult {
    pub planned: PlannedSceneFrame,
    pub status: Result<(), String>,
    // The compositor's exact owned pixels return with the verified ACK.
    // Do not copy a complete output frame into a second staging Vec.
    // The bridge must NOT promote these pixels on a rejected/stale ACK.
    pub pixels: Vec<u8>,
}

/// Single bounded queued job, single worker, and no blocking operations on
/// the Smithay dispatch thread. The caller's ContinuousRedraw ledger enforces
/// at most one actual presentation in flight.
pub struct ContinuousKmsWorker {
    sender: Option<SyncSender<ContinuousKmsJob>>,
    receiver: Receiver<ContinuousKmsResult>,
    // A second handle lets shutdown interrupt a blocked read_exact() on
    // VT loss or compositor error without waiting for a socket timeout.
    shutdown: UnixStream,
    // A transport failure is permanent: never accept another Wayland scene
    // even before the worker has dropped its queue receiver.
    poisoned: Arc<AtomicBool>,
    worker: Option<thread::JoinHandle<()>>,
}

fn frame_header(planned: PlannedSceneFrame) -> [u8; HEADER_BYTES] {
    let mut bytes = [0u8; HEADER_BYTES];
    bytes[..4].copy_from_slice(b"MLF1");
    bytes[4..12].copy_from_slice(&planned.ticket.epoch.to_le_bytes());
    bytes[12..20].copy_from_slice(&planned.ticket.sequence.to_le_bytes());
    bytes[20..28].copy_from_slice(&planned.generation.to_le_bytes());
    bytes[28..32].copy_from_slice(&(IMAGE_BYTES as u32).to_le_bytes());
    bytes
}

fn verified_ack(ack: &[u8; ACK_BYTES], planned: PlannedSceneFrame) -> Result<(), String> {
    if &ack[..4] != b"MLA1" {
        return Err("invalid continuous KMS ACK protocol marker".into());
    }
    let epoch = u64::from_le_bytes(ack[4..12].try_into().unwrap());
    let sequence = u64::from_le_bytes(ack[12..20].try_into().unwrap());
    let generation = u64::from_le_bytes(ack[20..28].try_into().unwrap());
    if epoch != planned.ticket.epoch ||
       sequence != planned.ticket.sequence ||
       generation != planned.generation {
        return Err("stale, reordered, or mismatched continuous KMS ACK".into());
    }
    if ack[28] != 0 {
        return Err("continuous KMS peer did not confirm presentation".into());
    }
    Ok(())
}

fn transfer(stream: &mut UnixStream, job: &ContinuousKmsJob) -> Result<(), String> {
    if job.pixels.len() != IMAGE_BYTES {
        return Err("invalid continuous KMS framebuffer dimensions".into());
    }
    stream.write_all(&frame_header(job.planned)).map_err(|e| e.to_string())?;
    stream.write_all(&job.pixels).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())?;
    let mut ack = [0u8; ACK_BYTES];
    stream.read_exact(&mut ack).map_err(|e| e.to_string())?;
    verified_ack(&ack, job.planned)
}

// Distinct wire marker: the legacy CPU receiver cannot misinterpret this
// as a zero-sized image. The DMA-BUF itself travels only in-process, via a
// separate bounded typed channel, never as serialized pixel data.
fn send_direct_header(stream:&mut UnixStream, job:&ContinuousKmsJob)->Result<(),String> {
    if !job.pixels.is_empty() {return Err("direct GPU job must have no CPU pixels".into());}
    let mut header=frame_header(job.planned);
    header[..4].copy_from_slice(b"MLG1");
    header[28..32].copy_from_slice(&0u32.to_le_bytes());
    stream.write_all(&header).map_err(|e|e.to_string())?;
    stream.flush().map_err(|e|e.to_string())
}

fn transfer_direct(stream:&mut UnixStream, job:&ContinuousKmsJob)->Result<(),String> {
    send_direct_header(stream,job)?;
    let mut ack=[0u8;ACK_BYTES];
    stream.read_exact(&mut ack).map_err(|e|e.to_string())?;
    verified_ack(&ack,job.planned)
}

// Bound the whole private ACK, even if it is fragmented. Neither partial
// socket progress nor a valid marker can reset the held-frame deadline.
fn transfer_refresh_hold(
    stream:&mut UnixStream, job:&ContinuousKmsJob, hold:std::time::Duration,
)->Result<(),String> {
    use std::{io::ErrorKind,time::Instant};
    send_direct_header(stream,job)?;
    let deadline=Instant::now().checked_add(hold).ok_or("invalid bounded refresh ACK deadline")?;
    let mut ack=[0u8;ACK_BYTES];
    let mut offset=0;
    while offset<ack.len() {
        let remaining=deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {return Err("refresh B2 ACK exceeded its receipt deadline".into());}
        stream.set_read_timeout(Some(remaining)).map_err(|error|error.to_string())?;
        match stream.read(&mut ack[offset..]) {
            Ok(0)=>return Err("refresh B2 ACK ended before the complete receipt".into()),
            Ok(count)=>offset+=count,
            Err(error) if error.kind()==ErrorKind::Interrupted=>{},
            Err(error)=>return Err(format!("refresh B2 ACK read: {error}")),
        }
    }
    if Instant::now()>=deadline {return Err("refresh B2 ACK exceeded its receipt deadline".into());}
    verified_ack(&ack,job.planned)
}

impl ContinuousKmsWorker {
    pub fn spawn(stream: UnixStream) -> std::io::Result<Self> {
        Self::spawn_mode(stream,false,None)
    }

    pub fn spawn_direct(stream:UnixStream)->std::io::Result<Self> {
        Self::spawn_mode(stream,true,None)
    }

    // Only the admitted disposable single-head refresh fixture has an
    // ordinary B2 ACK deliberately parked across an actual 50-second
    // confirmation window. This does not change any presentation policy.
    pub fn spawn_refresh_expiry_direct(stream:UnixStream)->std::io::Result<Self> {
        Self::spawn_mode(stream,true,Some(
            crate::native_mode_preview::MODE_CONFIRMATION_WINDOW+std::time::Duration::from_secs(8)))
    }

    fn spawn_mode(mut stream:UnixStream,direct:bool,refresh_hold:Option<std::time::Duration>)->std::io::Result<Self> {
        let normal_read_timeout=if refresh_hold.is_some() {
            Some(stream.read_timeout()?.ok_or_else(||
                std::io::Error::other("refresh transport requires a bounded ordinary ACK read"))?)
        }else{None};
        // If duplicating the FD fails, do NOT start a worker that cannot be
        // interrupted safely during libseat/VT cleanup.
        let shutdown = stream.try_clone()?;
        let (sender, jobs) = mpsc::sync_channel::<ContinuousKmsJob>(1);
        let (results, receiver) = mpsc::sync_channel::<ContinuousKmsResult>(1);
        let poisoned = Arc::new(AtomicBool::new(false));
        let worker_poisoned = Arc::clone(&poisoned);
        let worker = thread::spawn(move || {
            // Consume only once in this worker's original presentation
            // epoch. A later sequence 2 in a reused epoch is not a hold.
            let mut first_ticket=None;
            let mut refresh_hold=refresh_hold;
            while let Ok(job) = jobs.recv() {
                let first_ticket=*first_ticket.get_or_insert(job.planned.ticket);
                let hold=if direct && job.pixels.is_empty() && first_ticket.sequence==1 &&
                    job.planned.ticket.epoch==first_ticket.epoch && job.planned.ticket.sequence==2 {
                    refresh_hold.take()
                }else{None};
                let status = if let Some(hold)=hold {
                    let status=transfer_refresh_hold(&mut stream,&job,hold);
                    let reset=stream.set_read_timeout(normal_read_timeout).map_err(|error|error.to_string());
                    status.and(reset)
                } else if direct && job.pixels.is_empty() {
                    transfer_direct(&mut stream,&job)
                } else {
                    transfer(&mut stream,&job)
                };
                let failed = status.is_err();
                // transfer only borrowed the pixels; move the SAME allocation
                // back to the compositor. No 1280x800 staging copy or second
                // output-size allocation occurs at this ACK boundary.
                let result=ContinuousKmsResult {
                    planned:job.planned,status,pixels:job.pixels,
                };
                // Publish failure BEFORE the result: the Smithay thread must
                // not enqueue a subsequent scene after a failed kernel ACK.
                if failed { worker_poisoned.store(true, Ordering::Release); }
                // Never block the worker while handing results to a stalled
                // compositor: a full result channel is a fatal desync.
                if results.try_send(result).is_err() {
                    worker_poisoned.store(true, Ordering::Release);
                    break;
                }
                if failed { break; }
            }
        });
        Ok(Self { sender: Some(sender), receiver, shutdown, poisoned, worker: Some(worker) })
    }

    pub fn submit(&self, job: ContinuousKmsJob)
        -> Result<(), TrySendError<ContinuousKmsJob>> {
        if self.poisoned.load(Ordering::Acquire) {
            return Err(TrySendError::Disconnected(job));
        }
        match &self.sender {
            Some(sender) => sender.try_send(job),
            None => Err(TrySendError::Disconnected(job)),
        }
    }

    /// Revoke queued jobs, abort any blocked socket I/O and join the writer
    /// before the owner releases the libseat DRM descriptor. Idempotent.
    pub fn stop(&mut self) {
        self.poisoned.store(true, Ordering::Release);
        self.sender.take();
        let _ = self.shutdown.shutdown(Shutdown::Both);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("MELANIA_CONTINUOUS_KMS_WORKER_PANICKED=true");
            }
        }
    }

    pub fn try_result(&self) -> Result<Option<ContinuousKmsResult>, TryRecvError> {
        match self.receiver.try_recv() {
            Ok(result) => Ok(Some(result)),
            Err(TryRecvError::Empty) => Ok(None),
            Err(error) => Err(error),
        }
    }
}

impl Drop for ContinuousKmsWorker {
    fn drop(&mut self) { self.stop(); }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::render_scheduler::FrameTicket;
    use std::time::{Duration, Instant};

    fn plan(epoch: u64, sequence: u64, generation: u64) -> PlannedSceneFrame {
        PlannedSceneFrame { ticket: FrameTicket { epoch, sequence }, generation }
    }

    fn ack(frame: PlannedSceneFrame, status: u8) -> [u8; ACK_BYTES] {
        let mut data = [0u8; ACK_BYTES];
        data[..4].copy_from_slice(b"MLA1");
        data[4..12].copy_from_slice(&frame.ticket.epoch.to_le_bytes());
        data[12..20].copy_from_slice(&frame.ticket.sequence.to_le_bytes());
        data[20..28].copy_from_slice(&frame.generation.to_le_bytes());
        data[28] = status;
        data
    }

    fn result_for(worker: &ContinuousKmsWorker) -> ContinuousKmsResult {
        for _ in 0..300 {
            if let Some(result) = worker.try_result().expect("worker connection") {
                return result;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("bounded KMS worker did not report peer response");
    }

    fn consume(peer: &mut UnixStream) -> PlannedSceneFrame {
        let mut header = [0u8; HEADER_BYTES];
        peer.read_exact(&mut header).unwrap();
        assert_eq!(&header[..4], b"MLF1");
        assert_eq!(u32::from_le_bytes(header[28..32].try_into().unwrap()) as usize,
                   IMAGE_BYTES);
        let mut pixels = vec![0u8; IMAGE_BYTES];
        peer.read_exact(&mut pixels).unwrap();
        PlannedSceneFrame {
            ticket: FrameTicket {
                epoch: u64::from_le_bytes(header[4..12].try_into().unwrap()),
                sequence: u64::from_le_bytes(header[12..20].try_into().unwrap()),
            },
            generation: u64::from_le_bytes(header[20..28].try_into().unwrap()),
        }
    }

    #[test]
    fn direct_gpu_transport_sends_only_ticket_and_requires_matching_ack() {
        let (client,mut peer)=UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let worker=ContinuousKmsWorker::spawn_direct(client).unwrap();
        let frame=plan(7,1,3);
        worker.submit(ContinuousKmsJob{planned:frame,pixels:Vec::new()}).unwrap();
        let mut header=[0u8;HEADER_BYTES];
        peer.read_exact(&mut header).unwrap();
        assert_eq!(&header[..4],b"MLG1");
        assert_eq!(&header[28..32],&0u32.to_le_bytes());
        assert_eq!(&header[4..28],&frame_header(frame)[4..28]);
        peer.write_all(&ack(frame,0)).unwrap();
        let result=result_for(&worker);
        assert!(result.status.is_ok());
        assert!(result.pixels.is_empty());
        worker.submit(ContinuousKmsJob{planned:plan(7,2,4),pixels:Vec::new()}).unwrap();
        peer.read_exact(&mut header).unwrap();
        peer.write_all(&ack(frame,0)).unwrap();
        assert!(result_for(&worker).status.is_err());
    }

    #[test]
    fn refresh_worker_has_one_b2_hold_and_restores_ordinary_timeout() {
        let (client,mut peer)=UnixStream::pair().unwrap();
        let normal=Duration::from_millis(100);
        client.set_read_timeout(Some(normal)).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let inspect=client.try_clone().unwrap();
        let worker=ContinuousKmsWorker::spawn_mode(client,true,Some(Duration::from_secs(1))).unwrap();
        let mut header=[0u8;HEADER_BYTES];
        for sequence in 1..=3 {
            let frame=plan(7,sequence,100+sequence);
            worker.submit(ContinuousKmsJob{planned:frame,pixels:Vec::new()}).unwrap();
            peer.read_exact(&mut header).unwrap();
            assert_eq!(&header[..4],b"MLG1");
            if sequence==2 {
                thread::sleep(normal*2);
                assert!(worker.try_result().unwrap().is_none(),"parked B2 inherited ordinary transport timeout");
            } else {
                assert_eq!(inspect.read_timeout().unwrap(),Some(normal));
            }
            peer.write_all(&ack(frame,0)).unwrap();
            let receipt=result_for(&worker);
            assert_eq!(receipt.planned,frame);
            assert!(receipt.status.is_ok());
            assert_eq!(inspect.read_timeout().unwrap(),Some(normal));
        }
    }

    #[test]
    fn refresh_hold_never_accepts_a_wrong_or_partial_ack() {
        for partial in [false,true] {
            let (client,mut peer)=UnixStream::pair().unwrap();
            client.set_read_timeout(Some(Duration::from_millis(100))).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let worker=ContinuousKmsWorker::spawn_mode(client,true,Some(Duration::from_millis(350))).unwrap();
            let mut header=[0u8;HEADER_BYTES];
            let first=plan(7,1,1);
            worker.submit(ContinuousKmsJob{planned:first,pixels:Vec::new()}).unwrap();
            peer.read_exact(&mut header).unwrap();
            peer.write_all(&ack(first,0)).unwrap();
            assert!(result_for(&worker).status.is_ok());
            let second=plan(7,2,2);
            worker.submit(ContinuousKmsJob{planned:second,pixels:Vec::new()}).unwrap();
            peer.read_exact(&mut header).unwrap();
            if partial {
                let proof=ack(second,0);
                peer.write_all(&proof[..1]).unwrap();
                // Another fragment near the total bound cannot renew it.
                thread::sleep(Duration::from_millis(175));
                peer.write_all(&proof[1..2]).unwrap();
            }else{
                peer.write_all(&ack(first,0)).unwrap();
            }
            let receipt=result_for(&worker);
            assert_eq!(receipt.planned,second);
            assert!(receipt.status.is_err());
            assert!(worker.submit(ContinuousKmsJob{planned:plan(7,3,3),pixels:Vec::new()}).is_err());
        }
    }

    #[test]
    fn refresh_transport_rejects_an_unbounded_baseline_socket() {
        let (client,_peer)=UnixStream::pair().unwrap();
        assert!(ContinuousKmsWorker::spawn_refresh_expiry_direct(client).is_err());
    }

    #[test]
    fn ten_consecutive_generations_without_six_frame_ceiling() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let worker = ContinuousKmsWorker::spawn(client).unwrap();
        let responder = thread::spawn(move || {
            for number in 1..=10 {
                let frame = consume(&mut peer);
                assert_eq!(frame, plan(3, number, number + 100));
                peer.write_all(&ack(frame, 0)).unwrap();
            }
        });
        for number in 1..=10 {
            let frame = plan(3, number, number + 100);
            worker.submit(ContinuousKmsJob {
                planned: frame, pixels: vec![number as u8; IMAGE_BYTES],
            }).unwrap();
            let result = result_for(&worker);
            assert_eq!(result.planned, frame);
            assert!(result.status.is_ok());
        }
        responder.join().unwrap();
    }

    #[test]
    fn verified_ack_returns_same_scene_allocation_without_a_frame_clone() {
        let (client, mut peer)=UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(4))).unwrap();
        let worker=ContinuousKmsWorker::spawn(client).unwrap();
        let frame=plan(19, 1, 73);
        let pixels=vec![0x6au8;IMAGE_BYTES];
        let original_ptr=pixels.as_ptr();
        let original_capacity=pixels.capacity();
        let responder=thread::spawn(move || {
            assert_eq!(consume(&mut peer),frame);
            peer.write_all(&ack(frame,0)).unwrap();
        });
        worker.submit(ContinuousKmsJob{planned:frame,pixels}).unwrap();
        let receipt=result_for(&worker);
        assert_eq!(receipt.planned,frame);
        assert!(receipt.status.is_ok());
        assert_eq!(receipt.pixels.len(),IMAGE_BYTES);
        assert_eq!(receipt.pixels.capacity(),original_capacity);
        assert_eq!(receipt.pixels.as_ptr(),original_ptr,
                   "transport must return original allocation, not its clone");
        assert!(receipt.pixels.iter().all(|&byte|byte==0x6a));
        responder.join().unwrap();
    }

    #[test]
    fn polling_does_not_block_while_peer_delays_ack() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let worker = ContinuousKmsWorker::spawn(client).unwrap();
        let frame = plan(4, 1, 9);
        worker.submit(ContinuousKmsJob {
            planned: frame, pixels: vec![0; IMAGE_BYTES],
        }).unwrap();
        let start = Instant::now();
        assert!(worker.try_result().unwrap().is_none());
        assert!(start.elapsed() < Duration::from_secs(1));
        let received = consume(&mut peer);
        assert_eq!(received, frame);
        assert!(worker.try_result().unwrap().is_none());
        peer.write_all(&ack(frame, 0)).unwrap();
        assert!(result_for(&worker).status.is_ok());
    }

    #[test]
    fn stop_interrupts_blocked_ack_and_cannot_accept_more_jobs() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
        let mut worker = ContinuousKmsWorker::spawn(client).unwrap();
        let frame = plan(9, 1, 13);
        worker.submit(ContinuousKmsJob {
            planned: frame, pixels: vec![0; IMAGE_BYTES],
        }).unwrap();
        // Read the whole frame but never send MLA1. The worker is blocked
        // waiting for the ACK when a VT/error teardown stops it.
        assert_eq!(consume(&mut peer), frame);
        let start = Instant::now();
        worker.stop();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(matches!(worker.submit(ContinuousKmsJob {
            planned: frame, pixels: vec![0; IMAGE_BYTES],
        }), Err(TrySendError::Disconnected(_))));
        let mut byte = [0u8; 1];
        assert_eq!(peer.read(&mut byte).unwrap(), 0);
        // Shutdown is idempotent; Drop must not wait on an already joined worker.
        worker.stop();
    }

    #[test]
    fn stale_epoch_or_generation_cannot_acknowledge_frame() {
        for wrong in [plan(7, 9, 12), plan(8, 9, 11), plan(8, 10, 12)] {
            let (client, mut peer) = UnixStream::pair().unwrap();
            client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
            let worker = ContinuousKmsWorker::spawn(client).unwrap();
            let expected = plan(8, 9, 12);
            worker.submit(ContinuousKmsJob {
                planned: expected, pixels: vec![0; IMAGE_BYTES],
            }).unwrap();
            let received = consume(&mut peer);
            assert_eq!(received, expected);
            peer.write_all(&ack(wrong, 0)).unwrap();
            assert!(result_for(&worker).status.is_err());
        }
    }

    #[test]
    fn failed_ack_poison_prevents_followup_wayland_scene() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let worker = ContinuousKmsWorker::spawn(client).unwrap();
        let first = plan(10, 1, 50);
        worker.submit(ContinuousKmsJob {
            planned: first, pixels: vec![0x41; IMAGE_BYTES],
        }).unwrap();
        assert_eq!(consume(&mut peer), first);
        peer.write_all(&ack(first, 1)).unwrap();
        assert!(result_for(&worker).status.is_err());
        // No new ticket may be accepted after a rejected DRM presentation.
        let second = plan(10, 2, 51);
        assert!(matches!(worker.submit(ContinuousKmsJob {
            planned: second, pixels: vec![0x42; IMAGE_BYTES],
        }), Err(TrySendError::Disconnected(_))));
    }

    #[test]
    fn failed_ack_and_invalid_payload_never_report_success() {
        let (client, mut peer) = UnixStream::pair().unwrap();
        client.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let worker = ContinuousKmsWorker::spawn(client).unwrap();
        let frame = plan(2, 1, 1);
        worker.submit(ContinuousKmsJob {
            planned: frame, pixels: vec![0; IMAGE_BYTES],
        }).unwrap();
        assert_eq!(consume(&mut peer), frame);
        peer.write_all(&ack(frame, 1)).unwrap();
        assert!(result_for(&worker).status.is_err());

        let (client, _peer) = UnixStream::pair().unwrap();
        let worker = ContinuousKmsWorker::spawn(client).unwrap();
        worker.submit(ContinuousKmsJob {
            planned: frame, pixels: vec![0; 16],
        }).unwrap();
        assert!(result_for(&worker).status.is_err());
    }
}
