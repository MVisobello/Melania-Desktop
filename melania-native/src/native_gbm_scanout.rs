//! Real GBM/EGL -> DMA-BUF -> DRM/KMS scanout in a disposable QEMU VM.
//!
//! Unlike the offscreen probe, these frames are submitted to the kernel CRTC.
//! They are NOT a Wayland compositor, GBM swapchain, VT-resume implementation,
//! hotplug handler or installable login session. The CLI caller enforces QEMU
//! DMI, a dedicated /dev/tty1 and explicit permission before opening libseat.
//! libseat retains the original descriptor while this function uses a clone.
//!
//! An explicit restoration attempt takes place before any GPU framebuffer is
//! released, even on render/import/flip failure. The Drop guard is a second
//! best-effort recovery path for unexpected early unwinding.
use drm::control::{self, connector, crtc, encoder, framebuffer, Device as ControlDevice, PageFlipFlags};
use smithay::backend::{
    allocator::{
        gbm::{GbmAllocator, GbmBufferFlags, GbmDevice},
        dmabuf::DmabufAllocator,
        Allocator, Fourcc, Modifier,
    },
    drm::{gbm::framebuffer_from_dmabuf, DrmDeviceFd},
    egl::{EGLContext, EGLDisplay},
    renderer::{gles::GlesRenderer, Bind, Color32F, Frame, ImportMem, Renderer},
};
use smithay::utils::{DeviceFd, Rectangle, Transform};
use std::{
    error::Error, io::Write, os::{fd::{AsFd,OwnedFd},unix::net::UnixStream},
    thread, time::{Duration, Instant},
};

/// Exact output state captured on the original owned DRM lease.
pub type QemuSleepRoute = (
    crate::native_output_topology::NativeOutputTopology,
    Vec<crate::native_output_topology::ActiveOutputTiming<control::Mode>>,
);

/// A one-shot receipt required only by the explicit QEMU system-sleep
/// fixture. Readback is performed before the presenter's last DrmDeviceFd
/// wrapper drops master, not merely while a duplicate FD remains open.
pub struct QemuSleepRestoreProof {
    pub original: QemuSleepRoute,
    pub receipt: std::sync::mpsc::SyncSender<QemuSleepRoute>,
}

/// Upload a bounded, owned SHM source on the same GLES renderer used
/// by the retained scene. This is a CPU-to-GPU upload, not DMA-BUF
/// readback, and is NOT a presentation receipt or a frame callback.
/// Caller must still sample/retain, finish GPU work, verify the kernel
/// scanout route, and match its Wayland receipt before notifying a client.
/// This primitive alone does not enable the mixed protocol/scene path.
pub fn upload_retained_shm_texture(
    renderer:&mut GlesRenderer,source:&crate::owned_shm::RetainedShmPixels,
)->Result<smithay::backend::renderer::gles::GlesTexture,Box<dyn Error>> {
    use smithay::backend::renderer::Texture;
    let (width,height)=source.dimensions();
    let texture=renderer.import_memory(source.bytes(),source.format(),(width,height).into(),false)?;
    if (texture.width() as i32,texture.height() as i32)!=(width,height) {
        return Err("retained SHM upload texture dimensions differ from source".into());
    }
    Ok(texture)
}

/// A GPU client update travels on a second channel. Its wait must not
/// suspend DRM ownership checks or extend the finite transport deadline.
fn receive_gpu_update_guarded<T>(
    receiver: &std::sync::mpsc::Receiver<T>,
    deadline: Instant,
    mut guard: impl FnMut() -> std::io::Result<()>,
) -> std::io::Result<T> {
    use std::{io::{Error,ErrorKind},sync::mpsc::RecvTimeoutError};
    loop {
        guard()?;
        let remaining=deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(Error::new(ErrorKind::TimedOut,"GPU update channel deadline exceeded"));
        }
        match receiver.recv_timeout(remaining.min(
            crate::native_persistent_frame_receive::IDLE_OWNERSHIP_POLL
        )) {
            Ok(update)=>{
                guard()?;
                if Instant::now()>=deadline {
                    return Err(Error::new(ErrorKind::TimedOut,"GPU update received after deadline"));
                }
                return Ok(update);
            }
            Err(RecvTimeoutError::Timeout)=>continue,
            Err(RecvTimeoutError::Disconnected)=>return Err(
                Error::new(ErrorKind::UnexpectedEof,"GPU update channel closed")
            ),
        }
    }
}

#[cfg(test)]
mod gpu_channel_tests {
    use super::*;
    use std::{io::{Error,ErrorKind},sync::mpsc};
    #[test]
    fn received_update_requires_ownership_before_and_after_receive() {
        let (tx,rx)=mpsc::channel();
        tx.send(7u32).unwrap();
        let mut checks=0;
        let err=receive_gpu_update_guarded(&rx,Instant::now()+Duration::from_secs(1),||{
            checks+=1;
            if checks==2 {Err(Error::new(ErrorKind::PermissionDenied,"seat lost"))}
            else {Ok(())}
        }).unwrap_err();
        assert_eq!(err.kind(),ErrorKind::PermissionDenied);
        assert_eq!(checks,2);
    }
    #[test]
    fn queued_update_does_not_bypass_expired_deadline() {
        let (tx,rx)=mpsc::channel();
        tx.send(9u32).unwrap();
        let err=receive_gpu_update_guarded(&rx,Instant::now(),||Ok(())).unwrap_err();
        assert_eq!(err.kind(),ErrorKind::TimedOut);
        assert_eq!(rx.try_recv().unwrap(),9);
    }
    #[test]
    fn active_channel_receives_and_closed_channel_fails() {
        let (tx,rx)=mpsc::channel();
        tx.send(11u32).unwrap();
        assert_eq!(receive_gpu_update_guarded(&rx,Instant::now()+Duration::from_secs(1),
            ||Ok(())).unwrap(),11);
        drop(tx);
        assert_eq!(receive_gpu_update_guarded(&rx,Instant::now()+Duration::from_secs(1),
            ||Ok(())).unwrap_err().kind(),ErrorKind::UnexpectedEof);
    }
}

/// Premultiplied RGBA strips for the existing six-pixel decoration extent.
/// The highlight and shadow stay inside the same damage geometry; no client
/// texture readback or additional GPU buffer is required.
fn aero_glass_strips(rect:crate::retained_gpu_layout::GpuRect)
    ->[(crate::retained_gpu_layout::GpuRect,[f32;4]);8] {
    use crate::retained_gpu_layout::GpuRect;
    let (x,y,w,h)=(rect.x,rect.y,rect.width,rect.height);
    let premul=|r:f32,g:f32,b:f32,a:f32|[r*a,g*a,b*a,a];
    let highlight=premul(0.82,0.93,1.0,0.70);
    let glass=premul(0.23,0.61,0.87,0.60);
    let shadow=premul(0.10,0.25,0.43,0.74);
    [
        (GpuRect{x:x-6,y:y-6,width:w+12,height:1},highlight),
        (GpuRect{x:x-6,y:y-5,width:w+12,height:5},glass),
        (GpuRect{x:x-6,y:y+h,width:w+12,height:5},glass),
        (GpuRect{x:x-6,y:y+h+5,width:w+12,height:1},shadow),
        (GpuRect{x:x-6,y,width:1,height:h},highlight),
        (GpuRect{x:x-5,y,width:5,height:h},glass),
        (GpuRect{x:x+w,y,width:5,height:h},glass),
        (GpuRect{x:x+w+5,y,width:1,height:h},shadow),
    ]
}

#[cfg(test)]
mod aero_glass_tests {
    use super::*;
    #[test]
    fn glass_strips_cover_only_decorations_with_premultiplied_colors() {
        let rect=crate::retained_gpu_layout::GpuRect{x:6,y:6,width:100,height:80};
        let strips=aero_glass_strips(rect);
        let mut pixels=std::collections::BTreeSet::new();
        for (r,c) in strips {
            assert!(c[3]>0.0 && c[3]<1.0);
            assert!(c[..3].iter().all(|v|*v>=0.0 && *v<=c[3]));
            for y in r.y..r.y+r.height {
                for x in r.x..r.x+r.width {
                    assert!(x>=0 && y>=0);
                    assert!(x<rect.x || x>=rect.x+rect.width ||
                            y<rect.y || y>=rect.y+rect.height);
                    assert!(pixels.insert((x,y)));
                }
            }
        }
        assert_eq!(pixels.len(),112*92-100*80);
    }
}

/// Coarse GPU-only backdrop blur: downsample the already composed scene,
/// linearly upscale it, and copy only the decoration region back before
/// blending the current glass tint. Separate textures avoid GL feedback.
/// This is an experimental low-pass filter, not an exact Gaussian shader.
fn render_aero_blurred_scene(
    renderer:&mut GlesRenderer,
    bound:&mut smithay::backend::renderer::gles::GlesTarget<'_>,
    small:&mut smithay::backend::renderer::gles::GlesTexture,
    full:&mut smithay::backend::renderer::gles::GlesTexture,
    layout:&crate::retained_gpu_layout::RetainedGpuLayout,
    retained:&std::collections::BTreeMap<u64,smithay::backend::renderer::gles::GlesTexture>,
    size:(i32,i32),
)->Result<(),Box<dyn Error>> {
    use smithay::backend::renderer::{Blit,Texture,TextureFilter};
    let output=Rectangle::from_size(size.into());
    let low=Rectangle::from_size(((size.0/4),(size.1/4)).into());
    {
        let mut frame=renderer.render(bound,size.into(),Transform::Normal)?;
        frame.clear(Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0),&[output])?;
        frame.finish()?.wait()?;
    }
    for (slot,rect) in layout.bottom_to_top() {
        if layout.is_visible(slot)!=Some(true) {continue;}
        let image=retained.get(&slot).ok_or("missing Aero GPU window texture")?;
        if (image.width() as i32,image.height() as i32)!=(rect.width,rect.height) {
            return Err("Aero window texture geometry mismatch".into());
        }
        let strips=aero_glass_strips(rect);
        {
            let mut low_target=renderer.bind(small)?;
            let mut full_target=renderer.bind(full)?;
            renderer.blit(bound,&mut low_target,output,low,TextureFilter::Linear)?;
            renderer.blit(&low_target,&mut full_target,low,output,TextureFilter::Linear)?;
            for (strip,_) in strips {
                let region=Rectangle::from_loc_and_size((strip.x,strip.y),(strip.width,strip.height));
                renderer.blit(&full_target,bound,region,region,TextureFilter::Nearest)?;
            }
        }
        let mut frame=renderer.render(bound,size.into(),Transform::Normal)?;
        for (strip,color) in strips {
            let dest=Rectangle::from_loc_and_size((strip.x,strip.y),(strip.width,strip.height));
            let local=Rectangle::from_size((strip.width,strip.height).into());
            Frame::draw_solid(&mut frame,dest,&[local],
                Color32F::new(color[0],color[1],color[2],color[3]))?;
        }
        let dest=Rectangle::from_loc_and_size((rect.x,rect.y),(rect.width,rect.height));
        let src=Rectangle::from_size((f64::from(rect.width),f64::from(rect.height)).into());
        let local=Rectangle::from_size((rect.width,rect.height).into());
        frame.render_texture_from_to(image,src,dest,&[local],&[],
            Transform::Normal,1.0,None,&[])?;
        frame.finish()?.wait()?;
    }
    Ok(())
}

fn invalidate_gpu_window_change(
    buffers: &mut [crate::damage_regions::DamageRegions;2],
    old: Option<crate::retained_gpu_layout::GpuRect>,
    new: Option<crate::retained_gpu_layout::GpuRect>,
) {
    for damage in buffers {
        for rect in [old,new].into_iter().flatten() {
            damage.invalidate(rect.x-6,rect.y-6,
                (rect.width+12) as usize,(rect.height+12) as usize);
        }
    }
}

#[cfg(test)]
mod gpu_damage_tests {
    use super::*;
    use crate::{damage_regions::{DamageRegions,DamageRect},retained_gpu_layout::GpuRect};

    #[test]
    fn back_buffer_keeps_damage_since_its_own_last_presentation() {
        let mut buffers=[DamageRegions::new(1280,800).unwrap(),
                         DamageRegions::new(1280,800).unwrap()];
        for damage in &mut buffers { damage.invalidate_all(); }
        buffers[0].clear_after_presented();
        let old=GpuRect{x:10,y:10,width:100,height:100};
        let moved=GpuRect{x:210,y:10,..old};
        invalidate_gpu_window_change(&mut buffers,Some(old),Some(moved));
        assert!(buffers[1].is_full());
        assert_eq!(buffers[0].regions().len(),2);
        buffers[1].clear_after_presented();
        invalidate_gpu_window_change(&mut buffers,Some(moved),None);
        assert_eq!(buffers[1].regions(), &[DamageRect{x:204,y:4,width:112,height:112}]);
        assert_eq!(buffers[0].regions().len(),2);
        buffers[0].clear_after_presented();
        assert!(!buffers[1].is_clean());
    }
}

struct Restore<'a> {
    card: &'a DrmDeviceFd,
    original: crtc::Info,
    connector: connector::Handle,
    original_encoder: encoder::Handle,
    submitted: bool,
    restored: bool,
    ownership_lost: bool,
    persistent_master_fence: bool,
    owned_fbs:[framebuffer::Handle;2],
}

impl Restore<'_> {
    fn require_persistent_master(&mut self)->Result<(),Box<dyn Error>> {
        if self.persistent_master_fence {
            if let Err(error)=crate::native_drm_master::verify_drm_master(self.card.as_fd()) {
                self.ownership_lost=true;
                return Err(error.into());
            }
        }
        Ok(())
    }

    fn restore(&mut self) -> Result<(),Box<dyn Error>> {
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
        // Refuse rollback if connector, original encoder, full mode, CRTC
        // position or owned FB_ID changed, even when the CRTC ID is unchanged.
        let safe=crate::native_kms_scanout::verify_rollback_route(
            self.card,&old,self.connector,self.original_encoder,&self.owned_fbs,
        ).map_err(|error|{
            self.ownership_lost=true;
            error
        })?;
        if !safe {
            self.ownership_lost=true;
            return Err("DRM rollback refused: original connector/encoder/mode/position/framebuffer changed".into());
        }
        println!("MELANIA_NATIVE_GBM_KMS_ROLLBACK_ORIGINAL_ENCODER_VERIFIED=true");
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
        let attached=crate::native_kms_scanout::verify_rollback_route(
            self.card,&old,self.connector,self.original_encoder,&[],
        ).map_err(|error|{
            self.ownership_lost=true;
            error
        })?;
        self.restored=attached;
        println!("MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE={attached}");
        println!("MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE={}",self.restored);
        if !self.restored {
            // Unknown post-restore state is not proof of continued DRM
            // ownership: Drop must not blindly repeat the modeset.
            self.ownership_lost=true;
            return Err("QEMU GPU-generated framebuffer original CRTC restore failed".into());
        }
        Ok(())
    }
}
impl Drop for Restore<'_> {
    fn drop(&mut self) {
        if self.submitted && !self.restored && !self.ownership_lost {
            let _=self.restore();
        }
    }
}

fn wait_for_scanout(
    card:&DrmDeviceFd, crtc:crtc::Handle, connector:connector::Handle,
    expected:framebuffer::Handle,
)->Result<(),Box<dyn Error>> {
    let until=Instant::now()+Duration::from_secs(3);
    while Instant::now()<until {
        if crate::native_kms_scanout::verify_kernel_scanout(
            card,crtc,connector,expected,
        )? {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(20));
    }
    Err("QEMU GPU-produced DMA-BUF was never observed on actual CRTC".into())
}

/// Preserve the original two-frame smoke exactly as a compatibility gate.
/// The same actual KMS path also supports a longer, explicitly QEMU-only
/// GPU-backed render loop, reusing both real DMA-BUF allocations.
pub fn qemu_two_gpu_frames(card_fd:OwnedFd) -> Result<(),Box<dyn Error>> {
    qemu_gpu_frames(card_fd,2,false)
}

/// Drive multiple real GLES render + CRTC pageflips on two retained DMA-BUFs.
/// This remains a disposable VM GPU stress probe, not a Wayland renderer.
pub fn qemu_stress_gpu_frames(card_fd:OwnedFd,frames:u32)
    ->Result<(),Box<dyn Error>>
{
    if frames!=24 {
        return Err("GBM stress run requires the isolated 24-frame QEMU contract".into());
    }
    qemu_gpu_frames(card_fd,frames,false)
}

/// Isolated native security milestone: paint both swapchain buffers with
/// distinct non-black fixtures, then clear and verify EACH buffer before its
/// KMS submission. This is not a session lock or an authentication mechanism.
pub fn qemu_lock_blackout_proof(card_fd:OwnedFd)->Result<(),Box<dyn Error>>{
    qemu_gpu_frames(card_fd,4,true)
}

/// Only installed by the dedicated QEMU command, after all VM/TTY
/// gates. Signal delivery uses the OS process permission checks.
pub struct QemuPreviewControls {
    keep:std::sync::Arc<std::sync::atomic::AtomicBool>,
    revert:std::sync::Arc<std::sync::atomic::AtomicBool>,
    keep_id:signal_hook::SigId,
    revert_id:signal_hook::SigId,
}

impl QemuPreviewControls {
    pub fn register()->Result<Self,std::io::Error> {
        use signal_hook::{consts::signal::{SIGUSR1,SIGUSR2},flag,low_level::unregister};
        let keep=std::sync::Arc::default();
        let revert=std::sync::Arc::default();
        let keep_id=flag::register(SIGUSR1,std::sync::Arc::clone(&keep))?;
        let revert_id=flag::register(SIGUSR2,std::sync::Arc::clone(&revert))
            .inspect_err(|_|{unregister(keep_id);})?;
        Ok(Self{keep,revert,keep_id,revert_id})
    }

    fn take(&self)->(bool,bool) {
        use std::sync::atomic::Ordering::SeqCst;
        (self.keep.swap(false,SeqCst),self.revert.swap(false,SeqCst))
    }
}

impl Drop for QemuPreviewControls {
    fn drop(&mut self) {
        signal_hook::low_level::unregister(self.keep_id);
        signal_hook::low_level::unregister(self.revert_id);
    }
}

/// Exercise a real modeset and a 50-second timeout without a Wayland
/// session, on one disposable QEMU CRTC. Both compositor framebuffers
/// remain owned until the original console scanout has been verified.
pub fn qemu_timed_mode_preview(
    fd:OwnedFd,controls:Option<&QemuPreviewControls>,
    mut socket:Option<&mut crate::native_mode_preview_ipc::QemuPreviewSocket>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    use crate::{
        native_atomic_output_test::{self as atomic,ActiveTarget},
        native_mode_preview::{ModePreviewEpoch,NativeModePreview,OutputMode,OutputOrientation,PreviewState},
        native_output_dispatch::MultiOutputFlipReceipt,
        native_output_topology::inspect_stable_active_outputs_with_timings,
        native_presentation_guard::NativePresentationGuard,
    };
    let card=DrmDeviceFd::new(DeviceFd::from(fd));
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let (topology,timings)=inspect_stable_active_outputs_with_timings(&card)?;
    let console=topology.single_active()?;
    let original=timings[0].mode;
    if timings[0].position!=(0,0) {
        return Err("QEMU preview requires a zero-offset console".into());
    }
    let connector=card.get_connector(console.connector,false)?;
    // Refuse to start a preview which cannot go through the same full
    // kernel TEST_ONLY validation on the way back.
    if !connector.modes().contains(&original) {
        return Err("QEMU console mode is not exactly advertised for rollback".into());
    }
    let candidate=connector.modes().iter().filter_map(|mode|{
        let key=crate::outputs::exact_mode_key(mode)?;
        (mode.size()!=original.size() && crate::kms_test::acceptable_test_mode(key.width,key.height))
            .then_some((*mode,key))
    }).min_by_key(|(_,key)|(key.width.abs_diff(1024),key.height.abs_diff(768),key.refresh_millihz))
        .ok_or("QEMU preview requires an alternate advertised resolution")?.0;

    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT));
    let display=unsafe {EGLDisplay::new(gbm.clone())}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let mut allocate=|mode:drm::control::Mode,color:Color32F| {
        let (w,h)=mode.size();
        crate::renderer::validate_gbm_output_dimensions(u32::from(w),u32::from(h),2)?;
        let mut buffer=allocator.create_buffer(u32::from(w),u32::from(h),
            Fourcc::Argb8888,&[Modifier::Linear])?;
        let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
        {
            let size=(i32::from(w),i32::from(h));
            let mut bound=renderer.bind(&mut buffer)?;
            let mut frame=renderer.render(&mut bound,size.into(),Transform::Normal)?;
            frame.clear(color,&[Rectangle::from_size(size.into())])?;
            frame.finish()?.wait()?;
        }
        Ok::<_,Box<dyn Error>>((buffer,fb))
    };
    let (_old_bo,old_fb_owner)=allocate(original,Color32F::new(0.06,0.22,0.45,1.0))?;
    let (_new_bo,new_fb_owner)=allocate(candidate,Color32F::new(0.09,0.36,0.22,1.0))?;
    let (old_fb,new_fb)=(*old_fb_owner.as_ref(),*new_fb_owner.as_ref());
    let read_live=|expected_mode,expected_fb| {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (live,modes)=inspect_stable_active_outputs_with_timings(&card)?;
        let route=live.single_active()?;
        if route.connector!=console.connector || route.crtc!=console.crtc ||
            route.original_encoder!=console.original_encoder || route.original_fb!=expected_fb ||
            modes[0].mode!=expected_mode || modes[0].position!=(0,0) {
            return Err("QEMU mode preview scanout does not match the owned route, timing and framebuffer".into());
        }
        let orientation=atomic::read_orientation(&card,route)?;
        if orientation!=OutputOrientation::Normal {
            return Err("QEMU preview requires an unrotated primary plane".into());
        }
        Ok::<_,Box<dyn Error>>((route,OutputMode{connector:u32::from(route.connector),
            crtc:u32::from(route.crtc),timing:modes[0].mode,orientation}))
    };

    let work=(||->Result<(),Box<dyn Error>> {
        atomic::test_active_targets(&card,&[ActiveTarget{route:console,owned_framebuffer:old_fb}],&mut guard)?;
        guard()?;
        read_live(original,console.original_fb)?;
        card.set_crtc(console.crtc,Some(old_fb),(0,0),&[console.connector],Some(original))?;
        let (baseline,before)=read_live(original,old_fb)?;
        let proposed=OutputMode{timing:candidate,..before.clone()};
        let mut lease=NativePresentationGuard::default();
        lease.arm_initial(true).map_err(|e|format!("QEMU preview epoch: {e:?}"))?;
        let epoch=Some(ModePreviewEpoch{presentation:lease.ticket(true).ok_or("preview lacks DRM epoch")?,
            routing_revision:1});
        let mut preview=NativeModePreview::new(epoch.unwrap(),1,vec![before],vec![proposed],Instant::now())
            .map_err(|e|format!("invalid QEMU preview plan: {e:?}"))?;
        let vblank=atomic::apply_qemu_mode(&card,ActiveTarget{route:baseline,owned_framebuffer:new_fb},
            candidate,&mut guard)?;
        let (active,shown)=read_live(candidate,new_fb)?;
        let shown_at=Instant::now();
        if !preview.observe(&MultiOutputFlipReceipt{connector:active.connector,crtc:active.crtc,
            framebuffer:new_fb,generation:1,vblank},epoch,shown_at) {
            return Err("QEMU preview rejected the actual candidate receipt".into());
        }
        let PreviewState::AwaitingConfirmation(deadline)=preview.verify_scanout(vec![shown],epoch,shown_at)
            .map_err(|e|format!("QEMU preview candidate readback: {e:?}"))? else {
            return Err("candidate display did not start the confirmation clock".into());
        };
        // A pre-presentation signal cannot operate on this preview.
        if let Some(controls)=controls {controls.take();}
        println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_VISIBLE={}x{} timeout_seconds=50",
            candidate.size().0,candidate.size().1);
        if let Some(server)=socket.as_deref() {server.announce();}
        let mut requested_revert=false;
        // Keep pumping session and device state. Sleep only until the next
        // safety check or exact deadline; a new lease cannot restore this one.
        while preview.tick(epoch,Instant::now())==PreviewState::AwaitingConfirmation(deadline) {
            guard()?;
            read_live(candidate,new_fb)?;
            if let Some(server)=socket.as_deref_mut() {
                server.pump(&mut preview,epoch,&mut requested_revert)?;
            }
            let now=Instant::now();
            if requested_revert {break;}
            let (keep,revert)=controls.map_or((false,false),QemuPreviewControls::take);
            if now<deadline && revert {
                // A delivered revert is safer than keep if both are pending.
                preview.request_revert(1,epoch,now).map_err(|e|format!("QEMU preview revert: {e:?}"))?;
                requested_revert=true;
                break;
            }
            if now<deadline && keep {
                preview.confirm(1,epoch,now).map_err(|e|format!("QEMU preview keep: {e:?}"))?;
            }
            if preview.tick(epoch,now)==PreviewState::Kept {
                println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_KEEP_ACCEPTED_MS={}",
                    now.duration_since(shown_at).as_millis());
                // Cross the real original deadline with the SAME live FB
                // and timing so a stray real rollback cannot pass.
                while Instant::now()<deadline {
                    guard()?;
                    read_live(candidate,new_fb)?;
                    if let Some(server)=socket.as_deref_mut() {
                        server.pump(&mut preview,epoch,&mut requested_revert)?;
                    }
                    thread::sleep(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
                }
                guard()?;
                read_live(candidate,new_fb)?;
                if preview.tick(epoch,Instant::now())!=PreviewState::Kept {
                    return Err("QEMU preview lost the confirmed mode at the deadline".into());
                }
                println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_KEEP_VERIFIED={}x{} elapsed_ms={}",
                    candidate.size().0,candidate.size().1,shown_at.elapsed().as_millis());
                return Ok(());
            }
            thread::sleep(deadline.saturating_duration_since(Instant::now()).min(Duration::from_millis(100)));
        }
        guard()?;
        let (current,_)=read_live(candidate,new_fb)?;
        let expired=Instant::now();
        if !requested_revert && expired<deadline {
            return Err("QEMU preview tried to revert before the real deadline".into());
        }
        preview.begin_restore(2,epoch,expired).map_err(|e|format!("QEMU preview rollback: {e:?}"))?;
        let vblank=atomic::apply_qemu_mode(&card,ActiveTarget{route:current,owned_framebuffer:old_fb},
            original,&mut guard)?;
        let (restored,readback)=read_live(original,old_fb)?;
        let at=Instant::now();
        if !preview.observe(&MultiOutputFlipReceipt{connector:restored.connector,crtc:restored.crtc,
            framebuffer:old_fb,generation:2,vblank},epoch,at) ||
            preview.verify_scanout(vec![readback],epoch,at)!=Ok(PreviewState::Restored) {
            return Err("QEMU preview did not verify the real rollback".into());
        }
        let event=if requested_revert {"MANUAL_RESTORED"} else {"TIMEOUT_RESTORED"};
        println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_{event}={}x{} elapsed_ms={}",
            original.size().0,original.size().1,at.duration_since(shown_at).as_millis());
        Ok(())
    })();
    // Independent console cleanup, including errors after a successful
    // ioctl but before its event. Never overwrite an unknown route or
    // attempt rollback through a revoked seat/udev epoch.
    let cleanup=(||->Result<(),Box<dyn Error>> {
        guard()?;
        if read_live(original,console.original_fb).is_ok() {return Ok(());}
        if read_live(original,old_fb).is_err() && read_live(candidate,new_fb).is_err() {
            return Err("refusing QEMU console rollback from unknown scanout".into());
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        card.set_crtc(console.crtc,Some(console.original_fb),(0,0),&[console.connector],Some(original))?;
        guard()?;
        read_live(original,console.original_fb)?;
        Ok(())
    })();
    cleanup.map_err(|error|format!("QEMU preview cleanup failed ({error}); preview result: {work:?}"))?;
    work?;
    println!("MELANIA_NATIVE_QEMU_MODE_PREVIEW_CONSOLE_RESTORED=true");
    Ok(())
}

/// Read-only observation of one actual, bounded VirtIO head. The caller
/// must neither unlock nor publish a session lock solely from this receipt.
#[derive(Clone, Copy, Debug)]
pub struct QemuOrdinaryLockOpticalFront {
    pub connector: u32,
    pub encoder: u32,
    pub crtc: u32,
    pub previous_fb: u32,
    pub fb: u32,
    pub mode: drm::control::Mode,
    pub position: (u32,u32),
    pub black: bool,
    pub restored_desktop: bool,
    pub desktop_candidate: Option<u32>,
    // Sequence from this real flip ledger, incremented only after a kernel event.
    pub flip: Option<std::num::NonZeroU64>,
}

pub type OrdinaryOpticsObserver<'a> = dyn FnMut(
    Option<QemuOrdinaryLockOpticalFront>,
    &dyn Fn()->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> + 'a;

/// On the isolated dedicated QEMU VT, observe the known visible precursor
/// and the first verified black flip before restoring the original console.
/// The borrowed verifier is valid only while this presenter owns its BOs
/// and must be used after waiting on external evidence. No Wayland lock
/// request or authentication is performed by this render helper.
pub fn qemu_ordinary_lock_optics(
    card_fd:OwnedFd,
    desktop:Option<&crate::owned_shm::RetainedShmPixels>,
    auth_staged:&std::cell::Cell<bool>,
    prewarm:bool,
    lease_live:&dyn Fn()->bool,
    observe:&mut OrdinaryOpticsObserver<'_>,
)->Result<(),Box<dyn Error>> {
    let vendor=std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    let disposable=["QEMU","Bochs"].iter().any(|id|vendor.contains(id)||model.contains(id));
    let dedicated=std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|path|path==std::path::Path::new("/dev/tty1"));
    if !disposable || !dedicated || !lease_live() ||
        std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_OPTICS").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err("ordinary lock optics requires its dedicated disposable QEMU seat".into());
    }
    qemu_gpu_frames_observed(card_fd,4,true,Some((lease_live,observe)),desktop,Some(auth_staged),prewarm)
}

