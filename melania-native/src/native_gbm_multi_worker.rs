//! Persistent SHM-only transport for two already active, independent DRM
//! heads. The bridge owns libseat/udev, the original DRM file, and the
//! Wayland resources. This worker owns swapchains for the acquired epoch.
use super::*;
use crate::{
    continuous_kms_stream::{DirectGpuFrame,DirectGpuUpdate},
    native_frame_order::FrameIdentity,
    native_output_dispatch::NativeMultiOutputFlips,
    native_persistent_frame_receive::{PersistentFrameRead,MAX_PARTIAL_FRAME_TIME},
    native_shm_multi_presenter::NativeShmMultiPresenter,
    output_scale::ScaledOutput,
    outputs::ActiveOutputModes,
    retained_gpu_layout::{GpuViewport,RecoverableLogicalScene,RetainedGpuLayout},
};
use rustix::event::{poll,PollFd,PollFlags};
use std::io;

pub struct QemuMultiShmReady {
    pub outputs:Vec<ScaledOutput>,
    pub modes:ActiveOutputModes,
    pub viewport:GpuViewport,
}

/// Wait at most one slice for actual DRM event readiness. Deadlines are
/// enforced by the dispatcher; lack of POLLIN is never a presentation.
fn drm_readable(card:&DrmDeviceFd)->Result<bool,Box<dyn Error>> {
    let mut fds=[PollFd::new(card,PollFlags::IN)];
    match poll(&mut fds,50) {
        Ok(_)=>{},
        Err(error) if error==rustix::io::Errno::INTR=>return Ok(false),
        Err(error)=>return Err(error.into()),
    }
    let flags=fds[0].revents();
    if flags.intersects(PollFlags::ERR|PollFlags::HUP|PollFlags::NVAL) {
        return Err("multihead DRM event source lost".into());
    }
    Ok(flags.contains(PollFlags::IN))
}

/// Consume the authenticated direct control header. The payload travels on
/// the separate bounded owned-SHM lane and must match all three identities.
fn frame_identity(header:&[u8;32],previous:Option<FrameIdentity>)
    ->Result<FrameIdentity,&'static str> {
    if &header[..4]!=b"MLG1" || header[28..]!=[0;4] {
        return Err("multihead worker accepts only direct zero-byte frames");
    }
    let read=|range:std::ops::Range<usize>|u64::from_le_bytes(
        header[range].try_into().expect("fixed direct header"));
    let identity=FrameIdentity::new(read(4..12),read(12..20),read(20..28));
    if identity.generation==0 || !identity.accepted_after(previous,true) {
        return Err("stale, invalid, or reordered multihead worker frame");
    }
    Ok(identity)
}

fn next_direct_frame(
    stream:&mut UnixStream,gpu:&std::sync::mpsc::Receiver<DirectGpuFrame>,
    previous:Option<FrameIdentity>,mut guard:impl FnMut()->io::Result<()>,
)->Result<Option<(FrameIdentity,DirectGpuFrame)>,Box<dyn Error>> {
    let mut header=[0u8;32];
    let Some(read)=PersistentFrameRead::begin_with_idle_guard(
        stream,&mut header,MAX_PARTIAL_FRAME_TIME,&mut guard)? else {return Ok(None);};
    let identity=frame_identity(&header,previous)?;
    read.read_payload_guarded(stream,&mut [],&mut guard)?;
    let limit=Instant::now().checked_add(Duration::from_secs(2)).ok_or("direct channel deadline overflow")?;
    let frame=receive_gpu_update_guarded(gpu,limit,&mut guard)?;
    let ticket=frame.0;
    if (ticket.ticket.epoch,ticket.ticket.sequence,ticket.generation)!=
        (identity.epoch,identity.sequence,identity.generation) {
        return Err("multihead SHM payload does not match the direct header".into());
    }
    Ok(Some((identity,frame)))
}

