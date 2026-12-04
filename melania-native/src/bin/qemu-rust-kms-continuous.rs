//! Stage 45: explicitly opted-in continuous-generation DRM/KMS receiver.
//!
//! Disposable QEMU-only proof, independent from the existing 1..=6-frame
//! receiver. A successful MLA1 acknowledgement is sent only after the kernel
//! confirms that the submitted framebuffer is on the VM CRTC. No production
//! session, host GPU access, or desktop readiness is implied.
use drm::{
    buffer::{Buffer,DrmFourcc},
    control::{self,Device as ControlDevice,PageFlipFlags,
              connector,crtc,dumbbuffer,framebuffer},
};
use std::{
    error::Error,
    fs::{self,File,OpenOptions},
    os::fd::{AsFd,AsRawFd,BorrowedFd},
    os::unix::net::UnixStream,
    io::{Read,Write},
    path::Path,
    thread,
    time::{Duration,Instant},
};

const W:usize=1280;
const H:usize=800;
const FIRST:&str="/run/melania-native-qemu/client-frame.bgra";
const SECOND:&str="/run/melania-native-qemu/client-frame-2.bgra";
const OPT_IN:&str="MELANIA_QEMU_CONTINUOUS_KMS";

/// Copy only rows that differ from the last contents of THIS framebuffer.
/// A double-buffered scanout cannot use the previously displayed frame as
/// its baseline: the destination contains the frame from two flips ago.
/// An absent baseline always initializes every row. Padding is untouched.
fn update_scanout_rows(
    destination: &mut [u8], pitch: usize, pixels: &[u8],
    row_bytes: usize, height: usize, baseline: Option<&mut Vec<u8>>,
) -> Result<usize, &'static str> {
    let source_len = row_bytes.checked_mul(height).ok_or("scanout source overflow")?;
    let mapped_len = pitch.checked_mul(height).ok_or("scanout pitch overflow")?;
    if row_bytes == 0 || height == 0 || pitch < row_bytes ||
        pixels.len() != source_len || destination.len() < mapped_len {
        return Err("invalid scanout row geometry");
    }
    let mut baseline = baseline;
    let known = baseline.as_ref().is_some_and(|b| b.len() == source_len);
    let mut copied = 0;
    for y in 0..height {
        let start = y * row_bytes;
        let end = start + row_bytes;
        let changed = !known || baseline.as_ref()
            .is_none_or(|b| b[start..end] != pixels[start..end]);
        if changed {
            let target = y * pitch;
            destination[target..target + row_bytes].copy_from_slice(&pixels[start..end]);
            copied += 1;
            if known {
                if let Some(b) = baseline.as_mut() {
                    b[start..end].copy_from_slice(&pixels[start..end]);
                }
            }
        }
    }
    if !known {
        if let Some(b) = baseline.as_mut() {
            b.clear();
            b.extend_from_slice(pixels);
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod scanout_row_tests {
    use super::update_scanout_rows;

    #[test]
    fn alternating_buffers_compare_against_their_own_previous_contents() {
        let mut a = vec![99; 12];
        let mut b = a.clone();
        let mut ca = Vec::new();
        let mut cb = Vec::new();
        let first = [1, 2, 3, 4, 5, 6, 7, 8];
        let second = [1, 2, 3, 4, 9, 9, 9, 9];
        assert_eq!(update_scanout_rows(&mut a, 6, &first, 4, 2, Some(&mut ca)), Ok(2));
        assert_eq!(update_scanout_rows(&mut b, 6, &second, 4, 2, Some(&mut cb)), Ok(2));
        assert_eq!(update_scanout_rows(&mut a, 6, &second, 4, 2, Some(&mut ca)), Ok(1));
        assert_eq!(a, b);
        assert_eq!(&a[4..6], &[99, 99]);
        assert_eq!(&a[10..12], &[99, 99]);
        assert_eq!(update_scanout_rows(&mut b, 6, &second, 4, 2, Some(&mut cb)), Ok(0));
    }

    #[test]
    fn unchanged_back_buffer_needs_no_writes_even_when_front_buffer_differs() {
        let mut a = [0; 8];
        let mut b = [0; 8];
        let mut ca = Vec::new();
        let mut cb = Vec::new();
        let first = [1; 8];
        let second = [2; 8];
        assert_eq!(update_scanout_rows(&mut a, 4, &first, 4, 2, Some(&mut ca)), Ok(2));
        assert_eq!(update_scanout_rows(&mut b, 4, &second, 4, 2, Some(&mut cb)), Ok(2));
        assert_eq!(update_scanout_rows(&mut a, 4, &first, 4, 2, Some(&mut ca)), Ok(0));
        assert_eq!(a, first);
        assert_eq!(b, second);
    }

    #[test]
    fn disabled_delta_and_invalid_geometry_are_safe() {
        let mut dest = [0; 8];
        let mut baseline = vec![1; 8];
        assert!(update_scanout_rows(&mut dest, 3, &[2; 8], 4, 2, Some(&mut baseline)).is_err());
        assert_eq!(dest, [0; 8]);
        assert_eq!(baseline, vec![1; 8]);
        assert_eq!(update_scanout_rows(&mut dest, 4, &[2; 8], 4, 2, None), Ok(2));
        assert_eq!(dest, [2; 8]);
    }
}

struct Card(File);
impl AsFd for Card {
    fn as_fd(&self)->BorrowedFd<'_> {self.0.as_fd()}
}
impl drm::Device for Card {}
impl ControlDevice for Card {}

impl Card {
    /// Kernel ownership is independent of route readbacks: GETCRTC can
    /// still show an old matching FB after seatd revoked DRM master.
    fn verify_master(&self)->Result<(),Box<dyn Error>> {
        #[link(name="drm")]
        unsafe extern "C" {fn drmAuthMagic(fd:libc::c_int,magic:libc::c_uint)->libc::c_int;}
        // Linux allocates authentication tokens starting at one. AuthMagic
        // is gated by DRM_MASTER and zero cannot authenticate a client.
        // Unlike libdrm drmIsMaster(), do not count ENODEV, EIO etc. as
        // affirmative ownership just because they differ from EACCES.
        // SAFETY: this live File owns the FD for the entire call.
        let result=unsafe {drmAuthMagic(self.as_fd().as_raw_fd(),0)};
        verify_master_probe_result(result)
    }
}

#[derive(Debug)]
pub(crate) struct CpuMasterRevoked;

impl std::fmt::Display for CpuMasterRevoked {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.write_str("native CPU KMS DRM master no longer held")
    }
}

impl Error for CpuMasterRevoked {}

fn verify_master_probe_result(result:libc::c_int)->Result<(),Box<dyn Error>> {
    if result == -libc::EINVAL {return Ok(());}
    if result == -libc::EACCES {
        return Err(CpuMasterRevoked.into());
    }
    Err(format!("native CPU KMS DRM master query failed: {result}").into())
}

#[cfg(test)]
mod master_probe_tests {
    use super::{verify_master_probe_result,CpuMasterRevoked};

    #[test]
    fn only_reserved_token_rejection_proves_master() {
        assert!(verify_master_probe_result(-libc::EINVAL).is_ok());
        assert!(verify_master_probe_result(-libc::EACCES).unwrap_err().is::<CpuMasterRevoked>());
        assert!(!verify_master_probe_result(-libc::ENODEV).unwrap_err().is::<CpuMasterRevoked>());
        for unusable in [-libc::EACCES,-libc::ENODEV,-libc::ENOTTY,-libc::EIO,-libc::EBADF,0] {
            assert!(verify_master_probe_result(unusable).is_err());
        }
    }
}

fn guest_only()->Result<(),Box<dyn Error>> {
    let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    let vm=["QEMU","Bochs","KVM"].iter().any(|x|vendor.contains(x)||model.contains(x));
    let vt=fs::read_link("/proc/self/fd/0")
        .map(|p|p==Path::new("/dev/tty1")).unwrap_or(false);
    if !vm || !vt || std::env::var(OPT_IN).as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
       std::env::var_os("DISPLAY").is_some() ||
       std::env::var_os("WAYLAND_DISPLAY").is_some()
    {
        return Err("MELANIA_RUST_CONTINUOUS_KMS_BLOCKED=QEMU_DMI_TTY1_OPTIN_REQUIRED".into());
    }
    Ok(())
}

fn read_image(path:&str)->Result<Vec<u8>,Box<dyn Error>> {
    let meta=fs::symlink_metadata(path)?;
    if !meta.file_type().is_file() || meta.len()!=(W*H*4) as u64 {
        return Err(format!("invalid Rust wl_shm snapshot: {path}").into());
    }
    let contents=fs::read(path)?;
    if contents.len()!=W*H*4 {
        return Err("short client-surface file".into());
    }
    Ok(contents)
}

fn upload(card:&Card,pixels:&[u8])
    ->Result<dumbbuffer::DumbBuffer,Box<dyn Error>>
{
    let mut buffer=card.create_dumb_buffer((W as u32,H as u32),DrmFourcc::Xrgb8888,32)?;
    let pitch=buffer.pitch() as usize;
    if pitch<W*4 {return Err("DRM dumb buffer pitch too small".into());}
    {
        let mut map=card.map_dumb_buffer(&mut buffer)?;
        let dst=map.as_mut();
        if dst.len()<H*pitch {return Err("DRM mapping shorter than framebuffer".into());}
        for y in 0..H {
            dst[y*pitch..y*pitch+W*4].copy_from_slice(
                &pixels[y*W*4..(y+1)*W*4]
            );
        }
    }
    Ok(buffer)
}

/// On every exit path, attempt to restore the original CRTC before
/// freeing framebuffer objects. A failure is fatal for the VM CI gate.
struct Restore<'a> {
    card:&'a Card,
    original:crtc::Info,
    connector:connector::Handle,
    original_encoder:control::encoder::Handle,
    submitted:bool,
    restored:bool,
    ownership_lost:bool,
    persistent_master_fence:bool,
    owned_fbs:[framebuffer::Handle;2],
}
impl Restore<'_> {
    /// Fence only the libseat-owned persistent path here. Finite legacy
    /// receivers retain their historical diagnostic contract.
    fn require_persistent_master(&mut self)->Result<(),Box<dyn Error>> {
        if self.persistent_master_fence {
            if let Err(error)=self.card.verify_master() {
                self.ownership_lost=true;
                return Err(error);
            }
        }
        Ok(())
    }

    fn restore(&mut self)->Result<(),Box<dyn Error>> {
        if self.ownership_lost {
            return Err("DRM ownership lost: refusing stale CRTC rollback".into());
        }
        if !self.submitted {
            self.restored=true;
            return Ok(());
        }
        self.require_persistent_master()?;
        let old=self.original;
        // Do not overwrite a foreign scanout acquired since the last ACK.
        // An unreadable DRM resource is a lost ownership proof. Mark the
        // rollback guard permanently unsafe, including its Drop retry.
        // Read the actual original encoder route twice. A re-routed
        // connector is foreign KMS ownership, even on the same CRTC.
        let safe=melania_native::native_kms_scanout::verify_rollback_route(
            self.card,&old,self.connector,self.original_encoder,&self.owned_fbs,
        ).map_err(|error|{
            self.ownership_lost=true;
            error
        })?;
        if !safe {
            self.ownership_lost=true;
            return Err("DRM rollback refused: original connector/encoder/mode/position/FB changed".into());
        }
        println!("MELANIA_RUST_KMS_ROLLBACK_ORIGINAL_ENCODER_VERIFIED=true");
        // A failed restoring modeset can have partially affected kernel state.
        // Never let Drop issue the same ioctl again without fresh ownership
        // acquisition: the original route may have been taken over.
        self.require_persistent_master()?;
        self.card.set_crtc(old.handle(),old.framebuffer(),old.position(),
                           &[self.connector],old.mode()).map_err(|error|{
            self.ownership_lost=true;
            error
        })?;
        // Once a restore ioctl has been submitted, unreadable verification
        // cannot authorize Drop to issue the same modeset again.
        let connector_attached=melania_native::native_kms_scanout::verify_rollback_route(
            self.card,&old,self.connector,self.original_encoder,&[],
        ).map_err(|error|{
            self.ownership_lost=true;
            error
        })?;
        self.restored=connector_attached;
        println!("MELANIA_RUST_KMS_CONNECTOR_RESTORE_VERIFIED={connector_attached}");
        println!("MELANIA_RUST_KMS_RESTORE_VERIFIED={}",self.restored);
        if !self.restored {
            // A verified mismatch may mean another DRM owner took over
            // after our modeset. Never let Drop attempt that modeset again.
            self.ownership_lost=true;
            return Err("Rust KMS CRTC restore mismatch".into());
        }
        Ok(())
    }
}
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if self.submitted && !self.restored && !self.ownership_lost {
            // Best-effort safety recovery even on an intermediate error.
            let _=self.restore();
        }
    }
}

