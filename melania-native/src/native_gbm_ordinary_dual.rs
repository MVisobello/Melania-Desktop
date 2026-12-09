//! Test-only ordinary two-head KMS optics. No Wayland, PAM, S3, auth,
//! regular scene restore or input authorization.
use super::*;
use crate::native_output_dispatch::NativeMultiOutputFlips;
use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
use std::cell::Cell;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub struct OrdinaryDualHead {
    pub head:u32,
    pub connector:u32,
    pub encoder:u32,
    pub crtc:u32,
    pub previous_fb:u32,
    pub fb:u32,
    pub mode:control::Mode,
    pub position:(u32,u32),
}

pub type OrdinaryDualObserver<'a> = dyn FnMut(bool,[OrdinaryDualHead;2],
    &dyn Fn()->Result<(),Box<dyn Error>>)->Result<(),Box<dyn Error>>+'a;

pub fn qemu_ordinary_dual_optics(fd:OwnedFd,eligible:&dyn Fn()->bool,published:&Cell<bool>,
    notes:Option<[&crate::owned_shm::RetainedShmPixels;2]>,observe:&mut OrdinaryDualObserver<'_>)->Result<(),Box<dyn Error>> {
    let disposable=["/sys/class/dmi/id/sys_vendor","/sys/class/dmi/id/product_name"].iter()
        .filter_map(|path|std::fs::read_to_string(path).ok())
        .any(|s|["QEMU","Bochs"].iter().any(|tag|s.contains(tag)));
    let tty=std::fs::read_link("/proc/self/fd/0")
        .is_ok_and(|path|path==std::path::Path::new("/dev/tty1"));
    if !disposable || !tty || !eligible() || published.get() ||
        std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
        std::env::var_os("DISPLAY").is_some() || std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return Err("ordinary dual optics requires its private disposable VT".into());
    }
    let card=DrmDeviceFd::new(DeviceFd::from(fd));
    let master=||->Result<(),Box<dyn Error>> {
        if !eligible() {return Err("dual ordinary optics lost the original libseat DRM lease".into());}
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(())
    };
    let mut guard=||master().map_err(|error|error.to_string());
    guard()?;
    // Observation only: don't force-probe a connector or relax any atomic guard.
    if let Err(error)=report_disposable_topology(&card) {
        println!("MELANIA_NATIVE_ORDINARY_DUAL_TOPOLOGY_OBSERVATION_ERROR={error}");
    }
    crate::native_atomic_output_test::with_qemu_secondary_output(&card,&mut guard,false,false,
        |_| render_dual(&card,&master,published,notes,observe))
}

fn report_disposable_topology(card:&DrmDeviceFd)->Result<(),Box<dyn Error>> {
    let resources=card.resource_handles()?;
    println!("MELANIA_NATIVE_ORDINARY_DUAL_TOPOLOGY connectors={} crtcs={}",
        resources.connectors().len(),resources.crtcs().len());
    for &handle in resources.connectors() {
        let info=card.get_connector(handle,false)?;
        let encoder=info.current_encoder();
        let encoder_crtc=match encoder {
            Some(id)=>card.get_encoder(id)?.crtc().map(u32::from),
            None=>None,
        };
        println!("MELANIA_NATIVE_ORDINARY_DUAL_CONNECTOR handle={} interface={:?} interface_id={} status={:?} current_encoder={:?} encoder_crtc={:?} mode_1024x768={}",
            u32::from(handle),info.interface(),info.interface_id(),info.state(),
            encoder.map(u32::from),encoder_crtc,info.modes().iter().any(|mode|mode.size()==(1024,768)));
    }
    for &handle in resources.crtcs() {
        let crtc=card.get_crtc(handle)?;
        println!("MELANIA_NATIVE_ORDINARY_DUAL_CRTC handle={} mode={:?} framebuffer={:?}",
            u32::from(handle),crtc.mode().map(|mode|mode.size()),crtc.framebuffer().map(u32::from));
    }
    Ok(())
}