fn acknowledge(stream:&mut UnixStream,identity:FrameIdentity)->io::Result<()> {
    let mut ack=[0u8;29];
    ack[..4].copy_from_slice(b"MLA1");
    ack[4..12].copy_from_slice(&identity.epoch.to_le_bytes());
    ack[12..20].copy_from_slice(&identity.sequence.to_le_bytes());
    ack[20..28].copy_from_slice(&identity.generation.to_le_bytes());
    stream.write_all(&ack)?;
    stream.flush()
}

/// Only a disposable VM caller with an explicit dedicated seat may choose
/// this backend. The two heads must already be active; this function never
/// enables a connector or falls back to one. The existing native XDG shell
/// can use its normal direct transport, without QEMU frame-count ordinals.
pub fn run_qemu_multi_shm_worker(
    stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mut seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let vendor=std::fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=std::fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    let disposable=["QEMU","Bochs","KVM"].iter().any(|name|vendor.contains(*name)||model.contains(*name));
    let dedicated=std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|path|path==std::path::Path::new("/dev/tty1"));
    if !disposable || !dedicated || std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD").as_deref()!=Ok("YES_DISPOSABLE_QEMU")
        || std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err("multihead SHM worker requires explicit isolated QEMU and a dedicated VT".into());
    }
    match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP").as_deref() {
        Err(std::env::VarError::NotPresent)=>run_active_multi_shm(stream,card,gpu,ready,seat_guard),
        Ok("YES_DISPOSABLE_QEMU")=>crate::native_atomic_output_test::with_qemu_secondary_output(
            &card,&mut seat_guard,false,false,|guard|run_active_multi_shm(stream,card.clone(),gpu,ready,guard)),
        _=>Err("invalid disposable QEMU secondary output opt-in".into()),
    }
}