fn wait_for_fb(card:&Card,handle:crtc::Handle,fb:framebuffer::Handle)
    ->Result<(),Box<dyn Error>>
{
    let until=Instant::now()+Duration::from_secs(2);
    while Instant::now()<until {
        if card.get_crtc(handle)?.framebuffer()==Some(fb) {return Ok(());}
        thread::sleep(Duration::from_millis(20));
    }
    Err("page flip did not visibly change CRTC framebuffer".into())
}

fn run()->Result<(),Box<dyn Error>> {
    guest_only()?;
    // Preserve the existing separate-process receiver for historical QEMU
    // CI. The same receiver may now also run in the Smithay server process.
    let stream=UnixStream::connect(
        "/run/melania-native-qemu/continuous-frame-stream.sock"
    )?;
    let card=OpenOptions::new().read(true).write(true).open("/dev/dri/card0")?;
    run_stream(stream,card)
}

/// First real single-process integration checkpoint: the Smithay compositor
/// can give this DRM presenter a pre-connected socket pair without launching
/// an external KMS executable. All QEMU/tty1/opt-in safety checks still apply.
/// This does NOT make direct card0 access a production libseat backend.
pub(crate) fn run_embedded(stream:UnixStream,card:File)->Result<(),Box<dyn Error>> {
    guest_only()?;
    if std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS").as_deref()!=Ok("YES_QEMU_VM") {
        return Err("embedded KMS needs explicit QEMU opt-in".into());
    }
    // QEMU-only Stage109: actual owned wl_shm scene pixels -> GLES texture
    // -> reused GBM DMA-BUF -> DRM page flip -> verified CRTC -> MLA1 ACK.
    // The existing CPU dumb-buffer path remains the default and rollback
    // behavior is unchanged unless this exact VM experiment is requested.
    match std::env::var("MELANIA_NATIVE_GPU_WAYLAND_KMS").ok().as_deref() {
        None=>{
            if std::env::var_os("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND").is_some() {
                return Err("persistent GPU mode requires explicit GPU Wayland backend".into());
            }
            run_stream(stream,card)
        },
        Some("YES_DISPOSABLE_QEMU")=>{
            let persistent_gpu=
                std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND")
                    .ok();
            match persistent_gpu.as_deref() {
                None=>{
                    if std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").is_ok() ||
                       std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").as_deref()!=Ok("24") ||
                       std::env::var("MELANIA_NATIVE_QEMU_FRAME_TARGET").as_deref()!=Ok("24") {
                        return Err("GPU Wayland scene requires explicit finite 24-frame isolated QEMU mode".into());
                    }
                }
                Some("YES_DISPOSABLE_QEMU")=>{
                    if std::env::var("MELANIA_NATIVE_PERSISTENT_KMS")
                            .as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
                       std::env::var_os("MELANIA_QEMU_CONTINUOUS_FRAMES").is_some() ||
                       std::env::var_os("MELANIA_NATIVE_QEMU_FRAME_TARGET").is_some() {
                        return Err("persistent GPU Wayland requires no finite frame budget and isolated QEMU libseat".into());
                    }
                }
                Some(_)=>return Err("invalid persistent GPU Wayland opt-in".into()),
            }
            melania_native::native_gbm_scanout::qemu_wayland_gpu_scene_stream(
                stream,card.into(),
            )
        }
        Some(_)=>Err("unknown native GPU Wayland opt-in denied".into()),
    }
}