fn qemu_gpu_frames(card_fd:OwnedFd,total_frames:u32,blackout_proof:bool)
    ->Result<(),Box<dyn Error>>
{
    qemu_gpu_frames_observed(card_fd,total_frames,blackout_proof,None,None,None,false)
}

fn qemu_gpu_frames_observed(
    card_fd:OwnedFd,total_frames:u32,blackout_proof:bool,
    mut optics:Option<(&dyn Fn()->bool,&mut OrdinaryOpticsObserver<'_>)>,
    desktop:Option<&crate::owned_shm::RetainedShmPixels>,
    auth_staged:Option<&std::cell::Cell<bool>>,
    prewarm:bool,
)->Result<(),Box<dyn Error>>
{
    if !(2..=24).contains(&total_frames) || (blackout_proof&&total_frames!=4) {
        return Err("GBM KMS frame count exceeds isolated QEMU limits".into());
    }
    let card=DrmDeviceFd::new(DeviceFd::from(card_fd));
    if optics.is_some() {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
    }
    let resources=card.resource_handles()?;
    if resources.crtcs().len()!=1 || resources.connectors().is_empty() {
        return Err("QEMU GBM scanout requires exactly one active CRTC".into());
    }
    let topology=crate::native_output_topology::inspect_stable_active_outputs(&card)?;
    let route=topology.single_active()?;
    println!("MELANIA_NATIVE_GBM_KMS_TOPOLOGY_STABLE_OUTPUTS={}",topology.active.len());
    let crtc=route.crtc;
    let original=card.get_crtc(crtc)?;
    let mode=original.mode().ok_or("QEMU GPU scanout requires an active CRTC mode")?;
    if original.framebuffer().is_none() {
        return Err("QEMU GPU scanout requires a restorable original FB".into());
    }
    let (w,h)=mode.size();
    crate::renderer::validate_gbm_output_dimensions(u32::from(w),u32::from(h),
        if desktop.is_some() {3} else {2})?;
    if original.framebuffer()!=Some(route.original_fb) {
        return Err("QEMU GBM original FB_ID changed after topology capture".into());
    }
    let connector=route.connector;
    let original_encoder=card.get_connector(connector,false)?
        .current_encoder().ok_or("Native GBM output missing its original connector encoder")?;
    // The stable DRM snapshot identified THIS encoder, not merely its
    // destination CRTC. A VT/hotplug takeover can swap the encoder while
    // keeping the same CRTC and framebuffer: do not adopt that new route.
    // Both the 24-frame and persistent GPU Wayland paths must check before
    // creating or reusing any GBM scanout buffers.
    if original_encoder!=route.original_encoder {
        return Err("GBM KMS original encoder changed since stable topology".into());
    }
    if card.get_encoder(original_encoder)?.crtc()!=Some(crtc) {
        return Err("Native GBM encoder route changed after topology acquisition".into());
    }
    // drm-rs set_crtc expects a connector slice; retain exactly the
    // verified connector from this stable kernel topology snapshot.
    let connected=[connector];

    // Use SCANOUT as well as RENDERING; a renderable-only BO must not be
    // misrepresented as suitable for DRM KMS.
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    ));
    let mut a=allocator.create_buffer(u32::from(w),u32::from(h),
        Fourcc::Argb8888,&[Modifier::Linear])?;
    let mut b=allocator.create_buffer(u32::from(w),u32::from(h),
        Fourcc::Argb8888,&[Modifier::Linear])?;
    // These objects own real kernel FB_ID lifetimes. They must outlive the
    // visible scanout, and are dropped only AFTER restoring the old CRTC.
    let fb_a=framebuffer_from_dmabuf(&card,&gbm,&a,true,true)?;
    let fb_b=framebuffer_from_dmabuf(&card,&gbm,&b,true,true)?;
    let handles=[*fb_a.as_ref(),*fb_b.as_ref()];
    let (mut desktop_back,desktop_fb)=if let Some(source)=desktop {
        if (w,h)!=(1280,800) || source.dimensions()!=(624,384) || !source.is_opaque() {
            return Err("unsupported opaque Notes test window geometry".into());
        }
        let buffer=allocator.create_buffer(u32::from(w),u32::from(h),Fourcc::Argb8888,&[Modifier::Linear])?;
        let key=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
        if handles.contains(key.as_ref()) || route.original_fb==*key.as_ref() {
            return Err("third desktop GBM front is not distinct".into());
        }
        (Some(buffer),Some(key))
    } else {(None,None)};
    let desktop_candidate=desktop_fb.as_ref().map(|fb|*fb.as_ref());

    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let mut flip_ledger=crate::native_flip_ledger::NativeFlipLedger::default();
    let mut event_router=crate::native_drm_flip::DrmFlipEventRouter::default();
    event_router.bind_active_crtcs(&[crtc])?;
    let mut rollback=Restore {
        card:&card, original, connector, original_encoder, submitted:false, restored:false, ownership_lost:false,persistent_master_fence:optics.is_some(),owned_fbs:handles,
    };
    // The test owns a single real route. Multi-output coverage uses the same
    // ledger, but this probe does not claim that multiple CRTCs were tested.
    let mut coverage=if blackout_proof{
        Some(crate::session_lock::BlackoutCoverage::new(1,&[crtc])
            .ok_or("invalid blackout output inventory")?)
    }else{None};
    let optical_live=optics.as_ref().map(|(live,_)|*live);
    let require_optical_seat=|rollback:&mut Restore<'_>|->Result<(),Box<dyn Error>> {
        if let Some(live)=optical_live {
            if !live() {
                rollback.ownership_lost=true;
                return Err("ordinary lock optics lost live seat".into());
            }
            rollback.require_persistent_master()?;
        }
        Ok(())
    };
    let work=(||->Result<(),Box<dyn Error>> {
        if prewarm {
            let (live,observer)=optics.as_mut().ok_or("ordinary prewarm requires isolated optical lane")?;
            let verify_original=||->Result<(),Box<dyn Error>> {
                crate::native_drm_master::verify_drm_master(card.as_fd())?;
                if !live() || !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    &card,crtc,connector,original_encoder,route.original_fb,(w,h),
                    mode,original.position())? {
                    return Err("prewarm lost its original console/seat/route".into());
                }
                crate::native_drm_master::verify_drm_master(card.as_fd())?;
                if !live() {return Err("prewarm lost exact seat after readback".into());}
                Ok(())
            };
            verify_original()?;
            // Shader/EGL/GBM preparation only. No modeset, flip, event
            // acknowledgement, actual lock frame or visible desktop output.
            // The ordinary loop repaints its own current frames after the
            // real locker arrives and still checks all black pixels anew.
            {
                let mut offscreen=renderer.bind(&mut b)?;
                let size=(i32::from(w),i32::from(h));
                let mut frame=renderer.render(&mut offscreen,size.into(),Transform::Normal)?;
                frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
                frame.finish()?.wait()?;
                verify_blackout_pixels(&mut renderer,size.0,size.1,true)?;
            }
            verify_original()?;
            observer(None,&verify_original)?;
            verify_original()?;
        }
        for index in 0..total_frames {
            require_optical_seat(&mut rollback).inspect_err(|_|event_router.revoke())?;
            // Never render into the currently visible buffer: the preceding
            // flip's DRM event AND actual scanout verification have completed.
            // Two GPU DMA-BUFs are reused without per-frame allocations.
            let restore=index==3 && desktop.is_some();
            if restore && !auth_staged.is_some_and(std::cell::Cell::get) {
                return Err("fresh desktop painter lacks isolated ordinary PAM stage".into());
            }
            let render_desktop=desktop.is_some() && (index==1 || restore);
            let image=if render_desktop {
                Some(upload_retained_shm_texture(&mut renderer,desktop.ok_or("missing retained Notes image")?)?)
            } else {None};
            let target=if restore {desktop_candidate.ok_or("desktop destination missing")?}
                else {handles[index as usize%2]};
            let buffer=if restore {desktop_back.as_mut().ok_or("missing unused desktop BO")?}
                else if index%2==0 {&mut a} else {&mut b};
            let mut framebuffer=renderer.bind(buffer)?;
            let mut frame=renderer.render(
                &mut framebuffer,(i32::from(w),i32::from(h)).into(),
                Transform::Normal,
            )?;
            let blackout=blackout_proof&&index>=2&&!restore;
            let ticket=if blackout{
                Some(coverage.as_mut().ok_or("missing blackout coverage")?
                    .queue(crtc,u64::from(index)+1).ok_or("blackout ticket rejected")?)
            }else{None};
            let color=if blackout {Color32F::new(0.0,0.0,0.0,1.0)} else if render_desktop {
                Color32F::new(0.13,0.18,0.25,1.0)
            } else if index%2==0 {
                Color32F::new(0.07,0.28,0.67,1.0)
            } else {
                Color32F::new(0.20,0.65,0.23,1.0)
            };
            frame.clear(color,&[Rectangle::from_size(
                (i32::from(w),i32::from(h)).into(),
            )])?;
            if let Some(texture)=image.as_ref() {
                let src=Rectangle::from_size((624.0,384.0).into());
                let dst=Rectangle::from_loc_and_size((328,208),(624,384));
                let local=Rectangle::from_size((624,384).into());
                frame.render_texture_from_to(texture,src,dst,&[local],&[],Transform::Normal,1.0,None,&[])?;
            }
            frame.finish()?.wait()?;
            if blackout_proof{
                // Readback is limited to the disposable test, never a
                // production render/capture path. Test ALL pixels, not
                // merely a center/corner that could miss stale content.
                verify_blackout_pixels(&mut renderer,i32::from(w),i32::from(h),blackout)?;
                println!("MELANIA_NATIVE_LOCK_PROOF_GPU_PIXELS={} buffer={} black={blackout}",index+1,index%2);
            }
            drop(framebuffer);

            let prior_fb=if index==0 {route.original_fb}
                else {handles[(index-1) as usize%2]};
            // Even a failed DRM ioctl read is loss of trusted ownership.
            // Revoke the pending event epoch before propagating the error.
            let owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc,connector,original_encoder,prior_fb,(w,h),
            mode,original.position()).map_err(|error| {
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("GPU stress scanout owner changed before KMS submission".into());
            }
            require_optical_seat(&mut rollback).inspect_err(|_|event_router.revoke())?;
            if index==0 {
                // Even a failed initial modeset requires restoration.
                rollback.submitted=true;
                card.set_crtc(crtc,Some(target),original.position(),
                    &connected,Some(mode))?;
            } else {
                // EAGAIN means the prior asynchronous flip has not retired.
                // Only that error is retryable and the deadline is bounded.
                flip_ledger.begin_flip()
                    .map_err(|error|format!("GBM flip already pending or revoked: {error:?}"))?;
                let until=Instant::now()+Duration::from_secs(3);
                loop {
                    // Verify the real encoder/CRTC/FB before EVERY ioctl.
                    // EAGAIN followed by a VT change must never turn the
                    // next attempt into a page flip on somebody else's CRTC.
                    let retry_owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                        &card,crtc,connector,original_encoder,prior_fb,(w,h),
                    mode,original.position()).map_err(|error|{
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        error
                    })?;
                    if !retry_owned {
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        return Err("GBM stress page-flip retry lost original DRM ownership".into());
                    }
                    require_optical_seat(&mut rollback).inspect_err(|_|event_router.revoke())?;
                    match card.page_flip(crtc,target,PageFlipFlags::EVENT,None) {
                        Ok(())=>{
                            event_router.arm_flip(crtc)?;
                            break;
                        },
                        Err(error) if error.raw_os_error()==Some(11) && Instant::now()<until =>
                            thread::sleep(Duration::from_millis(20)),
                        Err(error)=>return Err(error.into()),
                    }
                }
            }
            if index>0 {
                let kernel_frame=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                    &card,crtc,Duration::from_secs(3),&mut event_router,
                )?;
                flip_ledger.complete_vm_flip(kernel_frame)
                    .map_err(|error|format!("GBM kernel flip event rejected: {error:?}"))?;
                if flip_ledger.unreliable_vm_counter() {
                    println!("MELANIA_NATIVE_GBM_KMS_VBLANK_COUNTER_UNRELIABLE_QEMU=true");
                }
                println!("MELANIA_NATIVE_GBM_KMS_VBLANK_EVENT_ACK={}",index+1);
            }
            wait_for_scanout(&card,crtc,connector,target)?;
            // A DRM vblank and FB_ID do not authorize a frame ACK if the
            // original connector encoder has changed on this live CRTC.
            let ack_owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc,connector,original_encoder,target,(w,h),
            mode,original.position()).map_err(|error|{
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !ack_owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("GPU KMS original encoder changed before frame ACK".into());
            }
            println!("MELANIA_NATIVE_GBM_KMS_ORIGINAL_ENCODER_FRAME_ACK={}",index+1);
            if index>0 {
                println!("MELANIA_NATIVE_GBM_KMS_FLIP_LEDGER_CONFIRMED={}",
                         flip_ledger.completed_count());
            }
            println!("MELANIA_NATIVE_GBM_KMS_GPU_FRAME_VISIBLE={}",index+1);
            if let Some(ticket)=ticket{
                let ledger=coverage.as_mut().ok_or("missing blackout coverage")?;
                if !ledger.confirm_verified(ticket)||!ledger.complete(){
                    return Err("verified blackout receipt did not cover the acquired output".into());
                }
                println!("MELANIA_NATIVE_LOCK_PROOF_BLACK_SCANOUT_ACK={} buffer={}",index+1,index%2);
            }
            if matches!(index,1|2) || restore {
                if let Some((lease_live,observe))=optics.as_mut() {
                    let front=target;
                    let verify=||->Result<(),Box<dyn Error>> {
                        crate::native_drm_master::verify_drm_master(card.as_fd())?;
                        if !lease_live() ||
                            !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                                &card,crtc,connector,original_encoder,front,(w,h),
                                mode,original.position())? {
                            return Err("ordinary lock optics lost exact seat or KMS front".into());
                        }
                        crate::native_drm_master::verify_drm_master(card.as_fd())?;
                        if !lease_live() {return Err("ordinary lock optics lost seat after readback".into());}
                        Ok(())
                    };
                    if let Err(failure)=verify() {
                        rollback.ownership_lost=true;
                        event_router.revoke();
                        return Err(failure);
                    }
                    let result=observe(Some(QemuOrdinaryLockOpticalFront{
                        connector:connector.into(),encoder:original_encoder.into(),crtc:crtc.into(),
                        previous_fb:prior_fb.into(),fb:front.into(),mode,position:original.position(),black:blackout,
                        restored_desktop:restore,desktop_candidate:desktop_candidate.map(Into::into),
                        flip:std::num::NonZeroU64::new(flip_ledger.completed_count() as u64),
                    }),&verify);
                    if let Err(failure)=verify() {
                        rollback.ownership_lost=true;
                        event_router.revoke();
                        return Err(failure);
                    }
                    result?;
                }
            }
            // Ordinary optics already holds the exact FB synchronously until
            // the host capture and nonce echo. A heuristic dwell only consumes
            // the fixed end-to-end deadline on a loaded software VM.
            if optics.is_none() {
                thread::sleep(Duration::from_millis(if blackout_proof||total_frames==2 {450}else{75}));
            }
        }
        Ok(())
    })();
    // IMPORTANT: restoration must precede dropping the GBM DMA-BUFs and
    // GbmFramebuffer kernel FB_ID handles, also when work failed.
    if work.is_err(){if let Some(ledger)=coverage.as_mut(){ledger.revoke();}}
    if desktop.is_some() && auth_staged.is_some_and(std::cell::Cell::get) {
        // After the held lock hands off to the staged painter, never unwind
        // into fbcon. Either the restored frame is independently accepted by
        // the host (which then powers off QEMU) or the watchdog quits on fault.
        if let Err(failure)=work {
            eprintln!("MELANIA_NATIVE_ORDINARY_LOCK_HELD_FAIL=desktop KMS restore: {failure}");
        }
        loop {thread::park();}
    }
    // A failed optical fence marks ownership lost before restore is attempted.
    let seat_restore=require_optical_seat(&mut rollback);
    let restore=rollback.restore();
    work?;
    seat_restore?;
    restore?;
    if blackout_proof{
        if !coverage.as_ref().is_some_and(|ledger|ledger.complete()){
            return Err("blackout coverage not confirmed".into());
        }
        // Only after verified scanout of both cleared buffers AND restoration.
        println!("MELANIA_NATIVE_LOCK_BLACKOUT_PROBE_PASS=true");
    }else if total_frames==2 {
        println!("MELANIA_NATIVE_GBM_KMS_TWO_GPU_FRAMES_PASS=true");
    } else {
        println!("MELANIA_NATIVE_GBM_KMS_REUSED_DMA_BUFS=2");
        println!("MELANIA_NATIVE_GBM_KMS_24_GPU_FRAMES_PASS=true");
    }
    Ok(())
}


/// A consumed, protected-only completion. Neither a modeset, a page-flip
/// ioctl alone nor a client callback can construct it. It is intentionally
/// unrelated to the normal-scene replay receipt and cannot open input.
struct VerifiedProtectedFlip {
    connector: connector::Handle,
    crtc: crtc::Handle,
    front: framebuffer::Handle,
    vblank: u32,
}

impl Restore<'_> {
    /// Called only after the wake probe has rendered, waited for GLES and
    /// verified all pixels on the target BO. The KMS event and live
    /// readback must both belong to the same pinned DRM route and front.
    fn verify_protected_wake_flip(
        &mut self,
        previous: framebuffer::Handle,
        target: framebuffer::Handle,
        events: &mut crate::native_drm_flip::DrmFlipEventRouter,
    ) -> Result<VerifiedProtectedFlip,Box<dyn Error>> {
        let crtc=self.original.handle();
        let mode=self.original.mode().ok_or("protected flip has no original mode")?;
        let origin=self.original.position();
        if !self.persistent_master_fence || !self.submitted ||
           previous==target || !self.owned_fbs.contains(&previous) ||
           !self.owned_fbs.contains(&target) {
            events.revoke();
            return Err("protected flip requires two distinct owned GBM buffers".into());
        }
        let mut ledger=crate::native_flip_ledger::NativeFlipLedger::default();
        let result=(||->Result<VerifiedProtectedFlip,Box<dyn Error>> {
            self.require_persistent_master()?;
            if !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                self.card,crtc,self.connector,self.original_encoder,previous,mode.size(),mode,origin,
            ).map_err(|error|{self.ownership_lost=true;error})? {
                self.ownership_lost=true;
                return Err("protected flip lost the prior DRM front".into());
            }
            self.require_persistent_master()?;
            ledger.begin_flip().map_err(|error|format!("protected flip reservation: {error:?}"))?;
            self.card.page_flip(crtc,target,PageFlipFlags::EVENT,None)?;
            events.arm_flip(crtc)?;
            let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                self.card,crtc,Duration::from_secs(3),events,
            )?;
            // This one-shot ledger's first true event needs no VM
            // counter exception. A zero initial sequence is legal.
            ledger.complete_flip(vblank).map_err(|error|format!("protected flip receipt: {error:?}"))?;
            self.require_persistent_master()?;
            if !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                self.card,crtc,self.connector,self.original_encoder,target,mode.size(),mode,origin,
            ).map_err(|error|{self.ownership_lost=true;error})? {
                self.ownership_lost=true;
                return Err("protected flip completion does not match the live DRM front".into());
            }
            self.require_persistent_master()?;
            Ok(VerifiedProtectedFlip {connector:self.connector,crtc,front:target,vblank})
        })();
        if result.is_err() {
            ledger.revoke();
            events.revoke();
        }
        result
    }
}

/// Transferred to the sleep gate while the verified protected frame is
/// still scanned out. Neither its target nor the real KMS completion can
/// be constructed in the Wayland bridge.
pub struct QemuProtectedWakeReceipt<'frame> {
    target: crate::native_system_sleep::QemuProtectedWakeTarget,
    confirmed: &'frame VerifiedProtectedFlip,
}

impl QemuProtectedWakeReceipt<'_> {
    pub fn confirm(
        self, gate:&mut crate::native_system_sleep::SystemSleepGate,
    )->Result<bool,crate::native_system_sleep::SleepGateError> {
        self.target.complete_verified(gate,u32::from(self.confirmed.connector),
            u32::from(self.confirmed.crtc))
    }
}

/// Disposable one-output wake test: a fresh lease may present only
/// completely black GBM buffers. No retained client object or pixel is
/// accessible here. The callback runs while the verified black frame is
/// still on the CRTC, before deterministic rollback to the test console.
pub fn qemu_protect_after_system_sleep(
    fd:OwnedFd,
    expected:&QemuSleepRoute,
    wake_target:crate::native_system_sleep::QemuProtectedWakeTarget,
    confirm:impl for<'frame> FnOnce(QemuProtectedWakeReceipt<'frame>)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    with_qemu_protected_scanout(fd,expected,wake_target,|receipt,_|confirm(receipt))
}

struct WakeBackBuffer<'a> {
    card:&'a DrmDeviceFd,
    renderer:&'a mut GlesRenderer,
    buffer:&'a mut smithay::backend::allocator::dmabuf::Dmabuf,
    target:framebuffer::Handle,
    redraw_buffer:&'a mut smithay::backend::allocator::dmabuf::Dmabuf,
    protected:crate::native_output_topology::ActiveOutputRoute,
    timing:crate::native_output_topology::ActiveOutputTiming<control::Mode>,
    events:&'a mut crate::native_drm_flip::DrmFlipEventRouter,
}

fn with_qemu_protected_scanout(
    fd:OwnedFd,
    expected:&QemuSleepRoute,
    wake_target:crate::native_system_sleep::QemuProtectedWakeTarget,
    confirm:impl for<'frame> FnOnce(QemuProtectedWakeReceipt<'frame>,WakeBackBuffer<'frame>)
        ->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    crate::native_drm_master::verify_drm_master(fd.as_fd())?;
    let card=DrmDeviceFd::new(DeviceFd::from(fd));
    let route=expected.0.single_active()?;
    if u32::from(route.connector)!=wake_target.connector() {
        return Err("protected wake target differs from the active DRM connector".into());
    }
    let read_route=||->Result<QemuSleepRoute,Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let observed=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(observed)
    };
    if read_route()?!=*expected {
        return Err("post-sleep DRM route differs from the original console".into());
    }
    let original=card.get_crtc(route.crtc)?;
    let mode=original.mode().ok_or("post-sleep CRTC is inactive")?;
    let (w,h)=mode.size();
    crate::renderer::validate_gbm_output_dimensions(u32::from(w),u32::from(h),2)?;
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT));
    let mut buffers=[
        allocator.create_buffer(u32::from(w),u32::from(h),Fourcc::Argb8888,&[Modifier::Linear])?,
        allocator.create_buffer(u32::from(w),u32::from(h),Fourcc::Argb8888,&[Modifier::Linear])?,
    ];
    let framebuffer_a=framebuffer_from_dmabuf(&card,&gbm,&buffers[0],true,true)?;
    let framebuffer_b=framebuffer_from_dmabuf(&card,&gbm,&buffers[1],true,true)?;
    let fbs=[*framebuffer_a.as_ref(),*framebuffer_b.as_ref()];
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let mut renderer=unsafe {GlesRenderer::new(EGLContext::new(&display)?)}?;
    let mut events=crate::native_drm_flip::DrmFlipEventRouter::default();
    events.bind_active_crtcs(&[route.crtc])?;
    let mut rollback=Restore {
        card:&card,original,connector:route.connector,original_encoder:route.original_encoder,
        submitted:false,restored:false,ownership_lost:false,persistent_master_fence:true,owned_fbs:fbs,
    };
    let frame_size=(i32::from(w),i32::from(h));
    let verify_fb=|expected_fb|->Result<bool,Box<dyn Error>> {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let verified=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
            &card,route.crtc,route.connector,route.original_encoder,expected_fb,(w,h),
            mode,original.position())?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(verified)
    };
    let work=(||->Result<(),Box<dyn Error>> {
        let mut completed=None;
        for (i,buffer) in buffers.iter_mut().enumerate() {
            {
                let mut target=renderer.bind(buffer)?;
                let mut frame=renderer.render(&mut target,frame_size.into(),Transform::Normal)?;
                frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(frame_size.into())])?;
                frame.finish()?.wait()?;
                verify_blackout_pixels(&mut renderer,frame_size.0,frame_size.1,true)?;
            }
            if i==0 {
                if !verify_fb(route.original_fb).map_err(|error|{rollback.ownership_lost=true;error})? {
                    rollback.ownership_lost=true;
                    return Err("protected wake scanout lost its expected DRM route".into());
                }
                rollback.submitted=true;
                card.set_crtc(route.crtc,Some(fbs[0]),original.position(),&[route.connector],Some(mode))?;
                wait_for_scanout(&card,route.crtc,route.connector,fbs[0])?;
                if !verify_fb(fbs[0]).map_err(|error|{rollback.ownership_lost=true;error})? {
                    rollback.ownership_lost=true;
                    return Err("first black wake framebuffer did not reach its live CRTC".into());
                }
                println!("MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=1 connector={}",u32::from(route.connector));
            } else {
                completed=Some(rollback.verify_protected_wake_flip(fbs[0],fbs[1],&mut events)?);
            }
        }
        let confirmed=completed.ok_or("protected wake never completed a real flip")?;
        println!("MELANIA_NATIVE_SLEEP_PROTECTED_FLIP_RECEIPT connector={} crtc={} old_fb={} fb={} vblank={}",
            u32::from(confirmed.connector),u32::from(confirmed.crtc),u32::from(fbs[0]),
            u32::from(confirmed.front),confirmed.vblank);
        println!("MELANIA_NATIVE_SLEEP_BLACK_SCANOUT_ACK=2 connector={}",u32::from(confirmed.connector));
        let protected=crate::native_output_topology::ActiveOutputRoute{
            original_fb:confirmed.front,..route
        };
        let timing=crate::native_output_topology::ActiveOutputTiming{
            crtc:route.crtc,mode,position:original.position(),
        };
        let [first,second]=&mut buffers;
        confirm(QemuProtectedWakeReceipt{target:wake_target,confirmed:&confirmed},WakeBackBuffer{
            card:&card,renderer:&mut renderer,buffer:first,target:fbs[0],
            redraw_buffer:second,protected,timing,events:&mut events,
        })?;
        Ok(())
    })();
    let restored=rollback.restore();
    // Never leave an owned GBM buffer linked to a console on success.
    restored?;
    work?;
    if read_route()?!=*expected {
        return Err("protected wake test did not restore the fresh console baseline".into());
    }
    println!("MELANIA_NATIVE_SLEEP_BLACKOUT_CONSOLE_RESTORED=true");
    Ok(())
}

/// Inputs to the isolated authenticated continuation. The credential
/// supplier must wait for independent black capture, then read the
/// disposable account's secret from a private, bounded stream.
pub struct QemuAuthenticatedWake<'a> {
    pub gate:&'a mut crate::native_system_sleep::SystemSleepGate,
    pub epoch:crate::native_system_sleep::SleepEpoch,
    pub revoked:&'a crate::native_presentation_guard::NativePresentationGuard,
    pub topology:std::num::NonZeroU64,
    pub scene:crate::retained_gpu_layout::ConfirmedShmReplay,
    pub cache:&'a crate::retained_gpu_layout::SharedShmRecovery,
    pub live:&'a crate::retained_gpu_layout::RetainedGpuLayout,
}

pub const QEMU_AUTH_WAKE_STREAM_FRAMES:u32=8;

/// The bridge provides the scoped SHM update and an independent observer
/// that must sample the new CRTC front before the client callback is sent.
pub enum QemuWakeImage {
    Shm(crate::owned_shm::RetainedShmPixels),
    Dmabuf(smithay::backend::allocator::dmabuf::Dmabuf),
}

pub type QemuWakeRedraw<'a> = dyn FnMut(u64,QemuWakeImage,
    &mut dyn FnMut()->Result<(),Box<dyn Error>>)->Result<(),Box<dyn Error>>+'a;

