//! Isolated two-CRTC wake producer. A distinct guest lane can replay a
//! verified retained scene after PAM, but never reopens ordinary input.
use super::*;
use crate::{
    native_output_dispatch::NativeMultiOutputFlips,
    native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch},
    native_presentation_guard::NativePresentationGuard,
    native_system_sleep::{QemuDualWakeKmsCohort,SleepEpoch,SystemSleepGate},
};
use std::num::NonZeroU64;

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum QemuDualReplayFrames {
    /// Historical test may run no redraw, or one redraw on the right.
    RightOnly,
    /// Separate simulated displays, with distinct original client roles.
    X11RightThenNativeLeft,
}
impl QemuDualReplayFrames {
    fn accepts(self,slot:u64,dma:bool,confirmed:[bool;2])->bool{
        match (self,slot,dma,confirmed) {
            (Self::RightOnly,2,_,[false,false])=>true,
            (Self::X11RightThenNativeLeft,2,false,[false,false])=>true,
            (Self::X11RightThenNativeLeft,1,true,[false,true])=>true,
            _=>false,
        }
    }
}

pub struct QemuDualWakeReplay<'a> {
    pub retain_live_background:bool,
    pub frames:QemuDualReplayFrames,
    pub scene:crate::retained_gpu_layout::ConfirmedShmReplay,
    pub cache:&'a crate::retained_gpu_layout::SharedShmRecovery,
    pub live:&'a crate::retained_gpu_layout::RetainedGpuLayout,
    pub observe: Box<dyn FnOnce(&dyn Fn()->bool,&mut QemuWakeRedraw<'_>)
        ->Result<(),Box<dyn Error>>+'a>,
}

// Resolve the pre-assigned retained role on the original dual layout.
// The scene must fit wholly on its own output. A window, connector label,
// or an overlapping damage rectangle cannot select the other scanout.
pub(super) fn confined_retained_output(
    outputs: &[crate::output_scale::ScaledOutput],
    slot: u64,
    rect: crate::retained_gpu_layout::GpuRect,
) -> Result<crate::output_scale::ScaledOutput, &'static str> {
    let [a, b] = outputs else { return Err("retained replay needs exactly two owned outputs"); };
    if a.id == b.id || a.logical_x == b.logical_x {
        return Err("retained replay output roles are ambiguous");
    }
    let (left, right) = if a.logical_x < b.logical_x { (*a, *b) } else { (*b, *a) };
    let (target, peer) = match slot {
        1 => (left, right),
        2 => (right, left),
        _ => return Err("retained replay found an unknown role"),
    };
    let width = u32::try_from(rect.width).map_err(|_| "invalid retained window width")?;
    let height = u32::try_from(rect.height).map_err(|_| "invalid retained window height")?;
    let mapping = target.logical_rect().ok_or("retained output has no valid geometry")?;
    if width == 0 || height == 0 || peer.logical_rect().is_none()
        || !mapping.contains(rect.x.into(), rect.y.into())
        || !mapping.contains(f64::from(rect.x) + f64::from(width) - 1.0,
                             f64::from(rect.y) + f64::from(height) - 1.0)
        || peer.physical_damage(rect.x, rect.y, width, height).is_some()
    {
        return Err("retained redraw must only touch its assigned output");
    }
    Ok(target)
}