/// Same libseat-owned DRM worker, with a typed in-process DMA-BUF route.
pub(crate) fn run_embedded_direct(
    stream:UnixStream,card:File,
    gpu:std::sync::mpsc::Receiver<melania_native::continuous_kms_stream::DirectGpuFrame>,
    recovery:melania_native::retained_gpu_layout::SharedShmRecovery,
)->Result<(),Box<dyn Error>> {
    guest_only()?;
    let persistent_direct=melania_native::native_frame_budget::persistent_direct_gpu_mode_matches(
        std::env::var("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").ok().as_deref(),
        std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_QEMU_FRAME_TARGET").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_GPU_ROLLING_RETIRE").ok().as_deref(),
    );
    if std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS").as_deref()!=Ok("YES_QEMU_VM") ||
       std::env::var("MELANIA_NATIVE_DIRECT_CLIENT_GBM").as_deref()!=Ok("YES_QEMU_VM") ||
       (std::env::var_os("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").is_some() && !persistent_direct) ||
       (!persistent_direct && !melania_native::native_frame_budget::direct_gpu_move_budget_matches(
           std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").ok().as_deref(),
           std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").ok().as_deref(),
           std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").ok().as_deref()
       )) {
        return Err("direct GBM requires explicit isolated QEMU opt-in and exact mode frame target".into());
    }
    melania_native::native_gbm_scanout::qemu_direct_client_gpu_scene_stream_with_recovery(
        stream,card.into(),gpu,recovery)
}

/// Hold the second real present receipt solely in the original CPU epoch
/// of the disposable kernel VT test. The rebuilt presenter never holds it.
pub(crate) fn run_embedded_vt_ack_barrier(
    stream:UnixStream,card:File,
)->Result<(),Box<dyn Error>> {
    guest_only()?;
    if std::env::var("MELANIA_NATIVE_PREPARED_VT").as_deref()!=Ok("PENDING_LOSS_DISPOSABLE_QEMU") ||
       std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS").as_deref()!=Ok("YES_QEMU_VM") ||
       std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").as_deref()!=Ok("YES_DISPOSABLE_QEMU") {
        return Err("VT pending-ACK barrier requires isolated persistent CPU KMS".into());
    }
    run_stream_with_vt_ack_barrier(stream,card,true)
}

fn run_stream(stream:UnixStream,card_file:File)->Result<(),Box<dyn Error>> {
    run_stream_with_vt_ack_barrier(stream,card_file,false)
}