fn render_dual(card:&DrmDeviceFd,master:&dyn Fn()->Result<(),Box<dyn Error>>,
    published:&Cell<bool>,notes:Option<[&crate::owned_shm::RetainedShmPixels;2]>,
    observe:&mut OrdinaryDualObserver<'_>)->Result<(),Box<dyn Error>> {
    master()?;
    let (baseline,timings)=inspect_stable_active_outputs_with_timings(card)?;
    if baseline.active.len()!=2 || timings.len()!=2 {return Err("need both active CRTCs".into());}
    let footprint=baseline.active.iter().map(|r|u64::from(r.width)*u64::from(r.height)*8).sum::<u64>();
    if footprint>64*1024*1024 {return Err("dual ordinary GBM footprint exceeds its budget".into());}
    let gbm=GbmDevice::new(card.clone())?;
    let mut allocator=DmabufAllocator(GbmAllocator::new(gbm.clone(),
        GbmBufferFlags::RENDERING|GbmBufferFlags::SCANOUT));
    let (mut buffers,mut chains,mut rollback,mut named)=(Vec::new(),Vec::new(),Vec::new(),Vec::new());
    for route in &baseline.active {
        master()?;
        let connector=card.get_connector(route.connector,false)?;
        let head=connector.interface_id().checked_sub(1).ok_or("invalid virtual output index")?;
        let mode=timings.iter().find(|t|t.crtc==route.crtc).ok_or("missing full dual mode")?;
        if connector.interface()!=connector::Interface::Virtual || head>1 ||
            [(1280,800),(1024,768)][head as usize]!=mode.mode.size() ||
            named.iter().any(|(index,_)|*index==head) {
            return Err("dual QMP expects exact Virtual-1/2 connectors and modes".into());
        }
        let original=card.get_crtc(route.crtc)?;
        if original.framebuffer()!=Some(route.original_fb) || original.mode()!=Some(mode.mode) ||
            original.position()!=mode.position {return Err("dual CRTC changed during allocation".into());}
        let mut slots=Vec::new();
        for _ in 0..2 {
            let b=allocator.create_buffer(u32::from(route.width),u32::from(route.height),
                Fourcc::Argb8888,&[Modifier::Linear])?;
            let f=framebuffer_from_dmabuf(card,&gbm,&b,true,true)?;
            slots.push(*f.as_ref());
            buffers.push((*f.as_ref(),b,f));
        }
        let ids:[framebuffer::Handle;2]=slots.try_into().map_err(|_|"missing ordinary dual swapchain")?;
        chains.push((route.connector,ids));
        named.push((head,route.connector));
        rollback.push(Restore{card,original,connector:route.connector,original_encoder:route.original_encoder,
            submitted:false,restored:false,ownership_lost:false,persistent_master_fence:true,owned_fbs:ids});
    }
    let egl=unsafe {EGLDisplay::new(gbm)}?;
    let mut renderer=unsafe {GlesRenderer::new(EGLContext::new(&egl)?)}?;
    let images=notes.map(|pair|->Result<_,Box<dyn Error>>{
        if pair.iter().any(|p|p.dimensions()!=(624,384)||!p.is_opaque()) ||
            pair[0].bytes()==pair[1].bytes() {return Err("invalid distinct dual Notes sources".into());}
        Ok([upload_retained_shm_texture(&mut renderer,pair[0])?,
            upload_retained_shm_texture(&mut renderer,pair[1])?])
    }).transpose()?;
    let live=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&baseline,&timings,&live.0,&live.1)?;
    master()?;
    let mut flips=NativeMultiOutputFlips::capture_qemu(card,&chains)?;
    let mut front_set=baseline.clone();
    let mut blackout=crate::session_lock::BlackoutCoverage::new(1,
        &baseline.active.iter().map(|route|route.crtc).collect::<Vec<_>>())
        .ok_or("invalid dual black inventory")?;
    let work=(||->Result<(),Box<dyn Error>> {
        for generation in 1..=2 {
            let black=generation==2;
            let (mut wanted,mut tickets)=(Vec::new(),Vec::new());
            for route in &baseline.active {flips.invalidate_output(route.connector);}
            if flips.render_projected_dirty_outputs(generation,Duration::from_secs(3),|mapping,fb,_|{
                master().map_err(|e|e.to_string())?;
                let native=mapping.native_head();
                let route=baseline.active.iter().find(|r|u32::from(r.connector)==native.id)
                    .ok_or("foreign dual connector")?;
                let head=named.iter().find(|(_,c)|*c==route.connector).ok_or("unknown QMP head")?.0;
                let (w,h)=(i32::from(route.width),i32::from(route.height));
                if (native.physical_width,native.physical_height)!=(w as u32,h as u32) ||
                    wanted.iter().any(|(c,_)|*c==route.connector) {
                    return Err("dual output boundary changed or repeated".into());
                }
                let (_,buffer,_)=buffers.iter_mut().find(|(id,_,_)|*id==fb).ok_or("dual target is not owned")?;
                {
                    let mut target=renderer.bind(buffer).map_err(|e|e.to_string())?;
                    let mut draw=renderer.render(&mut target,(w,h).into(),Transform::Normal).map_err(|e|e.to_string())?;
                    let color=if black {Color32F::new(0.0,0.0,0.0,1.0)}
                        else if images.is_some() {Color32F::new(0.13,0.18,0.25,1.0)}
                        else if head==0 {Color32F::new(0.20,0.65,0.23,1.0)}
                        else {Color32F::new(0.07,0.28,0.67,1.0)};
                    draw.clear(color,&[Rectangle::from_size((w,h).into())]).map_err(|e|e.to_string())?;
                    if let Some(image)=images.as_ref().filter(|_|!black).map(|pair|&pair[head as usize]) {
                        let src=Rectangle::from_size((624.0,384.0).into());
                        let dst=Rectangle::from_loc_and_size(((w-624)/2,(h-384)/2),(624,384));
                        let local=Rectangle::from_size((624,384).into());
                        draw.render_texture_from_to(image,src,dst,&[local],&[],Transform::Normal,1.0,None,&[])
                            .map_err(|e|e.to_string())?;
                    }
                    draw.finish().map_err(|e|e.to_string())?.wait().map_err(|e|e.to_string())?;
                    verify_blackout_pixels(&mut renderer,w,h,black).map_err(|e|e.to_string())?;
                }
                wanted.push((route.connector,fb));
                if black {
                    let ticket=blackout.queue(route.crtc,generation).ok_or("invalid per-head black ticket")?;
                    tickets.push((route.crtc,ticket));
                }
                rollback.iter_mut().find(|r|r.connector==route.connector)
                    .ok_or("missing dual rollback record")?.submitted=true;
                master().map_err(|e|e.to_string())
            })?!=2 || wanted.len()!=2 {return Err("did not queue both owned frames".into());}
            let mut observed=Vec::new();
            while observed.len()<2 {
                master()?;
                flips.check_deadlines(Instant::now())?;
                if !super::multi_worker::drm_readable(card)? {
                    thread::sleep(Duration::from_millis(2));continue;
                }
                for r in flips.receive_ready()? {
                    if r.generation!=generation || !wanted.contains(&(r.connector,r.framebuffer)) ||
                        observed.iter().any(|p:&OrdinaryDualHead|p.connector==u32::from(r.connector)) {
                        return Err("foreign or duplicated ordinary dual receipt".into());
                    }
                    let prior=front_set.active.iter_mut().find(|p|p.connector==r.connector && p.crtc==r.crtc)
                        .ok_or("receipt missed exact CRTC")?;
                    let t=timings.iter().find(|t|t.crtc==prior.crtc).ok_or("missing timing")?;
                    let head=named.iter().find(|(_,c)|*c==prior.connector).ok_or("missing QMP head")?.0;
                    if r.framebuffer==prior.original_fb || (black &&
                        !blackout.confirm_verified(tickets.iter().find(|(c,_)|*c==prior.crtc)
                            .ok_or("missing black ticket")?.1)) {
                        return Err("ordinary dual did not replace both live fronts".into());
                    }
                    observed.push(OrdinaryDualHead{head,connector:prior.connector.into(),encoder:prior.original_encoder.into(),
                        crtc:prior.crtc.into(),previous_fb:prior.original_fb.into(),fb:r.framebuffer.into(),
                        mode:t.mode,position:t.position});
                    prior.original_fb=r.framebuffer;
                }
            }
            if !flips.verify_quiescent_topology()? || (black && !blackout.complete()) {
                return Err("ordinary dual fronts not both covered and settled".into());
            }
            observed.sort_by_key(|r|r.head);
            let pair=observed.try_into().map_err(|_|"not exactly two ordinary dual heads")?;
            let verify=||->Result<(),Box<dyn Error>> {
                master()?;
                let (active,mode)=inspect_stable_active_outputs_with_timings(card)?;
                verify_unchanged_scanout_epoch(&front_set,&timings,&active,&mode)?;
                master()
            };
            verify()?;
            observe(black,pair,&verify)?;
            verify()?;
        }
        Ok(())
    })();
    if published.get() {
        if let Err(e)=work {eprintln!("MELANIA_NATIVE_ORDINARY_DUAL_FAIL={e}");}
        // Never unwind into visible fbcon after publishing LOCKED.
        loop {thread::park();}
    }
    if work.is_err() {blackout.revoke();}
    flips.revoke();
    let mut cleanup=Ok(());
    for record in &mut rollback {
        let result=master().and_then(|_|record.restore().map_err(Into::into));
        if result.is_err() {record.ownership_lost=true;cleanup=result;}
    }
    cleanup?;
    work
}