pub fn qemu_protect_dual_after_system_sleep(
    fd:OwnedFd, expected:&QemuSleepRoute,
    gate:&mut SystemSleepGate, epoch:SleepEpoch, revoked:&NativePresentationGuard,
    eligible:impl Fn()->bool, observe:impl FnOnce()->Result<(),Box<dyn Error>>,
    credential:impl FnOnce()->Result<Option<crate::native_wake_auth::Password>,Box<dyn Error>>,
    replay:Option<QemuDualWakeReplay<'_>>,
)->Result<(),Box<dyn Error>> {
    let disposable=["/sys/class/dmi/id/sys_vendor","/sys/class/dmi/id/product_name"].iter()
        .filter_map(|path|std::fs::read_to_string(path).ok())
        .any(|value|["QEMU","Bochs","KVM"].iter().any(|name|value.contains(*name)));
    let dedicated=std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|path|path==std::path::Path::new("/dev/tty1"));
    if !disposable || !dedicated || !revoked.permanently_revoked() ||
        std::env::var("MELANIA_NATIVE_QEMU_DUAL_RETAINED_SLEEP").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err("dual protected wake requires a revoked bridge on the isolated QEMU VT".into());
    }
    crate::native_drm_master::verify_drm_master(fd.as_fd())?;
    let card=DrmDeviceFd::new(DeviceFd::from(fd));
    let mut guard=||->Result<(),String> {
        if !eligible() {return Err("dual protected wake lease is inactive".into());}
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|error|error.to_string())
    };
    guard()?;
    expected.0.single_active()?;
    let (active,timings)=inspect_stable_active_outputs_with_timings(&card)?;
    verify_unchanged_scanout_epoch(&expected.0,&expected.1,&active,&timings)?;
    crate::native_atomic_output_test::with_qemu_secondary_output(&card,&mut guard,false,false,
        |guard|render_black_cohort(&card,gate,epoch,revoked,guard,observe,credential,replay))?;
    guard()?;
    let (active,timings)=inspect_stable_active_outputs_with_timings(&card)?;
    verify_unchanged_scanout_epoch(&expected.0,&expected.1,&active,&timings)?;
    guard()?;
    println!("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_CONSOLE_RESTORED=true");
    Ok(())
}

// Warm the exact scanout render target and both SHM texture variants
// without asking for retained pixels. This helper has no DRM card, KMS
// handle, client credentials, replay token, ordinary input, or scene.
fn warm_x11_black_replay_target(
    renderer:&mut GlesRenderer, buffer:&mut smithay::backend::allocator::dmabuf::Dmabuf,
    output:crate::output_scale::ScaledOutput,
)->Result<(),Box<dyn Error>> {
    let neutral=[0u8;16*16*4];
    let opaque=renderer.import_memory(&neutral,Fourcc::Xrgb8888,(16,16).into(),false)?;
    let alpha=renderer.import_memory(&neutral,Fourcc::Argb8888,(16,16).into(),false)?;
    let size=(output.physical_width as i32,output.physical_height as i32);
    let mut target=renderer.bind(buffer)?;
    let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
    frame.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])?;
    draw_logical_output_scene(&mut frame,output,&[
        LogicalGpuWindow{texture:&opaque,x:output.logical_x,y:output.logical_y,width:16,height:16},
        LogicalGpuWindow{texture:&alpha,x:output.logical_x,y:output.logical_y,width:16,height:16},
    ])?;
    frame.finish()?.wait()?;
    Ok(())
}