fn run_stream_with_vt_ack_barrier(
    mut stream:UnixStream,card_file:File,hold_second_vt_ack:bool,
)->Result<(),Box<dyn Error>> {
    // The persistent Smithay owner is damage-driven. A compositor that is
    // idle for 12 seconds is still healthy: only a clean transport EOF from
    // signal shutdown may terminate this receiver. The finite QEMU legacy
    // probes continue to fail closed on a stalled frame source.
    let idle_persistent=std::env::var("MELANIA_NATIVE_PERSISTENT_KMS")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
        std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    // The finite dynamic-pointer QMP scenario deliberately pauses after
    // frame 12 while the host captures the CRTC and injects real USB input.
    // That external input is not a stalled compositor: keep a bounded 45s
    // receive deadline only for this explicitly opted-in disposable VM case.
    // Other finite probes retain the original 12s fail-closed timeout.
    let qmp_pointer_input=std::env::var("MELANIA_QEMU_CONTINUOUS_DYNAMIC_POINTER")
        .as_deref()==Ok("YES_QEMU_VM") && !idle_persistent;
    stream.set_read_timeout(if idle_persistent {
        None
    } else if qmp_pointer_input {
        Some(Duration::from_secs(45))
    } else {
        Some(Duration::from_secs(12))
    })?;
    stream.set_write_timeout(Some(Duration::from_secs(7)))?;
    println!("MELANIA_RUST_CONTINUOUS_KMS_CONNECTED=true");

    // Embedded mode passes the FD opened via the same live libseat session.
    // The legacy independent receiver still opens its own VM-only descriptor.
    let card=Card(card_file);
    if idle_persistent {card.verify_master()?;}
    let resources=card.resource_handles()?;
    if resources.crtcs().len()!=1 || resources.connectors().is_empty() ||
       resources.connectors().len()>8 {
        return Err("QEMU stream requires exactly one active CRTC".into());
    }
    let topology=melania_native::native_output_topology::inspect_stable_active_outputs(&card)?;
    let route=topology.single_active()?;
    println!("MELANIA_RUST_KMS_TOPOLOGY_STABLE_OUTPUTS={}",topology.active.len());
    let crtc_handle=route.crtc;
    let original=card.get_crtc(crtc_handle)?;
    let mode=original.mode().ok_or("QEMU CRTC has no active mode")?;
    if mode.size()!=(W as u16,H as u16) || original.framebuffer().is_none() {
        return Err("QEMU streaming requires active 1280x800 framebuffer".into());
    }
    if original.framebuffer()!=Some(route.original_fb) {
        return Err("QEMU streaming original FB_ID changed after topology capture".into());
    }
    let connected=vec![route.connector];
    let original_encoder=card.get_connector(route.connector,false)?
        .current_encoder().ok_or("Original CPU scanout connector has no encoder")?;
    // The stable inventory pins an exact connector->encoder identity. Merely
    // finding *another* encoder aimed at the same CRTC after hotplug/VT can
    // make us adopt a foreign scanout as our original rollback target.
    // Reject the takeover BEFORE allocating owned CPU dumb framebuffers.
    if original_encoder!=route.original_encoder {
        return Err("CPU KMS original encoder changed since stable topology".into());
    }
    if card.get_encoder(original_encoder)?.crtc()!=Some(crtc_handle) {
        return Err("Original CPU scanout encoder moved after route snapshot".into());
    }

    let mut db1=card.create_dumb_buffer((W as u32,H as u32),DrmFourcc::Xrgb8888,32)?;
    let mut db2=card.create_dumb_buffer((W as u32,H as u32),DrmFourcc::Xrgb8888,32)?;
    let fb1=card.add_framebuffer(&db1,24,32)?;
    let fb2=card.add_framebuffer(&db2,24,32)?;
    let mut rollback=Restore{
        card:&card,original,connector:connected[0],original_encoder,submitted:false,restored:false,ownership_lost:false,
        persistent_master_fence:idle_persistent,owned_fbs:[fb1,fb2]
    };
    // Retain two complete CPU scene buffers for the entire KMS presenter
    // lifetime, including persistent Wayland sessions. The transport reads
    // into the inactive staging Vec; after a fully confirmed KMS frame and
    // successful MLA1 ACK, swap the two allocations without copying them.
    // Avoid a new 1280*800*4-byte heap allocation for every client commit.
    let mut pixels=vec![0u8;W*H*4];
    let mut previous_pixels=vec![0u8;W*H*4];
    let mut have_previous_pixels=false;
    // Explicit QEMU experiment: retain one baseline per dumb framebuffer,
    // not per presented frame. No extra full-frame allocations by default.
    let delta_rows=std::env::var("MELANIA_QEMU_KMS_DELTA_ROWS")
        .as_deref()==Ok("1");
    let mut scanout_baselines=[Vec::new(),Vec::new()];
    // Kernel FB ownership still lives in the separately retained dumb buffers.
    // The pointers prove these two heap allocations were retained, not swapped
    // out for fresh allocations by the frame transport.
    let staging_allocations=[pixels.as_ptr(),previous_pixels.as_ptr()];
    let mut flip_ledger=melania_native::native_flip_ledger::NativeFlipLedger::default();
    let mut event_router=melania_native::native_drm_flip::DrmFlipEventRouter::default();
    event_router.bind_active_crtcs(&[crtc_handle])?;

    // Stage84 allows one real GTK image only with the explicit VM opt-in.
    // All historical tests retain the stricter 8..=64-frame count.
    let real_gtk_panel=std::env::var("MELANIA_QEMU_REAL_GTK_PANEL_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    let real_gtk_two_frame=real_gtk_panel && std::env::var("MELANIA_QEMU_GTK_TWO_FRAME_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    let real_gtk_start=real_gtk_two_frame &&
        std::env::var("MELANIA_QEMU_GTK_START_KMS")
            .as_deref()==Ok("YES_QEMU_VM");
    // Do not silently turn invalid or mismatched frame targets into 12.
    // The Wayland sender and DRM receiver must agree before touching KMS.
    let gtk_expected=if real_gtk_start {Some(3)}
        else if real_gtk_two_frame {Some(2)}
        else if real_gtk_panel {Some(1)}
        else {None};
    let configured=std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").ok();
    // The new VM-only mode runs until the in-process Wayland owner closes its
    // transport on SIGTERM/SIGINT. No implicit frame budget or host login.
    // Legacy QMP tests keep their exact, finite frame contracts.
    let persistent=std::env::var("MELANIA_NATIVE_PERSISTENT_KMS")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if persistent && (
        std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS").as_deref()!=Ok("YES_QEMU_VM") ||
        configured.is_some() || gtk_expected.is_some() ||
        std::env::var_os("MELANIA_NATIVE_QEMU_FRAME_TARGET").is_some()
    ) {
        return Err("persistent DRM requires one-process QEMU, no legacy frame budget or GTK proof".into());
    }
    // Disposable regression only: hold the first real CRTC receipt until
    // the owner cancels the transport. Normal KMS never waits here.
    let hold_for_drm_change=match std::env::var("MELANIA_QEMU_KMS_REVOKE_DRAIN_PROBE").ok().as_deref() {
        None=>false,
        Some("YES_DISPOSABLE_QEMU") if idle_persistent && persistent=>true,
        Some(_)=>return Err("DRM-change drain probe requires isolated persistent CPU KMS".into()),
    };
    let total=if persistent {None} else {
        Some(melania_native::native_frame_budget::receiver_frame_budget(
            configured.as_deref(),gtk_expected,
        )?)
    };
    let mut frames_seen=0u64;
    let attempt=(||->Result<(),Box<dyn Error>> {
        let mut previous_identity:Option<melania_native::native_frame_order::FrameIdentity>=None;
        // One CRTC+two retained dumb buffers, with bounded transport and
        // kernel event verification on each flip. No ordinal limit here.
        loop {
            if total.is_some_and(|limit|frames_seen>=limit) {break;}
            let index=frames_seen;
            // One absolute deadline covers BOTH finite header and pixel
            // reads; neither transient EAGAIN nor trickled bytes reset it.
            // The QMP pointer scenario retains its explicitly bounded 45s,
            // while all other finite VM proofs retain 12s.
            let finite_deadline=if persistent {None} else {
                Some(Instant::now().checked_add(if qmp_pointer_input {
                    Duration::from_secs(45)
                } else {
                    Duration::from_secs(12)
                }).ok_or("finite KMS deadline overflow")?)
            };
            let mut header=[0u8;32];
            // Keep checking this exact kernel CRTC, encoder and last ACKed
            // framebuffer during idle AND fragmented header/pixel reads.
            // No partial MLF1 client can hide a VT takeover for 30 seconds.
            let expected_read_fb=if index==0 {route.original_fb}
                else if index%2==0 {fb2} else {fb1};
            let mut verify_read_drm=||{
                let owned=melania_native::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    &card,crtc_handle,connected[0],original_encoder,
                    expected_read_fb,(W as u16,H as u16),
                mode,original.position());
                match owned {
                    Ok(true)=>Ok(()),
                    Ok(false) | Err(_) => {
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        Err(std::io::Error::new(
                            std::io::ErrorKind::PermissionDenied,
                            "Persistent CPU output lost original DRM scanout during frame reception",
                        ))
                    }
                }
            };
            let pending_read=if persistent {
                let Some(read)=melania_native::native_persistent_frame_receive::
                    PersistentFrameRead::begin_with_idle_guard(
                        &mut stream,&mut header,
                        melania_native::native_persistent_frame_receive::MAX_PARTIAL_FRAME_TIME,
                        &mut verify_read_drm,
                    )? else {
                    // A clean EOF at a frame boundary is a normal shutdown.
                    break;
                };
                Some(read)
            } else {
                melania_native::native_persistent_frame_receive::read_finite_exact_guarded(
                    &mut stream,&mut header,
                    finite_deadline.ok_or("finite KMS header deadline missing")?,
                    &mut verify_read_drm,
                ).map_err(|error|format!(
                    "finite CPU KMS frame {} header/DRM receive failed: {error}",index+1
                ))?;
                None
            };
            if &header[..4]!=b"MLF1" {
                return Err("QEMU continuous KMS frame magic mismatch".into());
            }
            let epoch=u64::from_le_bytes(header[4..12].try_into()?);
            let sequence=u64::from_le_bytes(header[12..20].try_into()?);
            let generation=u64::from_le_bytes(header[20..28].try_into()?);
            let length=u32::from_le_bytes(header[28..32].try_into()?) as usize;
            if length!=W*H*4 || sequence==0 {
                return Err("QEMU continuous KMS payload or ticket invalid".into());
            }
            let identity=melania_native::native_frame_order::FrameIdentity::new(
                epoch,sequence,generation);
            if !identity.accepted_after(previous_identity,persistent) {
                return Err("QEMU continuous KMS received stale or reordered scene".into());
            }
            if let Some(read)=pending_read {
                read.read_payload_guarded(&mut stream,&mut pixels,&mut verify_read_drm)?;
            } else {
                melania_native::native_persistent_frame_receive::read_finite_exact_guarded(
                    &mut stream,&mut pixels,
                    finite_deadline.ok_or("finite KMS pixels deadline missing")?,
                    &mut verify_read_drm,
                ).map_err(|error|format!(
                    "finite CPU KMS frame {} pixel/DRM receive failed: {error}",index+1
                ))?;
            }
            if !persistent && have_previous_pixels && previous_pixels==pixels {
                return Err("QEMU continuous KMS received identical consecutive pixels".into());
            }
            // Prove the exact distinctive GPU-drawn client color survived
            // the other PROCESS' GBM/EGL texture import, GPU readback,
            // Smithay scene composition, and the MLF1 transport. Sampling
            // the physical display's intended client rectangle forbids a
            // false all-background or synthetic frame passing as GPU input.
            let dmabuf_kms=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_KMS")
                .as_deref()==Ok("YES_QEMU_VM");
            if dmabuf_kms && index==0 {
                let center=((120+112)*W+(160+180))*4;
                let [blue,green,red]=pixels[center..center+3]
                    .try_into().map_err(|_|"GPU client KMS sample truncated")?;
                if !(160..=211).contains(&blue) ||
                   !(25..=76).contains(&green) ||
                   !(60..=113).contains(&red) {
                    return Err(format!(
                        "GPU client pixel did not reach DRM framebuffer: B={blue} G={green} R={red}"
                    ).into());
                }
                // The *same real client DMA-BUF* contains a partially
                // transparent GPU tile at local (40,40). Verify source-over
                // compositing with the actual opaque scene background
                // survived EGL import, GPU->CPU readback and KMS transport.
                // Old alpha-dropping code produces B~93 instead of B~122.
                // GLES scissor uses bottom-origin coordinates. A client
                // patch at GL y=20..56 appears at top-origin y=168..204
                // after the real EGL readback (height 224).
                // QEMU previously observed B=186,G=46,R=84 at y=40:
                // that is the opaque base tile, not the alpha patch.
                let alpha_sample=((120+(224-1-40))*W+(160+40))*4;
                // An independent control sample detects a double flip:
                // the original y=40 must still contain the opaque tile.
                let opaque_sample=((120+40)*W+(160+40))*4;
                let [opaque_b,opaque_g,opaque_r]=pixels[opaque_sample..opaque_sample+3]
                    .try_into().map_err(|_|"GPU opaque KMS control sample truncated")?;
                if !(160..=211).contains(&opaque_b) ||
                   !(25..=76).contains(&opaque_g) ||
                   !(60..=113).contains(&opaque_r) {
                    return Err(format!(
                        "GPU alpha orientation control was not opaque: B={opaque_b} G={opaque_g} R={opaque_r}"
                    ).into());
                }
                let [alpha_b,alpha_g,alpha_r]=pixels[alpha_sample..alpha_sample+3]
                    .try_into().map_err(|_|"GPU alpha KMS sample truncated")?;
                if !(112..=135).contains(&alpha_b) ||
                   !(28..=51).contains(&alpha_g) ||
                   !(42..=70).contains(&alpha_r) {
                    return Err(format!(
                        "GPU client premultiplied alpha did not blend into DRM scanout: B={alpha_b} G={alpha_g} R={alpha_r}"
                    ).into());
                }
                println!("MELANIA_RUST_GPU_CLIENT_ALPHA_BLENDED_IN_DRM=true");
                println!("MELANIA_RUST_GPU_CLIENT_FRAME1_PIXELS_IN_DRM=true");
            }
            if dmabuf_kms && index==1 &&
                std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU")
                    .as_deref()==Ok("YES_QEMU_VM") {
                // Frame 2 came from a separately allocated and imported
                // genuine Wayland GPU BO, not a replay of the first frame
                // or the first fallback wl_shm snapshot.
                let second_sample=((120+112)*W+(160+180))*4;
                let [blue,green,red]=pixels[second_sample..second_sample+3]
                    .try_into().map_err(|_|"second GPU KMS sample truncated")?;
                if !(51..=85).contains(&blue) ||
                   !(145..=181).contains(&green) ||
                   !(17..=49).contains(&red) {
                    return Err(format!(
                        "second client GPU DMA-BUF did not reach DRM: B={blue} G={green} R={red}"
                    ).into());
                }
                println!("MELANIA_RUST_GPU_CLIENT_FRAME2_PIXELS_IN_DRM=true");
            }
            // Verify the previously ACKed kernel scanout is STILL ours.
            // A VT pause, external modeset or hotplug must fail closed.
            let previous_fb=if index==0 {route.original_fb}
                else if index%2==0 {fb2} else {fb1};
            let owned=melania_native::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc_handle,connected[0],original_encoder,previous_fb,(W as u16,H as u16),
            mode,original.position()).map_err(|error| {
                // EIO/ENODEV during VT loss is not a harmless read failure.
                // Never reuse the event router after this acquisition fails.
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("persistent CPU DRM scanout ownership changed before submission".into());
            }
            let framebuffer=if index%2==0 {fb1} else {fb2};
            let target=if index%2==0 {&mut db1} else {&mut db2};
            let pitch=target.pitch() as usize;
            if pitch<W*4 {return Err("invalid continuous dumb buffer pitch".into());}
            {
                let mut map=card.map_dumb_buffer(target)?;
                let bytes=map.as_mut();
                if bytes.len()<H*pitch {
                    return Err("DRM continuous map shorter than image".into());
                }
                let baseline=if delta_rows {
                    Some(&mut scanout_baselines[(index%2) as usize])
                } else {None};
                let copied=update_scanout_rows(bytes,pitch,&pixels,W*4,H,baseline)?;
                if delta_rows {
                    println!("MELANIA_RUST_KMS_ROWS_COPIED={copied}/{H} frame={}",index+1);
                }
            }
            if index==0 {
                // Treat any attempt to change scanout as requiring rollback:
                // even a failed ioctl must not bypass the recovery guard.
                rollback.require_persistent_master()?;
                rollback.submitted=true;
                card.set_crtc(crtc_handle,Some(framebuffer),
                    original.position(),&connected,Some(mode))?;
            } else {
                // VirtIO DRM may still have the previous asynchronous flip
                // pending even after its FB_ID becomes visible. EAGAIN is
                // transient; retry only this error, with a strict deadline.
                // Other DRM errors fail immediately and no frame is ACKed
                // until wait_for_fb verifies the actual CRTC framebuffer.
                flip_ledger.begin_flip()
                    .map_err(|error|format!("DRM flip already pending or revoked: {error:?}"))?;
                let flip_deadline=Instant::now()+Duration::from_secs(2);
                loop {
                    // An EAGAIN retry is a NEW KMS ioctl. A VT takeover or
                    // external modeset may happen during the sleep between
                    // attempts, even though the first ownership check passed.
                    // Verify the exact current kernel encoder/CRTC/FB_ID
                    // before EVERY retry, and permanently revoke rollback
                    // if this seat no longer owns that scanout.
                    let retry_owned=melania_native::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                        &card,crtc_handle,connected[0],original_encoder,
                        previous_fb,(W as u16,H as u16),
                    mode,original.position()).map_err(|error|{
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        error
                    })?;
                    if !retry_owned {
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        return Err("CPU KMS page-flip retry lost original DRM ownership".into());
                    }
                    rollback.require_persistent_master()?;
                    match card.page_flip(crtc_handle,framebuffer,PageFlipFlags::EVENT,None) {
                        Ok(())=>{
                            event_router.arm_flip(crtc_handle)?;
                            break;
                        },
                        Err(error) if error.raw_os_error()==Some(11) &&
                            Instant::now()<flip_deadline => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(error)=>return Err(error.into()),
                    }
                }
            }
            // The modeset on the first frame is synchronous. Every actual
            // subsequent flip must deliver a DRM page-flip/vblank event
            // before any framebuffer or Wayland callback is acknowledged.
            // This fails closed (no polling-only success) on kernel timeout.
            if index>0 {
                let kernel_frame=melania_native::native_drm_flip::wait_for_kms_page_flip_routed(
                    &card,crtc_handle,Duration::from_secs(2),&mut event_router,
                )?;
                flip_ledger.complete_vm_flip(kernel_frame)
                    .map_err(|error|format!("DRM kernel flip event rejected: {error:?}"))?;
                if flip_ledger.unreliable_vm_counter() {
                    println!("MELANIA_RUST_KMS_VBLANK_COUNTER_UNRELIABLE_QEMU=true");
                }
                println!("MELANIA_RUST_KMS_VBLANK_EVENT_ACK={}",index+1);
            }
            // A vblank alone is insufficient: verify the real scanout state.
            wait_for_fb(&card,crtc_handle,framebuffer)?;
            // Stage96 exercises the SAME kernel-backed verifier exported to
            // the future native output loop: framebuffer ID plus the live
            // connector -> encoder -> CRTC route, not an IPC-only ACK.
            if !melania_native::native_kms_scanout::verify_kernel_scanout(
                &card,crtc_handle,connected[0],framebuffer,
            )? {
                return Err("QEMU continuous KMS scanout lost connector/CRTC route".into());
            }
            // Independently sample both copied wl_shm windows after the
            // kernel flip. A missing, exchanged or cleared image cannot
            // satisfy the guest's old-pair / fresh-pair receipt checks.
            let dual_vt=std::env::var("MELANIA_NATIVE_PREPARED_VT").as_deref()
                ==Ok("DUAL_IDLE_LOSS_DISPOSABLE_QEMU");
            if dual_vt {
                let left=((120+112)*W+(160+180))*4;
                let right=((190+112)*W+(650+180))*4;
                if pixels[left..left+3]==[68,71,47] && pixels[right..right+3]==[111,102,64] {
                    println!("MELANIA_RUST_DUAL_IDLE_VT_SHM_PAIR={}",index+1);
                }
            }
            // The original encoder identity must survive the KMS flip,
            // not merely the eventual restoration at compositor shutdown.
            // Never send a Wayland callback if another encoder took over.
            let ack_owned=melania_native::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc_handle,connected[0],original_encoder,framebuffer,(W as u16,H as u16),
            mode,original.position()).map_err(|error|{
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !ack_owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("CPU KMS original encoder changed before scene ACK".into());
            }
            println!("MELANIA_RUST_KMS_ORIGINAL_ENCODER_FRAME_ACK={}",index+1);
            if index>0 {
                println!("MELANIA_RUST_KMS_FLIP_LEDGER_CONFIRMED={}",
                         flip_ledger.completed_count());
            }
            println!("MELANIA_RUST_KMS_SCANOUT_ROUTE_VERIFIED={}",index+1);
            println!("MELANIA_RUST_CONTINUOUS_FRAME_VISIBLE={}",index+1);
            if real_gtk_panel && index==0 {
                // The host QMP verifier must capture the LIVE guest CRTC,
                // not a hand-crafted bitmap or a previously saved screenshot.
                if !real_gtk_two_frame {
                    println!("MELANIA_RUST_REAL_GTK_PANEL_FRAME_VISIBLE=1");
                }
            }
            if real_gtk_two_frame {
                println!("MELANIA_RUST_REAL_GTK_TWO_FRAME_VISIBLE={}",index+1);
            }
            if real_gtk_start && index==2 {
                // Unique serial event after the THIRD actual kernel CRTC FB_ID
                // is observed: the host must screendump before CRTC restore.
                println!("MELANIA_RUST_REAL_GTK_START_FRAME_VISIBLE=3");
            }
            // Only the disposable managed-role run emits these markers.
            // The host reads the *actual* QMP GPU framebuffer during the
            // following hold, before any later client frame is presented.
            let managed_role_qmp=std::env::var("MELANIA_QEMU_CONTINUOUS_MANAGED_ROLE_QMP")
                .as_deref()==Ok("YES_QEMU_VM");
            if managed_role_qmp && matches!(index+1,3|5|7|9|13|14) {
                // A physical CRTC/connector scanout has already been
                // verified, and the framebuffer is still owned by QEMU.
                // Frames 13/14 are compositor-driven hide/reveal changes;
                // they carry NO new wl_shm buffer and NO new client callback.
                println!("MELANIA_RUST_CONTINUOUS_MANAGED_ROLE_FRAME_VISIBLE={}",index+1);
            }
            // Real-time serial QMP watcher must receive this while FB is live.
            std::io::stdout().flush()?;
            if std::env::var("MELANIA_QEMU_REAL_LAYER_PANEL")
                    .as_deref()==Ok("YES_QEMU_VM") && index+1==12 {
                println!("MELANIA_RUST_CONTINUOUS_LAYER_FRAME_VISIBLE=12");
                std::io::stdout().flush()?;
            }
            if std::env::var("MELANIA_QEMU_CONTINUOUS_TWO_WINDOWS")
                    .as_deref()==Ok("YES_QEMU_VM") && total==Some(index+1) {
                println!("MELANIA_RUST_CONTINUOUS_TWO_WINDOW_FRAME_VISIBLE={}",index+1);
                std::io::stdout().flush()?;
            }
            if std::env::var("MELANIA_QEMU_CONTINUOUS_DYNAMIC")
                    .as_deref()==Ok("YES_QEMU_VM") && index+1==12 {
                // QMP must capture two different-sized real client
                // framebuffers while the virtual CRTC still scans them out.
                println!("MELANIA_RUST_CONTINUOUS_DYNAMIC_FRAME_VISIBLE={}",index+1);
                std::io::stdout().flush()?;
            }
            let pointer_proof=std::env::var("MELANIA_QEMU_CONTINUOUS_DYNAMIC_POINTER")
                .as_deref()==Ok("YES_QEMU_VM");
            if pointer_proof && index+1==13 {
                println!("MELANIA_RUST_CONTINUOUS_DYNAMIC_POINTER_FRAME_VISIBLE=13");
                std::io::stdout().flush()?;
            }
            let reopen=std::env::var("MELANIA_QEMU_CONTINUOUS_REOPEN")
                .as_deref()==Ok("YES_QEMU_VM");
            if reopen && (index+1==13 || index+1==14) {
                println!("MELANIA_RUST_CONTINUOUS_REOPEN_FRAME_VISIBLE={}",index+1);
                std::io::stdout().flush()?;
            }
            previous_identity=Some(identity);
            // Short observable hold for QMP; no 5-second delay per frame.
            // QMP needs time to capture the actual framebuffer on the
            // seventh and twelfth presentations (not just its FB_ID).
            thread::sleep(Duration::from_millis(
                if persistent {0}
                else if (reopen && (index==12 || index==13)) ||
                   (pointer_proof && index==12) ||
                   (managed_role_qmp && matches!(index+1,3|5|7|9|13|14)) ||
                   real_gtk_panel || index==6 || index==11 {
                    if real_gtk_start && index==2 {5500} else {2500}
                   } else {350}
            ));
            if hold_second_vt_ack && index==1 {
                // Both the kernel flip event and the new live FB_ID were
                // verified above. Do not send the old MLA1 or grant a client
                // callback. The real libseat disable must close this stream.
                println!("MELANIA_RUST_PENDING_VT_ACK_HELD=true");
                std::io::stdout().flush()?;
                stream.set_read_timeout(Some(Duration::from_secs(12)))?;
                let mut unexpected=[0u8;1];
                if stream.read(&mut unexpected)?!=0 {
                    return Err("received new work while holding the old VT ACK".into());
                }
                println!("MELANIA_RUST_PENDING_VT_ACK_CANCELED=true");
                break;
            }
            if hold_for_drm_change {
                println!("MELANIA_RUST_KMS_REVOCATION_ACK_HELD=true");
                std::io::stdout().flush()?;
                stream.set_read_timeout(Some(Duration::from_secs(8)))?;
                let mut unexpected=[0u8;1];
                if stream.read(&mut unexpected)?!=0 {
                    return Err("received another frame while the DRM-change probe held its ACK".into());
                }
                println!("MELANIA_RUST_KMS_REVOCATION_ACK_CANCELED=true");
                break; // The existing restore/destroy path below still runs.
            }
            if total==Some(index+1) {rollback.restore()?;}
            // A capture delay or client synchronization can outlive
            // the seat; do not emit an IPC ACK from a non-master FD.
            rollback.require_persistent_master()?;
            let mut ack=[0u8;29];
            ack[..4].copy_from_slice(b"MLA1");
            ack[4..12].copy_from_slice(&epoch.to_le_bytes());
            ack[12..20].copy_from_slice(&sequence.to_le_bytes());
            ack[20..28].copy_from_slice(&generation.to_le_bytes());
            ack[28]=0;
            stream.write_all(&ack)?;
            stream.flush()?;
            println!("MELANIA_RUST_CONTINUOUS_FRAME_ACKED={} generation={}",index+1,generation);
            // Only an actual DRM FB_ID verification + MLA1 ACK can
            // produce the literal frame-specific GPU client receipt.
            if dmabuf_kms && index==0 {
                println!("MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=1");
            }
            if dmabuf_kms && index==1 &&
                std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU")
                    .as_deref()==Ok("YES_QEMU_VM") {
                println!("MELANIA_RUST_GPU_CLIENT_DMABUF_KMS_FB_ID_ACK=2");
            }
            frames_seen=frames_seen.checked_add(1)
                .ok_or("persistent DRM frame counter exhausted")?;
            // Recycle the owned frame storage ONLY after the real kernel
            // scanout checks and the successful MLA1 acknowledgement.
            // The previous framebuffer stays available for finite-mode
            // changed-pixel verification; idle persistent mode is allocation-free.
            std::mem::swap(&mut pixels,&mut previous_pixels);
            have_previous_pixels=true;
            if pointer_proof && index+1==12 {
                // This exact scenario marker is delivered LIVE to the QMP
                // host via the serial tail of the KMS log; the Smithay
                // server log is only cat-ed later, after the client exits.
                println!("MELANIA_RUST_CONTINUOUS_DYNAMIC_POINTER_READY_AFTER_KMS12=true");
            }
            std::io::stdout().flush()?;
        }
        Ok(())
    })();

    // Never return success until the original CRTC has been restored.
    let restored=rollback.restore();
    if attempt.is_ok() && restored.is_ok() {
        // Two persistent CPU pixel allocations survived all frame commits.
        // No hidden per-frame Vec growth may be reported as buffer reuse.
        let current_allocations=[pixels.as_ptr(),previous_pixels.as_ptr()];
        if !(current_allocations==staging_allocations ||
             current_allocations==[staging_allocations[1],staging_allocations[0]]) {
            return Err("KMS CPU frame staging allocations changed during session".into());
        }
        card.destroy_framebuffer(fb2)?;
        card.destroy_framebuffer(fb1)?;
        card.destroy_dumb_buffer(db2)?;
        card.destroy_dumb_buffer(db1)?;
        println!("MELANIA_RUST_KMS_CPU_STAGING_BUFFERS_REUSED=2");
        if persistent {
            println!("MELANIA_RUST_PERSISTENT_KMS_STOPPED_FRAMES={frames_seen}");
        } else {
            let total=total.expect("finite QEMU proof must have a frame limit");
            println!("MELANIA_RUST_CONTINUOUS_FRAMES_PASS={total}");
        }
        if real_gtk_two_frame {
            println!("MELANIA_RUST_REAL_GTK_TWO_FRAME_KMS_PASS=true");
        }
        if real_gtk_start {
            println!("MELANIA_RUST_REAL_GTK_START_OVERLAY_KMS_PASS=true");
        }
        println!("MELANIA_NATIVE_CONTINUOUS_COMPOSITOR_READY=false");
        println!("MELANIA_NATIVE_SESSION_READY=false");
        return Ok(());
    }
    attempt?;
    restored?;
    Err("QEMU Rust continuous KMS receiver failed".into())
}

fn main() {
    if let Err(error)=run() {
        eprintln!("MELANIA_RUST_CONTINUOUS_KMS_FAIL={error}");
        std::process::exit(1);
    }
}