/// Keep both real GBM buffers and the DRM event owner alive from black
/// coverage through PAM and the first verified desktop frame. Never
/// rearm ordinary input in this disposable fixture.
pub fn qemu_replay_after_authenticated_sleep(
    fd:OwnedFd, expected:&QemuSleepRoute, request:QemuAuthenticatedWake<'_>,
    eligible:impl Fn()->bool,
    credential:impl FnOnce()->Result<crate::native_wake_auth::Password,Box<dyn Error>>,
    observe:impl FnOnce(&mut QemuWakeRedraw<'_>)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>> {
    use crate::{native_wake_auth::{AttemptStatus,WakeAuthSupervisor,replay::Route},
        output_scale::{OutputScale120,ScaledOutput}};
    use std::num::NonZeroU32;
    let active=expected.0.single_active()?;
    let route=Route{
        connector:NonZeroU32::new(u32::from(active.connector)).ok_or("invalid wake connector")?,
        crtc:NonZeroU32::new(u32::from(active.crtc)).ok_or("invalid wake CRTC")?,
        // The isolated output route is tied to this unique topology; the
        // live presenter independently verifies the full kernel timing.
        mode:request.topology,
    };
    let QemuAuthenticatedWake{gate,epoch,revoked,topology,scene,cache,live}=request;
    let (lease,target)=gate.qemu_fresh_authenticated_wake(epoch,revoked,eligible(),topology,route)
        .map_err(|e|format!("wake replay lease: {e:?}"))?;
    let result=with_qemu_protected_scanout(fd,expected,target,|receipt,back|{
        if !eligible() ||
           !receipt.confirm(gate).map_err(|e|format!("wake replay coverage: {e:?}"))? ||
           gate.allows_ordinary_input() {
            return Err("authenticated wake did not enter the protected phase".into());
        }
        let scope=gate.wake_auth_scope(&lease,eligible(),topology)
            .map_err(|e|format!("wake authentication scope: {e:?}"))?;
        let mut supervisor=WakeAuthSupervisor::default();
        let card=back.card;
        let protected=back.protected;
        let timing=back.timing;
        let verify_black_front=||->Result<(),Box<dyn Error>> {
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            if !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                card,protected.crtc,protected.connector,protected.original_encoder,
                protected.original_fb,timing.mode.size(),timing.mode,timing.position,
            )? {return Err("wake authentication lost the protected front".into());}
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            if !eligible() {return Err("wake lease revoked during authentication".into());}
            Ok(())
        };
        verify_black_front()?;
        println!("MELANIA_NATIVE_SLEEP_PROTECTED_RECEIPT_CONSUMED=true");
        println!("MELANIA_NATIVE_SLEEP_PROTECTED_COVERAGE_WITHOUT_UNLOCK=true");
        println!("MELANIA_NATIVE_SLEEP_AUTH_PROTECTED_READY=true");
        std::io::stdout().flush()?;
        let password=credential()?;
        verify_black_front()?;
        supervisor.begin(scope,password)?;
        let deadline=Instant::now()+Duration::from_secs(8);
        let auth=loop {
            if Instant::now()>=deadline ||
                gate.wake_auth_scope(&lease,eligible(),topology).ok()!=Some(scope) {
                supervisor.revoke();
                return Err("wake authentication expired or its lease was revoked".into());
            }
            verify_black_front()?;
            match supervisor.poll(scope) {
                AttemptStatus::Verified(receipt)=>break receipt,
                AttemptStatus::Waiting=>thread::sleep(Duration::from_millis(20)),
                _=>return Err("wake authentication denied".into()),
            }
        };
        let mut snapshot={
            let cache=cache.lock().map_err(|_|"wake recovery backing poisoned")?;
            gate.begin_confirmed_scene_replay(&mut supervisor,auth,&lease,eligible(),topology,
                &cache,live,scene).map_err(|e|format!("wake scene admission: {e:?}"))?;
            let (snapshot,_layout)=gate.take_confirmed_scene_for_renderer(
                &lease,eligible(),topology,&cache,live).map_err(|e|format!("wake render handoff: {e:?}"))?
                .into_parts();
            snapshot
        };
        let mut textures=rebuild_logical_scene_textures(back.renderer,&snapshot)?;
        let windows=snapshot.windows().iter().filter(|w|w.visible).map(|w|{
            let texture=textures.get(&w.id).ok_or("missing authenticated wake texture")?;
            Ok::<_,&str>(LogicalGpuWindow{texture,x:w.rect.x,y:w.rect.y,
                width:w.rect.width as u32,height:w.rect.height as u32})
        }).collect::<Result<Vec<_>,_>>()?;
        if windows.len()!=2 {return Err("wake proof requires two visible retained windows".into());}
        let (w,h)=back.timing.mode.size();
        let size=(i32::from(w),i32::from(h));
        let output=ScaledOutput{id:route.connector.get(),logical_x:0,logical_y:0,
            physical_width:u32::from(w),physical_height:u32::from(h),
            scale:OutputScale120::new(120).map_err(|e|format!("wake output scale: {e:?}"))?};
        {
            let mut target=back.renderer.bind(back.buffer)?;
            let mut frame=back.renderer.render(&mut target,size.into(),Transform::Normal)?;
            frame.clear(Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0),&[Rectangle::from_size(size.into())])?;
            draw_logical_output_scene(&mut frame,output,&windows)?;
            frame.finish()?.wait()?;
        }
        drop(windows);
        if !crate::native_wake_scanout::present_first_wake_frame(back.card,back.events,gate,
            &lease,topology,&eligible,route,back.protected,back.timing,back.target)? ||
            !gate.permits_replayed_input(&lease,eligible(),topology) {
            return Err("wake scene did not reach the originally protected CRTC".into());
        }
        println!("MELANIA_NATIVE_SLEEP_AUTH_SCENE_PRESENTED=true");
        std::io::stdout().flush()?;
        let verify=|front|->Result<(),Box<dyn Error>>{
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            if !eligible() || !crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                card,protected.crtc,protected.connector,protected.original_encoder,
                front,timing.mode.size(),timing.mode,timing.position,
            )? {return Err("wake route or authenticated front changed during observation".into());}
            crate::native_drm_master::verify_drm_master(card.as_fd())?;
            if !eligible() {return Err("wake lease lost during verification".into());}
            Ok(())
        };
        let mut current=back.target;
        let mut count=0u32;
        let mut last_vblank=None::<u32>;
        let mut redraw=|slot,image:QemuWakeImage,
                        capture:&mut dyn FnMut()->Result<(),Box<dyn Error>>|
        ->Result<(),Box<dyn Error>> {
            use rustix::event::{poll,PollFd,PollFlags};
            if count>=QEMU_AUTH_WAKE_STREAM_FRAMES ||
               !gate.permits_replayed_input(&lease,eligible(),topology) ||
               !back.events.ready_for_first_wake_flip(protected.crtc) {
                return Err("scoped wake redraw requires an idle authenticated front".into());
            }
            verify(current)?;
            // Select the inactive BO from verified kernel state, not from
            // an assumed parity or a submitted-but-unconfirmed flip.
            let (redraw_target,redraw_buffer)=if current==back.target {
                (protected.original_fb,&mut *back.redraw_buffer)
            } else if current==protected.original_fb {
                (back.target,&mut *back.buffer)
            } else {
                return Err("scoped wake stream lost both owned framebuffer handles".into());
            };
            let previous=snapshot.get(slot).filter(|window|window.visible)
                .ok_or("redraw role was not part of the authenticated scene")?;
            let QemuWakeImage::Shm(pixels)=image else {
                return Err("single-output sleep replay accepts only its SHM fixture".into());
            };
            let update=pixels.into_owned_pixels();
            let old=previous.pixels();
            if (update.width,update.height,update.alpha)!=(old.width,old.height,old.alpha) ||
               update.data==old.data {
                return Err("redraw did not replace the exact prior role with fresh pixels".into());
            }
            let mut next=snapshot.clone();
            next.upsert(slot,previous.rect,update)?;
            if !textures.contains_key(&slot) || textures.len()!=next.windows().len() {
                return Err("retained wake texture map no longer matches the live roles".into());
            }
            // The new SHM backing is staged into only its own texture.
            // Every unchanged role stays in the same post-wake EGL context.
            // Publish the replacement to the cache only after the actual
            // flip and verified front; a failure revokes this local lane.
            let changed=next.get(slot).ok_or("verified wake role disappeared")?;
            let upload_bytes=changed.pixels().data.len();
            let candidate_texture=import_recovered_window_texture(back.renderer,changed)?;
            let reused=textures.len()-1;
            let windows=next.windows().iter().filter(|w|w.visible).map(|w|{
                let texture=if w.id==slot { &candidate_texture } else {
                    textures.get(&w.id).ok_or("missing unchanged wake texture")?
                };
                Ok::<_,&str>(LogicalGpuWindow{texture,x:w.rect.x,y:w.rect.y,
                    width:w.rect.width as u32,height:w.rect.height as u32})
            }).collect::<Result<Vec<_>,_>>()?;
            {
                let mut target=back.renderer.bind(redraw_buffer)?;
                let mut frame=back.renderer.render(&mut target,size.into(),Transform::Normal)?;
                frame.clear(Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0),&[Rectangle::from_size(size.into())])?;
                draw_logical_output_scene(&mut frame,output,&windows)?;
                frame.finish()?.wait()?;
            }
            verify(current)?;
            if poll(&mut [PollFd::new(card,PollFlags::IN)],0)?!=0 {
                return Err("wake redraw requires a quiet DRM event queue".into());
            }
            card.page_flip(protected.crtc,redraw_target,PageFlipFlags::EVENT,None)?;
            back.events.arm_flip(protected.crtc)?;
            let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                card,protected.crtc,Duration::from_secs(2),back.events)?;
            verify(redraw_target)?;
            if last_vblank.is_some_and(|last| !(1..(1u32<<31)).contains(&vblank.wrapping_sub(last))) {
                return Err("wake stream DRM event did not advance".into());
            }
            let previous_fb=current;
            current=redraw_target;
            println!("MELANIA_NATIVE_SLEEP_AUTH_REDRAW_FLIP frame={} connector={} crtc={} old_fb={} fb={} vblank={vblank}",
                count+1,u32::from(protected.connector),u32::from(protected.crtc),
                u32::from(previous_fb),u32::from(redraw_target));
            capture()?;
            verify(current)?;
            drop(windows);
            textures.insert(slot,candidate_texture)
                .ok_or("no previous texture when publishing the verified wake update")?;
            snapshot=next;
            println!("MELANIA_NATIVE_SLEEP_AUTH_REDRAW_UPLOAD frame={} slot={slot} bytes={upload_bytes} reused={reused}",count+1);
            last_vblank=Some(vblank);
            count+=1;
            Ok(())
        };
        let result=observe(&mut redraw);
        if result.is_err() {back.events.revoke();}
        result?;
        verify(current)?;
        Ok(())
    });
    // The local test lease isn't the regular Wayland guard. Restore the
    // console even on failure; never let the probe authorize future input.
    gate.fail_closed();
    result
}

/// Stage109: a REAL Wayland scene drawn on the GPU and submitted to KMS.
///
/// The input is the same versioned 1280x800 owned wl_shm compositor scene
/// produced by wayland_bridge.rs for Stage105. The only change is that each
/// authenticated scene snapshot is uploaded via Smithay ImportMem to a GLES
/// texture, rendered into alternating genuine GBM scanout DMA-BUFs, then
/// submitted to an actual VirtIO DRM CRTC. No synthetic color frames or
/// screenshot files enter this path. libseat owns the original descriptor.
///
/// This remains an EXPLICIT 24-frame QEMU checkpoint. The Wayland server
/// gates the libseat session, DMI and dedicated TTY before calling it.
/// Nothing here registers a production login or enables native readiness.
pub fn qemu_wayland_gpu_scene_stream(
    stream:UnixStream, card_fd:OwnedFd,
)->Result<(),Box<dyn Error>> {
    qemu_gpu_scene_stream(stream,card_fd,None,None,false,None,None)
}

pub fn qemu_direct_client_gpu_scene_stream(
    stream:UnixStream,card_fd:OwnedFd,
    gpu:std::sync::mpsc::Receiver<crate::continuous_kms_stream::DirectGpuFrame>,
)->Result<(),Box<dyn Error>> {
    qemu_gpu_scene_stream(stream,card_fd,Some(gpu),None,false,None,None)
}

/// The session owns this backing across worker teardown; the worker never
/// holds its lock while importing textures, rendering, or waiting on DRM.
pub fn qemu_direct_client_gpu_scene_stream_with_recovery(
    stream:UnixStream,card_fd:OwnedFd,
    gpu:std::sync::mpsc::Receiver<crate::continuous_kms_stream::DirectGpuFrame>,
    recovery:crate::retained_gpu_layout::SharedShmRecovery,
    expect_shm_replay:bool,
    mode_receipts:Option<crate::native_mode_preview::QemuModeReceiptSender>,
    sleep_restore:Option<QemuSleepRestoreProof>,
)->Result<(),Box<dyn Error>> {
    qemu_gpu_scene_stream(stream,card_fd,Some(gpu),Some(recovery),expect_shm_replay,mode_receipts,sleep_restore)
}

// Verify a few real rendered GBM pixels for the VM acceptance test only.
// Readback is diagnostic; it never feeds rendering or KMS framebuffer data.
// The VirtIO guest crashed inside Smithay finish on the second frame even
// with ExportFence disabled and every client image retained. Avoid diagnostic
// PBOs entirely: their delayed unmap/delete is processed inside the next
// GlesFrame::finish. Read one pixel synchronously from the CURRENT real
// render target; this is diagnostic only and never provides scene pixels.
// The caller must have just finished a frame on the same EGL context/FBO.
fn sample_direct_gpu_pixel(renderer:&mut GlesRenderer,x:i32,y:i32)
    ->Result<[u8;3],Box<dyn Error>> {
    use smithay::backend::renderer::gles::ffi;
    let pixel=renderer.with_context(|gl|->Result<[u8;4],String>{
        let mut fbo=0;
        let mut pack_buffer=0;
        let mut read_buffer=0;
        let mut rgba=[0u8;4];
        unsafe {
            gl.GetIntegerv(ffi::READ_FRAMEBUFFER_BINDING,&mut fbo);
            if fbo==0 || gl.CheckFramebufferStatus(ffi::READ_FRAMEBUFFER)!=ffi::FRAMEBUFFER_COMPLETE {
                return Err("direct GPU diagnostic has no complete bound framebuffer".into());
            }
            gl.GetIntegerv(ffi::PIXEL_PACK_BUFFER_BINDING,&mut pack_buffer);
            gl.GetIntegerv(ffi::READ_BUFFER,&mut read_buffer);
            // Restore all state modified by this tiny diagnostic. No GPU
            // mapping object or deferred PBO destruction survives the call.
            gl.BindBuffer(ffi::PIXEL_PACK_BUFFER,0);
            gl.ReadBuffer(ffi::COLOR_ATTACHMENT0);
            gl.ReadPixels(x,y,1,1,ffi::RGBA,ffi::UNSIGNED_BYTE,rgba.as_mut_ptr().cast());
            let error=gl.GetError();
            gl.ReadBuffer(read_buffer as u32);
            gl.BindBuffer(ffi::PIXEL_PACK_BUFFER,pack_buffer as u32);
            if error!=ffi::NO_ERROR {return Err(format!("direct GPU diagnostic glReadPixels error {error:#x}"));}
        }
        Ok(rgba)
    })??;
    Ok([pixel[0],pixel[1],pixel[2]])
}

/// Test-only, synchronous readback of bounded horizontal strips. Restore
/// pixel-pack state on every return, including a rejected pixel. No PBO
/// survives into the next swapchain frame. This does not read client data
/// or provide pixels to the renderer; the test uses synthetic solid colors.
fn verify_blackout_pixels(renderer:&mut GlesRenderer,width:i32,height:i32,black:bool)
    ->Result<(),Box<dyn Error>>
{
    use smithay::backend::renderer::gles::ffi;
    if !(1..=16384).contains(&width)||!(1..=16384).contains(&height){
        return Err("blackout proof dimensions out of bounds".into());
    }
    renderer.with_context(|gl|->Result<(),String>{
        let mut fbo=0;let mut pack=0;let mut read=0;
        let mut alignment=0;let mut row_length=0;let mut skip_rows=0;let mut skip_pixels=0;
        unsafe{
            gl.GetIntegerv(ffi::READ_FRAMEBUFFER_BINDING,&mut fbo);
            if fbo==0||gl.CheckFramebufferStatus(ffi::READ_FRAMEBUFFER)!=ffi::FRAMEBUFFER_COMPLETE{
                return Err("blackout proof has no complete bound framebuffer".into());
            }
            gl.GetIntegerv(ffi::PIXEL_PACK_BUFFER_BINDING,&mut pack);
            gl.GetIntegerv(ffi::READ_BUFFER,&mut read);
            gl.GetIntegerv(ffi::PACK_ALIGNMENT,&mut alignment);
            gl.GetIntegerv(ffi::PACK_ROW_LENGTH,&mut row_length);
            gl.GetIntegerv(ffi::PACK_SKIP_ROWS,&mut skip_rows);
            gl.GetIntegerv(ffi::PACK_SKIP_PIXELS,&mut skip_pixels);
            gl.BindBuffer(ffi::PIXEL_PACK_BUFFER,0);
            gl.ReadBuffer(ffi::COLOR_ATTACHMENT0);
            gl.PixelStorei(ffi::PACK_ALIGNMENT,1);
            gl.PixelStorei(ffi::PACK_ROW_LENGTH,0);
            gl.PixelStorei(ffi::PACK_SKIP_ROWS,0);
            gl.PixelStorei(ffi::PACK_SKIP_PIXELS,0);
        }
        let mut bytes=vec![0u8;width as usize*16*4];
        let result=(||->Result<(),String>{
            for y in (0..height).step_by(16){
                let rows=(height-y).min(16);
                let used=width as usize*rows as usize*4;
                // Nonzero sentinel prevents accidentally accepting an
                // untouched destination buffer as a successful clear.
                bytes[..used].fill(0xa5);
                unsafe{
                    gl.ReadPixels(0,y,width,rows,ffi::RGBA,ffi::UNSIGNED_BYTE,bytes.as_mut_ptr().cast());
                    let error=gl.GetError();
                    if error!=ffi::NO_ERROR{return Err(format!("blackout readback GL error {error:#x}"));}
                }
                if !bytes[..used].chunks_exact(4).all(|p|{
                    p[3]==255&&if black{p[..3]==[0,0,0]}else{
                        // Both initial fixture colors have distinct nonzero
                        // components; verify all pixels were actually painted.
                        p[0]>0&&p[1]>0&&p[2]>0
                    }
                }){
                    return Err(format!("blackout proof pixel mismatch at strip y={y} black={black}"));
                }
            }
            Ok(())
        })();
        unsafe{
            gl.PixelStorei(ffi::PACK_ALIGNMENT,alignment);
            gl.PixelStorei(ffi::PACK_ROW_LENGTH,row_length);
            gl.PixelStorei(ffi::PACK_SKIP_ROWS,skip_rows);
            gl.PixelStorei(ffi::PACK_SKIP_PIXELS,skip_pixels);
            gl.ReadBuffer(read as u32);
            gl.BindBuffer(ffi::PIXEL_PACK_BUFFER,pack as u32);
        }
        result
    })??;
    Ok(())
}

// Normalize the opaque client EGL image into a compositor-owned RGBA
// texture using a GPU framebuffer blit, not a CPU download/upload. The
// focused VM reproduced a crash during glFinish when sampling the second
// imported XRGB texture directly. Keep ARGB sampling and its premultiplied
// alpha test unchanged. This is a proposed driver-path workaround.
fn normalize_opaque_direct_source(
    renderer:&mut GlesRenderer,
    source:&mut smithay::backend::renderer::gles::GlesTexture,
)->Result<smithay::backend::renderer::gles::GlesTexture,Box<dyn Error>> {
    use smithay::backend::renderer::{Blit,Offscreen,Texture,TextureFilter};
    use smithay::backend::renderer::gles::{ffi,GlesTexture};
    let size=(source.width() as i32,source.height() as i32);
    let mut copy:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,size.into())?;
    {
        let input=renderer.bind(source)?;
        let mut output=renderer.bind(&mut copy)?;
        let rect=Rectangle::from_size(size.into());
        renderer.blit(&input,&mut output,rect,rect,TextureFilter::Nearest)?;
        // The undefined X byte is never an alpha channel. Force alpha=1
        // while preserving the GPU-copied RGB channels. Restore GL state.
        renderer.with_context(|gl|->Result<(),String>{
            unsafe {
                if gl.CheckFramebufferStatus(ffi::DRAW_FRAMEBUFFER)!=ffi::FRAMEBUFFER_COMPLETE {
                    return Err("opaque GPU normalization framebuffer incomplete".into());
                }
                let mut mask=[0u8;4];
                let mut clear=[0f32;4];
                gl.GetBooleanv(ffi::COLOR_WRITEMASK,mask.as_mut_ptr());
                gl.GetFloatv(ffi::COLOR_CLEAR_VALUE,clear.as_mut_ptr());
                let scissor=gl.IsEnabled(ffi::SCISSOR_TEST)==ffi::TRUE;
                gl.Disable(ffi::SCISSOR_TEST);
                gl.ColorMask(ffi::FALSE,ffi::FALSE,ffi::FALSE,ffi::TRUE);
                gl.ClearColor(0.0,0.0,0.0,1.0);
                gl.Clear(ffi::COLOR_BUFFER_BIT);
                gl.ColorMask(mask[0],mask[1],mask[2],mask[3]);
                gl.ClearColor(clear[0],clear[1],clear[2],clear[3]);
                if scissor {gl.Enable(ffi::SCISSOR_TEST);}
                gl.Finish();
                let error=gl.GetError();
                if error!=ffi::NO_ERROR {
                    return Err(format!("opaque GPU normalization failed {error:#x}"));
                }
            }
            Ok(())
        })??;
    }
    Ok(copy)
}

// An opaque window needs no blend shader. The Mesa llvmpipe stack trace
// crashed in its rasterizer even after XRGB normalization succeeded.
// Copy the opaque image into the actual scanout FBO with a GLES3 blit;
// preserve the same vertical transform as the alpha-composition path.
fn blit_opaque_direct_window(
    renderer:&mut GlesRenderer,
    source:&mut smithay::backend::renderer::gles::GlesTexture,
    (x,y):(i32,i32),
)->Result<(),Box<dyn Error>> {
    use smithay::backend::renderer::Texture;
    use smithay::backend::renderer::gles::ffi;
    let draw=renderer.with_context(|gl|{
        let mut id=0;
        unsafe {gl.GetIntegerv(ffi::DRAW_FRAMEBUFFER_BINDING,&mut id);}
        id
    })?;
    if draw==0 {return Err("opaque direct scanout FBO missing".into());}
    let (w,h)=(source.width() as i32,source.height() as i32);
    {
        let mut input=renderer.bind(source)?;
        // Obtain the actual source FBO via Smithay's binding, not a
        // guessed GL object name. Rendering an empty frame changes no pixels.
        let mut frame=renderer.render(&mut input,(w,h).into(),Transform::Normal)?;
        let read=frame.with_context(|gl|{
            let mut id=0;
            unsafe {gl.GetIntegerv(ffi::READ_FRAMEBUFFER_BINDING,&mut id);}
            id
        })?;
        frame.finish()?.wait()?;
        if read==0 || read==draw {return Err("opaque direct source FBO invalid".into());}
        renderer.with_context(|gl|->Result<(),String>{
            unsafe {
                gl.BindFramebuffer(ffi::READ_FRAMEBUFFER,read as u32);
                gl.BindFramebuffer(ffi::DRAW_FRAMEBUFFER,draw as u32);
                if gl.CheckFramebufferStatus(ffi::READ_FRAMEBUFFER)!=ffi::FRAMEBUFFER_COMPLETE ||
                   gl.CheckFramebufferStatus(ffi::DRAW_FRAMEBUFFER)!=ffi::FRAMEBUFFER_COMPLETE {
                    return Err("opaque direct blit framebuffer incomplete".into());
                }
                let scissor=gl.IsEnabled(ffi::SCISSOR_TEST)==ffi::TRUE;
                gl.Disable(ffi::SCISSOR_TEST);
                gl.ReadBuffer(ffi::COLOR_ATTACHMENT0);
                gl.BlitFramebuffer(0,h,w,0,x,y,x+w,y+h,
                    ffi::COLOR_BUFFER_BIT,ffi::NEAREST);
                gl.Finish();
                let error=gl.GetError();
                if scissor {gl.Enable(ffi::SCISSOR_TEST);}
                // Subsequent pixel verification must read the real output,
                // not the source. Restore the output as both GL targets.
                gl.BindFramebuffer(ffi::FRAMEBUFFER,draw as u32);
                if error!=ffi::NO_ERROR {
                    return Err(format!("opaque direct scanout blit error {error:#x}"));
                }
            }
            Ok(())
        })??;
    }
    Ok(())
}

fn verify_direct_client_gpu_pixels(
    renderer:&mut GlesRenderer,
    bound:&smithay::backend::renderer::gles::GlesTarget<'_>,
    index:u64,
)->Result<(),Box<dyn Error>> {
    fn sample(renderer:&mut GlesRenderer,
        _bound:&smithay::backend::renderer::gles::GlesTarget<'_>,
        x:i32,y:i32)->Result<[u8;3],Box<dyn Error>> {
        sample_direct_gpu_pixel(renderer,x,y)
    }
    fn close(actual:[u8;3],expected:[u8;3],tolerance:u8)->bool {
        actual.into_iter().zip(expected).all(|(a,b)|a.abs_diff(b)<=tolerance)
    }
    let center=sample(renderer,bound,340,232)?;
    let expected=if index==0 {[84,46,186]} else {[31,163,69]};
    if !close(center,expected,20) {
        return Err(format!("direct client GBM center mismatch: {center:?} expected {expected:?}").into());
    }
    if index==0 {
        let opaque=sample(renderer,bound,200,160)?;
        let alpha=sample(renderer,bound,200,303)?;
        if !close(opaque,expected,20) || !close(alpha,[56,39,122],13) {
            return Err(format!("direct GBM alpha/orientation mismatch: {opaque:?} {alpha:?}").into());
        }
    } else {
        let top=sample(renderer,bound,200,160)?;
        let bottom=sample(renderer,bound,200,303)?;
        if !close(top,expected,20) || !close(bottom,[201,61,20],5) {
            return Err(format!("opaque GPU blit orientation mismatch: {top:?} {bottom:?}").into());
        }
    }
    let background=sample(renderer,bound,5,5)?;
    let border=sample(renderer,bound,157,120)?;
    if !close(background,[27,33,58],3) || !close(border,[65,171,216],3) {
        return Err(format!("direct GBM desktop geometry mismatch: {background:?} {border:?}").into());
    }
    Ok(())
}