fn run_active_multi_shm(
    mut stream:UnixStream,card:DrmDeviceFd,
    gpu:std::sync::mpsc::Receiver<DirectGpuFrame>,
    ready:std::sync::mpsc::SyncSender<QemuMultiShmReady>,
    mut seat_guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    let mut guard=||->Result<(),String>{
        seat_guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(|error|error.to_string())
    };
    guard()?;
    let proof_pixels=match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("invalid isolated native XDG pixel oracle opt-in".into()),
    };
    stream.set_write_timeout(Some(Duration::from_secs(5)))?;
    let (topology,timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    if topology.active.len()!=2 || timings.iter().any(|timing|timing.position!=(0,0)) {
        return Err("multihead native SHM worker requires two independent heads with zero-offset CRTC framebuffers".into());
    }
    crate::native_output_probe_plan::plan_active_output_probes(&topology)?;
    let budget=topology.active.iter().map(|route|u64::from(route.width)*u64::from(route.height)*8).sum::<u64>();
    if budget>64*1024*1024 {
        return Err("disposable multihead swapchains exceed their 64 MiB lower-bound budget".into());
    }
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let mut swapchains=Vec::new();
    let mut buffers=Vec::new();
    let mut rollback=Vec::new();
    for route in &topology.active {
        guard()?;
        let original=card.get_crtc(route.crtc)?;
        let timing=timings.iter().find(|t|t.crtc==route.crtc).ok_or("missing owned CRTC timing")?;
        if original.framebuffer()!=Some(route.original_fb) ||
            original.mode()!=Some(timing.mode) || original.position()!=timing.position {
            return Err("multihead CRTC changed during initial capture".into());
        }
        let mut ids=Vec::new();
        for _ in 0..2 {
            let buffer=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
                Fourcc::Argb8888,&[Modifier::Linear])?;
            let fb=framebuffer_from_dmabuf(&card,&gbm,&buffer,true,true)?;
            let id=*fb.as_ref();
            ids.push(id);
            buffers.push((id,buffer,fb));
        }
        let ids:[framebuffer::Handle;2]=ids.try_into().map_err(|_|"missing exact two-slot swapchain")?;
        swapchains.push((route.connector,ids));
        rollback.push(Restore{card:&card,original,connector:route.connector,original_encoder:route.original_encoder,
            submitted:false,restored:false,ownership_lost:false,persistent_master_fence:true,owned_fbs:ids});
    }
    let display=unsafe {EGLDisplay::new(gbm)}?;
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let (current,current_timings)=crate::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
    crate::native_output_topology::verify_unchanged_scanout_epoch(&topology,&timings,&current,&current_timings)?;
    let targets=topology.active.iter().zip(&swapchains).map(|(route,(_,ids))|
        crate::native_atomic_output_test::ActiveTarget{route:*route,owned_framebuffer:ids[0]}).collect::<Vec<_>>();
    crate::native_atomic_output_test::test_active_targets(&card,&targets,&mut guard)?;
    let mut flips=NativeMultiOutputFlips::capture_qemu(&card,&swapchains)?;
    match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref() {
        Err(std::env::VarError::NotPresent)=>{},
        Ok("YES_DISPOSABLE_QEMU")=>{
            let mut heads=flips.scaled_layout().outputs().to_vec();
            heads.sort_unstable_by_key(|head|(head.logical_x,head.id));
            let (left,right)=heads.split_at_mut(1);
            right[0].logical_x=i32::try_from(left[0].logical_rect().ok_or("invalid left output extent")?.width)?;
            right[0].scale=crate::output_scale::OutputScale120::new(180)
                .map_err(|_|"invalid disposable mixed-head scale")?;
            flips.reconfigure_scaled_layout(heads)?;
        }
        _=>return Err("invalid isolated native XDG mixed-scale opt-in".into()),
    }
    let outputs=flips.scaled_layout().outputs().to_vec();
    let modes=flips.active_output_modes()?;
    let logical:Vec<_>=outputs.iter().map(|output|output.logical_rect().ok_or("invalid live logical extent"))
        .collect::<Result<_,_>>()?;
    if logical.iter().any(|head|head.x<0||head.y!=0) {
        return Err("initial native multihead SHM placement requires horizontal coordinates".into());
    }
    // Existing XDG placement uses one continuous work area. The shorter
    // output bounds the safe initial height; this never fakes a screen.
    let width=logical.iter().map(|head|i64::from(head.x)+i64::from(head.width)).max()
        .ok_or("no desktop extent")?;
    let height=logical.iter().map(|head|head.height).min().ok_or("no desktop height")?;
    let viewport=GpuViewport::new(i32::try_from(width)?,i32::try_from(height)?)?;
    let work=(||->Result<(),Box<dyn Error>>{
        let mut scene=RecoverableLogicalScene::default();
        let mut texture_source=RecoverableLogicalScene::default();
        let mut textures=std::collections::BTreeMap::new();
        let mut draw=|candidate:&RecoverableLogicalScene,output:ScaledOutput,fb,oracle:Option<(u64,u64)>|->Result<(),String>{
            let result=(||->Result<(),Box<dyn Error>>{
                textures.retain(|id,_|candidate.get(*id).is_some());
                for window in candidate.windows() {
                    let id=window.id;
                    if texture_source.get(id).is_some_and(|prior|std::ptr::eq(prior.pixels(),window.pixels()))
                        && textures.contains_key(&id) {continue;}
                    let image=window.pixels();
                    let texture=renderer.import_memory(&image.data,window.format(),
                        (i32::try_from(image.width)?,i32::try_from(image.height)?).into(),false)?;
                    textures.insert(id,texture);
                }
                texture_source=candidate.clone();
                let windows=candidate.windows().iter().filter(|window|window.visible).map(|window|{
                    let texture=textures.get(&window.id).ok_or("missing persistent SHM texture")?;
                    let rect=window.rect;
                    Ok::<_,&str>(LogicalGpuWindow{texture,x:rect.x,y:rect.y,
                        width:rect.width as u32,height:rect.height as u32})
                }).collect::<Result<Vec<_>,_>>()?;
                let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb).ok_or("unknown multihead buffer")?;
                let size=(output.physical_width as i32,output.physical_height as i32);
                let mut target=renderer.bind(buffer)?;
                let mut frame=renderer.render(&mut target,size.into(),Transform::Normal)?;
                frame.clear(Color32F::new(0.08,0.12,0.18,1.0),&[Rectangle::from_size(size.into())])?;
                draw_logical_output_scene(&mut frame,output,&windows)?;
                frame.finish()?.wait()?;
                if let Some((sequence,role))=oracle {
                    let window=candidate.get(role).ok_or("missing client role for real scanout pixel check")?;
                    let rect=window.rect;
                    if output.scale.numerator()==180 && sequence>=4 && role==2 {
                        let expect=(output.scale.physical_extent(rect.width as u32),
                            output.scale.physical_extent(rect.height as u32));
                        if expect!=(Some(u32::try_from(window.pixels().width)?),Some(u32::try_from(window.pixels().height)?)) {
                            return Err("native 150% output did not receive full-density client pixels".into());
                        }
                        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_DENSE sequence={sequence} scale120=180 source={}x{} logical={}x{}",
                            window.pixels().width,window.pixels().height,rect.width,rect.height);
                    }
                    let head=output.logical_rect().ok_or("missing client pixel-check output")?;
                    let logical_x=rect.x+rect.width/2-head.x;
                    let logical_y=rect.y+rect.height/2-head.y;
                    let x=output.scale.logical_to_physical(f64::from(logical_x))
                        .map_err(|_|"invalid client sample x")?;
                    let y=output.scale.logical_to_physical(f64::from(logical_y))
                        .map_err(|_|"invalid client sample y")?;
                    if x<0 || y<0 || x>=size.0 || y>=size.1 {
                        return Err("target CRTC does not contain its client test pixel".into());
                    }
                    let actual=sample_direct_gpu_pixel(&mut renderer,x,y)?;
                    let expected=[(30+(sequence*17)%200) as u8,(40+(sequence*31)%190) as u8,
                        (25+(sequence*43)%210) as u8];
                    if !actual.into_iter().zip(expected).all(|(a,b)|a.abs_diff(b)<=4) {
                        return Err(format!("native XDG scanout pixel {sequence}: {actual:?} expected {expected:?}").into());
                    }
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PIXELS sequence={sequence} connector={} fb={}",
                        output.id,u32::from(fb));
                }
                rollback.iter_mut().find(|item|item.owned_fbs.contains(&fb))
                    .ok_or("missing multihead rollback owner")?.submitted=true;
                Ok(())
            })();
            result.map_err(|error|error.to_string())
        };
        // Present and retire the initial background on both heads before
        // exposing any wl_output or accepting an ordinary client commit.
        for route in &topology.active {flips.invalidate_output(route.connector);}
        if flips.render_dirty_outputs(1,Duration::from_secs(3),|out,fb,_|{
            guard()?;
            draw(&scene,out,fb,None)?;
            guard()
        })?!=2 {return Err("both heads did not queue the initial frame".into());}
        let mut boot=std::collections::BTreeSet::new();
        while boot.len()!=2 {
            guard()?;
            flips.check_deadlines(Instant::now())?;
            if !drm_readable(&card)? {continue;}
            for receipt in flips.receive_ready()? {
                if receipt.generation!=1 || !boot.insert(u32::from(receipt.connector)) {
                    return Err("duplicate or misordered startup CRTC receipt".into());
                }
            }
        }
        guard()?;
        if !flips.verify_quiescent_topology()? || !flips.dirty_outputs().is_empty() {
            return Err("initial native multihead scanout did not settle".into());
        }
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs={} verified={}",outputs.len(),boot.len());
        ready.send(QemuMultiShmReady{outputs,modes,viewport})
            .map_err(|_|"disconnected native Wayland startup mailbox")?;
        let mut prior=None;
        let mut presenter=NativeShmMultiPresenter::default();
        loop {
            let Some((identity,job))=next_direct_frame(&mut stream,&gpu,prior,|| {
                guard().map_err(io::Error::other)?;
                if !flips.verify_quiescent_topology().map_err(io::Error::other)? {
                    return Err(io::Error::other("direct read attempted with pending multihead flip"));
                }
                Ok(())
            })? else {break;};
            let ticket=job.0;
            let placement=match &job.2 {
                DirectGpuUpdate::Shm(pixels) if scene.get(job.1).is_none()=>{
                    let (width,height)=pixels.dimensions();
                    let mut layout=RetainedGpuLayout::with_viewport(viewport);
                    Some(layout.place_multihead_buffer(job.1,width,height,flips.scaled_layout().outputs())?)
                }
                DirectGpuUpdate::ShmLogical{rect,..} if scene.get(job.1).is_none()=>{
                    let mut layout=RetainedGpuLayout::with_viewport(viewport);
                    let expected=layout.place_multihead_buffer(job.1,rect.width,rect.height,
                        flips.scaled_layout().outputs())?;
                    if expected!=*rect {return Err("initial logical SHM placement does not match the acquired outputs".into());}
                    None
                }
                _=>None,
            };
            let oracle=(proof_pixels && (1..=12).contains(&identity.sequence))
                .then_some((identity.sequence,job.1));
            presenter.submit(&mut flips,&scene,job,placement,Duration::from_secs(3),
                &mut guard,|candidate,out,fb,_|draw(candidate,out,fb,oracle))?;
            loop {
                guard()?;
                presenter.check_deadline(&mut flips,Instant::now())?;
                if !drm_readable(&card)? {continue;}
                if let Some(confirmed)=presenter.on_drm_readable_with(&mut flips,&mut scene,&mut guard,|receipt|{
                    println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence={} generation={} connector={} crtc={} fb={}",
                        identity.sequence,receipt.generation,u32::from(receipt.connector),u32::from(receipt.crtc),
                        u32::from(receipt.framebuffer));
                    Ok(())
                })? {
                    if confirmed!=ticket {return Err("multihead presenter returned a foreign scheduler ticket".into());}
                    break;
                }
            }
            guard()?;
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK={} generation={}",identity.sequence,identity.generation);
            acknowledge(&mut stream,identity)?;
            prior=Some(identity);
        }
        Ok(())
    })();
    flips.revoke();
    drop(flips);
    let mut cleanup=None;
    if let Err(error)=guard() {
        for entry in &mut rollback {entry.ownership_lost=true;}
        cleanup=Some(Box::<dyn Error>::from(error));
    }
    // Each Restore independently checks master, framebuffer, mode, encoder
    // and position; never issue a restore on a now-foreign route.
    for entry in &mut rollback {
        if entry.ownership_lost {continue;}
        if let Err(error)=entry.restore() {
            if cleanup.is_none() {cleanup=Some(error);}
        }
    }
    match (work,cleanup) {
        (Ok(()),None)=>Ok(()),
        (Err(error),None)|(Ok(()),Some(error))=>Err(error),
        (Err(error),Some(cleanup))=>Err(format!("{error}; native multihead rollback: {cleanup}").into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn multihead_direct_wire_rejects_stale_or_non_direct_tickets() {
        let header=|epoch:u64,sequence:u64,generation:u64| {
            let mut p=[0u8;32];
            p[..4].copy_from_slice(b"MLG1");
            p[4..12].copy_from_slice(&epoch.to_le_bytes());
            p[12..20].copy_from_slice(&sequence.to_le_bytes());
            p[20..28].copy_from_slice(&generation.to_le_bytes());
            p
        };
        let one=frame_identity(&header(2,1,7),None).unwrap();
        assert!(frame_identity(&header(2,2,7),Some(one)).is_ok());
        assert!(frame_identity(&header(2,1,7),Some(one)).is_err());
        assert!(frame_identity(&header(3,2,8),Some(one)).is_err());
        assert!(frame_identity(&header(2,2,0),Some(one)).is_err());
        let mut cpu=header(2,2,8);
        cpu[0..4].copy_from_slice(b"MLF1");
        assert!(frame_identity(&cpu,Some(one)).is_err());
        cpu[0..4].copy_from_slice(b"MLG1");
        cpu[28]=1;
        assert!(frame_identity(&cpu,Some(one)).is_err());
    }
}