fn render_black_cohort(
    card:&DrmDeviceFd,gate:&mut SystemSleepGate,epoch:SleepEpoch,revoked:&NativePresentationGuard,
    guard:&mut dyn FnMut()->Result<(),String>, observe:impl FnOnce()->Result<(),Box<dyn Error>>,
    credential:impl FnOnce()->Result<Option<crate::native_wake_auth::Password>,Box<dyn Error>>,
    replay:Option<QemuDualWakeReplay<'_>>,
)->Result<(),Box<dyn Error>> {
    guard()?;
    let (baseline,timings)=inspect_stable_active_outputs_with_timings(card)?;
    let cohort=QemuDualWakeKmsCohort::pin(baseline.clone(),timings.clone())
        .map_err(|e|format!("dual wake timing pin: {e:?}"))?;
    let budget=baseline.active.iter().map(|r|u64::from(r.width)*u64::from(r.height)*8).sum::<u64>();
    if budget>64*1024*1024 {return Err("dual protected wake exceeds its 64 MiB image budget".into());}
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let mut buffers=Vec::new();
    let mut swapchains=Vec::new();
    let mut rollback=Vec::new();
    for route in &baseline.active {
        guard()?;
        let original=card.get_crtc(route.crtc)?;
        let timing=timings.iter().find(|t|t.crtc==route.crtc).ok_or("lost pinned wake timing")?;
        if original.framebuffer()!=Some(route.original_fb) ||
            original.mode()!=Some(timing.mode) || original.position()!=timing.position {
            return Err("wake CRTC changed while allocating black scanouts".into());
        }
        let mut slots=Vec::new();
        for _ in 0..2 {
            let buffer=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
                Fourcc::Argb8888,&[Modifier::Linear])?;
            let resource=framebuffer_from_dmabuf(card,&gbm,&buffer,true,true)?;
            let id=*resource.as_ref();
            slots.push(id);
            buffers.push((id,buffer,resource));
        }
        let ids:[framebuffer::Handle;2]=slots.try_into().map_err(|_|"missing exact wake swapchain")?;
        swapchains.push((route.connector,ids));
        rollback.push(Restore{card,original,connector:route.connector,original_encoder:route.original_encoder,
            submitted:false,restored:false,ownership_lost:false,persistent_master_fence:true,owned_fbs:ids});
    }
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let mut renderer=unsafe {GlesRenderer::new(EGLContext::new(&display)?)}?;
    let (active,modes)=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&baseline,&timings,&active,&modes)?;
    guard()?;
    let mut flips=NativeMultiOutputFlips::capture_qemu(card,&swapchains)?;
    let work=(||->Result<(),Box<dyn Error>> {
        let (generation,routes)=cohort.admission();
        let (local,target)=gate.qemu_fresh_authenticated_dual_wake(epoch,revoked,true,generation,routes)
            .map_err(|e|format!("dual wake fresh presentation gate: {e:?}"))?;
        let frame=NonZeroU64::MIN;
        let mut coverage=target.begin_black_coverage(frame);
        for route in &baseline.active {flips.invalidate_output(route.connector);}
        if flips.render_projected_dirty_outputs(frame.get(),Duration::from_secs(3),|mapping,fb,_|{
            guard()?;
            let output=mapping.native_head();
            let route=routes.iter().find(|r|r.connector.get()==output.id).ok_or("foreign black wake output")?;
            let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb).ok_or("lost owned black wake buffer")?;
            let size=(output.physical_width as i32,output.physical_height as i32);
            {
                let mut target=renderer.bind(buffer).map_err(|e|e.to_string())?;
                let mut draw=renderer.render(&mut target,size.into(),Transform::Normal).map_err(|e|e.to_string())?;
                draw.clear(Color32F::new(0.0,0.0,0.0,1.0),&[Rectangle::from_size(size.into())])
                    .map_err(|e|e.to_string())?;
                draw.finish().map_err(|e|e.to_string())?.wait().map_err(|e|e.to_string())?;
                verify_blackout_pixels(&mut renderer,size.0,size.1,true).map_err(|e|e.to_string())?;
            }
            coverage.stage(*route,fb.into()).map_err(|e|format!("stage black wake scanout: {e:?}"))?;
            rollback.iter_mut().find(|record|record.owned_fbs.contains(&fb))
                .ok_or("missing black wake rollback owner")?.submitted=true;
            guard()
        })?!=2 {return Err("both heads did not queue a fresh black wake scanout".into());}
        let mut receipts=Vec::new();
        while receipts.len()<2 {
            guard()?;
            flips.check_deadlines(Instant::now())?;
            if !super::multi_worker::drm_readable(card)? {continue;}
            for receipt in flips.receive_ready()? {
                coverage.record(receipt).map_err(|e|format!("black wake flip evidence: {e:?}"))?;
                receipts.push(receipt);
            }
        }
        let receipts=receipts.try_into().map_err(|_|"expected exactly two black wake flip receipts")?;
        guard()?;
        if !flips.verify_quiescent_topology()? {return Err("black wake scanout did not settle".into());}
        let (live,modes)=inspect_stable_active_outputs_with_timings(card)?;
        let admitted=cohort.verify_fronts(&live,&modes,receipts,frame)
            .map_err(|e|format!("black wake DRM timing/front readback: {e:?}"))?;
        guard()?;
        coverage.confirm(gate,&local,true,generation,admitted)
            .map_err(|e|format!("dual wake protection coverage: {e:?}"))?;
        if gate.allows_ordinary_input() || gate.permits_replayed_input(&local,true,generation) ||
            !revoked.permanently_revoked() {
            return Err("isolated black wake must not authorize input".into());
        }
        for receipt in receipts {
            println!("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_ACK connector={} crtc={} fb={} generation={}",
                u32::from(receipt.connector),u32::from(receipt.crtc),u32::from(receipt.framebuffer),receipt.generation);
        }
        println!("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_COVERAGE=true");
        // Keep both exact fronts owned until the independent observer has
        // sampled them. A successful barrier alone is not KMS evidence.
        observe()?;
        guard()?;
        if !flips.verify_quiescent_topology()? {
            return Err("black wake changed during independent capture".into());
        }
        let (live,modes)=inspect_stable_active_outputs_with_timings(card)?;
        cohort.verify_fronts(&live,&modes,receipts,frame)
            .map_err(|e|format!("dual wake post-capture DRM readback: {e:?}"))?;
        guard()?;
        println!("MELANIA_NATIVE_DUAL_SLEEP_PROTECTED_POST_CAPTURE_VERIFIED=true");
        if let Some(password)=credential()? {
            use crate::native_wake_auth::{AttemptStatus,Password,WakeAuthSupervisor};
            if std::env::var("MELANIA_NATIVE_QEMU_DUAL_RETAINED_PAM").as_deref()!=Ok("YES_DISPOSABLE_QEMU")
                || unsafe{libc::getuid()}==0 {
                return Err("dual protected PAM requires the isolated ordinary account".into());
            }
            let scope=gate.wake_auth_scope(&local,true,generation)
                .map_err(|e|format!("dual wake authentication scope: {e:?}"))?;
            let mut supervisor=WakeAuthSupervisor::default();
            // The verification closure mutably borrows the live topology.
            // Copy only the already verified output descriptors beforehand;
            // it still revalidates the live cohort around each warmup.
            let warm_x11=replay.as_ref().is_some_and(|proof|proof.retain_live_background);
            let warm_outputs=warm_x11.then(||flips.scaled_layout().outputs().to_vec());
            let mut still_protected=||->Result<(),Box<dyn Error>> {
                guard()?;
                if !flips.verify_quiescent_topology()? ||
                    gate.wake_auth_scope(&local,true,generation).ok()!=Some(scope) ||
                    gate.allows_ordinary_input() || gate.permits_replayed_input(&local,true,generation) ||
                    !revoked.permanently_revoked() {
                    return Err("dual wake PAM lost its protected presentation scope".into());
                }
                let (live,modes)=inspect_stable_active_outputs_with_timings(card)?;
                cohort.verify_fronts(&live,&modes,receipts,frame)
                    .map_err(|e|format!("dual wake PAM black front changed: {e:?}"))?;
                guard()?;
                Ok(())
            };
            // On slow TCG the uninitialized target import and lazy shader
            // paths can use the entire 2s authorized handoff window. Prime
            // only owned inactive BOs and synthetic black sources, while
            // live fronts and the no-input PAM scope stay protected.
            if let Some(outputs)=warm_outputs {
                let started=Instant::now();
                still_protected()?;
                for route in &live.active {
                    let output=*outputs.iter()
                        .find(|o|o.id==u32::from(route.connector)).ok_or("missing black warmup output")?;
                    let (_,slots)=swapchains.iter().find(|(id,_)|*id==route.connector)
                        .ok_or("missing black warmup swapchain")?;
                    if !slots.contains(&route.original_fb) {
                        return Err("black warmup front is not in the protected swapchain".into());
                    }
                    let pending=*slots.iter().find(|&&fb|fb!=route.original_fb)
                        .ok_or("no inactive black warmup target")?;
                    let (_,buffer,_)=buffers.iter_mut().find(|(fb,_,_)|*fb==pending)
                        .ok_or("inactive black warmup BO missing")?;
                    warm_x11_black_replay_target(&mut renderer,buffer,output)?;
                    still_protected()?;
                }
                println!("MELANIA_NATIVE_X11_REPLAY_BLACK_WARMUP_MS={}",started.elapsed().as_millis());
            }
            // The test account secret is hex. This deliberate non-hex
            // credential cannot equal it, and goes through the real PAM verifier.
            let wrong=Password::from_owned(vec![b'z';64].into_boxed_slice())
                .ok_or("invalid synthetic PAM denial canary")?;
            let mut auth=None;
            for (candidate,should_accept) in [(wrong,false),(password,true)] {
                still_protected()?;
                supervisor.begin(scope,candidate)?;
                let deadline=Instant::now()+Duration::from_secs(8);
                loop {
                    if Instant::now()>=deadline {return Err("dual wake PAM timed out".into());}
                    still_protected()?;
                    match supervisor.poll(scope) {
                        AttemptStatus::Waiting=>thread::sleep(Duration::from_millis(25)),
                        AttemptStatus::Denied if !should_accept=>{
                            println!("MELANIA_NATIVE_DUAL_SLEEP_PAM_DENIED_WITH_BLACK_FRONTS=true");
                            break;
                        }
                        AttemptStatus::Verified(receipt) if should_accept=>{
                            still_protected()?;
                            auth=Some(receipt);
                            println!("MELANIA_NATIVE_DUAL_SLEEP_PAM_ACCEPTED_WITH_BLACK_FRONTS=true");
                            break;
                        }
                        _=>return Err("dual wake PAM returned the wrong outcome".into()),
                    }
                }
            }
            still_protected()?;
            println!("MELANIA_NATIVE_DUAL_SLEEP_PAM_INPUT_STILL_BLOCKED=true");
            let auth=auth.ok_or("dual wake PAM lost its successful receipt")?;
            if let Some(replay)=replay {
                let background=if replay.retain_live_background {
                    super::multi_worker::live_multihead_background()
                } else {Color32F::new(27.0/255.0,33.0/255.0,58.0/255.0,1.0)};
                if std::env::var("MELANIA_NATIVE_QEMU_DUAL_REPLAY").as_deref()!=Ok("YES_DISPOSABLE_QEMU") {
                    return Err("missing isolated dual replay opt-in".into());
                }
                let staging_started=Instant::now();
                let snapshot={
                    let cache=replay.cache.lock().map_err(|_|"dual replay backing poisoned")?;
                    gate.begin_confirmed_scene_replay(&mut supervisor,auth,&local,true,generation,
                        &cache,replay.live,replay.scene).map_err(|e|format!("dual replay admission: {e:?}"))?;
                    gate.take_confirmed_scene_for_renderer(&local,true,generation,&cache,replay.live)
                        .map_err(|e|format!("dual replay scene handoff: {e:?}"))?.into_parts().0
                };
                if snapshot.windows().len()!=2 || snapshot.windows().iter().any(|w|!w.visible) {
                    return Err("dual wake replay requires the original two visible windows".into());
                }
                let outputs=flips.scaled_layout().outputs().to_vec();
                guard()?;
                if !flips.verify_quiescent_topology()? {
                    return Err("dual wake replay requires settled black fronts".into());
                }
                let (black,black_modes)=inspect_stable_active_outputs_with_timings(card)?;
                cohort.verify_fronts(&black,&black_modes,receipts,frame)
                    .map_err(|e|format!("dual replay lost black cohort: {e:?}"))?;
                // All further flips belong to a separate first-frame router.
                flips.revoke();
                let mut router=crate::native_drm_flip::DrmFlipEventRouter::default();
                router.bind_active_crtcs(&black.active.iter().map(|r|r.crtc).collect::<Vec<_>>())?;
                let textures=rebuild_logical_scene_textures(&mut renderer,&snapshot)?;
                if warm_x11 {
                    println!("MELANIA_NATIVE_X11_REPLAY_TEXTURES_READY_MS={}",staging_started.elapsed().as_millis());
                }
                let windows=snapshot.windows().iter().map(|window|{
                    Ok::<_,&str>(LogicalGpuWindow{
                        texture:textures.get(&window.id).ok_or("lost dual replay texture")?,
                        x:window.rect.x,y:window.rect.y,
                        width:window.rect.width as u32,height:window.rect.height as u32,
                    })
                }).collect::<Result<Vec<_>,_>>()?;
                let mut expected=black.clone();
                let mut submissions=Vec::new();
                // Paint both inactive BOs before changing even one live front.
                for route in &black.active {
                    guard()?;
                    let output=*outputs.iter().find(|o|o.id==u32::from(route.connector))
                        .ok_or("missing retained output mapping")?;
                    let (_,slots)=swapchains.iter().find(|(id,_)|*id==route.connector)
                        .ok_or("missing retained output swapchain")?;
                    if !slots.contains(&route.original_fb) {return Err("replay front not owned".into());}
                    let pending=*slots.iter().find(|&&fb|fb!=route.original_fb)
                        .ok_or("missing inactive replay framebuffer")?;
                    let (_,buffer,_)=buffers.iter_mut().find(|(fb,_,_)|*fb==pending)
                        .ok_or("missing replay DMA buffer")?;
                    let size=(i32::from(route.width),i32::from(route.height));
                    let mut target=renderer.bind(buffer)?;
                    let mut draw=renderer.render(&mut target,size.into(),Transform::Normal)?;
                    draw.clear(background,
                        &[Rectangle::from_size(size.into())])?;
                    draw_logical_output_scene(&mut draw,output,&windows)?;
                    draw.finish()?.wait()?;
                    let timing=*black_modes.iter().find(|t|t.crtc==route.crtc)
                        .ok_or("missing retained output timing")?;
                    let token=*routes.iter().find(|r|r.connector.get()==u32::from(route.connector))
                        .ok_or("missing retained replay route token")?;
                    submissions.push((token,*route,timing,pending));
                    if warm_x11 {
                        println!("MELANIA_NATIVE_X11_REPLAY_OUTPUTS_PAINTED={} ms={}",
                            submissions.len(),staging_started.elapsed().as_millis());
                    }
                }
                let (live,modes)=inspect_stable_active_outputs_with_timings(card)?;
                verify_unchanged_scanout_epoch(&black,&black_modes,&live,&modes)?;
                let guard=std::cell::RefCell::new(&mut *guard);
                if warm_x11 {
                    println!("MELANIA_NATIVE_X11_REPLAY_FIRST_QUEUE_READY_MS={}",staging_started.elapsed().as_millis());
                }
                for (i,(token,route,timing,pending)) in submissions.into_iter().enumerate() {
                    let allowed=crate::native_wake_scanout::present_first_wake_frame(card,&mut router,gate,
                        &local,generation,||guard.borrow_mut()().is_ok(),token,route,timing,pending)?;
                    if allowed!=(i==1) || gate.allows_ordinary_input() || !revoked.permanently_revoked() {
                        return Err("dual wake replay advanced before both live flips".into());
                    }
                    expected.active.iter_mut().find(|r|r.connector==route.connector)
                        .ok_or("missing replay coverage route")?.original_fb=pending;
                    println!("MELANIA_NATIVE_DUAL_SLEEP_REPLAY_ACK={} connector={} crtc={} old_fb={} fb={}",
                        i+1,u32::from(route.connector),u32::from(route.crtc),
                        u32::from(route.original_fb),u32::from(pending));
                }
                let redrawn=std::cell::Cell::new([None::<(connector::Handle,framebuffer::Handle)>;2]);
                let verify_replay=||->Result<(),Box<dyn Error>> {
                    guard.borrow_mut()()?;
                    let (live,modes)=inspect_stable_active_outputs_with_timings(card)?;
                    let mut fronts=expected.clone();
                    for (connector,front) in redrawn.get().into_iter().flatten() {
                        fronts.active.iter_mut().find(|r|r.connector==connector)
                            .ok_or("lost authenticated redraw route")?.original_fb=front;
                    }
                    verify_unchanged_scanout_epoch(&fronts,&black_modes,&live,&modes)?;
                    guard.borrow_mut()()?;
                    Ok(())
                };
                verify_replay()?;
                if !gate.permits_replayed_input(&local,true,generation) ||
                    gate.allows_ordinary_input() || !revoked.permanently_revoked() {
                    return Err("scoped probe lacks both authenticated fronts or lost its revoked guard".into());
                }
                // The gate can revoke itself when checking permission.
                // Keep that mutation scoped to this synchronous diagnostic;
                // never lend a mutable borrow across input or redraw calls.
                let scoped_gate=std::cell::RefCell::new(&mut *gate);
                let eligible=|| {
                    let Ok(mut gate)=scoped_gate.try_borrow_mut() else {return false;};
                    if verify_replay().is_err() || !revoked.permanently_revoked() ||
                        gate.allows_ordinary_input() {
                        gate.fail_closed();
                        return false;
                    }
                    gate.permits_replayed_input(&local,true,generation)
                };
                let mut redraw=|slot,image:QemuWakeImage,
                                capture:&mut dyn FnMut()->Result<(),Box<dyn Error>>|
                    ->Result<(),Box<dyn Error>> {
                    use rustix::event::{poll,PollFd,PollFlags};
                    let client_dma=matches!(&image,QemuWakeImage::Dmabuf(_));
                    if !replay.frames.accepts(slot,client_dma,redrawn.get().map(|front|front.is_some())) || !eligible() {
                        return Err("dual wake frame is not the next original scoped role or transport".into());
                    }
                    let previous=snapshot.get(slot).filter(|window|window.visible)
                        .ok_or("dual redraw lost its retained window")?;
                    let rect=previous.rect;
                    let output=confined_retained_output(&outputs,slot,rect)?;
                    let route=expected.active.iter().find(|r|u32::from(r.connector)==output.id)
                        .ok_or("retained output lost its verified DRM route")?;
                    let (_,slots)=swapchains.iter().find(|(id,_)|*id==route.connector)
                        .ok_or("right redraw has no owned swapchain")?;
                    if !slots.contains(&route.original_fb) ||
                        !router.ready_for_first_wake_flip(route.crtc) {
                        return Err("right redraw has a foreign front or busy event route".into());
                    }
                    let pending=*slots.iter().find(|&&fb|fb!=route.original_fb)
                        .ok_or("right redraw lacks an owned inactive buffer")?;
                    let (_,buffer,_)=buffers.iter_mut().find(|(fb,_,_)|*fb==pending)
                        .ok_or("missing owned redraw DMA buffer")?;
                    let replacement=match image {
                        QemuWakeImage::Shm(pixels)=>{
                            let update=pixels.into_owned_pixels();
                            let old=previous.pixels();
                            if (update.width,update.height,update.alpha)!=(old.width,old.height,old.alpha) ||
                                update.data==old.data {
                                return Err("dual redraw requires changed pixels in the retained shape".into());
                            }
                            let mut next=snapshot.clone();
                            next.upsert(slot,rect,update)?;
                            import_recovered_window_texture(&mut renderer,next.get(slot)
                                .ok_or("right redraw lost its staged SHM backing")?)?
                        }
                        QemuWakeImage::Dmabuf(dmabuf)=>{
                            use smithay::backend::allocator::Buffer as _;
                            let size=dmabuf.size();
                            if size.w!=rect.width || size.h!=rect.height {
                                return Err("fresh wake DMA-BUF does not match the retained window shape".into());
                            }
                            // Sample the original client-exported planes directly in
                            // the live KMS renderer, never through an owned SHM copy.
                            crate::native_client_dmabuf::import_client_dmabuf(&mut renderer,&dmabuf)?
                        }
                    };
                    let scene=snapshot.windows().iter().map(|w|{
                        let texture=if w.id==slot { &replacement } else {
                            textures.get(&w.id).ok_or("left retained texture missing during right redraw")?
                        };
                        Ok::<_,&str>(LogicalGpuWindow{texture,x:w.rect.x,y:w.rect.y,
                            width:w.rect.width as u32,height:w.rect.height as u32})
                    }).collect::<Result<Vec<_>,_>>()?;
                    {
                        let size=(i32::from(route.width),i32::from(route.height));
                        let mut target=renderer.bind(buffer)?;
                        let mut draw=renderer.render(&mut target,size.into(),Transform::Normal)?;
                        draw.clear(background,
                            &[Rectangle::from_size(size.into())])?;
                        draw_logical_output_scene(&mut draw,output,&scene)?;
                        draw.finish()?.wait()?;
                    }
                    if !eligible() || poll(&mut [PollFd::new(card,PollFlags::IN)],0)?!=0 {
                        return Err("right redraw lost the authenticated cohort or quiet event queue".into());
                    }
                    card.page_flip(route.crtc,pending,PageFlipFlags::EVENT,None)?;
                    router.arm_flip(route.crtc)?;
                    let vblank=crate::native_drm_flip::wait_for_kms_page_flip_routed(
                        card,route.crtc,Duration::from_secs(2),&mut router)?;
                    let mut fronts=redrawn.get();
                    let index=usize::try_from(slot.checked_sub(1).ok_or("lost redraw role index")?)?;
                    let target=fronts.get_mut(index).ok_or("foreign redraw index")?;
                    if target.is_some() {return Err("duplicate verified retained redraw".into());}
                    *target=Some((route.connector,pending));
                    redrawn.set(fronts);
                    verify_replay()?;
                    println!("MELANIA_NATIVE_DUAL_SLEEP_REDRAW_FLIP connector={} crtc={} old_fb={} fb={} vblank={vblank}",
                        u32::from(route.connector),u32::from(route.crtc),
                        u32::from(route.original_fb),u32::from(pending));
                    if client_dma {
                        println!("MELANIA_NATIVE_S3_DMA_KMS_FRONT_VERIFIED connector={} crtc={} old_fb={} fb={} vblank={vblank}",
                            u32::from(route.connector),u32::from(route.crtc),u32::from(route.original_fb),u32::from(pending));
                    }
                    capture()?;
                    verify_replay()?;
                    Ok(())
                };
                (replay.observe)(&eligible,&mut redraw)?;
                verify_replay()?;
                if replay.frames==QemuDualReplayFrames::X11RightThenNativeLeft &&
                    redrawn.get().iter().any(Option::is_none) {
                    return Err("combined protected wake did not visibly present both original client roles".into());
                }
                let gate=scoped_gate.into_inner();
                gate.fail_closed();
                if gate.permits_replayed_input(&local,true,generation) || gate.allows_ordinary_input() {
                    return Err("isolated dual wake replay reopened a real session".into());
                }
                println!("MELANIA_NATIVE_DUAL_SLEEP_REPLAY_VISUAL_VERIFIED_AND_REVOKED=true");
            } else if !supervisor.consume(auth,scope) {
                return Err("dual wake PAM receipt expired".into());
            }
        } else if replay.is_some() {
            return Err("dual wake replay requires real PAM".into());
        }
        Ok(())
    })();
    if work.is_err() {gate.fail_closed();}
    flips.revoke();
    drop(flips);
    let restored=(||->Result<(),Box<dyn Error>> {
        for entry in &mut rollback {
            guard()?;
            entry.restore()?;
        }
        guard()?;
        let (active,modes)=inspect_stable_active_outputs_with_timings(card)?;
        verify_unchanged_scanout_epoch(&baseline,&timings,&active,&modes)?;
        Ok(())
    })();
    if restored.is_err() {
        // With unknown ownership, neither Drop modesets nor RMFB is safe.
        for entry in &mut rollback {entry.ownership_lost=true;}
        std::mem::forget(buffers);
    }
    match (work,restored) {
        (Ok(()),Ok(()))=>Ok(()),
        (Err(error),Ok(()))|(Ok(()),Err(error))=>Err(error),
        (Err(error),Err(restore))=>Err(format!("{error}; dual black wake rollback: {restore}").into()),
    }
}