fn verify_retained_gpu_scene(
    renderer:&mut GlesRenderer,
    bound:&smithay::backend::renderer::gles::GlesTarget<'_>,
    index:u64,removed_slot:Option<u64>,moved_slot:Option<(u64,i32,i32)>,
    visibility_slot:Option<(u64,bool)>,raised_slot:Option<u64>,layout:&crate::retained_gpu_layout::RetainedGpuLayout,
)->Result<(),Box<dyn Error>> {
    let _=bound;
    use crate::window_placement::{retained_gpu_geometry,retained_gpu_probe_size,
        retained_gpu_probe_rgb,RETAINED_GPU_PROBE_SLOTS};
    let mut expected_by_slot=std::collections::BTreeMap::new();
    let mut previous_size=None;
    for (frame,&slot) in RETAINED_GPU_PROBE_SLOTS.iter().take(index as usize+1).enumerate() {
        let previous=expected_by_slot.insert(slot,frame as u64);
        if frame as u64==index {previous_size=previous.and_then(retained_gpu_probe_size);}
    }
    let sample=|renderer:&mut GlesRenderer,x:i32,y:i32,expected:[u8;3]|->Result<(),Box<dyn Error>> {
        let rgba=sample_direct_gpu_pixel(renderer,x,y)?;
        if rgba.len()<3 || !rgba[..3].iter().zip(expected).all(|(actual,want)|
            actual.abs_diff(want)<=4) {
            return Err(format!("retained GPU scene frame {index} pixel ({x},{y}) mismatch: {rgba:?} expected {expected:?}").into());
        }
        Ok(())
    };
    if index>=12 {
        if index==12 && removed_slot!=Some(2) {return Err("expected actual destroyed GPU surface 2".into());}
        let prior=expected_by_slot.remove(&2).ok_or("missing closed GPU window")?;
        let (w,h)=retained_gpu_probe_size(prior).ok_or("missing closed GPU extent")?;
        let (x,y,w,h)=retained_gpu_geometry(2,w,h).ok_or("missing closed GPU geometry")?;
        if index==12 {
            for (px,py) in [(x+w/2,y+h/2),(x+w-3,y+h-3),(x+w+2,y+h/2),(x-2,y+h/2)] {
                sample(renderer,px,py,[27,33,58])?;
            }
        }
        if index==12 {println!("MELANIA_NATIVE_RETAINED_GPU_CLOSE_PIXELS_VERIFIED=2");}
    } else if removed_slot.is_some() {
        return Err("unexpected GPU removal during original 12-frame acceptance".into());
    }
    let live_drag=matches!(std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref(),Ok("LIVE_QEMU_VM"|"VISIBILITY_QEMU_VM"|"STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM"));
    if (13..=14).contains(&index) {
        let (slot,x,y)=moved_slot.ok_or("missing real GPU drag")?;
        let (expected_x,expected_y)=if live_drag && index==13 {(410,155)} else {(650,190)};
        if slot!=1 || (x-expected_x).abs()>3 || (y-expected_y).abs()>3 || removed_slot.is_some() {
            return Err("unexpected real GPU drag destination".into());
        }
        // Old A content and decoration must disappear, not just move a cursor.
        for (px,py) in [(200,150),(360,240),(158,200)] {
            sample(renderer,px,py,[27,33,58])?;
        }
        // The second position must clear the intermediate footprint too.
        if live_drag && index==14 {sample(renderer,460,200,[27,33,58])?;}
    } else if index!=17 && moved_slot.is_some() {return Err("unexpected GPU motion".into());}
    if (15..=16).contains(&index) {
        let visible=index==16;
        if visibility_slot!=Some((1,visible)) || layout.is_visible(1)!=Some(visible) || removed_slot.is_some() {
            return Err("unexpected GPU visibility operation".into());
        }
        let rect=layout.geometry(1).ok_or("hidden GPU role lost geometry")?;
        if (rect.x-650).abs()>3 || (rect.y-190).abs()>3 || (rect.width,rect.height)!=(416,250) {
            return Err("visibility operation changed window geometry".into());
        }
        if !visible {
            for (px,py) in [(rect.x+rect.width/2,rect.y+rect.height/2),(rect.x+rect.width-3,rect.y+rect.height-3),(rect.x-2,rect.y+rect.height/2),(rect.x+rect.width+2,rect.y+rect.height/2)] {
                sample(renderer,px,py,[27,33,58])?;
            }
            expected_by_slot.remove(&1);
        }
        for (px,py) in [(200,150),(360,240),(158,200),(460,200)] {sample(renderer,px,py,[27,33,58])?;}
    } else if visibility_slot.is_some() {return Err("unexpected visibility operation".into());}
    let live_resize=std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_RESIZE_QEMU_VM");
    if (index==19 && (live_resize || std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("RESIZE_QEMU_VM"))) ||
        (index==20 && live_resize) {
        let intermediate=live_resize && index==19;
        let (expected_w,expected_h)=if intermediate {(446,268)} else {(466,280)};
        let expected_color=if intermediate {[51,153,204]} else {[204,102,51]};
        let rect=layout.geometry(1).ok_or("missing resized GPU role")?;
        if removed_slot.is_some() || moved_slot.is_some() || visibility_slot.is_some() || raised_slot.is_some() ||
            (rect.x-650).abs()>6 || (rect.y-350).abs()>6 ||
            (rect.width-expected_w).abs()>3 || (rect.height-expected_h).abs()>3 ||
            layout.hit_test(1090.0,400.0)!=Some(1) {
            return Err("GPU resize geometry or operation mismatch".into());
        }
        sample(renderer,700,400,expected_color)?;
        sample(renderer,1090,400,expected_color)?;
        if intermediate {
            sample(renderer,1105,400,[27,33,58])?;
        } else {
            sample(renderer,1105,400,expected_color)?;
        }
        sample(renderer,800,650,retained_gpu_probe_rgb(11).ok_or("missing D color")?)?;
        sample(renderer,300,500,retained_gpu_probe_rgb(9).ok_or("missing C color")?)?;
        sample(renderer,1150,400,[27,33,58])?;
        sample(renderer,rect.x+rect.width+2,400,[65,171,216])?;
        if index==19 {println!("MELANIA_NATIVE_GPU_XDG_RESIZE_PIXELS_VERIFIED=20");}
        else {println!("MELANIA_NATIVE_GPU_XDG_RESIZE_PIXELS_VERIFIED=21");}
        return Ok(());
    }
    if index>=17 {
        if removed_slot.is_some() || visibility_slot.is_some() ||
            layout.is_visible(1)!=Some(true) || layout.is_visible(4)!=Some(true) {
            return Err("stale or hidden overlapping GPU surface".into());
        }
        let rect=layout.geometry(1).ok_or("missing overlapping GPU surface")?;
        if (rect.x-650).abs()>6 || (rect.y-350).abs()>6 || (rect.width,rect.height)!=(416,250) {
            return Err("unexpected overlap geometry".into());
        }
        let raised=index==18;
        if (!raised && (moved_slot!=Some((1,rect.x,rect.y)) || raised_slot.is_some())) ||
            (raised && (raised_slot!=Some(1) || moved_slot.is_some())) {
            return Err("unexpected overlap/raise ticket".into());
        }
        let front=if raised {1} else {4};
        if layout.hit_test(800.0,550.0)!=Some(front) {
            return Err("overlap hit-test and stacking disagree".into());
        }
        let a=retained_gpu_probe_rgb(8).ok_or("missing A color")?;
        let c=retained_gpu_probe_rgb(9).ok_or("missing C color")?;
        let d=retained_gpu_probe_rgb(11).ok_or("missing D color")?;
        // Independently sample the exposed portions of BOTH overlapping
        // windows, the other survivor, and the contested actual GPU pixels.
        sample(renderer,700,400,a)?;
        sample(renderer,800,650,d)?;
        sample(renderer,300,500,c)?;
        sample(renderer,700,220,[27,33,58])?;
        sample(renderer,rect.x+rect.width+2,400,[65,171,216])?;
        sample(renderer,992,650,[65,171,216])?;
        sample(renderer,800,550,if raised {a} else {d})?;
        println!("MELANIA_NATIVE_RETAINED_GPU_STACK_PIXELS_VERIFIED={} front={front}",index+1);
        return Ok(());
    } else if raised_slot.is_some() {return Err("unexpected early GPU raise".into());}
    for (slot,frame) in expected_by_slot {
        let (w,h)=retained_gpu_probe_size(frame).ok_or("missing probe size")?;
        let expected=retained_gpu_probe_rgb(frame).ok_or("missing probe color")?;
        let (mut x,mut y,w,h)=retained_gpu_geometry(slot,w,h).ok_or("missing GPU probe geometry")?;
        if let Some((moved,px,py))=moved_slot {if moved==slot {x=px;y=py;}}
        if index>=15 && slot==1 {
            let rect=layout.geometry(slot).ok_or("restored GPU role lost geometry")?;
            x=rect.x;y=rect.y;
        }
        // Center AND far corner prove the actual retained extent.
        sample(renderer,x+w/2,y+h/2,expected)?;
        sample(renderer,x+w-3,y+h-3,expected)?;
        sample(renderer,x+w+2,y+h/2,[65,171,216])?;
        if frame==index {
            if let Some((old_w,old_h))=previous_size {
                if old_w>w+12 {
                    sample(renderer,x+old_w-2,y+h.min(old_h)/2,[27,33,58])?;
                    println!("MELANIA_NATIVE_RETAINED_GPU_SHRINK_CLEARED={}",index+1);
                } else if old_h>h+12 {
                    sample(renderer,x+w.min(old_w)/2,y+old_h-2,[27,33,58])?;
                    println!("MELANIA_NATIVE_RETAINED_GPU_SHRINK_CLEARED={}",index+1);
                }
                println!("MELANIA_NATIVE_RETAINED_GPU_RESIZE_VERIFIED={} {}x{}",index+1,w,h);
            }
        }
    }
    if (13..=14).contains(&index) {
        println!("MELANIA_NATIVE_RETAINED_GPU_MOVE_PIXELS_VERIFIED=1");
        println!("MELANIA_NATIVE_RETAINED_GPU_MOVE_FRAME_PIXELS_VERIFIED={}",index+1);
    }
    if index>=15 {
        println!("MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_PIXELS_VERIFIED={} visible={}",index+1,index==16);
    }
    Ok(())
}

// GPU-owned immutable window snapshot. The client BO may be released
// after KMS ACK, but its pixels must remain available for later frames
// of other windows. Never map or download this retained texture.
fn retain_direct_window(
    renderer:&mut GlesRenderer,
    source:&mut smithay::backend::renderer::gles::GlesTexture,
    opaque:bool,
)->Result<smithay::backend::renderer::gles::GlesTexture,Box<dyn Error>> {
    use smithay::backend::renderer::{Offscreen,Texture};
    use smithay::backend::renderer::gles::GlesTexture;
    let (w,h)=(source.width() as i32,source.height() as i32);
    crate::window_placement::retained_gpu_geometry(1,w,h)
        .ok_or("retained GPU texture exceeds output geometry")?;
    let mut image:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,(w,h).into())?;
    {
        let mut target=renderer.bind(&mut image)?;
        let mut frame=renderer.render(&mut target,(w,h).into(),Transform::Normal)?;
        let rect=Rectangle::from_size((w,h).into());
        let src=Rectangle::from_size((f64::from(w),f64::from(h)).into());
        // Preserve premultiplied source alpha in GPU-owned storage.
        // Blend against the actual destination only when drawing the scene.
        frame.clear(Color32F::new(0.0,0.0,0.0,0.0),&[rect])?;
        let opaque_regions=if opaque {std::slice::from_ref(&rect)} else {&[]};
        if !opaque {
            frame.render_texture_from_to(source,src,rect,&[rect],opaque_regions,
                Transform::Flipped180,1.0,None,&[])?;
        }
        frame.finish()?.wait()?;
        if opaque {
            // XRGB has already had its alpha normalized. No opaque
            // texture shader in this snapshot stage, where llvmpipe crashed.
            blit_opaque_direct_window(renderer,source,(0,0))?;
            println!("MELANIA_NATIVE_RETAINED_GPU_OPAQUE_SNAPSHOT_BLIT=true");
        }
    }
    Ok(image)
}

fn qemu_gpu_scene_stream(
    mut stream:UnixStream, card_fd:OwnedFd,
    direct:Option<std::sync::mpsc::Receiver<crate::continuous_kms_stream::DirectGpuFrame>>,
    recovery:Option<crate::retained_gpu_layout::SharedShmRecovery>,
    expect_shm_replay:bool,
    mode_receipts:Option<crate::native_mode_preview::QemuModeReceiptSender>,
    sleep_restore:Option<QemuSleepRestoreProof>,
)->Result<(),Box<dyn Error>> {
    let direct_mode=direct.is_some();
    let multi_gpu=std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW")
        .as_deref()==Ok("YES_QEMU_VM");
    if multi_gpu && !direct_mode {return Err("retained GPU mode requires direct channel".into());}
    let total=if multi_gpu {13u64} else if direct_mode {12u64} else {24u64};
    let live_resize=multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_RESIZE_QEMU_VM");
    let resize_gpu=live_resize || (multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("RESIZE_QEMU_VM"));
    let stack_gpu=resize_gpu || (multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("STACK_QEMU_VM"));
    let visibility_gpu=stack_gpu || (multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("VISIBILITY_QEMU_VM"));
    let live_drag=visibility_gpu || (multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_QEMU_VM"));
    let move_gpu=live_drag || (multi_gpu && std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("YES_QEMU_VM"));
    let total=if live_resize {21} else if resize_gpu {20} else if stack_gpu {19} else if visibility_gpu {17} else if live_drag {15} else if move_gpu {14} else {total};
    // Explicit isolated acceptance mode, independent from the historical
    // finite source-lifetime diagnostic. Never enable for single texture
    // scanout, where the client import itself is used in later frames.
    let rolling_retire=std::env::var("MELANIA_NATIVE_GPU_ROLLING_RETIRE").as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_NATIVE_GPU_ROLLING_RETIRE").is_some() &&
        (!rolling_retire || !multi_gpu || !direct_mode) {
        return Err("rolling GPU import retirement requires retained direct scene".into());
    }
    let persistent=std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let gbm_shm_vt=std::env::var("MELANIA_NATIVE_PREPARED_VT").as_deref()
        ==Ok("GBM_SHM_IDLE_LOSS_DISPOSABLE_QEMU");
    if gbm_shm_vt && (!persistent || direct_mode ||
       std::env::var_os("MELANIA_QEMU_GPU_AERO_BLUR").is_some()) {
        return Err("GBM VT replay only supports the copied SHM scene stream".into());
    }
    let direct_shm_only=crate::native_frame_budget::direct_shm_only_qemu_mode()?;
    let (boot_w,boot_h)=crate::native_frame_budget::qemu_gpu_boot_size(direct_shm_only)?;
    let retained_roundtrip=std::env::var("MELANIA_NATIVE_VM_RETAINED_MODE_ROUNDTRIP")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if std::env::var_os("MELANIA_NATIVE_VM_RETAINED_MODE_ROUNDTRIP").is_some() &&
        (!retained_roundtrip || !persistent || !direct_shm_only || (boot_w,boot_h)!=(1280,800) ||
         expect_shm_replay ||
         std::env::var("MELANIA_NATIVE_READY_WAKE_QEMU").as_deref()!=Ok("YES_DISPOSABLE_QEMU")) {
        return Err("retained roundtrip requires the standard isolated direct SHM guest".into());
    }
    if retained_roundtrip!=mode_receipts.is_some() {
        return Err("retained roundtrip requires a dedicated current-session receipt channel".into());
    }
    let (output_w,output_h)=(usize::from(boot_w),usize::from(boot_h));
    if expect_shm_replay && (!direct_shm_only ||
       std::env::var("MELANIA_NATIVE_PREPARED_VT").as_deref()!=Ok("DIRECT_SHM_IDLE_LOSS_DISPOSABLE_QEMU")) {
        return Err("retained SHM replay requires the isolated fresh VT presenter".into());
    }
    if direct_shm_only && !direct_mode {
        return Err("retained SHM-only GPU mode needs its own typed channel".into());
    }
    let persistent_direct=direct_shm_only || crate::native_frame_budget::persistent_direct_gpu_mode_matches(
        std::env::var("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").ok().as_deref(),
        std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_QEMU_FRAME_TARGET").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_GPU_ROLLING_RETIRE").ok().as_deref(),
    );
    if (direct_mode && persistent && !persistent_direct) ||
       (std::env::var_os("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").is_some() &&
        (!persistent_direct || !direct_mode)) {
        return Err("direct client GPU proof cannot enter persistent mode without retained lifetime opt-in".into());
    }
    let mixed_shm=std::env::var("MELANIA_NATIVE_RETAINED_SHM_GPU").as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_NATIVE_RETAINED_SHM_GPU").is_some() &&
       (!mixed_shm || !persistent_direct || !direct_mode || !multi_gpu) {
        return Err("retained SHM GPU upload requires persistent retained direct scene".into());
    }
    // Deliberate context recreation, not a VT takeover or device reset.
    // Only the all-SHM retained scene can be restored without client commits.
    let rebuild_shm_context=std::env::var("MELANIA_NATIVE_VM_REBUILD_SHM_CONTEXT")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if std::env::var_os("MELANIA_NATIVE_VM_REBUILD_SHM_CONTEXT").is_some() &&
        (!rebuild_shm_context || !mixed_shm || !persistent_direct ||
         std::env::var("MELANIA_QEMU_GPU_AERO_BLUR").as_deref()==Ok("1")) {
        return Err("SHM context rebuild requires persistent mixed GPU mode without blur".into());
    }
    let retain_dma_recovery=std::env::var("MELANIA_NATIVE_VM_RETAIN_DMA_RECOVERY")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if std::env::var_os("MELANIA_NATIVE_VM_RETAIN_DMA_RECOVERY").is_some() &&
        (!retain_dma_recovery || !mixed_shm || !persistent_direct || !rolling_retire ||
         rebuild_shm_context) {
        return Err("DMA recovery backing requires persistent mixed GPU mode with rolling imports".into());
    }
    let rebuild_mixed_context=std::env::var("MELANIA_NATIVE_VM_REBUILD_MIXED_CONTEXT")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if std::env::var_os("MELANIA_NATIVE_VM_REBUILD_MIXED_CONTEXT").is_some() &&
        (!rebuild_mixed_context || !retain_dma_recovery || rebuild_shm_context ||
         std::env::var("MELANIA_QEMU_GPU_AERO_BLUR").as_deref()==Ok("1")) {
        return Err("mixed context rebuild requires retained GPU recovery without blur".into());
    }
    if persistent &&
       std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").as_deref()
           !=Ok("YES_DISPOSABLE_QEMU") {
        return Err("persistent GPU Wayland must be owned by persistent QEMU libseat session".into());
    }
    // Idle is not a GPU failure. Only explicit socket shutdown after
    // SIGTERM/SIGINT ends the persistent renderer. Preserve the finite
    // test's 12-second stalled-transport timeout.
    stream.set_read_timeout(if persistent {
        None
    } else {
        Some(Duration::from_secs(12))
    })?;
    stream.set_write_timeout(Some(Duration::from_secs(7)))?;
    if persistent {crate::native_drm_master::verify_drm_master(card_fd.as_fd())?;}
    let card=DrmDeviceFd::new(DeviceFd::from(card_fd));
    if persistent {crate::native_drm_master::verify_drm_master(card.as_fd())?;}
    if let Some(proof)=&sleep_restore {
        if !persistent || !direct_shm_only {
            return Err("system sleep route proof needs a persistent direct SHM presenter".into());
        }
        let current=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        if current!=proof.original {
            return Err("system sleep route changed before the presenter started".into());
        }
    }
    let topology=crate::native_output_topology::inspect_stable_active_outputs(&card)?;
    let route=topology.single_active()?;
    let crtc=route.crtc;
    let connector=route.connector;
    let original_encoder=card.get_connector(connector,false)?
        .current_encoder().ok_or("Native GBM output missing its original connector encoder")?;
    // The stable DRM snapshot identified THIS encoder, not merely its
    // destination CRTC. A VT/hotplug takeover can swap the encoder while
    // keeping the same CRTC and framebuffer: do not adopt that new route.
    // Both the 24-frame and persistent GPU Wayland paths must check before
    // creating or reusing any GBM scanout buffers.
    if original_encoder!=route.original_encoder {
        return Err("GBM KMS original encoder changed since stable topology".into());
    }
    if card.get_encoder(original_encoder)?.crtc()!=Some(crtc) {
        return Err("Native GBM encoder route changed after topology acquisition".into());
    }
    let original=card.get_crtc(crtc)?;
    let mode=original.mode().ok_or("Wayland GPU CRTC has no active mode")?;
    if mode.size()!=(boot_w,boot_h) ||
       original.framebuffer()!=Some(route.original_fb) {
        return Err("Wayland GPU CRTC baseline framebuffer/mode changed".into());
    }
    let exact=crate::outputs::exact_mode_key(&mode).ok_or("Wayland GPU CRTC has invalid exact timing")?;
    println!("MELANIA_NATIVE_GPU_WAYLAND_EXACT_MODE connector={} size={}x{} refresh_millihz={}",
        u32::from(connector),exact.width,exact.height,exact.refresh_millihz);
    crate::renderer::validate_gbm_output_dimensions(output_w as u32,output_h as u32,2)?;

    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT,
    ));
    let mut a=allocator.create_buffer(output_w as u32,output_h as u32,
        Fourcc::Argb8888,&[Modifier::Linear])?;
    let mut b=allocator.create_buffer(output_w as u32,output_h as u32,
        Fourcc::Argb8888,&[Modifier::Linear])?;
    let fb_a=framebuffer_from_dmabuf(&card,&gbm,&a,true,true)?;
    let fb_b=framebuffer_from_dmabuf(&card,&gbm,&b,true,true)?;
    let handles=[*fb_a.as_ref(),*fb_b.as_ref()];
    if direct_shm_only && std::env::var("MELANIA_NATIVE_READY_WAKE_QEMU").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU") {
        // The isolated focused VM exercises the same atomic ioctl as the
        // multi-CRTC path, but explicitly reports just one real output.
        let tested=crate::native_atomic_output_test::test_active_targets(&card,
            &[crate::native_atomic_output_test::ActiveTarget{route,owned_framebuffer:handles[0]}],||Ok(()))?;
        println!("MELANIA_NATIVE_ATOMIC_TARGETS_TEST_ONLY_PASS outputs={tested}");
        // Run a distinct advertised mode on a temporary mode-sized BO.
        // After TEST_ONLY the actual session still starts on its old mode.
        let info=card.get_connector(connector,false)?;
        let proposed=info.modes().iter().filter_map(|mode|{
            let key=crate::outputs::exact_mode_key(mode)?;
            (crate::kms_test::acceptable_test_mode(key.width,key.height) &&
                (key.width,key.height)!=(output_w as u16,output_h as u16)).then_some((*mode,key))
        }).min_by_key(|(_,key)|(key.width.abs_diff(1024),key.height.abs_diff(768),key.refresh_millihz))
            .ok_or("focused atomic mode test needs a different advertised resolution")?;
        let (mode,key)=proposed;
        let trial=allocator.create_buffer(u32::from(key.width),u32::from(key.height),
            Fourcc::Argb8888,&[Modifier::Linear])?;
        let trial_fb=framebuffer_from_dmabuf(&card,&gbm,&trial,true,true)?;
        let tested=crate::native_atomic_output_test::test_proposed_modes(&card,
            &[crate::native_atomic_output_test::ActiveTarget{route,owned_framebuffer:*trial_fb.as_ref()}],
            &[(connector,mode)],||Ok(()))?;
        println!("MELANIA_NATIVE_ATOMIC_CANDIDATE_TEST_ONLY_PASS outputs={tested} before={}x{} trial={}x{} refresh_millihz={}",
            output_w,output_h,key.width,key.height,key.refresh_millihz);
    }
    let mut recovery_allocator=retain_dma_recovery.then(||
        DmabufAllocator(GbmAllocator::new(gbm.clone(),GbmBufferFlags::RENDERING)));
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=if direct_mode {
        // The disposable VirtIO EGL path crashed during frame 2, while
        // single-frame pixel/CRTC verification passed. Isolate driver fence
        // export and delayed EGL image destruction from the experiment.
        // Smithay's finish falls back to actual glFinish without ExportFence;
        // this is still GPU rendering, never a synthetic completion.
        use smithay::backend::renderer::gles::Capability;
        let mut caps=unsafe {GlesRenderer::supported_capabilities(&context)}?;
        caps.retain(|cap| *cap!=Capability::ExportFence);
        let renderer=unsafe {GlesRenderer::with_capabilities(context,caps)}?;
        println!("MELANIA_NATIVE_DIRECT_GPU_FINISH_MODE=GL_FINISH");
        renderer
    } else {unsafe {GlesRenderer::new(context)}?};
    // The XRGB8888 wl_shm scene has no meaningful alpha channel.
    // Never interpret padding bytes as transparency on the target.
    if !renderer.mem_formats().any(|fmt|fmt==Fourcc::Xrgb8888) {
        return Err("QEMU GLES cannot import the compositor's XRGB8888 image".into());
    }
    let mut flip_ledger=crate::native_flip_ledger::NativeFlipLedger::default();
    let mut event_router=crate::native_drm_flip::DrmFlipEventRouter::default();
    event_router.bind_active_crtcs(&[crtc])?;
    let mut rollback=Restore {
        card:&card,original,connector,original_encoder,submitted:false,restored:false,ownership_lost:false,persistent_master_fence:persistent,owned_fbs:handles,
    };
    println!("MELANIA_NATIVE_GPU_WAYLAND_KMS_READY=true");
    println!("MELANIA_NATIVE_GPU_WAYLAND_DRM_TOPOLOGY_OUTPUTS={}",
             topology.active.len());
    let mut frames_seen=0u64;
    // The finite direct proof owns at most twelve source allocations.
    // Keep imported image/FD handles alive across the next EGL draw instead
    // of allowing the client's destroy request to retire the driver's EGL
    // resources during the following frame. Never sample a released source.
    // Drop after kernel restoration; not a policy for unbounded sessions.
    let mut normalized_gpu_sources=Vec::<smithay::backend::renderer::gles::GlesTexture>::new();
    let mut direct_import_lifetime=Vec::<(
        smithay::backend::allocator::dmabuf::Dmabuf,
        smithay::backend::renderer::gles::GlesTexture,
    )>::new();
    let mut rolling_imports=crate::continuous_kms_stream::GpuImportRetirement::<(
        smithay::backend::allocator::dmabuf::Dmabuf,
        smithay::backend::renderer::gles::GlesTexture,
        Option<smithay::backend::renderer::gles::GlesTexture>,
    )>::default();
    // Keeping only the retired backing did not prevent fifth-import
    // EGLImage failure in the separate Smithay importer. Hold the full
    // retired source across one additional verified draw/DRM receipt.
    // At most three source bundles, including normalized textures.
    let mut rolling_deferred:Option<(
        smithay::backend::allocator::dmabuf::Dmabuf,
        smithay::backend::renderer::gles::GlesTexture,
        Option<smithay::backend::renderer::gles::GlesTexture>,
    )>=None;
    let mut rolling_backing_peak=0usize;
    let mut rolling_retired=0usize;
    let mut rolling_peak=0usize;
    let mut rolling_staged=0usize;
    let attempt=(||->Result<(),Box<dyn Error>> {
        let mut prior_identity:Option<crate::native_frame_order::FrameIdentity>=None;
        // A retained direct-only stream carries typed texture updates,
        // never full-output CPU payloads. Keep the two reused allocations
        // only for protocols that may still deliver a CPU scene.
        let direct_only=direct_mode && multi_gpu;
        let cpu_frame_len=if direct_only {0} else {output_w*output_h*4};
        let mut pixels=vec![0u8;cpu_frame_len];
        let mut prior_pixels=vec![0u8;cpu_frame_len];
        println!("MELANIA_NATIVE_GPU_TRANSPORT_CPU_SCRATCH_BYTES={}",
            pixels.capacity()+prior_pixels.capacity());
        let mut have_prior_pixels=false;
        let mut confirmed_front=route.original_fb;
        let mut mode_restore_needs_followup=false;
        // At most the registry's bounded number of independently retained
        // texture allocations. IDs do not shift when another surface commits.
        let mut retained=std::collections::BTreeMap::<u64,smithay::backend::renderer::gles::GlesTexture>::new();
        let mut retained_layout=crate::retained_gpu_layout::RetainedGpuLayout::with_viewport(
            crate::retained_gpu_layout::GpuViewport::new(i32::from(mode.size().0),i32::from(mode.size().1))?);
        // Keep recoverable SHM sources only in the explicit mixed scene
        // experiment. Do not retain old pixels for DMA-BUF-only windows.
        let confirmed_shm=mixed_shm.then(||recovery.unwrap_or_default());
        // These independent GBM allocations survive client buffer release.
        // They are valid only on the current GPU acquisition, not across
        // device loss. The bounded budget includes the next staged image.
        let mut confirmed_dma=std::collections::BTreeMap::<u64,(
            smithay::backend::allocator::dmabuf::Dmabuf,usize)>::new();
        const DMA_RECOVERY_BUDGET:usize=64*1024*1024;
        match confirmed_shm.as_ref() {
            Some(cache)=>{
                let cache=cache.lock().map_err(|_|"SHM recovery backing poisoned")?;
                let count=cache.scene().windows().len();
                if expect_shm_replay {
                    if count!=2 || !cache.unbacked().is_empty() {
                        return Err("fresh VT presenter requires two fully confirmed SHM windows".into());
                    }
                } else if count!=0 || !cache.unbacked().is_empty() {
                    return Err("nonempty session backing requires explicit verified scene replay".into());
                }
            },
            None if expect_shm_replay=>return Err("fresh VT presenter lacks session SHM backing".into()),
            None=>{},
        }
        // QEMU-only opt-in. Track damage separately for both retained BOs:
        // the next back buffer may be two scene updates behind the front.
        let partial_gpu=multi_gpu && std::env::var("MELANIA_QEMU_GPU_PARTIAL_DAMAGE")
            .as_deref()==Ok("1");
        // Keep deterministic legacy fixture colors unchanged. This glass
        // tint is real premultiplied GPU blending, not backdrop blur.
        let aero_gpu=persistent_direct && multi_gpu &&
            std::env::var("MELANIA_QEMU_GPU_AERO").as_deref()==Ok("1");
        // Blur depends on neighbouring background pixels. Conservatively
        // rebuild the entire back buffer until blur-aware damage exists.
        let aero_blur=aero_gpu &&
            std::env::var("MELANIA_QEMU_GPU_AERO_BLUR").as_deref()==Ok("1");
        let mut blur_targets=if aero_blur {
            use smithay::backend::renderer::Offscreen;
            use smithay::backend::renderer::gles::GlesTexture;
            let small:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,
                ((output_w/4) as i32,(output_h/4) as i32).into())?;
            let full:GlesTexture=renderer.create_buffer(Fourcc::Abgr8888,
                (output_w as i32,output_h as i32).into())?;
            Some((small,full))
        } else {None};
        let mut gpu_damage=[
            crate::damage_regions::DamageRegions::new(output_w as u32,output_h as u32)
                .map_err(|_|"invalid GPU damage dimensions")?,
            crate::damage_regions::DamageRegions::new(output_w as u32,output_h as u32)
                .map_err(|_|"invalid GPU damage dimensions")?,
        ];
        for damage in &mut gpu_damage { damage.invalidate_all(); }
        let mut shm_context_rebuilt_at:Option<u64>=None;
        let mut mixed_context_rebuilt_at:Option<u64>=None;
        loop {
            if !persistent && frames_seen>=total {break;}
            let index=frames_seen;
            // Never wrap the local presentation ordinal used by retirement.
            if index==u64::MAX {return Err("GPU presentation ordinal exhausted".into());}
            // The finite transport uses the same absolute budget for header,
            // payload and any accompanying DMA-BUF channel receipt.
            let finite_deadline=if persistent {None} else {
                Some(Instant::now().checked_add(Duration::from_secs(12))
                    .ok_or("finite GPU frame deadline overflow")?)
            };
            let mut header=[0u8;32];
            // The SAME real DRM ownership checker now protects the idle
            // socket, partial header and incomplete pixel buffer. A client
            // cannot hold a stolen GBM CRTC until the 30s scene deadline.
            let expected_read_fb=confirmed_front;
            let buffer_index=if index==0 {
                if handles.contains(&expected_read_fb) {
                    return Err("GPU boot front aliases its render pair".into());
                }
                0
            } else {
                crate::native_mode_preview::candidate_back_slot(&handles,&expected_read_fb)
                    .ok_or("GPU readback front is not in the active render pair")?
            };
            let mut verify_read_drm=||{
                let result=crate::native_drm_master::guard_drm_route(
                    persistent.then(||card.as_fd()),
                    || matches!(crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    &card,crtc,connector,original_encoder,expected_read_fb,
                    (output_w as u16,output_h as u16),
                mode,original.position()), Ok(true)),
                    "Persistent GBM output lost original DRM scanout during frame reception",
                );
                if result.is_err() {
                    event_router.revoke();
                    rollback.ownership_lost=true;
                }
                result
            };
            let pending_read=if persistent {
                let Some(read)=crate::native_persistent_frame_receive::
                    PersistentFrameRead::begin_with_idle_guard(
                        &mut stream,&mut header,
                        crate::native_persistent_frame_receive::MAX_PARTIAL_FRAME_TIME,
                        &mut verify_read_drm,
                    )? else {break;};
                Some(read)
            } else {
                crate::native_persistent_frame_receive::read_finite_exact_guarded(
                    &mut stream,&mut header,
                    finite_deadline.ok_or("finite GPU header deadline missing")?,
                    &mut verify_read_drm,
                )?;
                None
            };
            let direct_frame=direct_only || (direct_mode && index<2);
            let expected_marker=if direct_frame {b"MLG1"} else {b"MLF1"};
            if &header[..4]!=expected_marker {
                return Err("GPU Wayland frame header has wrong protocol version".into());
            }
            let epoch=u64::from_le_bytes(header[4..12].try_into()?);
            let sequence=u64::from_le_bytes(header[12..20].try_into()?);
            let generation=u64::from_le_bytes(header[20..28].try_into()?);
            let length=u32::from_le_bytes(header[28..32].try_into()?) as usize;
            if length!=(if direct_frame {0} else {cpu_frame_len}) || sequence==0 {
                return Err("GPU Wayland scene has invalid frame buffer dimensions".into());
            }
            let identity=crate::native_frame_order::FrameIdentity::new(
                epoch,sequence,generation);
            if !identity.accepted_after(prior_identity,persistent) {
                return Err("GPU Wayland compositor sent stale or reordered frame".into());
            }
            let mut removed_slot=None;
            let mut moved_slot=None;
            let mut visibility_slot=None;
            let mut raised_slot=None;
            let mut resize_target=None;
            let mut client_shm=None;
            let mut updated_slot=None;
            let mut old_rect=None;
            let mut shm_replay=None;
            let client_dmabuf=if direct_frame {
                let channel_deadline=Instant::now().checked_add(Duration::from_secs(2))
                    .ok_or("direct GPU channel deadline overflow")?;
                let deadline=finite_deadline.map_or(channel_deadline,|d|d.min(channel_deadline));
                let (planned,slot,buffer)=receive_gpu_update_guarded(
                    direct.as_ref().ok_or("direct GPU channel missing")?,
                    deadline,&mut verify_read_drm,
                )?;
                if planned.ticket.epoch!=epoch || planned.ticket.sequence!=sequence ||
                   planned.generation!=generation {
                    return Err("direct GPU buffer ticket mismatch".into());
                }
                use crate::continuous_kms_stream::DirectGpuUpdate;
                let is_replay=matches!(&buffer,DirectGpuUpdate::ReplayConfirmedShm(_));
                if is_replay!=(expect_shm_replay && index==0) ||
                   (is_replay && (slot!=0 || !retained.is_empty())) ||
                   (!is_replay && (crate::window_placement::retained_gpu_position(slot).is_none() ||
                    (!multi_gpu && slot!=1))) {
                    return Err("unexpected direct GPU role or replay outside the first fresh transaction".into());
                }
                if !is_replay {
                    updated_slot=Some(slot);
                    old_rect=retained_layout.geometry(slot);
                }
                match buffer {
                    DirectGpuUpdate::ReplayConfirmedShm(plan)=>{
                        shm_replay=Some(plan);
                        None
                    },
                    DirectGpuUpdate::Buffer(buffer) if !direct_shm_only=>Some((slot,buffer)),
                    DirectGpuUpdate::Shm(source) if mixed_shm=>{
                        client_shm=Some((slot,source));
                        None
                    },
                    DirectGpuUpdate::ShmResize{source,rect} if mixed_shm && persistent_direct=>{
                        if !retained.contains_key(&slot) || retained_layout.is_visible(slot)!=Some(true) {
                            return Err("GPU SHM resize references missing or hidden surface".into());
                        }
                        resize_target=Some(rect);
                        client_shm=Some((slot,source));
                        None
                    },
                    DirectGpuUpdate::Resize{buffer,rect} if !direct_shm_only &&
                        (persistent_direct || (resize_gpu && (index==19 || (live_resize && index==20))))=>{
                        if !retained.contains_key(&slot) || retained_layout.is_visible(slot)!=Some(true) {
                            return Err("GPU resize references missing or hidden surface".into());
                        }
                        resize_target=Some(rect);
                        Some((slot,buffer))
                    },
                    DirectGpuUpdate::Remove if multi_gpu=>{
                        if retained.remove(&slot).is_none() || !retained_layout.remove(slot) {
                            return Err("GPU removal references an absent surface".into());
                        }
                        removed_slot=Some(slot);
                        None
                    }
                    DirectGpuUpdate::Move{x,y} if move_gpu || persistent_direct=>{
                        if !retained.contains_key(&slot) || !retained_layout.move_to(slot,x,y)? {
                            return Err("GPU motion references missing or unchanged surface".into());
                        }
                        let rect=retained_layout.geometry(slot).ok_or("missing moved GPU geometry")?;
                        moved_slot=Some((slot,rect.x,rect.y));
                        None
                    }
                    DirectGpuUpdate::Visibility{visible} if visibility_gpu || persistent_direct=>{
                        if !retained.contains_key(&slot) || !retained_layout.set_visible(slot,visible)? {
                            return Err("GPU visibility references missing or unchanged surface".into());
                        }
                        visibility_slot=Some((slot,visible));
                        None
                    }
                    DirectGpuUpdate::Raise if stack_gpu || persistent_direct=>{
                        if !retained.contains_key(&slot) || !retained_layout.raise(slot)? {
                            return Err("GPU raise references missing, hidden or unchanged surface".into());
                        }
                        raised_slot=Some(slot);
                        None
                    }
                    _=>return Err("unsupported direct GPU scene operation".into()),
                }
            } else {
                if let Some(read)=pending_read {
                    read.read_payload_guarded(&mut stream,&mut pixels,&mut verify_read_drm)?;
                } else {
                    crate::native_persistent_frame_receive::read_finite_exact_guarded(
                        &mut stream,&mut pixels,
                        finite_deadline.ok_or("finite GPU pixel deadline missing")?,
                        &mut verify_read_drm,
                    )?;
                }
                None
            };
            // Catch a route change between the last byte and GPU import.
            verify_read_drm()?;
            if !direct_frame && have_prior_pixels && prior_pixels==pixels && !persistent {
                // Preserve the finite QEMU pixel-change acceptance. In a
                // persistent desktop, however, a real Wayland client may
                // commit the same image again (e.g. frame callback request,
                // unmodified canvas or expose). It must not kill the session.
                // This still submits a real KMS frame: the client receives
                // no ACK until the kernel pageflip/FB_ID route is verified.
                return Err("GPU Wayland finite probe did not change pixels".into());
            }

            // This is the native compositor's real, owned Wayland wl_shm
            // composite, not a test card or synthetic EGL clear color.
            // Import the genuine client DMA-BUF directly into the scanout
            // GPU context, revalidating its producer fence at sampling.
            // SHM-only frames retain the historical memory upload.
            if direct_frame {println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} import",index+1);}
            let replayed=shm_replay.is_some();
            if let Some(plan)=shm_replay {
                // Check the plan against this session's cache before any GPU
                // upload; the bridge keeps Wayland dispatch stopped until
                // the fresh kernel receipt, so no client commit can race it.
                {
                    let cache=confirmed_shm.as_ref().ok_or("missing replay backing")?
                        .lock().map_err(|_|"SHM recovery backing poisoned")?;
                    cache.validate_renderer_replay(&plan)?;
                }
                let (snapshot,layout)=plan.into_parts();
                let textures=rebuild_logical_scene_textures(&mut renderer,&snapshot)?;
                if textures.len()!=2 || layout.bottom_to_top().count()!=textures.len() {
                    return Err("isolated VT replay requires two independently retained SHM textures".into());
                }
                retained_layout=layout;
                retained=textures;
            }
            let mut texture=if let Some((slot,buffer))=client_dmabuf.as_ref() {
                use smithay::backend::allocator::Buffer;
                let size=buffer.size();
                let valid_size=if multi_gpu {
                    crate::window_placement::retained_gpu_geometry(*slot,size.w,size.h).is_some()
                } else {size.w==360 && size.h==224};
                if !valid_size ||
                   !matches!(buffer.format().code,Fourcc::Argb8888|Fourcc::Xrgb8888) ||
                   (!multi_gpu && buffer.format().code!=(if index==0 {Fourcc::Argb8888} else {Fourcc::Xrgb8888})) {
                    return Err("direct GPU client size/format mismatch".into());
                }
                Some(crate::native_client_dmabuf::import_client_dmabuf(&mut renderer,buffer)?)
            } else if replayed || client_shm.is_some() || removed_slot.is_some() || moved_slot.is_some() || visibility_slot.is_some() || raised_slot.is_some() {
                None
            } else {
                if direct_frame {return Err("GPU direct update has no retained scene source".into());}
                Some(renderer.import_memory(
                    &pixels,Fourcc::Xrgb8888,(output_w as i32,output_h as i32).into(),false,
                )?)
            };
            let mut opaque_snapshot=if direct_frame && client_dmabuf.as_ref().is_some_and(|(_,buffer)|{
                use smithay::backend::allocator::Buffer;
                buffer.format().code==Fourcc::Xrgb8888
            }) {
                println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} opaque_blit",index+1);
                let image=normalize_opaque_direct_source(&mut renderer,texture.as_mut().ok_or("missing opaque texture")?)?;
                println!("MELANIA_NATIVE_DIRECT_GPU_XRGB_NORMALIZED=true");
                Some(image)
            } else {None};
            if let Some((slot,source))=client_shm.as_ref() {
                // Upload once from the copied pool; the new GLES texture
                // itself owns the retained image, just like DMA-BUF snapshots.
                // No source mmap, DMA-BUF readback or full-output CPU upload.
                let (width,height)=source.dimensions();
                let image=upload_retained_shm_texture(&mut renderer,source)?;
                if let Some(rect)=resize_target {
                    retained_layout.commit_resize(*slot,rect,width,height)?;
                } else {
                    retained_layout.update_buffer(*slot,width,height)?;
                }
                retained.insert(*slot,image);
                println!("MELANIA_NATIVE_RETAINED_SHM_GPU_UPLOAD={} slot={slot}",index+1);
            } else if multi_gpu && !replayed && removed_slot.is_none() && moved_slot.is_none() && visibility_slot.is_none() && raised_slot.is_none() {
                use smithay::backend::allocator::Buffer;
                let (slot,buffer)=client_dmabuf.as_ref().ok_or("missing retained GPU source")?;
                let opaque=buffer.format().code==Fourcc::Xrgb8888;
                // Replace only this real surface's image, regardless of
                // commit order, source Fourcc or presentation sequence.
                let source=opaque_snapshot.as_mut().or(texture.as_mut()).ok_or("missing retained source texture")?;
                let image=retain_direct_window(&mut renderer,source,opaque)?;
                let size=buffer.size();
                if let Some(rect)=resize_target {
                    retained_layout.commit_resize(*slot,rect,size.w,size.h)?;
                } else {
                    retained_layout.update_buffer(*slot,size.w,size.h)?;
                }
                retained.insert(*slot,image);
            }
            // Copy a new DMA image before rendering the output. Never
            // replace the previous confirmed backing until the real flip.
            let mut staged_dma=None;
            if let (Some(allocator),Some((slot,_)))=
                (recovery_allocator.as_mut(),client_dmabuf.as_ref()) {
                let rect=retained_layout.geometry(*slot).ok_or("missing DMA recovery geometry")?;
                let bytes=(rect.width as usize).checked_mul(rect.height as usize)
                    .and_then(|n|n.checked_mul(4)).ok_or("DMA recovery size overflow")?;
                let used=confirmed_dma.values().try_fold(0usize,|sum,(_,n)|sum.checked_add(*n))
                    .ok_or("DMA recovery budget overflow")?;
                if used.checked_add(bytes).is_none_or(|n|n>DMA_RECOVERY_BUDGET) {
                    return Err("DMA recovery backing budget exceeded".into());
                }
                let mut backing=allocator.create_buffer(rect.width as u32,rect.height as u32,
                    Fourcc::Abgr8888,&[Modifier::Linear])?;
                copy_gpu_recovery_backing(&mut renderer,
                    retained.get(slot).ok_or("missing retained DMA texture")?,&mut backing)?;
                staged_dma=Some((*slot,backing,bytes));
            }
            if partial_gpu {
                let new_rect=updated_slot.and_then(|slot|retained_layout.geometry(slot));
                // Redraw both prior and current decorated extents, including
                // hide, remove, resize, raise and buffer replacement.
                invalidate_gpu_window_change(&mut gpu_damage,old_rect,new_rect);
            }
            let sampled_texture=opaque_snapshot.as_ref().or(texture.as_ref());
            if direct_frame {println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} bind",index+1);}
            let target=if buffer_index==0 {&mut a} else {&mut b};
            let mut bound=renderer.bind(target)?;
            if let Some((small,full))=blur_targets.as_mut() {
                render_aero_blurred_scene(&mut renderer,&mut bound,small,full,
                    &retained_layout,&retained,(output_w as i32,output_h as i32))?;
                println!("MELANIA_NATIVE_AERO_BACKDROP_BLUR_GPU={}",index+1);
            }
            let mut frame=renderer.render(&mut bound,
                (output_w as i32,output_h as i32).into(),Transform::Normal)?;
            let output_rect=Rectangle::from_size((output_w as i32,output_h as i32).into());
            if direct_frame {println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} draw",index+1);}
            if aero_blur {
                // The separate multi-pass renderer has already drawn the
                // entire scene and finished each pass. Do not clear it again.
            } else if multi_gpu {
                let bg=Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0);
                let damage=&gpu_damage[buffer_index];
                let dirty:Vec<_>=if !partial_gpu || damage.is_full() {
                    vec![output_rect]
                } else {
                    damage.regions().iter().map(|r|Rectangle::from_loc_and_size(
                        (r.x as i32,r.y as i32),(r.width as i32,r.height as i32)
                    )).collect()
                };
                if !dirty.is_empty() { frame.clear(bg,&dirty)?; }
                // Geometry and stacking belong to the compositor, not to
                // the latest client buffer. Draw back-to-front from the
                // same scene model that can later receive pointer moves.
                if retained_layout.bottom_to_top().count()!=retained.len() {
                    return Err("GPU texture and layout ownership diverged".into());
                }
                for (slot,rect) in retained_layout.bottom_to_top() {
                    use smithay::backend::renderer::Texture;
                    let image=retained.get(&slot).ok_or("missing retained GPU window texture")?;
                    let (x,y,w,h)=(rect.x,rect.y,rect.width,rect.height);
                    if (image.width() as i32,image.height() as i32)!=(w,h) {
                        return Err("retained GPU geometry/texture dimensions diverged".into());
                    }
                    if retained_layout.is_visible(slot)!=Some(true) {continue;}
                    let border=[
                        Rectangle::from_loc_and_size((x-6,y-6),(w+12,6)),
                        Rectangle::from_loc_and_size((x-6,y+h),(w+12,6)),
                        Rectangle::from_loc_and_size((x-6,y),(6,h)),
                        Rectangle::from_loc_and_size((x+w,y),(6,h)),
                    ];
                    let dest=Rectangle::from_loc_and_size((x,y),(w,h));
                    let src=Rectangle::from_size((f64::from(w),f64::from(h)).into());
                    if !partial_gpu && !aero_gpu {
                        // Preserve the exact established full-render path.
                        let local=Rectangle::from_size((w,h).into());
                        frame.clear(Color32F::new(65.0/255.0,171.0/255.0,216.0/255.0,1.0),&border)?;
                        frame.render_texture_from_to(image,src,dest,&[local],&[],
                            Transform::Normal,1.0,None,&[])?;
                        continue;
                    }
                    // Clip every draw to dirty output pixels. Smithay texture
                    // damage is destination-local, while clear uses output coords.
                    let mut border_damage=Vec::new();
                    for area in &dirty {
                        for edge in &border {
                            if let Some(clipped)=area.intersection(*edge) {
                                border_damage.push(clipped);
                            }
                        }
                    }
                    if aero_gpu {
                        // Render actual translucent glass over previously
                        // composed windows. All strips are disjoint, so
                        // corners cannot accidentally blend twice.
                        for (strip,color) in aero_glass_strips(rect) {
                            let dest=Rectangle::from_loc_and_size((strip.x,strip.y),
                                (strip.width,strip.height));
                            let clipped:Vec<_>=dirty.iter().filter_map(|area|
                                area.intersection(dest).map(|r|Rectangle::from_loc_and_size(
                                    (r.loc.x-strip.x,r.loc.y-strip.y),(r.size.w,r.size.h)
                                ))
                            ).collect();
                            if !clipped.is_empty() {
                                Frame::draw_solid(&mut frame,dest,&clipped,
                                    Color32F::new(color[0],color[1],color[2],color[3]))?;
                            }
                        }
                    } else if !border_damage.is_empty() {
                        frame.clear(Color32F::new(65.0/255.0,171.0/255.0,216.0/255.0,1.0),&border_damage)?;
                    }
                    let local_damage:Vec<_>=dirty.iter().filter_map(|area|
                        area.intersection(dest).map(|r|Rectangle::from_loc_and_size(
                            (r.loc.x-x,r.loc.y-y),(r.size.w,r.size.h)
                        ))
                    ).collect();
                    // Transparent pixels blend over freshly redrawn layers.
                    if !local_damage.is_empty() {
                        frame.render_texture_from_to(image,src,dest,&local_damage,&[],
                            Transform::Normal,1.0,None,&[])?;
                    }
                }
            } else if direct_frame {
                // Entire single-window output (background, decorations and
                // client pixels) is rendered into the actual GBM scanout BO.
                let border=Rectangle::from_loc_and_size((154,114),(372,236));
                let dest=Rectangle::from_loc_and_size((160,120),(360,224));
                let src=Rectangle::from_size((360.0,224.0).into());
                let bg=Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0);
                frame.clear(bg,&[output_rect])?;
                frame.clear(Color32F::new(65.0/255.0,171.0/255.0,216.0/255.0,1.0),&[border])?;
                frame.clear(bg,&[dest])?;
                // Damage and opaque regions are local to the destination.
                let local=Rectangle::from_size((360,224).into());
                let opaque=if index==1 {std::slice::from_ref(&local)} else {&[]};
                // Match the existing compositor orientation: its old
                // CPU staging path flipped the bottom-up GLES readback
                // before uploading the top-origin scene. Do that transform
                // in the GPU shader, rather than copying rows on the CPU.
                if index==0 {
                    frame.render_texture_from_to(sampled_texture.ok_or("missing direct sample texture")?,src,dest,&[local],opaque,
                        Transform::Flipped180,1.0,None,&[])?;
                }
                // Opaque XRGB is copied by framebuffer blit after clear;
                // do not run the llvmpipe texture shader that crashed.
            } else {
                let src=Rectangle::from_size((output_w as f64,output_h as f64).into());
                frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[output_rect])?;
                frame.render_texture_from_to(
                    texture.as_ref().ok_or("missing CPU upload texture")?,src,output_rect,&[output_rect],&[],
                    Transform::Normal,1.0,None,&[],
                )?;
            }
            if direct_frame {
                // Distinguish a driver flush crash from Smithay's deferred
                // deletion during finish. This does not replace completion.
                println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} driver_finish",index+1);
                frame.with_context(|gl|unsafe {gl.Finish()})?;
                println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} driver_finished",index+1);
                println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} finish",index+1);
            }
            let completion=frame.finish()?;

            if direct_frame {println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} wait",index+1);}
            completion.wait()?;
            if !multi_gpu {
                if let Some(image)=opaque_snapshot.as_mut() {
                    println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} output_blit",index+1);
                    blit_opaque_direct_window(&mut renderer,image,(160,120))?;
                    println!("MELANIA_NATIVE_DIRECT_GPU_XRGB_OUTPUT_BLIT=true");
                }
            }
            if direct_frame {println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} verify",index+1);}
            if multi_gpu && !persistent_direct {
                // All existing deterministic fixture pixel checks stay mandatory.
                verify_retained_gpu_scene(&mut renderer,&bound,index,removed_slot,moved_slot,visibility_slot,raised_slot,&retained_layout)?;
            } else if persistent_direct {
                // General client scenes have no expected fixture colors.
                // Validate the complete retained scene (including hidden
                // windows) and still require actual GPU completion + DRM ACK.
                if retained_layout.bottom_to_top().count()!=retained.len() ||
                   retained_layout.bottom_to_top().any(|(slot,rect)|{
                       use smithay::backend::renderer::Texture;
                       !retained.get(&slot).is_some_and(|texture|
                           (texture.width() as i32,texture.height() as i32)==(rect.width,rect.height))
                   }) {
                    return Err("persistent GPU retained scene geometry mismatch".into());
                }
            } else if direct_frame {
                verify_direct_client_gpu_pixels(&mut renderer,&bound,index)?;
            }
            let verify_shm_pair=direct_shm_only && (replayed || (!expect_shm_replay && index==1));
            if verify_shm_pair {
                // Both independent SHM textures must be present in the
                // actual bound GBM framebuffer, not just in a CPU image.
                let a=sample_direct_gpu_pixel(&mut renderer,340,232)?;
                let b=sample_direct_gpu_pixel(&mut renderer,830,302)?;
                if a!=[47,71,68] || b!=[64,102,111] {
                    return Err(format!("retained SHM target missing two windows: {a:?} {b:?}").into());
                }
            }
            let mut retained_pair_visible=false;
            if gbm_shm_vt {
                let left=(340,232);
                let right=(830,302);
                let offset=|(x,y):(i32,i32)|((y as usize)*output_w+x as usize)*4;
                let (l,r)=(offset(left),offset(right));
                if pixels[l..l+3]==[68,71,47] && pixels[r..r+3]==[111,102,64] {
                    // Verify the actual rendered GBM target, not merely the
                    // two source samples in the incoming copied scene.
                    let rgb_a=sample_direct_gpu_pixel(&mut renderer,left.0,left.1)?;
                    let rgb_b=sample_direct_gpu_pixel(&mut renderer,right.0,right.1)?;
                    if rgb_a!=[47,71,68] || rgb_b!=[64,102,111] {
                        return Err(format!("GBM two-window VT readback mismatch: {rgb_a:?} {rgb_b:?}").into());
                    }
                    retained_pair_visible=true;
                }
            }
            let verify_mode_restore_followup=std::mem::take(&mut mode_restore_needs_followup);
            if verify_mode_restore_followup {
                // A normal update of A must keep the new B pixels when
                // drawing to the original pair's other, previously pinned BO.
                let rect=retained_layout.geometry(2).ok_or("restored B window missing")?;
                if index!=2 || client_shm.as_ref().map(|(slot,_)|*slot)!=Some(1) ||
                    sample_direct_gpu_pixel(&mut renderer,rect.x+180,rect.y+112)?!=[211,93,167] {
                    return Err("next regular frame lost the restored preview commit".into());
                }
            }
            drop(bound);
            // Capture only the slot before moving the DMA-BUF into the
            // import lifetime ledger; do not clone or extend its lifetime.
            let confirmed_dmabuf_slot=client_dmabuf.as_ref().map(|(slot,_)|*slot);
            if direct_frame && !replayed && client_shm.is_none() && removed_slot.is_none() && moved_slot.is_none() && visibility_slot.is_none() && raised_slot.is_none() {
                let (_,buffer)=client_dmabuf.ok_or("direct client import disappeared")?;
                let texture=texture.ok_or("direct client texture disappeared")?;
                if rolling_retire {
                    rolling_imports.stage(index+1,(buffer,texture,opaque_snapshot))?;
                    rolling_staged+=1;
                    rolling_peak=rolling_peak.max(rolling_imports.len());
                    rolling_backing_peak=rolling_backing_peak.max(rolling_imports.len()+usize::from(rolling_deferred.is_some()));
                    if rolling_backing_peak>3 {return Err("GPU source backing budget exceeded".into());}
                } else {
                    if direct_import_lifetime.len()>=12 &&
                        (!resize_gpu || direct_import_lifetime.len()>=if live_resize {14} else {13}) {
                        return Err("finite direct GPU import lifetime budget exceeded".into());
                    }
                    direct_import_lifetime.push((buffer,texture));
                    if let Some(image)=opaque_snapshot {normalized_gpu_sources.push(image);}
                }
                println!("MELANIA_NATIVE_DIRECT_GPU_STAGE={} retained",index+1);
            }

            // A previously confirmed scanout may have been taken over
            // between frames. Match the same pinned front used to choose
            // the writable BO; do not infer ownership from frame parity.
            let previous_fb=expected_read_fb;
            let owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc,connector,original_encoder,previous_fb,(output_w as u16,output_h as u16),
            mode,original.position()).map_err(|error| {
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("GPU Wayland lost DRM connector/CRTC/mode/FB ownership before submission".into());
            }
            let mut framebuffer=handles[buffer_index];
            if index==0 {
                rollback.require_persistent_master()?;
                rollback.submitted=true;
                card.set_crtc(crtc,Some(framebuffer),original.position(),
                              &[connector],Some(mode))?;
            } else {
                flip_ledger.begin_flip()
                    .map_err(|err|format!("Wayland GPU duplicate flip: {err:?}"))?;
                let deadline=Instant::now()+Duration::from_secs(3);
                loop {
                    // The frame was rendered before this ioctl, but EAGAIN
                    // can sleep through a VT pause or foreign modeset. Check
                    // the actual kernel route before each subsequent retry.
                    let retry_owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                        &card,crtc,connector,original_encoder,previous_fb,
                        (output_w as u16,output_h as u16),
                    mode,original.position()).map_err(|error|{
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        error
                    })?;
                    if !retry_owned {
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        return Err("GPU Wayland page-flip retry lost original DRM ownership".into());
                    }
                    rollback.require_persistent_master()?;
                    match card.page_flip(crtc,framebuffer,PageFlipFlags::EVENT,None) {
                        Ok(())=>{
                            event_router.arm_flip(crtc)?;
                            break;
                        },
                        Err(err) if err.raw_os_error()==Some(11) &&
                            Instant::now()<deadline => {
                            thread::sleep(Duration::from_millis(20));
                        }
                        Err(err)=>return Err(err.into()),
                    }
                }
                let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                    &card,crtc,Duration::from_secs(3),&mut event_router,
                )?;
                flip_ledger.complete_vm_flip(vblank)
                    .map_err(|err|format!("Wayland GPU VBlank mismatch: {err:?}"))?;
            }
            // A kernel page flip event alone is NOT evidence that the desired
            // framebuffer was routed to this physical CRTC/connector.
            wait_for_scanout(&card,crtc,connector,framebuffer)?;
            let ack_owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                &card,crtc,connector,original_encoder,framebuffer,(output_w as u16,output_h as u16),
            mode,original.position()).map_err(|error|{
                event_router.revoke();
                rollback.ownership_lost=true;
                error
            })?;
            if !ack_owned {
                event_router.revoke();
                rollback.ownership_lost=true;
                return Err("GPU Wayland original encoder changed before client ACK".into());
            }
            rollback.require_persistent_master()?;
            if partial_gpu {
                let damage=&mut gpu_damage[buffer_index];
                println!("MELANIA_NATIVE_GPU_PARTIAL_DAMAGE frame={} full={} rects={}",
                    index+1,damage.is_full(),damage.regions().len());
                // Only clear the BO just verified on the live CRTC. The
                // other BO still needs every change since its own last flip.
                damage.clear_after_presented();
            }
            // This is the actual retained Wayland presenter, not the
            // synthetic recovery fixture. Transfer owned SHM pixels only
            // after GPU completion and verified scanout. Never record a
            // speculative resize or a failed page flip as recoverable.
            let had_shm=client_shm.is_some();
            if let Some(cache)=confirmed_shm.as_ref() {
                let mut cache=cache.lock().map_err(|_|"SHM recovery backing poisoned")?;
                if let Some((slot,source))=client_shm.take() {
                    cache.confirm_shm(slot,&retained_layout,source)?;
                } else if let Some(slot)=confirmed_dmabuf_slot {
                    cache.confirm_dmabuf(slot,&retained_layout)?;
                } else {
                    cache.sync_layout(&retained_layout)?;
                }
                println!("MELANIA_NATIVE_CONFIRMED_SHM_BACKING frame={} windows={} unbacked={} bytes={}",
                    index+1,cache.scene().windows().len(),cache.unbacked().len(),cache.scene().used_bytes());
            }
            if verify_shm_pair && !replayed && (boot_w,boot_h)==(1280,800) &&
                std::env::var("MELANIA_NATIVE_READY_WAKE_QEMU").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
                let back_slot=crate::native_mode_preview::candidate_back_slot(&handles,&framebuffer)
                    .ok_or("missing owned original back buffer for rollback")?;
                let spare=if back_slot==0 {&mut a} else {&mut b};
                if let Some(restored)=qemu_test_retained_mode_frame(&card,&mut renderer,
                    confirmed_shm.as_ref().ok_or("missing confirmed SHM staging cache")?,
                    &retained_layout,&mut retained,framebuffer,(handles[back_slot],spare),
                    mode_receipts.as_ref(),
                    ||rollback.require_persistent_master().map_err(|error|error.to_string()))? {
                    framebuffer=restored;
                    mode_restore_needs_followup=true;
                    // The pinned pre-preview BO still contains the old commit.
                    // A partially redrawn frame must not resurrect its pixels.
                    for damage in &mut gpu_damage {damage.invalidate_all();}
                }
            }
            if retain_dma_recovery {
                if let Some((slot,backing,bytes))=staged_dma.take() {
                    confirmed_dma.insert(slot,(backing,bytes));
                    println!("MELANIA_NATIVE_DMA_RECOVERY_BACKING_ACK={} slot={slot}",index+1);
                }
                if let Some(slot)=removed_slot {confirmed_dma.remove(&slot);}
                if had_shm {
                    if let Some(slot)=updated_slot {confirmed_dma.remove(&slot);}
                }
                if confirmed_dma.keys().any(|slot|retained_layout.geometry(*slot).is_none()) {
                    return Err("stale confirmed DMA recovery slot".into());
                }
                println!("MELANIA_NATIVE_CONFIRMED_DMA_RECOVERY frame={} windows={} bytes={}",
                    index+1,confirmed_dma.len(),confirmed_dma.values().map(|(_,n)|*n).sum::<usize>());
            }
            println!("MELANIA_NATIVE_GPU_WAYLAND_ORIGINAL_ENCODER_FRAME_ACK={}",index+1);
            println!("MELANIA_NATIVE_GPU_WAYLAND_FRAME_VISIBLE={}",index+1);
            if verify_shm_pair {
                if replayed {
                    println!("MELANIA_NATIVE_DIRECT_SHM_VT_GPU_REPLAY_PAIR_VISIBLE=true");
                } else {
                    println!("MELANIA_NATIVE_DIRECT_SHM_ONLY_GPU_PAIR_VISIBLE=true");
                }
            }
            if index>0 {
                println!("MELANIA_NATIVE_GPU_WAYLAND_FLIP_LEDGER={}",
                         flip_ledger.completed_count());
            }
            if rolling_retire {
                // At this point GLES completion and the real kernel route,
                // connector, mode and framebuffer verification succeeded.
                // Never evict an import on a failed submission/flip.
                // Preserve the entire previous bundle, not only its FD.
                // Drop normalized/imported textures before the backing,
                // never purge the EGL cache in the live rendering loop.
                let mut next_deferred=None;
                let retired=rolling_imports.confirm_with(index+1,|source|{
                    debug_assert!(next_deferred.is_none());
                    next_deferred=Some(source);
                })?;
                if let Some((buffer,texture,normalized))=rolling_deferred.take() {
                    drop(normalized);
                    drop(texture);
                    drop(buffer);
                }
                rolling_deferred=next_deferred;
                rolling_retired+=retired;
                if retired>0 {
                    println!("MELANIA_NATIVE_GPU_ROLLING_IMPORTS_RETIRED={} frame={}",retired,index+1);
                }
            }
            // A controlled EGL-only rebuild at a fully verified frame
            // boundary. Keep the existing GBM scanout buffers and DRM event
            // router; neither their ownership nor the Wayland transport is
            // restarted. Do not retain or migrate any DMA-BUF imports.
            if rebuild_shm_context && shm_context_rebuilt_at.is_none() && had_shm &&
                rolling_imports.len()==0 && rolling_deferred.is_none() &&
                direct_import_lifetime.is_empty() && normalized_gpu_sources.is_empty() {
                let snapshot={
                    let cache=confirmed_shm.as_ref().ok_or("missing session recovery store")?
                        .lock().map_err(|_|"SHM recovery backing poisoned")?;
                    if cache.unbacked().is_empty() {
                        Some(cache.prepare_renderer_replay(&retained_layout)?)
                    } else {None}
                };
                if let Some(replay)=snapshot {
                    let (snapshot,replacement_layout)=replay.into_parts();
                    use smithay::backend::renderer::gles::Capability;
                    // Independent EGL context, no sharing of old textures.
                    let context=EGLContext::new(&display)?;
                    let mut caps=unsafe {GlesRenderer::supported_capabilities(&context)}?;
                    caps.retain(|cap|*cap!=Capability::ExportFence);
                    let mut replacement=unsafe {GlesRenderer::with_capabilities(context,caps)}?;
                    let rebuilt=rebuild_logical_scene_textures(&mut replacement,&snapshot)?;
                    if rebuilt.keys().ne(retained.keys()) {
                        return Err("SHM context rebuild changed window inventory".into());
                    }
                    // Prove the same live epoch before publishing replacement
                    // objects. A failed master query or changed kernel route
                    // poisons rollback, including a failure while reading it.
                    let live=crate::native_drm_master::guard_drm_route(
                        Some(card.as_fd()),
                        || matches!(crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                            &card,crtc,connector,original_encoder,framebuffer,
                            (output_w as u16,output_h as u16),mode,original.position()), Ok(true)),
                        "DRM ownership lost during SHM context rebuild",
                    );
                    if let Err(error)=live {
                        event_router.revoke();
                        rollback.ownership_lost=true;
                        return Err(error.into());
                    }
                    // Drop old textures before their renderer. Publish the
                    // complete fresh scene together, not a partially restored
                    // layout or an old texture with a newly reused slot.
                    retained.clear();
                    renderer=replacement;
                    retained=rebuilt;
                    retained_layout=replacement_layout;
                    for damage in &mut gpu_damage {damage.invalidate_all();}
                    shm_context_rebuilt_at=Some(index);
                    println!("MELANIA_NATIVE_SHM_EGL_CONTEXT_REBUILT frame={} windows={}",index+1,retained.len());
                }
            }
            // A mixed scene can be reimported only after both the rolling
            // client import queue and its one-frame deferred bundle drain.
            // Retain the independent GBM backings, NOT the client imports.
            if rebuild_mixed_context && mixed_context_rebuilt_at.is_none() &&
                had_shm && !confirmed_dma.is_empty() &&
                rolling_imports.len()==0 && rolling_deferred.is_none() &&
                direct_import_lifetime.is_empty() && normalized_gpu_sources.is_empty() {
                let snapshot={
                    let cache=confirmed_shm.as_ref().ok_or("missing mixed recovery store")?
                        .lock().map_err(|_|"SHM recovery backing poisoned")?;
                    let slots=confirmed_dma.keys().copied().collect();
                    cache.replay_mixed_snapshot(&retained_layout,&slots)?
                };
                use smithay::backend::renderer::{ImportDma,Texture,gles::Capability};
                use smithay::backend::allocator::Buffer;
                let context=EGLContext::new(&display)?;
                let mut caps=unsafe {GlesRenderer::supported_capabilities(&context)}?;
                caps.retain(|cap|*cap!=Capability::ExportFence);
                let mut replacement=unsafe {GlesRenderer::with_capabilities(context,caps)}?;
                let mut rebuilt=rebuild_logical_scene_textures(&mut replacement,&snapshot)?;
                for (&slot,(backing,_)) in &confirmed_dma {
                    let rect=retained_layout.geometry(slot).ok_or("missing mixed replay geometry")?;
                    let size=backing.size();
                    if (size.w,size.h)!=(rect.width,rect.height) ||
                        backing.format().code!=Fourcc::Abgr8888 {
                        return Err("mixed recovery backing geometry or format changed".into());
                    }
                    let image=replacement.import_dmabuf(backing,None)?;
                    if (image.width() as i32,image.height() as i32)!=(rect.width,rect.height) ||
                        rebuilt.insert(slot,image).is_some() {
                        return Err("invalid or duplicate mixed replay texture".into());
                    }
                }
                if rebuilt.len()!=retained.len() || rebuilt.keys().ne(retained.keys()) {
                    return Err("mixed recovery changed retained window inventory".into());
                }
                // Validate ownership both before and after the context swap.
                let owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    &card,crtc,connector,original_encoder,framebuffer,
                    (output_w as u16,output_h as u16),mode,original.position());
                if !matches!(owned,Ok(true)) {
                    event_router.revoke();
                    rollback.ownership_lost=true;
                    return Err("DRM ownership lost before mixed EGL rebuild".into());
                }
                retained.clear();
                renderer=replacement;
                retained=rebuilt;
                for damage in &mut gpu_damage {damage.invalidate_all();}
                let owned=crate::native_kms_scanout::verify_original_encoder_frame_at_baseline(
                    &card,crtc,connector,original_encoder,framebuffer,
                    (output_w as u16,output_h as u16),mode,original.position());
                if !matches!(owned,Ok(true)) {
                    event_router.revoke();
                    rollback.ownership_lost=true;
                    return Err("DRM ownership lost during mixed EGL rebuild".into());
                }
                mixed_context_rebuilt_at=Some(index);
                println!("MELANIA_NATIVE_MIXED_EGL_CONTEXT_REBUILT frame={} shm={} dma={}",
                    index+1,snapshot.windows().len(),confirmed_dma.len());
            }
            if !persistent && index+1==total {
                // Finite mode must restore before its last client ACK.
                rollback.restore()?;
            }
            if retained_pair_visible {
                println!("MELANIA_NATIVE_GBM_SHM_VT_PAIR={}",index+1);
            }
            rollback.require_persistent_master()?;
            let mut ack=[0u8;29];
            ack[..4].copy_from_slice(b"MLA1");
            ack[4..12].copy_from_slice(&epoch.to_le_bytes());
            ack[12..20].copy_from_slice(&sequence.to_le_bytes());
            ack[20..28].copy_from_slice(&generation.to_le_bytes());
            ack[28]=0;
            // The kernel receipt has already been verified above. Record it
            // before sending the packet: the Wayland thread may consume the
            // complete packet and log its receipt before write_all returns.
            confirmed_front=framebuffer;
            if verify_mode_restore_followup {
                println!("MELANIA_NATIVE_NEXT_REGULAR_FRAME_RETAINED_PREVIEW_PIXELS=3 fb={} front={}",
                    u32::from(framebuffer),u32::from(previous_fb));
            }
            println!("MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK={}",index+1);
            stream.write_all(&ack)?;
            stream.flush()?;
            // The frame before recreation was drawn by the OLD renderer.
            // Only a later verified page flip can certify the new context.
            if shm_context_rebuilt_at.is_some_and(|rebuilt_at|index>rebuilt_at) {
                println!("MELANIA_NATIVE_SHM_EGL_CONTEXT_ACTIVE_FRAME={}",index+1);
            }
            if mixed_context_rebuilt_at.is_some_and(|rebuilt_at|index>rebuilt_at) {
                println!("MELANIA_NATIVE_MIXED_EGL_CONTEXT_ACTIVE_FRAME={}",index+1);
            }
            if had_shm {
                println!("MELANIA_NATIVE_RETAINED_SHM_KERNEL_ACK={}",index+1);
            }
            if direct_frame {
                println!("MELANIA_NATIVE_DIRECT_CLIENT_GBM_SCANOUT_ACK={}",index+1);
                if multi_gpu {
                    println!("MELANIA_NATIVE_RETAINED_GPU_SCENE_ACK={} windows={}",
                        index+1,retained.len());
                }
            }
            frames_seen=frames_seen.checked_add(1)
                .ok_or("GPU Wayland compositor frame counter exhausted")?;
            prior_identity=Some(identity);
            if !direct_frame {
                std::mem::swap(&mut pixels,&mut prior_pixels);
                have_prior_pixels=true;
            }
        }
        Ok(())
    })();
    let restored=rollback.restore();
    attempt?;
    restored?;
    if direct_mode {
        let mut final_backings=Vec::new();
        // All draws returned actual GPU completion and the kernel has
        // restored its original CRTC. The old client images are never used
        // for future rendering; retire them now under the owning context.
        if rolling_retire {
            if rolling_peak>2 || rolling_imports.len()>1 ||
                rolling_retired+rolling_imports.len()!=rolling_staged {
                return Err("GPU rolling import retirement ledger mismatch".into());
            }
            println!("MELANIA_NATIVE_GPU_ROLLING_IMPORTS_PEAK={rolling_peak}");
            println!("MELANIA_NATIVE_GPU_ROLLING_IMPORTS_STAGED={rolling_staged}");
            println!("MELANIA_NATIVE_GPU_ROLLING_IMPORTS_RETIRED_BEFORE_RESTORE={rolling_retired}");
            println!("MELANIA_NATIVE_GPU_ROLLING_BACKINGS_PEAK={rolling_backing_peak}");
            println!("MELANIA_NATIVE_GPU_ROLLING_SOURCE_BUNDLES_PEAK={rolling_backing_peak}");
            rolling_imports.clear_after_restore_with(|(buffer,texture,normalized)|{
                drop(normalized);
                drop(texture);
                final_backings.push(buffer);
            });
            if let Some((buffer,texture,normalized))=rolling_deferred.take() {
                drop(normalized);
                drop(texture);
                final_backings.push(buffer);
            }
            if final_backings.len()>2 {return Err("GPU final backing budget exceeded".into());}
        }
        normalized_gpu_sources.clear();
        direct_import_lifetime.clear();
        renderer.cleanup_texture_cache()?;
        drop(final_backings);
        if rolling_retire {println!("MELANIA_NATIVE_GPU_ROLLING_IMPORTS_DRAINED=true");}
        println!("MELANIA_NATIVE_DIRECT_GPU_RETIRED_AFTER_RESTORE=true");
    }
    if let Some(proof)=sleep_restore {
        if !persistent || !direct_shm_only || frames_seen!=2 || !rollback.restored {
            return Err("system sleep route proof needs a restored persistent two-frame SHM presenter".into());
        }
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let observed=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        observed.0.single_active()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        if observed!=proof.original {
            return Err("pre-sleep KMS rollback did not restore the exact initial route".into());
        }
        proof.receipt.try_send(observed)
            .map_err(|_|"could not return the master-fenced sleep route receipt")?;
        println!("MELANIA_NATIVE_SLEEP_RESTORED_ROUTE_WITH_DRM_MASTER=true");
    }
    println!("MELANIA_NATIVE_GPU_WAYLAND_GBM_BUFFERS_REUSED=2");
    if persistent {
        if persistent_direct {
            println!("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STOPPED_FRAMES={frames_seen}");
        }
        println!("MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_STOPPED_FRAMES={frames_seen}");
        println!("MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true");
    } else if direct_mode {
        println!("MELANIA_NATIVE_DIRECT_CLIENT_GBM_12_KMS_FRAMES_PASS=true");
        if multi_gpu {
            println!("MELANIA_NATIVE_RETAINED_GPU_FOUR_WINDOW_12_FRAMES_PASS=true");
            println!("MELANIA_NATIVE_RETAINED_GPU_CLOSE_13_FRAMES_PASS=true");
            if stack_gpu {println!("MELANIA_NATIVE_RETAINED_GPU_STACK_19_FRAMES_PASS=true");}
            if resize_gpu {println!("MELANIA_NATIVE_GPU_XDG_RESIZE_20_FRAMES_PASS=true");}
            if live_resize {println!("MELANIA_NATIVE_GPU_XDG_LIVE_RESIZE_21_FRAMES_PASS=true");}
            if visibility_gpu {println!("MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_17_FRAMES_PASS=true");}
            if live_drag {println!("MELANIA_NATIVE_RETAINED_GPU_LIVE_DRAG_15_FRAMES_PASS=true");}
            else if move_gpu {println!("MELANIA_NATIVE_RETAINED_GPU_REAL_DRAG_14_FRAMES_PASS=true");}
        }
    } else {
        println!("MELANIA_NATIVE_GPU_WAYLAND_24_KMS_FRAMES_PASS=true");
    }
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}