#[cfg(test)]
mod dual_wake_slot_tests {
    use super::*;
    use crate::{output_scale::{OutputScale120, ScaledOutput}, retained_gpu_layout::GpuRect};

    #[test]
    fn retained_roles_choose_distinct_outputs_independently_of_enumeration() {
        let left = ScaledOutput { id: 36, logical_x: 0, logical_y: 0,
            physical_width: 1280, physical_height: 800, scale: OutputScale120::new(120).unwrap() };
        let right = ScaledOutput { id: 43, logical_x: 1280, logical_y: 0,
            physical_width: 1536, physical_height: 1152, scale: OutputScale120::new(180).unwrap() };
        let a = GpuRect { x: 70, y: 90, width: 280, height: 180 };
        let b = GpuRect { x: 1350, y: 90, width: 280, height: 180 };
        let outputs = [right, left];
        assert_eq!(confined_retained_output(&outputs, 1, a).unwrap(), left);
        assert_eq!(confined_retained_output(&outputs, 2, b).unwrap(), right);
        assert!(confined_retained_output(&outputs, 1, b).is_err());
        assert!(confined_retained_output(&outputs, 2, a).is_err());
        let crossing = GpuRect { x: 1279, width: 2, ..a };
        assert!(confined_retained_output(&outputs, 1, crossing).is_err());
        assert!(confined_retained_output(&outputs, 2, crossing).is_err());
        assert!(confined_retained_output(&outputs, 0, a).is_err());
        assert!(confined_retained_output(&outputs, 1, GpuRect { width: 0, ..a }).is_err());
        assert!(confined_retained_output(&[left], 1, a).is_err());
        assert!(confined_retained_output(&[left, ScaledOutput { id: left.id, ..right }], 1, a).is_err());
        assert!(confined_retained_output(&[left, ScaledOutput { logical_x: 1279, ..right }],
            1, GpuRect { x: 1279, width: 1, ..a }).is_err());
    }
}

#[cfg(test)]
#[test]
fn combined_replay_routes_distinct_original_client_transports() {
    use QemuDualReplayFrames::{RightOnly,X11RightThenNativeLeft as Both};
    assert!(RightOnly.accepts(2,false,[false,false]));
    assert!(RightOnly.accepts(2,true,[false,false]));
    assert!(!RightOnly.accepts(1,true,[false,true]));
    assert!(!Both.accepts(1,true,[false,false]));
    assert!(!Both.accepts(2,true,[false,false]));
    assert!(Both.accepts(2,false,[false,false]));
    assert!(!Both.accepts(2,false,[false,true]));
    assert!(!Both.accepts(1,false,[false,true]));
    assert!(Both.accepts(1,true,[false,true]));
    for slot in 0..=3 {
        for dma in [false,true] {
            assert!(!Both.accepts(slot,dma,[true,true]));
        }
    }
}