/// QEMU-only preflight on the active Wayland presenter's DRM descriptor.
/// Draw a fully confirmed retained scene at another advertised resolution
/// and TEST_ONLY its non-front BO while keeping the current scanout intact.
/// The separately gated round trip preserves the original mode and route,
/// with a fresh rollback image in the owned non-front BO. The old front
/// stays pinned and unmodified as the emergency rollback target.
fn qemu_test_retained_mode_frame(
    card:&DrmDeviceFd,renderer:&mut GlesRenderer,
    cache:&crate::retained_gpu_layout::SharedShmRecovery,
    live:&crate::retained_gpu_layout::RetainedGpuLayout,
    retained:&mut std::collections::BTreeMap<u64,smithay::backend::renderer::gles::GlesTexture>,
    front:framebuffer::Handle,
    original_spare:(framebuffer::Handle,&mut smithay::backend::allocator::dmabuf::Dmabuf),
    mode_receipts:Option<&crate::native_mode_preview::QemuModeReceiptSender>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<Option<framebuffer::Handle>,Box<dyn Error>> {
    use crate::{native_atomic_output_test::{self as atomic,ActiveTarget},
        native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch},
        retained_gpu_layout::GpuViewport};
    use smithay::backend::renderer::Texture;
    guard()?;
    let (outputs,modes)=inspect_stable_active_outputs_with_timings(card)?;
    let route=outputs.single_active()?;
    if route.original_fb!=front || (route.width,route.height)!=(1280,800) ||
        modes[0].position!=(0,0) {
        return Err("retained mode TEST_ONLY requires the verified live front".into());
    }
    let connector=card.get_connector(route.connector,false)?;
    let (mode,key)=connector.modes().iter().filter_map(|mode|{
        let key=crate::outputs::exact_mode_key(mode)?;
        ((key.width,key.height)==(1024,768)).then_some((*mode,key))
    }).min_by_key(|(_,key)|key.refresh_millihz)
        .ok_or("retained mode TEST_ONLY requires real 1024x768 timing")?;
    let (w,h)=(i32::from(key.width),i32::from(key.height));
    let lease=cache.lock().map_err(|_|"SHM recovery backing poisoned")?;
    let plan=lease.prepare_mode_scenes(live,GpuViewport::new(w,h)?)?;
    lease.validate_mode_scenes(live,&plan)?;
    // No access to mutable Wayland state while rendering or waiting on DRM.
    drop(lease);
    let (rollback_scene,staged)=plan.into_parts();
    let (_,rollback_layout)=rollback_scene.into_parts();
    let (scene,layout)=staged.into_parts();
    if scene.windows().len()!=2 || retained.len()!=2 {
        return Err("retained mode TEST_ONLY expected the two real SHM windows".into());
    }
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(
        gbm.clone(),GbmBufferFlags::RENDERING | GbmBufferFlags::SCANOUT));
    let candidate_bytes=crate::renderer::validate_gbm_output_dimensions(w as u32,h as u32,
        if mode_receipts.is_some() {2} else {1})?;
    let original_bytes=crate::renderer::validate_gbm_output_dimensions(
        u32::from(route.width),u32::from(route.height),2)?;
    if original_bytes.checked_add(candidate_bytes).is_none_or(|bytes|bytes>96*1024*1024) {
        return Err("retained mode roundtrip exceeds combined scanout budget".into());
    }
    let mut allocate=||->Result<_,Box<dyn Error>> {
        let buffer=allocator.create_buffer(w as u32,h as u32,Fourcc::Argb8888,&[Modifier::Linear])?;
        let fb=framebuffer_from_dmabuf(card,&gbm,&buffer,true,true)?;
        Ok((buffer,fb))
    };
    let (mut candidate_bo,candidate_fb)=allocate()?;
    // Pin the pair of candidate BO identities now, but render the second
    // slot only after the kernel confirms the first slot is scanning out
    // in the new mode. The same renderer and retained scene remain live.
    let mut continued=if mode_receipts.is_some() {Some(allocate()?)} else {None};
    let mut draw=|buffer:&mut smithay::backend::allocator::dmabuf::Dmabuf,
        layout:&crate::retained_gpu_layout::RetainedGpuLayout,(w,h):(i32,i32),
        fresh:Option<&crate::owned_shm::RetainedShmPixels>|
        ->Result<Option<smithay::backend::renderer::gles::GlesTexture>,Box<dyn Error>> {
        let fresh_image=fresh.map(|source|upload_retained_shm_texture(renderer,source)).transpose()?;
        {
            let mut target=renderer.bind(buffer)?;
            let mut frame=renderer.render(&mut target,(w,h).into(),Transform::Normal)?;
            let bg=Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0);
            frame.clear(bg,&[Rectangle::from_size((w,h).into())])?;
            for (slot,rect) in layout.bottom_to_top() {
                if layout.is_visible(slot)!=Some(true) {continue;}
                let image=if slot==2 {
                    fresh_image.as_ref().or_else(||retained.get(&slot))
                } else {retained.get(&slot)}.ok_or("missing retained staged texture")?;
                let (x,y,w,h)=(rect.x,rect.y,rect.width,rect.height);
                if (image.width() as i32,image.height() as i32)!=(w,h) {
                    return Err("retained staged texture dimensions changed".into());
                }
                let border=[
                    Rectangle::from_loc_and_size((x-6,y-6),(w+12,6)),
                    Rectangle::from_loc_and_size((x-6,y+h),(w+12,6)),
                    Rectangle::from_loc_and_size((x-6,y),(6,h)),
                    Rectangle::from_loc_and_size((x+w,y),(6,h)),
                ];
                frame.clear(Color32F::new(65.0/255.0,171.0/255.0,216.0/255.0,1.0),&border)?;
                frame.render_texture_from_to(image,
                    Rectangle::from_size((f64::from(w),f64::from(h)).into()),
                    Rectangle::from_loc_and_size((x,y),(w,h)),
                    &[Rectangle::from_size((w,h).into())],&[],Transform::Normal,1.0,None,&[])?;
            }
            frame.finish()?.wait()?;
            for (slot,expected) in [(1,[47,71,68]),(2,if fresh_image.is_some() {[211,93,167]} else {[64,102,111]})] {
                let rect=layout.geometry(slot).ok_or("missing staged diagnostic window")?;
                if layout.is_visible(slot)!=Some(true) || rect.width<=180 || rect.height<=112 ||
                    sample_direct_gpu_pixel(renderer,rect.x+180,rect.y+112)?!=expected {
                    return Err("staged GBM mode frame lost one of the real SHM windows".into());
                }
            }
        }
        Ok(fresh_image)
    };
    draw(&mut candidate_bo,&layout,(w,h),None)?;
    let framebuffer=*candidate_fb.as_ref();
    guard()?;
    let (unchanged,readback)=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&outputs,&modes,&unchanged,&readback)?;
    let count=atomic::test_proposed_modes(card,&[ActiveTarget{route,owned_framebuffer:framebuffer}],
        &[(route.connector,mode)],&mut guard)?;
    if count!=1 {return Err("retained mode TEST_ONLY did not verify one real output".into());}
    println!("MELANIA_NATIVE_RETAINED_MODE_FRAME_TEST_ONLY_PASS=1024x768 front_unchanged=true windows=2");
    if let Some((epoch,receipts,client_updates))=mode_receipts {
        // Both swapchains remain pinned through this scope, even during
        // the second candidate flip and guarded failure cleanup.
        let (next_bo,next_fb)=continued.as_mut().ok_or("missing second candidate BO")?;
        let (restore_fb,restore_bo)=original_spare;
        let (receipt,fresh,image)=qemu_roundtrip_retained_mode_frame(card,route,modes[0].mode,
            [framebuffer,*next_fb.as_ref()],mode,restore_fb,&layout,*epoch,receipts,client_updates,
            |slot,fresh|match slot {
                Some(0)=>draw(&mut candidate_bo,&layout,(w,h),fresh),
                Some(1)=>draw(next_bo,&layout,(w,h),fresh),
                None=>draw(restore_bo,&rollback_layout,(i32::from(route.width),i32::from(route.height)),fresh),
                _=>Err("invalid candidate paint slot".into()),
            },&mut guard)?;
        cache.lock().map_err(|_|"SHM recovery backing poisoned")?.confirm_shm(2,live,fresh)?;
        retained.insert(2,image);
        println!("MELANIA_NATIVE_RETAINED_MODE_SHM_BACKING_PUBLISHED=true");
        receipts.try_send(crate::native_mode_preview::ModeTransitionNotice::Restored(receipt))
            .map_err(|_|"retained mode receipt channel closed or full")?;
        return Ok(Some(restore_fb));
    }
    Ok(None)
}

/// An opt-in hardware boundary proof, not a confirmation UI or an output
/// configuration protocol. The Wayland event loop keeps the same clients,
/// but the presenter serializes the two atomic commits before its next ACK.
fn qemu_roundtrip_retained_mode_frame(
    card:&DrmDeviceFd,before:crate::native_output_topology::ActiveOutputRoute,
    before_mode:drm::control::Mode,candidates:[framebuffer::Handle;2],candidate_mode:drm::control::Mode,
    restore_fb:framebuffer::Handle,candidate_layout:&crate::retained_gpu_layout::RetainedGpuLayout,
    epoch:crate::native_presentation_guard::PresentationToken,
    notices:&std::sync::mpsc::SyncSender<crate::native_mode_preview::ModeTransitionNotice<drm::control::Mode>>,
    client_updates:&std::sync::mpsc::Receiver<crate::native_mode_preview::QemuModeClientFrame>,
    mut render_non_front:impl FnMut(Option<usize>,Option<&crate::owned_shm::RetainedShmPixels>)
        ->Result<Option<smithay::backend::renderer::gles::GlesTexture>,Box<dyn Error>>,
    mut guard:impl FnMut()->Result<(),String>,
)->Result<(crate::native_mode_preview::ModeRoundtripReceipt<drm::control::Mode>,
    crate::owned_shm::RetainedShmPixels,smithay::backend::renderer::gles::GlesTexture),Box<dyn Error>> {
    use crate::{native_atomic_output_test::{self as atomic,ActiveTarget},
        native_mode_preview::{candidate_back_slot,ModeReadback,ModeRoundtripReceipt,ModeTransitionNotice,OutputOrientation},
        native_output_topology::inspect_stable_active_outputs_with_timings};
    let read_live=|expected_fb,expected_mode| {
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let (topology,timings)=inspect_stable_active_outputs_with_timings(card)?;
        let route=topology.single_active()?;
        if route.connector!=before.connector || route.crtc!=before.crtc ||
            route.original_encoder!=before.original_encoder || route.original_fb!=expected_fb ||
            timings[0].mode!=expected_mode || timings[0].position!=(0,0) ||
            atomic::read_orientation(card,route)?!=OutputOrientation::Normal {
            return Err("retained modeset scanout no longer matches pinned connector/CRTC/encoder/mode/FB".into());
        }
        Ok::<_,Box<dyn Error>>(route)
    };
    guard()?;
    read_live(before.original_fb,before_mode)?;
    let [candidate,next]=candidates;
    // Require exact original timing to be advertised before risking any
    // change: the restoration uses the same atomic TEST_ONLY+event path.
    if !card.get_connector(before.connector,false)?.modes().contains(&before_mode) ||
        candidates.contains(&before.original_fb) || candidate==next ||
        restore_fb==before.original_fb || candidates.contains(&restore_fb) ||
        before_mode.size()==candidate_mode.size() {
        return Err("retained modeset lacks real distinct candidate and original timings".into());
    }
    let expected_key=crate::outputs::exact_mode_key(&candidate_mode)
        .ok_or("invalid exact candidate mode timing")?;
    let snapshot=|route:crate::native_output_topology::ActiveOutputRoute,timing| ModeReadback{
        route:[u32::from(route.connector),u32::from(route.crtc),u32::from(route.original_encoder)],
        framebuffer:u32::from(route.original_fb),timing,orientation:OutputOrientation::Normal,
    };
    let work=(||->Result<_,Box<dyn Error>> {
        let vblank=atomic::apply_qemu_mode(card,ActiveTarget{route:before,owned_framebuffer:candidate},
            candidate_mode,&mut guard)?;
        guard()?;
        let active=read_live(candidate,candidate_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_APPLIED=1024x768 fb={} vblank={vblank}",u32::from(candidate));
        // The second slot is still off screen. This is a new GPU render
        // (including finish and both window pixel checks) after modesetting,
        // not a page flip of a second image drawn at the old mode.
        guard()?;
        let slot=candidate_back_slot(&candidates,&active.original_fb)
            .ok_or("no owned candidate back slot")?;
        if candidates[slot]!=next {return Err("unexpected first candidate back slot".into());}
        render_non_front(Some(slot),None)?;
        guard()?;
        read_live(candidate,candidate_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_RENDERED_WHILE_ACTIVE fb={} front={}",
            u32::from(next),u32::from(candidate));
        // Prove the new mode can advance its own swapchain, not merely
        // hold the original atomic modeset framebuffer on screen.
        let mut router=crate::native_drm_flip::DrmFlipEventRouter::default();
        router.bind_active_crtcs(&[active.crtc])?;
        guard()?;
        card.page_flip(active.crtc,next,PageFlipFlags::EVENT,None)?;
        router.arm_flip(active.crtc)?;
        let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
            card,active.crtc,Duration::from_secs(3),&mut router)?;
        guard()?;
        let continued=read_live(next,candidate_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_CONTINUED=1024x768 fb={} vblank={vblank}",u32::from(next));
        notices.try_send(ModeTransitionNotice::Candidate{epoch,before:snapshot(before,before_mode),
            visible:snapshot(continued,candidate_mode),restore_fb:u32::from(restore_fb),
            layout:candidate_layout.clone()})
            .map_err(|_|"missing separate candidate mode channel")?;
        // A new wl_shm commit, not an out-of-band client signal, proves
        // the connection responded to wl_output.done. This bounded lane
        // transfers only owned pixels; the ordinary ACK stays gated.
        let (client_epoch,fresh)=receive_gpu_update_guarded(client_updates,
            Instant::now()+Duration::from_secs(5),||{
                guard().map_err(std::io::Error::other)?;
                read_live(next,candidate_mode)
                    .map_err(|error|std::io::Error::other(error.to_string()))?;
                Ok(())
            })?;
        if client_epoch!=epoch || !fresh.is_opaque() || fresh.dimensions()!=(360,224) {
            return Err("unmatched live candidate client SHM copy".into());
        }
        println!("MELANIA_NATIVE_LIVE_MODE_CLIENT_OBSERVED=1024x768 refresh_millihz={}",expected_key.refresh_millihz);
        // Keep the old pinned textures intact for rollback. Upload only
        // this freshly copied B source when redrawing the candidate.
        guard()?;
        let live=read_live(next,candidate_mode)?;
        let slot=candidate_back_slot(&candidates,&live.original_fb)
            .ok_or("no owned repeat candidate back slot")?;
        let repaint=candidates[slot];
        render_non_front(Some(slot),Some(&fresh))?;
        println!("MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_PIXELS_MATCH=true");
        guard()?;
        read_live(next,candidate_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_REPEAT_RENDER fb={} front={}",
            u32::from(repaint),u32::from(next));
        card.page_flip(live.crtc,repaint,PageFlipFlags::EVENT,None)?;
        router.arm_flip(live.crtc)?;
        let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
            card,live.crtc,Duration::from_secs(3),&mut router)?;
        guard()?;
        let repainted=read_live(repaint,candidate_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_REPEAT_PRESENT fb={} vblank={vblank}",u32::from(repaint));
        let (observed,client_reply)=std::sync::mpsc::sync_channel(1);
        notices.try_send(ModeTransitionNotice::ClientPresented{
            epoch,visible:snapshot(repainted,candidate_mode),observed,
        }).map_err(|_|"missing exact candidate client presentation notice")?;
        let acknowledged=receive_gpu_update_guarded(&client_reply,
            Instant::now()+Duration::from_secs(5),||{
                guard().map_err(std::io::Error::other)?;
                read_live(repaint,candidate_mode)
                    .map_err(|error|std::io::Error::other(error.to_string()))?;
                Ok(())
            })?;
        if acknowledged!=epoch {return Err("candidate callback observed in another epoch".into());}
        println!("MELANIA_NATIVE_CANDIDATE_CALLBACK_LIVE_CONFIRMED=true");
        // Restore the original geometry without briefly redisplaying the
        // older B pixels. Prove the original non-front BO before using it.
        guard()?;
        read_live(repaint,candidate_mode)?;
        let image=render_non_front(None,Some(&fresh))?
            .ok_or("rollback render missing the confirmed client texture")?;
        println!("MELANIA_NATIVE_ROLLBACK_SHM_PIXELS_MATCH fb={} pinned={}",
            u32::from(restore_fb),u32::from(before.original_fb));
        guard()?;
        read_live(repaint,candidate_mode)?;
        let vblank=atomic::apply_qemu_mode(card,ActiveTarget{route:repainted,owned_framebuffer:restore_fb},
            before_mode,&mut guard)?;
        guard()?;
        let restored=read_live(restore_fb,before_mode)?;
        println!("MELANIA_NATIVE_RETAINED_MODE_RESTORED=1280x800 fb={} vblank={vblank}",u32::from(restore_fb));
        Ok((ModeRoundtripReceipt{epoch,before:snapshot(before,before_mode),
            applied:snapshot(active,candidate_mode),continued:snapshot(continued,candidate_mode),
            repainted:snapshot(repainted,candidate_mode),restored:snapshot(restored,before_mode)},fresh,image))
    })();
    if let Err(error)=work {
        // A successful kernel ioctl followed by a lost event still changes
        // scanout. Never report success; restore only from exact owned state
        // and keep both BOs pinned through this guarded cleanup.
        let cleanup=(||->Result<(),Box<dyn Error>> {
            guard()?;
            if read_live(before.original_fb,before_mode).is_ok() {return Ok(());}
            if read_live(candidate,candidate_mode).is_err() &&
                read_live(next,candidate_mode).is_err() {
                // Commit may already have switched BOs but lost its event.
                read_live(restore_fb,before_mode)?;
            }
            guard()?;
            card.set_crtc(before.crtc,Some(before.original_fb),(0,0),&[before.connector],Some(before_mode))?;
            guard()?;
            read_live(before.original_fb,before_mode)?;
            Ok(())
        })();
        return match cleanup {
            Ok(())=>Err(error),
            Err(cleanup)=>Err(format!("{error}; retained modeset cleanup refused or failed: {cleanup}").into()),
        };
    }
    let receipt=work?;
    println!("MELANIA_NATIVE_RETAINED_MODE_ROUNDTRIP_PASS=true");
    Ok(receipt)
}

/// Render retained, desktop-global logical textures onto an independent
/// output. Texture order is back-to-front, and projection clips the source
/// as well as the destination at each physical monitor boundary.
/// The caller owns the target BO, texture lifetime, and the KMS receipt.
pub struct LogicalGpuWindow<'a> {
    pub texture:&'a smithay::backend::renderer::gles::GlesTexture,
    pub x:i32,pub y:i32,pub width:u32,pub height:u32,
}
pub fn draw_logical_output_scene(
    frame:&mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    output:crate::output_scale::ScaledOutput,
    windows:&[LogicalGpuWindow<'_>],
)->Result<(),Box<dyn Error>> {
    draw_oriented_logical_output_scene(frame,output,
        crate::native_mode_preview::OutputOrientation::Normal,windows)
}

fn draw_oriented_logical_output_scene(
    frame:&mut smithay::backend::renderer::gles::GlesFrame<'_, '_>,
    output:crate::output_scale::ScaledOutput,
    orientation:crate::native_mode_preview::OutputOrientation,
    windows:&[LogicalGpuWindow<'_>],
)->Result<(),Box<dyn Error>> {
    use crate::native_mode_preview::OutputOrientation::*;
    use smithay::backend::renderer::Texture;
    let mapping=crate::output_scale::ScanoutProjection::new(output,orientation)
        .ok_or("invalid output scanout geometry")?;
    // Smithay interprets this as source orientation and uses its inverse
    // when sampling the texture into the raw destination.
    let source_transform=match orientation {
        Normal=>Transform::Normal,
        Degrees90=>Transform::_90,
        Degrees180=>Transform::_180,
        Degrees270=>Transform::_270,
    };
    for window in windows {
        let Some(projection)=mapping.project_texture(window.x,window.y,window.width,window.height,
            window.texture.width(),window.texture.height()) else {continue;};
        let [sx,sy,sw,sh]=projection.source;
        let dst=projection.destination;
        let src=Rectangle::from_loc_and_size((sx,sy),(sw,sh));
        let dest=Rectangle::from_loc_and_size((dst.x as i32,dst.y as i32),
            (dst.width as i32,dst.height as i32));
        let local=Rectangle::from_size((dst.width as i32,dst.height as i32).into());
        frame.render_texture_from_to(window.texture,src,dest,&[local],&[],
            source_transform,1.0,None,&[])?;
    }
    Ok(())
}

/// Independent GLES readback for the isolated multihead graphics oracle.
/// Only an unbound spare DMA-BUF is written. Hardcoded quadrant colours
/// detect a transposition or a mirrored/incorrect source transform.
fn verify_qemu_oriented_spare(
    renderer:&mut GlesRenderer,buffer:&mut smithay::backend::allocator::dmabuf::Dmabuf,
)->Result<(),Box<dyn Error>> {
    use crate::{native_mode_preview::OutputOrientation::*,output_scale::{OutputScale120,ScanoutProjection,ScaledOutput}};
    let output=ScaledOutput{id:1,logical_x:-120,logical_y:24,
        physical_width:96,physical_height:60,scale:OutputScale120::new(180)
            .map_err(|_|"invalid disposable rotation proof scale")?};
    let colors=[[223u8,47,19],[37,208,83],[13,90,234],[240,202,41]];
    let mut image=Vec::with_capacity(8*8*4);
    for y in 0..8 {
        for x in 0..8 {
            let [r,g,b]=colors[(y/4)*2+x/4];
            image.extend_from_slice(&[b,g,r,255]);
        }
    }
    let tex=renderer.import_memory(&image,Fourcc::Argb8888,(8,8).into(),false)?;
    for (mode,indices) in [(Normal,[0,1,2,3]),(Degrees90,[2,0,3,1]),
        (Degrees180,[3,2,1,0]),(Degrees270,[1,3,0,2])] {
        let map=ScanoutProjection::new(output,mode).ok_or("invalid disposable rotation proof")?;
        let upright=map.desktop_head().logical_rect().ok_or("invalid rotated proof extent")?;
        let mut target=renderer.bind(buffer)?;
        let mut frame=renderer.render(&mut target,(96,60).into(),Transform::Normal)?;
        draw_oriented_logical_output_scene(&mut frame,output,mode,&[LogicalGpuWindow{
            texture:&tex,x:upright.x,y:upright.y,width:upright.width,height:upright.height,
        }])?;
        frame.finish()?.wait()?;
        for ((x,y),index) in [(24,15),(72,15),(24,45),(72,45)].into_iter().zip(indices) {
            let actual=sample_direct_gpu_pixel(renderer,x,y)?;
            if !actual.into_iter().zip(colors[index]).all(|(a,b)|a.abs_diff(b)<=4) {
                return Err(format!("QEMU rotation {mode:?} at {x},{y}: {actual:?} expected {:?}",colors[index]).into());
            }
        }
        println!("MELANIA_NATIVE_QEMU_ROTATION_SPARE={mode:?} scale120=180 samples=4");
    }
    Ok(())
}

fn import_recovered_window_texture(
    renderer:&mut GlesRenderer,window:&crate::retained_gpu_layout::RecoverableLogicalWindow,
)->Result<smithay::backend::renderer::gles::GlesTexture,Box<dyn Error>> {
    use smithay::backend::renderer::Texture;
    let pixels=window.pixels();
    let texture=renderer.import_memory(&pixels.data,window.format(),
        (pixels.width as i32,pixels.height as i32).into(),false)?;
    if (texture.width() as usize,texture.height() as usize)!=(pixels.width,pixels.height) {
        return Err("recovered window texture dimensions changed".into());
    }
    Ok(texture)
}

/// Rebuild every retained CPU-backed window in the new renderer. Keep
/// hidden windows as well, so showing them later does not require the
/// client to commit another buffer. The map is returned only after all
/// uploads succeed; an incomplete rebuild is never presented.
pub fn rebuild_logical_scene_textures(
    renderer:&mut GlesRenderer,
    scene:&crate::retained_gpu_layout::RecoverableLogicalScene,
)->Result<std::collections::BTreeMap<u64,smithay::backend::renderer::gles::GlesTexture>,Box<dyn Error>> {
    let mut textures=std::collections::BTreeMap::new();
    for window in scene.windows() {
        let texture=import_recovered_window_texture(renderer,window)?;
        if textures.insert(window.id,texture).is_some() {
            return Err("duplicate slot while rebuilding logical scene".into());
        }
    }
    Ok(textures)
}

/// Real offscreen recovery proof, runnable on the existing single-output
/// QEMU fixture. Draw from owned CPU backing in two independent EGL
/// contexts and verify actual rendered pixels. No KMS ioctl or scanout.
pub fn verify_recovered_scene_offscreen(
    card:DrmDeviceFd,mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    use crate::{retained_gpu_layout::{GpuRect,RecoverableLogicalScene},
        owned_shm::{OwnedClientPixels,AlphaType},
        output_scale::{ScaledOutput,OutputScale120}};
    let mut scene=RecoverableLogicalScene::default();
    let pixels=|bgra:[u8;4]|OwnedClientPixels{
        width:8,height:8,alpha:AlphaType::Opaque,data:bgra.repeat(64),
    };
    scene.upsert(1,GpuRect{x:8,y:16,width:96,height:64},pixels([20,40,220,255]))?;
    scene.upsert(2,GpuRect{x:40,y:16,width:48,height:64},pixels([40,220,20,255]))?;
    let output=ScaledOutput{id:1,logical_x:0,logical_y:0,
        physical_width:128,physical_height:96,scale:OutputScale120::new(120)
            .map_err(|error|format!("offscreen recovery scale: {error:?}"))?};
    for phase in 0..2 {
        guard()?;
        // Everything allocated in this block is dropped before the next
        // phase; only the scene's CPU data survives.
        {
            let gbm=GbmDevice::new(card.clone())?;
            let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
                GbmBufferFlags::RENDERING));
            let mut buffer=allocator.create_buffer(128,96,Fourcc::Abgr8888,&[Modifier::Linear])?;
            let display=unsafe {EGLDisplay::new(gbm)}?;
            let context=EGLContext::new(&display)?;
            let mut renderer=unsafe {GlesRenderer::new(context)}?;
            let textures=rebuild_logical_scene_textures(&mut renderer,&scene)?;
            if textures.len()!=2 {return Err("offscreen recovery lost hidden texture".into());}
            let windows=scene.windows().iter().filter(|w|w.visible).map(|w|
                LogicalGpuWindow{texture:&textures[&w.id],x:w.rect.x,y:w.rect.y,
                    width:w.rect.width as u32,height:w.rect.height as u32}
            ).collect::<Vec<_>>();
            let mut target=renderer.bind(&mut buffer)?;
            let mut frame=renderer.render(&mut target,(128,96).into(),Transform::Normal)?;
            frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size((128,96).into())])?;
            draw_logical_output_scene(&mut frame,output,&windows)?;
            frame.finish()?.wait()?;
            // Both windows cover the center Y coordinate even if the GL
            // backend flips Y. Actual readback distinguishes overlap,
            // background and the surviving window, not merely draw success.
            let expected=if phase==0 {[20,220,40]}else{[220,40,20]};
            let left=if phase==0 {[220,40,20]}else{[0,0,0]};
            for (x,wanted) in [(12,left),(64,expected),(120,[0,0,0])] {
                let actual=sample_direct_gpu_pixel(&mut renderer,x,48)?;
                if !actual.into_iter().zip(wanted).all(|(a,b)|a.abs_diff(b)<=4) {
                    return Err(format!("offscreen recovery phase {phase} pixel {x}: {actual:?} expected {wanted:?}").into());
                }
            }
        }
        guard()?;
        if phase==0 {
            scene.move_to(1,24,16)?;
            scene.set_visible(2,false)?;
        }
    }
    println!("MELANIA_NATIVE_RECOVERED_SCENE_GPU_PIXELS_PASS=true");
    Ok(())
}

/// Render the same HiDPI texture once for each side of a desktop seam.
/// Both output-local targets are real GBM buffers, but are never scanned out.
/// Distinct source halves and boundary samples catch an unclipped source
/// stretch, a dropped edge pixel or incorrect 150% destination geometry.
pub fn verify_mixed_dpi_seam_offscreen(
    card:DrmDeviceFd,mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    use crate::output_scale::{OutputScale120,ScaledOutput};
    guard()?;
    let gbm=GbmDevice::new(card)?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),GbmBufferFlags::RENDERING));
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let red=[0x25u8,0x44,0xd1,255];
    let blue=[0xc9u8,0x64,0x20,255];
    let mut source=Vec::with_capacity(96*48*4);
    for _ in 0..48 {
        for x in 0..96 {
            source.extend_from_slice(if x<48 {&red}else{&blue});
        }
    }
    let texture=renderer.import_memory(&source,Fourcc::Xrgb8888,(96,48).into(),false)?;
    let windows=[LogicalGpuWindow{texture:&texture,x:-32,y:32,width:64,height:32}];
    let background=[0,0,0];
    let outputs=[
        (1,-128,128,96,120,[(95,background),(97,[0xd1,0x44,0x25]),(127,[0xd1,0x44,0x25])]),
        (2,0,192,144,180,[(0,[0x20,0x64,0xc9]),(46,[0x20,0x64,0xc9]),(48,background)]),
    ];
    for (id,logical_x,physical_width,physical_height,numerator,samples) in outputs {
        guard()?;
        let output=ScaledOutput{id,logical_x,logical_y:0,physical_width,physical_height,
            scale:OutputScale120::new(numerator)
                .map_err(|error|format!("offscreen mixed DPI scale: {error:?}"))?};
        let size=(physical_width as i32,physical_height as i32);
        let mut buffer=allocator.create_buffer(physical_width,physical_height,
            Fourcc::Abgr8888,&[Modifier::Linear])?;
        let mut target=renderer.bind(&mut buffer)?;
        let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
        frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
        draw_logical_output_scene(&mut frame,output,&windows)?;
        frame.finish()?.wait()?;
        for (x,wanted) in samples {
            let actual=sample_direct_gpu_pixel(&mut renderer,x,size.1/2)?;
            if !actual.into_iter().zip(wanted).all(|(a,b)|a.abs_diff(b)<=4) {
                return Err(format!("mixed DPI output {id} pixel {x}: {actual:?} expected {wanted:?}").into());
            }
        }
        guard()?;
        println!("MELANIA_NATIVE_MIXED_DPI_SEAM_OUTPUT_PIXELS id={id} scale120={numerator}");
    }
    println!("MELANIA_NATIVE_MIXED_DPI_OFFSCREEN_SEAM_PIXELS_PASS=true");
    Ok(())
}

/// Copy a retained image into an independently allocated compositor-owned
/// GBM DMA-BUF. The destination must be newly allocated, never alias a
/// client buffer or the active scanout. A completed GPU fence is mandatory.
/// This backing can survive EGL context replacement on the SAME GPU/FD
/// epoch, but not a device reset or loss of the underlying DRM allocation.
/// No client buffer release, CPU readback or KMS operation is performed.
pub fn copy_gpu_recovery_backing(
    renderer:&mut GlesRenderer,
    source:&smithay::backend::renderer::gles::GlesTexture,
    destination:&mut smithay::backend::allocator::dmabuf::Dmabuf,
)->Result<(),Box<dyn Error>> {
    use smithay::backend::{allocator::Buffer,renderer::Texture};
    let (w,h)=(source.width() as i32,source.height() as i32);
    crate::window_placement::retained_gpu_geometry(1,w,h)
        .ok_or("recovery GPU backing exceeds retained scene limits")?;
    let size=destination.size();
    if (size.w,size.h)!=(w,h) || destination.format().code!=Fourcc::Abgr8888 {
        return Err("invalid compositor-owned recovery DMA-BUF dimensions or format".into());
    }
    let rect=Rectangle::from_size((w,h).into());
    let src=Rectangle::from_size((f64::from(w),f64::from(h)).into());
    let mut target=renderer.bind(destination)?;
    let mut frame=renderer.render(&mut target,(w,h).into(),Transform::Normal)?;
    // Preserve transparency instead of flattening against the desktop.
    frame.clear(Color32F::new(0.0,0.0,0.0,0.0),&[rect])?;
    frame.render_texture_from_to(source,src,rect,&[rect],&[],
        Transform::Normal,1.0,None,&[])?;
    frame.finish()?.wait()?;
    Ok(())
}

/// Offscreen, same-device EGL recreation proof for GPU-owned DMA-BUF
/// backing. Two independent contexts: the first samples a real GBM source
/// into a separate backing, then all original source/context objects are
/// dropped. The second imports only the compositor-owned backing.
/// This is NOT a physical GPU reset or proof of client session resume.
pub fn verify_gpu_recovery_backing_offscreen(
    card:DrmDeviceFd,mut guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    use smithay::backend::renderer::{ImportDma,Texture};
    guard()?;
    let backing={
        let gbm=GbmDevice::new(card.clone())?;
        let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
            GbmBufferFlags::RENDERING));
        let mut source=allocator.create_buffer(64,64,Fourcc::Abgr8888,&[Modifier::Linear])?;
        let mut backing=allocator.create_buffer(64,64,Fourcc::Abgr8888,&[Modifier::Linear])?;
        let display=unsafe {EGLDisplay::new(gbm)}?;
        let context=EGLContext::new(&display)?;
        let mut renderer=unsafe {GlesRenderer::new(context)}?;
        let rect=Rectangle::from_size((64,64).into());
        {
            let mut target=renderer.bind(&mut source)?;
            let mut frame=renderer.render(&mut target,(64,64).into(),Transform::Normal)?;
            // Premultiplied half-alpha foreground.
            frame.clear(Color32F::new(0.5,0.25,0.0,0.5),&[rect])?;
            frame.finish()?.wait()?;
        }
        let texture=renderer.import_dmabuf(&source,None)?;
        copy_gpu_recovery_backing(&mut renderer,&texture,&mut backing)?;
        // Drop the sampled source texture before the original BO.
        drop(texture);
        drop(renderer);
        drop(source);
        backing
    };
    guard()?;
    {
        let gbm=GbmDevice::new(card.clone())?;
        let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
            GbmBufferFlags::RENDERING));
        let mut output=allocator.create_buffer(64,64,Fourcc::Abgr8888,&[Modifier::Linear])?;
        let display=unsafe {EGLDisplay::new(gbm)}?;
        let context=EGLContext::new(&display)?;
        let mut renderer=unsafe {GlesRenderer::new(context)}?;
        let texture=renderer.import_dmabuf(&backing,None)?;
        if (texture.width(),texture.height())!=(64,64) {
            return Err("reimported recovery backing has wrong size".into());
        }
        let rect=Rectangle::from_size((64,64).into());
        let src=Rectangle::from_size((64.0,64.0).into());
        let mut target=renderer.bind(&mut output)?;
        let mut frame=renderer.render(&mut target,(64,64).into(),Transform::Normal)?;
        // Over opaque blue: the recovered half-alpha foreground must
        // preserve alpha, not become opaque or be multiplied twice.
        frame.clear(Color32F::new(0.0,0.0,1.0,1.0),&[rect])?;
        frame.render_texture_from_to(&texture,src,rect,&[rect],&[],
            Transform::Normal,1.0,None,&[])?;
        frame.finish()?.wait()?;
        let actual=sample_direct_gpu_pixel(&mut renderer,32,32)?;
        let expected=[128u8,64,128];
        if !actual.into_iter().zip(expected).all(|(a,b)|a.abs_diff(b)<=5) {
            return Err(format!("GPU recovery backing alpha/color mismatch: {actual:?} expected {expected:?}").into());
        }
    }
    guard()?;
    println!("MELANIA_NATIVE_GPU_RECOVERY_DMABUF_SAME_DEVICE_PIXELS_PASS=true");
    Ok(())
}

/// Explicit disposable-VM multi-CRTC GPU smoke. Unlike the retained
/// Wayland scene this draws test colors, not application content. Require
/// two genuinely active independent outputs; never simulate extra CRTCs.
/// The caller pumps libseat/udev and verifies the device identity through
/// guard before every submission, receipt and rollback.
/// Exact color oracle for this synthetic scene. Avoid sampling filtering
/// boundaries or deriving the expected pixels with the compositor projection.
fn qemu_mixed_dpi_scanout_samples(
    output:crate::output_scale::ScaledOutput,window_x:i32,seam:i32,pattern:u8,
)->Result<[(i32,i32,[u8;3]);4],&'static str> {
    let (a,b)=match pattern {
        0=>([0xe0,0x80,0x20],[0x20,0x90,0xe0]),
        1=>([0x20,0x90,0xe0],[0xe0,0x80,0x20]),
        2=>([0xb0,0x24,0xa0],[0xc0,0xcc,0x44]),
        _=>return Err("unexpected scanout oracle pattern"),
    };
    match (output.logical_x,output.scale.numerator()) {
        (0,120) => {
            let w=output.physical_width as i32;
            let bg=[20,71,166];
            let crosses=window_x==seam-80;
            // Last visible slice consists of alternating 10px stripes.
            Ok([(2,45,bg),(w-85,45,bg),(w-15,45,if crosses {a}else{bg}),
                (w-2,45,if crosses {b}else{bg})])
        },
        (origin,180) if origin==seam => {
            let bg=[46,166,64];
            let y=68; // within the first window and above the overlapping one
            match window_x-seam {
                -80=>Ok([(4,y,a),(22,y,b),(115,y,b),(124,y,bg)]),
                dx @ (10|80)=>{
                    let left=dx*3/2;
                    Ok([(left-4,y,bg),(left+6,y,a),(left+21,y,b),(left+244,y,bg)])
                },
                _=>Err("unexpected moving window x in mixed DPI scanout proof"),
            }
        },
        _=>Err("unexpected mixed DPI scanout position or scale"),
    }
}

/// A synchronous handoff from the disposable QEMU renderer. The callback
/// only runs with the matching scanout frame live and the LibSeat epoch
/// still valid. No DRM handle or renderer lifetime crosses this boundary.
pub struct QemuPresentedOutputScene<'a> {
    pub generation:u64,
    pub withdrawn:Option<u32>,
    pub client_redraw:Option<crate::continuous_redraw::PlannedSceneFrame>,
    pub layout:&'a crate::output_scale::ScaledDesktopLayout,
    pub modes:&'a crate::outputs::ActiveOutputModes,
    pub scene:&'a crate::retained_gpu_layout::RecoverableLogicalScene,
}

impl QemuPresentedOutputScene<'_> {
    pub fn assignment(&self,window_id:u64,previous:Option<u32>)
        ->Option<crate::output_scale::SurfaceOutputAssignment> {
        let window=self.scene.get(window_id)?;
        Some(if window.visible {
            self.layout.surface_output_assignment(window.rect.x,window.rect.y,
                window.rect.width as u32,window.rect.height as u32,previous)
        } else {
            crate::output_scale::SurfaceOutputAssignment::default()
        })
    }
}

pub fn qemu_multi_output_gpu_frames(
    card:DrmDeviceFd,
    scene:&mut crate::retained_gpu_layout::RecoverableLogicalScene,
    guard:impl FnMut()->Result<(),String>,
    on_presented:&mut QemuOutputPresented<'_>,
    seed_client:&mut QemuOutputClientSeed<'_>,
    verify_client_redraw:bool,
)->Result<(),Box<dyn Error>> {
    qemu_output_gpu_frames(card,scene,false,guard,on_presented,seed_client,verify_client_redraw)
}

pub fn qemu_surviving_output_gpu_frame(
    card:DrmDeviceFd,
    scene:&mut crate::retained_gpu_layout::RecoverableLogicalScene,
    guard:impl FnMut()->Result<(),String>,
    on_presented:&mut QemuOutputPresented<'_>,
)->Result<(),Box<dyn Error>> {
    qemu_output_gpu_frames(card,scene,true,guard,on_presented,&mut |_,_|Ok(None),false)
}

type QemuOutputPresented<'a>=dyn FnMut(QemuPresentedOutputScene<'_>)
    ->Result<Option<crate::continuous_kms_stream::DirectGpuFrame>,String>+'a;

type QemuOutputClientSeed<'a>=dyn FnMut(&[crate::output_scale::ScaledOutput],&crate::outputs::ActiveOutputModes)
    ->Result<Option<crate::owned_shm::OwnedClientPixels>,String>+'a;

fn qemu_output_gpu_frames(
    card:DrmDeviceFd,
    scene:&mut crate::retained_gpu_layout::RecoverableLogicalScene,
    survivor_only:bool,
    mut guard:impl FnMut()->Result<(),String>,
    on_presented:&mut QemuOutputPresented<'_>,
    seed_client:&mut QemuOutputClientSeed<'_>,
    verify_client_redraw:bool,
)->Result<(),Box<dyn Error>> {
    use rustix::event::{poll,PollFd,PollFlags};
    use crate::native_output_dispatch::{NativeMultiOutputFlips,MultiOutputSceneBarrier};
    guard()?;
    let (topology,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    if (survivor_only && topology.active.len()!=1) || (!survivor_only && topology.active.len()<2) {
        return Err("unexpected active CRTC inventory for QEMU scene proof".into());
    }
    crate::native_output_probe_plan::plan_active_output_probes(&topology)?;
    // The smoke uses mode-sized GBM buffers. A nonzero framebuffer viewport
    // needs a different allocation/modeset strategy; refuse it here.
    if timings.iter().any(|timing|timing.position!=(0,0)) {
        return Err("multi-output GPU smoke requires zero-offset CRTC viewports".into());
    }
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let mut swapchains=Vec::new();
    let mut buffers=Vec::new();
    let mut originals=Vec::new();
    for route in &topology.active {
        guard()?;
        let original=card.get_crtc(route.crtc)?;
        let timing=timings.iter().find(|t|t.crtc==route.crtc).ok_or("missing output timing")?;
        if original.framebuffer()!=Some(route.original_fb) ||
            original.mode()!=Some(timing.mode) || original.position()!=timing.position {
            return Err("multi-output original CRTC changed during allocation".into());
        }
        let exact=crate::outputs::exact_mode_key(&timing.mode)
            .ok_or("multi-output CRTC has invalid exact timing")?;
        println!("MELANIA_NATIVE_MULTI_OUTPUT_EXACT_MODE connector={} size={}x{} refresh_millihz={}",
            u32::from(route.connector),exact.width,exact.height,exact.refresh_millihz);
        let a=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
            Fourcc::Argb8888,&[Modifier::Linear])?;
        let b=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
            Fourcc::Argb8888,&[Modifier::Linear])?;
        let fa=framebuffer_from_dmabuf(&card,&gbm,&a,true,true)?;
        let fb=framebuffer_from_dmabuf(&card,&gbm,&b,true,true)?;
        let ids=[*fa.as_ref(),*fb.as_ref()];
        swapchains.push((route.connector,ids));
        originals.push((*route,original,ids));
        buffers.push((ids[0],a,fa));
        buffers.push((ids[1],b,fb));
    }
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    guard()?;
    // Pin the original topology again before constructing the dispatcher.
    let (current,current_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    crate::native_output_topology::verify_unchanged_scanout_epoch(
        &topology,&timings,&current,&current_timings)?;
    let trials=originals.iter().map(|(route,_,buffers)|
        crate::native_atomic_output_test::ActiveTarget{route:*route,owned_framebuffer:buffers[0]}
    ).collect::<Vec<_>>();
    let tested=crate::native_atomic_output_test::test_active_targets(&card,&trials,&mut guard)?;
    println!("MELANIA_NATIVE_ATOMIC_TARGETS_TEST_ONLY_PASS outputs={tested}");
    let mut flips=NativeMultiOutputFlips::capture_qemu(&card,&swapchains)?;
    let modes=flips.active_output_modes()?;
    if survivor_only {
        use crate::output_hotplug::{OutputTopology,RetainedPlacementRecovery,WindowRecovery};
        let output=*flips.scaled_layout().outputs().first().ok_or("lost surviving output")?;
        let left=output.logical_rect().ok_or("invalid surviving output extent")?;
        let id=left.id;
        let mut routing=OutputTopology::default();
        let placement=RetainedPlacementRecovery::stage(&routing,0,&[left],scene)
            .map_err(|e|format!("stage disconnected scene placement: {e:?}"))?;
        let moved=placement.candidate().get(1).ok_or("missing moved survivor window")?;
        let x=i32::try_from(left.width)?.checked_sub(160).ok_or("survivor window overflows")?;
        if x<5 || moved.rect.x!=x || moved.rect.y!=40 || !moved.visible ||
            placement.candidate().get(2).is_none_or(|window|window.visible) {
            return Err("survivor placement did not preserve the expected window state".into());
        }
        let textures=rebuild_logical_scene_textures(&mut renderer,placement.candidate())?;
        let windows=[LogicalGpuWindow {
            texture:textures.get(&1).ok_or("lost relocated texture")?,
            x,y:40,width:160,height:100,
        }];
        let (route,original,owned_fbs)=originals.pop().ok_or("missing survivor rollback")?;
        let mut rollback=Restore{card:&card,original,connector:route.connector,
            original_encoder:route.original_encoder,owned_fbs,submitted:false,
            restored:false,ownership_lost:false,persistent_master_fence:true};
        let work=(||->Result<(),Box<dyn Error>> {
            let mut observed=None;
            let issued=flips.render_dirty_outputs(1,Duration::from_secs(3),|rect,fb,_|{
                guard()?;
                let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb)
                    .ok_or("missing survivor GBM backbuffer")?;
                let draw=(||->Result<(),Box<dyn Error>>{
                    let size=(rect.physical_width as i32,rect.physical_height as i32);
                    let mut target=renderer.bind(buffer)?;
                    let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                    frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
                    draw_logical_output_scene(&mut frame,rect,&windows)?;
                    frame.finish()?.wait()?;
                    for (px,want) in [(x-4,[0,0,0]),(x+4,[0xe0,0x80,0x20]),(x+14,[0x20,0x90,0xe0])] {
                        let found=sample_direct_gpu_pixel(&mut renderer,px,45)?;
                        if !found.into_iter().zip(want).all(|(a,b)|a.abs_diff(b)<=4) {
                            return Err("survivor pixel oracle mismatch".into());
                        }
                    }
                    Ok(())
                })();
                draw.map_err(|e|e.to_string())?;
                guard()?;
                observed=Some(fb);
                rollback.submitted=true;
                Ok(())
            })?;
            if issued!=1 {return Err("survivor scanout did not queue exactly one frame".into());}
            let mut placement=placement.require_scanout(
                flips.presentation_epoch().ok_or("lost surviving DRM acquisition")?,
                1,[(id,route.crtc,observed.ok_or("survivor flip was not sampled")?)])
                .map_err(|e|format!("bind survivor KMS proof: {e:?}"))?;
            while !placement.ready() {
                guard()?;
                flips.check_deadlines(Instant::now())?;
                let mut fds=[PollFd::new(&card,PollFlags::IN)];
                poll(&mut fds,50)?;
                let flags=fds[0].revents();
                if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                    return Err("survivor scanout lost its DRM event FD".into());
                }
                guard()?;
                if !flags.contains(PollFlags::IN) {continue;}
                for receipt in flips.receive_ready()? {
                    placement.observe(flips.presentation_epoch(),&receipt)
                        .map_err(|e|format!("survivor receipt did not match its sampled framebuffer: {e:?}"))?;
                    println!("MELANIA_NATIVE_HOTPLUG_SURVIVOR_SCANOUT_ACK connector={id} fb={:?}",receipt.framebuffer);
                }
            }
            guard()?;
            if !flips.verify_quiescent_topology()? {
                return Err("survivor frame did not retire".into());
            }
            let placements=placement.publish(flips.presentation_epoch(),&mut routing,0,scene)
                .map_err(|e|format!("publish survivor geometry: {e:?}"))?;
            if !placements.iter().any(|entry|matches!(entry,
                WindowRecovery::Relocate{window,output} if window.id==1 && *output==id)) {
                return Err("survivor did not get the retained window".into());
            }
            guard()?;
            if on_presented(QemuPresentedOutputScene {
                generation:1,withdrawn:None,client_redraw:None,layout:flips.scaled_layout(),modes:&modes,scene,
            })?.is_some() {
                return Err("survivor receipt cannot schedule a post-reconnect redraw".into());
            }
            Ok(())
        })();
        flips.revoke();
        drop(flips);
        if let Err(error)=guard() {
            rollback.ownership_lost=true;
            return work.and_then(|_|Err(error.into()));
        }
        let restored=rollback.restore();
        work?;
        restored?;
        println!("MELANIA_NATIVE_HOTPLUG_SURVIVOR_PIXELS_RESTORED=true");
        return Ok(());
    }
    // Exercise mixed DPI: logical positions follow scaled extents, not
    // GETCRTC framebuffer offsets. One patterned texture spans the seam.
    let mut logical=flips.scaled_layout().outputs().to_vec();
    logical.sort_unstable_by_key(|output|output.logical_x);
    let mut x=0i32;
    for (index,output) in logical.iter_mut().enumerate() {
        output.scale=crate::output_scale::OutputScale120::new(if index==0 {120}else{180})
            .map_err(|error|format!("smoke scale: {error:?}"))?;
        output.logical_x=x;
        x=x.checked_add(output.logical_rect().ok_or("invalid smoke layout")?.width as i32)
            .ok_or("smoke desktop width overflow")?;
    }
    let seam=logical[1].logical_x;
    flips.reconfigure_scaled_layout(logical)?;
    let recovering=scene.get(1).is_some();
    if !recovering {
        let pixels=if let Some(source)=seed_client(flips.scaled_layout().outputs(),&modes)? {
            guard()?;
            if (source.width,source.height,source.alpha)!=(320,200,crate::owned_shm::AlphaType::Opaque) {
                return Err("client SHM geometry does not match the scanout oracle".into());
            }
            source
        } else {
            let mut pattern=Vec::with_capacity(320*200*4);
            for _ in 0..200 {
                for x in 0..320 {
                    let bgra=if (x/20)%2==0 {[0x20,0x80,0xe0,0xff]}
                        else {[0xe0,0x90,0x20,0xff]};
                    pattern.extend_from_slice(&bgra);
                }
            }
            crate::owned_shm::OwnedClientPixels{width:320,height:200,
                alpha:crate::owned_shm::AlphaType::Opaque,data:pattern}
        };
        scene.upsert(1,crate::retained_gpu_layout::GpuRect{x:seam-80,y:40,width:160,height:100},
            pixels)?;
        // A second, differently sized texture overlaps the moving window.
        // Raise the first above it and preserve the non-default stack.
        scene.upsert(2,crate::retained_gpu_layout::GpuRect{x:seam+20,y:80,width:120,height:80},
            crate::owned_shm::OwnedClientPixels{width:120,height:80,
                alpha:crate::owned_shm::AlphaType::Opaque,
                data:[0x60,0xd0,0x30,0xff].repeat(120*80)})?;
        scene.raise(1)?;
    }
    let saved_x=scene.get(1).ok_or("missing retained proof window")?.rect.x;
    let second_window=scene.get(2).ok_or("missing second retained proof window")?;
    if recovering && (saved_x!=seam+80 || second_window.visible ||
        second_window.rect.x!=seam+20 ||
        scene.windows().iter().map(|w|w.id).collect::<Vec<_>>()!=[2,1]) {
        return Err("retained scene geometry, visibility or stack lost between DRM acquisitions".into());
    }
    let mut textures=rebuild_logical_scene_textures(&mut renderer,scene)?;
    if textures.len()!=2 {return Err("unexpected retained window inventory".into());}
    // Retain the same GPU texture across all three scene generations.
    // First it crosses the seam, then moves wholly onto the second output,
    // and finally moves locally. No client texture re-upload is needed.
    let first=flips.scaled_layout().outputs().iter().find(|o|o.logical_x==0)
        .ok_or("missing first logical output")?.id;
    let second=flips.scaled_layout().outputs().iter().find(|o|o.logical_x==seam)
        .ok_or("missing second logical output")?.id;
    let second_rect=flips.scaled_layout().logical().get(second).ok_or("missing second logical rect")?;
    if seam<160 || second_rect.width<260 || second_rect.height<180 {
        return Err("multi-output smoke requires room for a cross-monitor move".into());
    }
    if verify_client_redraw && !recovering {return Err("client redraw requires a recovered scene".into());}
    let positions=if verify_client_redraw {vec![saved_x,saved_x,seam-80,seam-80,seam+10,seam+80]}
        else if recovering {vec![saved_x,seam-80,seam+10,seam+80]}
        else {vec![saved_x,seam+10,seam+80]};
    let mut rollback=originals.into_iter().map(|(route,original,ids)|Restore{
        card:&card,original,connector:route.connector,original_encoder:route.original_encoder,
        owned_fbs:ids,submitted:false,restored:false,ownership_lost:false,persistent_master_fence:false,
    }).collect::<Vec<_>>();
    let work=(||->Result<(),Box<dyn Error>> {
        let mut previous:Option<i32>=None;
        let mut previous_visible=scene.get(2).ok_or("missing second window")?.visible;
        let last_generation=positions.len() as u64;
        let mut presented_buffers=std::collections::BTreeMap::new();
        let mut preferred_output=None;
        let mut pending_redraw:Option<crate::continuous_kms_stream::DirectGpuFrame>=None;
        let mut redraws=0u8;
        let mut shm_presenter=crate::native_shm_multi_presenter::NativeShmMultiPresenter::default();
        for (index,x) in positions.into_iter().enumerate() {
        let generation=index as u64+1;
        let replacement=pending_redraw.take();
        if replacement.is_some()!=(verify_client_redraw && matches!(generation,2|4)) {
            return Err("missing or misplaced post-reconnect client frame".into());
        }
        let epoch=flips.presentation_epoch().ok_or("lost multi-output presentation epoch")?;
        let staged=if let Some(job)=replacement {
            use crate::continuous_kms_stream::DirectGpuUpdate;
            let (ticket,role,update)=&job;
            let DirectGpuUpdate::Shm(source)=update else {
                return Err("post-reconnect update was not an ordinary direct SHM commit".into());
            };
            if *role!=1 || ticket.generation!=generation ||
                source.dimensions()!=(320,200) || !source.is_opaque() || source.bytes().len()!=320*200*4 {
                return Err("invalid replacement client SHM job".into());
            }
            let ticket=*ticket;
            if !scene.get(1).is_some_and(|window|(window.rect.x,window.rect.y)==(x,40)) {
                return Err("replacement client frame cannot move the retained role".into());
            }
            guard()?;
            let pending=crate::native_shm_output_scene::PreparedShmOutputUpdate::stage_direct(
                epoch,flips.scaled_layout(),scene,job,None)?;
            let image=pending.candidate().get(1).ok_or("missing prepared client pixels")?.pixels();
            let texture=renderer.import_memory(&image.data,Fourcc::Xrgb8888,(320,200).into(),false)?;
            textures.insert(1,texture);
            Some((ticket,pending))
        } else {None};
        let pattern=redraws+u8::from(staged.is_some());
        // Keep the control window hidden while presenting just the new
        // client buffer; all other synthetic scene generations are unchanged.
        let second_visible=if recovering && (generation==1 || staged.is_some()) {previous_visible}
            else {generation!=last_generation};
        if let Some(old)=previous.filter(|_|staged.is_none()) {
            flips.invalidate_logical(old,40,160,100);
            flips.invalidate_logical(x,40,160,100);
            if previous_visible!=second_visible {
                let rect=scene.get(2).ok_or("missing second window")?.rect;
                flips.invalidate_logical(rect.x,rect.y,rect.width as u32,rect.height as u32);
            }
        }
        let expected=if generation==1 {
            flips.scaled_layout().outputs().iter().map(|o|o.id).collect::<std::collections::BTreeSet<_>>()
        } else if previous.is_some_and(|old|old<seam) || x<seam {
            [first,second].into_iter().collect()
        } else {
            [second].into_iter().collect()
        };
        let dirty=flips.dirty_outputs().into_iter().collect::<std::collections::BTreeSet<_>>();
        if staged.as_ref().map_or(dirty!=expected,|(_,pending)|!dirty.is_empty() || pending.outputs()!=&expected) {
            return Err("unexpected multi-output damage inventory".into());
        }
        let direct_ticket=staged.as_ref().map(|(ticket,_)|*ticket);
        let mut barrier=MultiOutputSceneBarrier::new(generation,expected.iter().copied())?;
        let windows=scene.windows().iter().filter(|window|
            if window.id==2 {second_visible}else{window.visible}
        ).map(|window|{
            let texture=textures.get(&window.id).ok_or("missing rebuilt GPU texture")?;
            Ok::<_,&str>(LogicalGpuWindow{texture,
                x:if window.id==1 {x}else{window.rect.x},y:window.rect.y,
                width:window.rect.width as u32,height:window.rect.height as u32})
        }).collect::<Result<Vec<_>,_>>()?;
        let mut verified_pixels=std::collections::BTreeMap::new();
        let mut draw=|rect:crate::output_scale::ScaledOutput,fb|->Result<(),String>{
            let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb)
                .ok_or("unknown multi-output GBM back buffer")?;
            let size=(rect.physical_width as i32,rect.physical_height as i32);
            let result=(||->Result<(),Box<dyn Error>>{
                let mut target=renderer.bind(buffer)?;
                let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                let color=if rect.logical_x==0 {Color32F::new(0.08,0.28,0.65,1.0)}
                    else {Color32F::new(0.18,0.65,0.25,1.0)};
                frame.clear(color,&[Rectangle::from_size(size.into())])?;
                draw_logical_output_scene(&mut frame,rect,&windows)?;
                frame.finish()?.wait()?;
                // This is the exact BO submitted below, not a stand-in
                // offscreen target. The oracle is independent of projection.
                let samples=qemu_mixed_dpi_scanout_samples(rect,x,seam,pattern)?;
                for (px,py,wanted) in samples {
                    let actual=sample_direct_gpu_pixel(&mut renderer,px,py)?;
                    if !actual.into_iter().zip(wanted).all(|(a,b)|a.abs_diff(b)<=4) {
                        return Err(format!("scanout pixel mismatch connector={} generation={generation} framebuffer={fb:?} ({px},{py}): {actual:?} expected {wanted:?}",rect.id).into());
                    }
                }
                Ok(())
            })();
            result.map_err(|error|error.to_string())?;
            if verified_pixels.insert(rect.id,(fb,rect.scale.numerator())).is_some() {
                return Err("duplicate mixed DPI pixel proof for one output".into());
            }
            // Arm rollback even if a subsequent ioctl fails. No unowned
            // framebuffer is ever dropped before restoration is attempted.
            let entry=rollback.iter_mut().find(|r|r.owned_fbs.contains(&fb))
                .ok_or("missing multi-output rollback owner")?;
            entry.submitted=true;
            Ok(())
        };
        let count=if let Some((ticket,prepared))=staged {
            shm_presenter.submit_prepared(&mut flips,ticket,prepared,Duration::from_secs(3),
                &mut guard,|_,rect,fb,_|draw(rect,fb))?;
            expected.len()
        } else {
            flips.render_dirty_outputs(generation,Duration::from_secs(3),|rect,fb,_|{
                guard()?;
                draw(rect,fb)?;
                guard()
            })?
        };
        if count!=expected.len() {return Err("unexpected number of damaged outputs submitted".into());}
        let pending=flips.pending_generations().into_iter().collect::<std::collections::BTreeMap<_,_>>();
        if pending.len()!=expected.len() || expected.iter().any(|id|pending.get(id)!=Some(&generation)) {
            return Err("multi-output pending generation inventory mismatch".into());
        }
        let mut completed=std::collections::BTreeSet::new();
        let mut client_redraw=None;
        while completed!=expected {
            guard()?;
            if direct_ticket.is_some() {
                shm_presenter.check_deadline(&mut flips,Instant::now())?;
            } else {
                flips.check_deadlines(Instant::now())?;
            }
            let readable={
                let mut fds=[PollFd::new(&card,PollFlags::IN)];
                poll(&mut fds,100)?;
                let flags=fds[0].revents();
                if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                    return Err("multi-output DRM event FD lost".into());
                }
                flags.contains(PollFlags::IN)
            };
            guard()?;
            if !readable {continue;}
            let mut observe=|receipt:&crate::native_output_dispatch::MultiOutputFlipReceipt|->Result<(),String>{
                let id=u32::from(receipt.connector);
                if receipt.generation!=generation || !expected.contains(&id) || !completed.insert(id) {
                    return Err("duplicate or foreign multi-output receipt".into());
                }
                if !barrier.observe(receipt) {
                    return Err("multi-output scene receipt rejected".into());
                }
                if presented_buffers.insert(id,receipt.framebuffer)==Some(receipt.framebuffer) {
                    return Err("multi-output renderer reused its visible front buffer".into());
                }
                let Some((verified_fb,scale))=verified_pixels.remove(&id) else {
                    return Err("scanout receipt has no mixed DPI pixel proof".into());
                };
                if verified_fb!=receipt.framebuffer {
                    return Err("mixed DPI checked framebuffer was not presented".into());
                }
                println!("MELANIA_NATIVE_MULTI_OUTPUT_SCANOUT_PIXELS connector={id} scale120={scale} fb={verified_fb:?} generation={generation}");
                println!("MELANIA_NATIVE_MULTI_OUTPUT_GPU_ACK connector={} crtc={:?} fb={:?} generation={}",
                    id,receipt.crtc,receipt.framebuffer,generation);
                Ok(())
            };
            if direct_ticket.is_some() {
                client_redraw=shm_presenter.on_drm_readable_with(&mut flips,scene,&mut guard,&mut observe)?;
            } else {
                for receipt in flips.receive_ready()? {observe(&receipt)?;}
            }
        }
        if client_redraw!=direct_ticket || shm_presenter.pending().is_some() {
            return Err("missing exact completed multi-output SHM ticket".into());
        }
        if !verified_pixels.is_empty() || completed!=expected || !barrier.ready() || !flips.pending_generations().is_empty() {
            return Err("multi-output generation not fully confirmed".into());
        }
        // No changes after the last ACK: no renderer callback or page flip.
        let idle=flips.render_dirty_outputs(generation,Duration::from_secs(3),|_,_,_|
            Err("clean output unexpectedly rendered".into()))?;
        if idle!=0 {return Err("clean multi-output scene submitted redundant flips".into());}
        println!("MELANIA_NATIVE_MULTI_OUTPUT_GPU_GENERATION_ACK={} outputs={}",generation,count);
        // A newly copied client image and its geometry are one scene
        // transaction. The old visible backing survives a failed present.
        if client_redraw.is_some() {
            guard()?;
            if generation==2 && completed.len()==1 && completed.contains(&second) {
                let fb=presented_buffers.get(&second).ok_or("missing verified client framebuffer")?;
                println!("MELANIA_NATIVE_HOTPLUG_CLIENT_REDRAW_KMS_ACK connector={second} fb={fb:?} generation={generation}");
            } else if generation==4 && completed.len()==2 && completed.contains(&first) && completed.contains(&second) {
                for connector in [first,second] {
                    let fb=presented_buffers.get(&connector).ok_or("missing verified spanning framebuffer")?;
                    println!("MELANIA_NATIVE_HOTPLUG_CLIENT_SPAN_KMS_ACK connector={connector} fb={fb:?} generation={generation}");
                }
            } else {
                return Err("new client framebuffer was not presented on every affected head".into());
            }
            redraws+=1;
        } else {
            scene.move_to(1,x,40)?;
            scene.set_visible(2,second_visible)?;
        }
        let presented=QemuPresentedOutputScene {
            generation,withdrawn:None,client_redraw,layout:flips.scaled_layout(),modes:&modes,scene,
        };
        let assignment=presented.assignment(1,preferred_output.or(Some(first)))
            .ok_or("missing confirmed mixed DPI window")?;
        let also_left=x<seam;
        let mut want=if also_left {vec![first,second]} else {vec![second]};
        want.sort_unstable();
        let wanted_head=if also_left && preferred_output!=Some(second) {(first,120)}
            else {(second,180)};
        let got=assignment.preferred.map(|(id,scale)|(id,scale.numerator()));
        if assignment.entered!=want || got!=Some(wanted_head) {
            return Err("wrong confirmed client scale at the mixed DPI seam".into());
        }
        preferred_output=assignment.preferred.map(|(id,_)|id);
        println!("MELANIA_NATIVE_MIXED_DPI_CONFIRMED_ASSIGNMENT generation={generation} head={} scale120={} entered={}",
            wanted_head.0,wanted_head.1,assignment.entered.len());
        if recovering && generation==1 {
            println!("MELANIA_NATIVE_MULTI_OUTPUT_RETAINED_SCENE_RESTORED x={x} windows=2 hidden=1 stack=2,1");
        }
        guard()?;
        pending_redraw=on_presented(presented)?;
        if pending_redraw.is_some()!=(verify_client_redraw && matches!(generation,1|3)) {
            return Err("client redraw did not follow the confirmed reconnect or spanning move".into());
        }
        previous_visible=second_visible;
        previous=Some(x);
        }
        if redraws!=if verify_client_redraw {2}else{0} {return Err("missing post-reconnect redraw proof".into());}
        // The two kernel CRTCs remain acquired. Remove the right head
        // only from the desktop layout and render its actual CRTC blank.
        // This exercises retained-scene recovery on real scanout without
        // pretending that a physical connector was unplugged.
        if topology.active.len()==2 {
            use crate::output_hotplug::{OutputTopology,RetainedPlacementRecovery,WindowRecovery};
            let left=flips.scaled_layout().logical().get(first).ok_or("lost surviving logical output")?;
            let right=flips.scaled_layout().logical().get(second).ok_or("lost withdrawn logical output")?;
            let mut routing=OutputTopology::default();
            routing.replace_all(&[left,right]).map_err(|e|format!("retained recovery baseline: {e:?}"))?;
            let generation=last_generation+1;
            let plan=RetainedPlacementRecovery::stage(&routing,last_generation,&[left],scene)
                .map_err(|e|format!("stage retained topology recovery: {e:?}"))?;
            let moved=plan.candidate().get(1).ok_or("relocated window missing")?;
            if !moved.visible || (moved.rect.x,moved.rect.y)!=(seam-160,40) ||
                plan.candidate().get(2).is_none_or(|window|window.visible) ||
                !std::ptr::eq(moved.pixels(),scene.get(1).ok_or("missing original window")?.pixels()) {
                return Err("retained placement changed pixels, visibility or expected geometry".into());
            }
            // Render from the already-uploaded patterned texture. The
            // last pre-transition frame is still visible until real flips.
            let windows=[LogicalGpuWindow{
                texture:textures.get(&1).ok_or("missing recovery texture")?,
                x:moved.rect.x,y:moved.rect.y,width:160,height:100,
            }];
            for d in [left,right] {flips.invalidate_logical(d.x,d.y,d.width,d.height);}
            let mut samples=std::collections::BTreeMap::new();
            let count=flips.render_dirty_outputs(generation,Duration::from_secs(3),|rect,fb,_|{
                guard()?;
                let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb)
                    .ok_or("missing topology-recovery GBM buffer")?;
                let size=(rect.physical_width as i32,rect.physical_height as i32);
                let result=(||->Result<(),Box<dyn Error>>{
                    let mut target=renderer.bind(buffer)?;
                    let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                    frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
                    if rect.id==first {draw_logical_output_scene(&mut frame,rect,&windows)?;}
                    frame.finish()?.wait()?;
                    // Left: first patterned stripe at the relocated x.
                    // Right: old first stripe (seam+80 logical) must be black.
                    let (x,y,wanted)=if rect.id==first {(seam-156,45,match redraws {2=>[0xb0,0x24,0xa0],1=>[0x20,0x90,0xe0],_=>[0xe0,0x80,0x20]})}
                        else if rect.id==second {(126,68,[0,0,0])}
                        else {return Err("unexpected recovery output".into());};
                    let actual=sample_direct_gpu_pixel(&mut renderer,x,y)?;
                    if !actual.into_iter().zip(wanted).all(|(a,b)|a.abs_diff(b)<=4) {
                        return Err(format!("retained recovery pixels connector={} {actual:?} expected {wanted:?}",rect.id).into());
                    }
                    Ok(())
                })();
                result.map_err(|e|e.to_string())?;
                guard()?;
                if samples.insert(rect.id,fb).is_some() {return Err("duplicate topology-recovery scanout".into());}
                rollback.iter_mut().find(|r|r.owned_fbs.contains(&fb))
                    .ok_or("missing recovery rollback owner")?.submitted=true;
                Ok(())
            })?;
            if count!=2 {return Err("logical withdrawal did not redraw both real CRTCs".into());}
            let fronts=samples.into_iter().map(|(id,fb)|{
                let route=topology.active.iter().find(|route|u32::from(route.connector)==id)
                    .ok_or("sampled recovery framebuffer was not on an acquired CRTC")?;
                Ok::<_,&str>((id,route.crtc,fb))
            }).collect::<Result<Vec<_>,_>>()?;
            let mut plan=plan.require_scanout(
                flips.presentation_epoch().ok_or("lost diagnostic DRM acquisition")?,
                generation,fronts)
                .map_err(|e|format!("bind retained recovery scanout proof: {e:?}"))?;
            while !plan.ready() {
                guard()?;
                flips.check_deadlines(Instant::now())?;
                let mut fds=[PollFd::new(&card,PollFlags::IN)];
                poll(&mut fds,100)?;
                let flags=fds[0].revents();
                if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
                    return Err("topology-recovery DRM event FD lost".into());
                }
                guard()?;
                if !flags.contains(PollFlags::IN) {continue;}
                for receipt in flips.receive_ready()? {
                    let id=u32::from(receipt.connector);
                    plan.observe(flips.presentation_epoch(),&receipt)
                        .map_err(|e|format!("retained recovery received a foreign scanout: {e:?}"))?;
                    println!("MELANIA_NATIVE_RETAINED_LOGICAL_WITHDRAWAL_ACK connector={id} fb={:?} generation={generation}",
                        receipt.framebuffer);
                }
            }
            guard()?;
            if !flips.verify_quiescent_topology()? || !flips.dirty_outputs().is_empty() {
                return Err("retained recovery lost verified topology before publication".into());
            }
            // Preserve the saved running scene for the surrounding VT
            // roundtrip; the isolated layout recovery owns its local copy.
            let mut diagnostic_scene=scene.clone();
            let recovered=plan.publish(flips.presentation_epoch(),&mut routing,last_generation,&mut diagnostic_scene)
                .map_err(|e|format!("publish retained diagnostic recovery: {e:?}"))?;
            if !matches!(recovered.iter().find(|change|matches!(change,
                WindowRecovery::Relocate{window,..} if window.id==1)),
                Some(WindowRecovery::Relocate {output,..}) if *output==first) ||
                routing.layout().outputs()!=[left] {
                return Err("retained topology receipt did not move onto surviving head".into());
            }
            let mut active_only=crate::output_scale::ScaledDesktopLayout::default();
            active_only.reconfigure(flips.scaled_layout().outputs().iter().copied()
                .filter(|output|output.id!=second).collect())
                .map_err(|e|format!("withdrawn desktop layout: {e:?}"))?;
            guard()?;
            if on_presented(QemuPresentedOutputScene {
                generation,withdrawn:Some(second),client_redraw:None,layout:&active_only,modes:&modes,scene:&diagnostic_scene,
            })?.is_some() {
                return Err("logical withdrawal cannot schedule a post-reconnect redraw".into());
            }
            println!("MELANIA_NATIVE_RETAINED_LOGICAL_WITHDRAWAL_GPU_PASS surviving={first} withdrawn={second}");
        }
        println!("MELANIA_NATIVE_MULTI_OUTPUT_RETAINED_TEXTURE_REUSED=true");
        guard()?;
        Ok(())
    })();
    flips.revoke();
    drop(flips);
    let mut restore_error=None;
    // Attempt every rollback independently while the original seat is
    // still valid. Never issue stale modesets after ownership is revoked.
    for entry in &mut rollback {
        if let Err(error)=guard() {
            entry.ownership_lost=true;
            restore_error.get_or_insert(error);
            continue;
        }
        if let Err(error)=entry.restore() {
            restore_error.get_or_insert(error.to_string());
        }
    }
    work?;
    if let Some(error)=restore_error {return Err(error.into());}
    println!("MELANIA_NATIVE_MULTI_OUTPUT_GPU_PROOF_PASS outputs={}",topology.active.len());
    Ok(())
}

#[path="native_gbm_multi_worker.rs"]
mod multi_worker;
pub use multi_worker::{QemuLiveModeEvent,QemuLiveModeLane,QemuLiveModeNotice,QemuLiveWithdrawalNotice,QemuMultiShmReady,QemuVerifiedOutput,run_qemu_multi_shm_worker};

#[path="native_gbm_dual_wake.rs"]
mod dual_wake;
pub use dual_wake::{qemu_protect_dual_after_system_sleep,QemuDualWakeReplay};

#[path="native_gbm_ordinary_dual.rs"]
mod ordinary_dual;
pub use ordinary_dual::{qemu_ordinary_dual_optics,OrdinaryDualHead,OrdinaryDualPhase,BlackRoundtripPhase,ProtectedRoundtripContent,ObservedInjectedReplay};
/// Diagnostic-only private observer barrier; no device is opened by default.
pub fn qemu_sleep_capture_barrier(expected:u8,stage:&str)->Result<(),Box<dyn Error>> {
    use std::io::{Read,Write};
    use std::os::unix::fs::OpenOptionsExt;
    let mut proof=std::fs::OpenOptions::new().read(true).custom_flags(libc::O_NONBLOCK)
        .open("/dev/virtio-ports/org.melania.qemu.sleep-proof")?;
    println!("MELANIA_NATIVE_SLEEP_{stage}_AWAITING_QMP=true");
    std::io::stdout().flush()?;
    let end=Instant::now()+Duration::from_secs(8);
    let mut bytes=[0u8;2];
    loop {
        match proof.read(&mut bytes) {
            Ok(1) if bytes[0]==expected=>break,
            Ok(0)=>{},
            Err(e) if matches!(e.kind(),std::io::ErrorKind::WouldBlock |
                                     std::io::ErrorKind::Interrupted)=>{},
            Ok(_)=>return Err("unexpected QEMU sleep capture barrier payload".into()),
            Err(e)=>return Err(e.into()),
        }
        if Instant::now()>=end {return Err("QEMU wake capture barrier timed out".into());}
        std::thread::park_timeout(Duration::from_millis(15));
    }
    println!("MELANIA_NATIVE_SLEEP_{stage}_QMP_CAPTURE_CONFIRMED=true");
    Ok(())
}
