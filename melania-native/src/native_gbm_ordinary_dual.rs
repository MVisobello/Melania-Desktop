//! Test-only ordinary two-head KMS optics. No Wayland, PAM, S3, auth,
//! regular scene restore or input authorization.
use super::*;
use crate::native_output_dispatch::NativeMultiOutputFlips;
use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
use std::cell::Cell;

// Private offscreen-only renderer; no foreign or scanout capability.
#[path = "native_gbm_ordinary_prompt.rs"]
mod prompt_prepare;
#[path = "native_gbm_ordinary_black_rollback.rs"]
mod black_rollback;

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

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
pub enum OrdinaryDualPhase {
    Visible, Black,
    RestorePrepared(Instant), Restored(Instant),
    RolledBack,
}

/// A fixture-only typed rejection, not an authorization or scanout permit.
#[derive(Debug)]
pub struct ObservedInjectedReplay;
impl std::fmt::Display for ObservedInjectedReplay {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        f.write_str("replayed post-present private optical echo was rejected")
    }
}
impl Error for ObservedInjectedReplay {}

type OffscreenOnly<'a> = dyn Fn(Instant)->Result<(),Box<dyn Error>>+'a;
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BlackRoundtripPhase { Replacement, Prompt, Original }
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ProtectedRoundtripContent { Black, NeutralPrompt, NeutralPromptForScopedReplay }
type BlackRoundtripObserver<'a> = dyn FnMut(BlackRoundtripPhase,[OrdinaryDualHead;2],[u32;2],Instant,
    &dyn Fn()->Result<(),Box<dyn Error>>)->Result<(),Box<dyn Error>>+'a;
type BlackRoundtripOnly<'a> = dyn Fn(ProtectedRoundtripContent,&mut BlackRoundtripObserver<'_>)->Result<(),Box<dyn Error>>+'a;
pub type OrdinaryDualObserver<'a> = dyn FnMut(OrdinaryDualPhase,[OrdinaryDualHead;2],
    &dyn Fn()->Result<(),Box<dyn Error>>,Option<&OffscreenOnly<'_>>,Option<&BlackRoundtripOnly<'_>>)->Result<Option<Instant>,Box<dyn Error>>+'a;

pub fn qemu_ordinary_dual_optics(fd:OwnedFd,eligible:&dyn Fn()->bool,published:&Cell<bool>,
    notes:Option<[&crate::owned_shm::RetainedShmPixels;2]>,replay:bool,fault:bool,observe:&mut OrdinaryDualObserver<'_>)->Result<(),Box<dyn Error>> {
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
    if replay && (notes.is_none() || unsafe{libc::getuid()}==0 ||
        std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_REPLAY").as_deref()!=Ok("YES_DISPOSABLE_QEMU")) {
        return Err("dual atomic replay requires the isolated original nonroot Notes pair".into());
    }
    if fault && (!replay || std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_LOCK_DUAL_REPLAY_FAULT").as_deref()
        !=Ok("YES_DISPOSABLE_QEMU")) {return Err("missing isolated dual replay fault selection".into());}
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
    // Diagnostic clock only; validation and the real lock deadline do not use it.
    let timing= (std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS").as_deref()
        == Ok("YES_DISPOSABLE_QEMU")).then(Instant::now);
    crate::native_atomic_output_test::with_qemu_secondary_output(&card,&mut guard,false,false,
        |_| render_dual(&card,&master,published,notes,replay,fault,observe,timing))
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
    published:&Cell<bool>,notes:Option<[&crate::owned_shm::RetainedShmPixels;2]>,replay:bool,fault:bool,
    observe:&mut OrdinaryDualObserver<'_>,timing:Option<Instant>)->Result<(),Box<dyn Error>> {
    master()?;
    if let Some(start)=timing {
        println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=secondary-ready optics_ms={}",
            start.elapsed().as_millis());
    }
    let (baseline,timings)=inspect_stable_active_outputs_with_timings(card)?;
    if baseline.active.len()!=2 || timings.len()!=2 {return Err("need both active CRTCs".into());}
    let footprint=baseline.active.iter().map(|r|u64::from(r.width)*u64::from(r.height)*if replay {12}else{8}).sum::<u64>();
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
    let egl=unsafe {EGLDisplay::new(gbm.clone())}?;
    let mut renderer=unsafe {GlesRenderer::new(EGLContext::new(&egl)?)}?;
    if let Some(start)=timing {
        println!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=renderer-ready optics_ms={}",
            start.elapsed().as_millis());
    }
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
        let mut restored_by=None;
        let mut original_black=None;
        for generation in 1..=2 {
            let black=generation==2;
            let started=timing.map(|_|Instant::now());
            let mut measures=[(0,0,0);2];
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
                    let draw_started=timing.map(|_|Instant::now());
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
                    let read_started=timing.map(|_|Instant::now());
                    verify_blackout_pixels(&mut renderer,w,h,black).map_err(|e|e.to_string())?;
                    if let (Some(draw_started),Some(read_started))=(draw_started,read_started) {
                        measures[head as usize].0=read_started.duration_since(draw_started).as_millis();
                        measures[head as usize].1=read_started.elapsed().as_millis();
                    }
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
            let queued=started.map(|t|t.elapsed().as_millis());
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
                    if let Some(t)=started {
                        measures[head as usize].2=t.elapsed().as_millis();
                    }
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
            if let (Some(t),Some(queued))=(started,queued) {
                println!(concat!("MELANIA_NATIVE_ORDINARY_DUAL_NEUTRAL_TIMING stage=scanout generation={} ",
                    "queued_ms={} total_ms={} draw_ms={},{} full_read_ms={},{} receipt_ms={},{}"),
                    generation,queued,t.elapsed().as_millis(),measures[0].0,measures[1].0,
                    measures[0].1,measures[1].1,measures[0].2,measures[1].2);
            }
            // The caller runs synchronously inside this same render owner.
            // There is no fd/BO handoff, no executor and no writable shared
            // route. Both old fronts stay in buffers/flips across the call.
            let used=Cell::new(false);
            let prepare=|deadline|{
                if replay || notes.is_some() || !published.get() || used.replace(true) {
                    return Err("offscreen request lacks its single held-black route".into());
                }
                prompt_prepare::prepare_and_discard(card,&verify,&front_set,&timings,pair,&blackout,deadline)?;
                verify()
            };
            let roundtrip=|content: ProtectedRoundtripContent,observe: &mut BlackRoundtripObserver<'_>|{
                let eligible=match content {
                    ProtectedRoundtripContent::NeutralPromptForScopedReplay=>replay && notes.is_some() && !fault
                        && std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_POSITIVE").as_deref()==Ok("YES_DISPOSABLE_QEMU"),
                    _=>!replay && notes.is_none(),
                };
                if !eligible || !published.get() || used.replace(true) {
                    return Err("strict black roundtrip lacks its single held route".into());
                }
                black_rollback::commit_black_roundtrip(card,master,&front_set,&timings,pair,&blackout,content,observe)
            };
            let offscreen=black.then_some(&prepare as &OffscreenOnly<'_>);
            let roundtrip=black.then_some(&roundtrip as &BlackRoundtripOnly<'_>);
            let response=observe(if black {OrdinaryDualPhase::Black} else {OrdinaryDualPhase::Visible},pair,&verify,offscreen,roundtrip)?;
            verify()?;
            if black && replay {
                restored_by=response;
                original_black=Some(pair);
            } else if response.is_some() {
                return Err("unexpected ordinary dual replay grant".into());
            }
        }
        if replay {
            let deadline=restored_by.ok_or("dual replay lacks bounded real PAM grant")?;
            let black=original_black.ok_or("lost original paired black fronts")?;
            let images=images.as_ref().ok_or("no retained original dual images")?;
            println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_PREPARE_REMAINING_MS={}",
                deadline.saturating_duration_since(Instant::now()).as_millis());
            let mut targets=Vec::new();
            for route in &front_set.active {
                master()?;
                if Instant::now()>=deadline {return Err("dual replay grant expired before offscreen paint".into());}
                let head=named.iter().find(|(_,c)|*c==route.connector).ok_or("unknown replay QMP head")?.0 as usize;
                let (w,h)=(i32::from(route.width),i32::from(route.height));
                let mut b=allocator.create_buffer(w as u32,h as u32,Fourcc::Argb8888,&[Modifier::Linear])?;
                let f=framebuffer_from_dmabuf(card,&gbm,&b,true,true)?;
                if buffers.iter().any(|(id,_,_)|*id==*f.as_ref()) ||
                    targets.iter().any(|(h,_)|*h==head) {return Err("dual replay target is not freshly owned".into());}
                {
                    let mut target=renderer.bind(&mut b)?;
                    let mut draw=renderer.render(&mut target,(w,h).into(),Transform::Normal)?;
                    draw.clear(Color32F::new(0.13,0.18,0.25,1.0),&[Rectangle::from_size((w,h).into())])?;
                    let src=Rectangle::from_size((624.0,384.0).into());
                    let dst=Rectangle::from_loc_and_size(((w-624)/2,(h-384)/2),(624,384));
                    let local=Rectangle::from_size((624,384).into());
                    draw.render_texture_from_to(&images[head],src,dst,&[local],&[],Transform::Normal,1.0,None,&[])?;
                    draw.finish()?.wait()?;
                    verify_blackout_pixels(&mut renderer,w,h,false)?;
                }
                targets.push((head,*f.as_ref()));
                buffers.push((*f.as_ref(),b,f));
            }
            targets.sort_by_key(|(head,_)|*head);
            let [(0,fb0),(1,fb1)]=targets.as_slice() else {return Err("missing distinct pair of replay targets".into());};
            let ids=[*fb0,*fb1];
            let restored=std::array::from_fn(|i|OrdinaryDualHead{previous_fb:black[i].fb,fb:u32::from(ids[i]),..black[i]});
            let fence_black=||verify_pair(card,master,&front_set,&timings,black);
            fence_black()?;
            if observe(OrdinaryDualPhase::RestorePrepared(deadline),restored,&fence_black,None,None)?.is_some() {
                return Err("unexpected authority while preparing dual replay".into());
            }
            if Instant::now()>=deadline {return Err("dual replay grant expired before atomic submit".into());}
            let result=(||->Result<(),Box<dyn Error>> {
                println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_ATOMIC_SUBMIT_REMAINING_MS={}",
                    deadline.saturating_duration_since(Instant::now()).as_millis());
                let receipt=commit_pair(card,master,&front_set,&timings,black,restored,Some(deadline))?;
                println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_ATOMIC_CRTC_EVENTS={},{}",receipt[0],receipt[1]);
                let fence=||verify_pair(card,master,&front_set,&timings,restored);
                if observe(OrdinaryDualPhase::Restored(deadline),restored,&fence,None,None)?.is_some() {
                    return Err("unexpected authority after dual replay".into());
                }
                fence()?;
                Ok(())
            })();
            // No fallible operation after attempted presentation can bypass
            // the paired black rollback on an exact still-owned route.
            let rollback_started=Instant::now();
            let rollback_result=commit_pair(card,master,&front_set,&timings,restored,black,None);
            if let Err(error)=rollback_result {
                eprintln!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_BLACK_ROLLBACK_FAILED={error}");
                return Err("dual replay lost owned atomic black rollback".into());
            }
            println!("MELANIA_NATIVE_ORDINARY_DUAL_RESTORE_BLACK_ROLLBACK_EXACT=true");
            if fault {
                println!("MELANIA_NATIVE_ORDINARY_DUAL_FAULT_BLACK_ROLLBACK_MS={}",rollback_started.elapsed().as_millis());
                if rollback_started.elapsed()>=Duration::from_secs(2) {
                    return Err("injected dual rejection missed bounded black rollback".into());
                }
            }
            let fence=||verify_pair(card,master,&front_set,&timings,black);
            fence()?;
            if observe(OrdinaryDualPhase::RolledBack,black,&fence,None,None)?.is_some() {
                return Err("unexpected authority after dual black rollback".into());
            }
            if fault {
                match result {
                    Err(error) if error.is::<ObservedInjectedReplay>() =>
                        println!("MELANIA_NATIVE_ORDINARY_DUAL_FAULT_REPLAY_ROLLBACK_PASS=true"),
                    Err(error)=>return Err(error),
                    Ok(())=>return Err("fault case did not exercise the real replay rejection".into()),
                }
            } else {
                result?;
                println!("MELANIA_NATIVE_ORDINARY_DUAL_REPLAY_PASS=true");
            }
            println!("MELANIA_NATIVE_SESSION_READY=false");
            println!("MELANIA_NATIVE_ORDINARY_DUAL_PASS=true");
            std::io::stdout().flush()?;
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

type Timing=crate::native_output_topology::ActiveOutputTiming<control::Mode>;
type Topology=crate::native_output_topology::NativeOutputTopology;

fn same_route(route:&crate::native_output_topology::ActiveOutputRoute,head:OrdinaryDualHead)->bool {
    u32::from(route.connector)==head.connector && u32::from(route.original_encoder)==head.encoder &&
    u32::from(route.crtc)==head.crtc && (route.width,route.height)==head.mode.size()
}

fn verify_pair(card:&DrmDeviceFd,master:&dyn Fn()->Result<(),Box<dyn Error>>,
    baseline:&Topology,timings:&[Timing],heads:[OrdinaryDualHead;2],
)->Result<(),Box<dyn Error>> {
    master()?;
    let mut expected=baseline.clone();
    if heads[0].head!=0 || heads[1].head!=1 ||
       heads[0].crtc==heads[1].crtc || heads[0].connector==heads[1].connector ||
       heads[0].encoder==heads[1].encoder || heads[0].fb==heads[1].fb {
        return Err("duplicate or unordered paired KMS restore target".into());
    }
    for h in heads {
        let route=expected.active.iter_mut().find(|r|same_route(r,h)).ok_or("unknown dual paired route")?;
        if !timings.iter().any(|t|t.crtc==route.crtc && t.mode==h.mode && t.position==h.position) {
            return Err("dual paired route lacks exact kernel timing".into());
        }
        route.original_fb=control::from_u32(h.fb).ok_or("invalid owned dual front")?;
    }
    let (observed,modes)=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&expected,timings,&observed,&modes)?;
    master()
}

/// The single submitting owner holds all old/new BOs and the original lease.
/// At most one atomic request may change the fronts of these exact two CRTCs.
/// Emergency rollback has no user-grant deadline, but cannot touch another
/// lease/route or a foreign framebuffer even if one head already rolled back.
fn commit_pair(card:&DrmDeviceFd,master:&dyn Fn()->Result<(),Box<dyn Error>>,
    baseline:&Topology,timings:&[Timing],from:[OrdinaryDualHead;2],to:[OrdinaryDualHead;2],
    deadline:Option<Instant>,
)->Result<[u32;2],Box<dyn Error>> {
    use drm::control::{atomic::AtomicModeReq,AtomicCommitFlags,PlaneType,property};
    use crate::native_atomic_output_test::get_property;
    use crate::native_drm_flip::{DrmFlipEventRouter,wait_for_kms_page_flip_routed};
    let guarded=||->Result<(),Box<dyn Error>>{
        master()?;
        if deadline.is_some_and(|time|Instant::now()>=time) {
            return Err("expired bounded dual KMS replay".into());
        }
        Ok(())
    };
    guarded()?;
    let (before,mode)=inspect_stable_active_outputs_with_timings(card)?;
    let mut allowed=baseline.clone();
    let mut request=AtomicModeReq::new();
    let mut crtcs=Vec::new();
    let planes=card.plane_handles()?;
    if planes.is_empty()||planes.len()>128||to[0].fb==to[1].fb {
        return Err("invalid distinct dual atomic target inventory".into());
    }
    for i in 0..2 {
        let desired=to[i];
        let old=from[i];
        if old.head!=desired.head || old.fb==desired.fb {return Err("invalid simultaneous dual replacement".into());}
        let live=before.active.iter().find(|r|same_route(r,desired)&&same_route(r,old))
            .ok_or("atomic dual route changed before commit")?;
        let target=allowed.active.iter_mut().find(|r|same_route(r,desired)).ok_or("foreign paired atomic route")?;
        if (u32::from(live.original_fb)!=old.fb &&
            !(deadline.is_none() && u32::from(live.original_fb)==desired.fb)) ||
            !timings.iter().any(|m|m.crtc==live.crtc&&m.mode==desired.mode&&m.mode==old.mode&&
                m.position==desired.position&&m.position==old.position) {
            return Err("atomic dual receipt lost previous or original black framebuffer".into());
        }
        target.original_fb=live.original_fb;
        let candidate=control::from_u32(desired.fb).ok_or("invalid new dual framebuffer")?;
        if card.get_framebuffer(candidate)?.size()!=(u32::from(live.width),u32::from(live.height)) {
            return Err("dual atomic framebuffer dimensions changed".into());
        }
        let mut match_plane=None;
        for &p in &planes {
            let info=card.get_plane(p)?;
            if info.crtc()==Some(live.crtc) && info.framebuffer()==Some(live.original_fb) &&
                get_property(card,p,b"type")?.1==PlaneType::Primary as u64 {
                if match_plane.replace(p).is_some() {return Err("ambiguous active primary plane".into());}
            }
        }
        let plane=match_plane.ok_or("dual atomic route lacks its current owned primary plane")?;
        let (prop,raw)=get_property(card,plane,b"FB_ID")?;
        if raw!=u64::from(u32::from(live.original_fb)) {return Err("primary plane FB changed".into());}
        request.add_property(plane,prop,property::Value::Framebuffer(Some(candidate)));
        crtcs.push(live.crtc);
    }
    verify_unchanged_scanout_epoch(&allowed,timings,&before,&mode)?;
    card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,request.clone())?;
    guarded()?;
    let (still,still_timing)=inspect_stable_active_outputs_with_timings(card)?;
    verify_unchanged_scanout_epoch(&before,&mode,&still,&still_timing)?;
    let mut receipt=[0;2];
    if let Some(end)=deadline {
        let mut router=DrmFlipEventRouter::default();
        router.bind_active_crtcs(&crtcs)?;
        guarded()?;
        card.atomic_commit(AtomicCommitFlags::PAGE_FLIP_EVENT|AtomicCommitFlags::ALLOW_MODESET,request)?;
        for &crtc in &crtcs {router.arm_flip(crtc)?;}
        for (i,&crtc) in crtcs.iter().enumerate() {
            guarded()?;
            receipt[i]=wait_for_kms_page_flip_routed(card,crtc,end.saturating_duration_since(Instant::now()),&mut router)?;
        }
        if router.queued()!=0 || !router.armed_outputs().is_empty() {
            return Err("unmatched atomic dual completion".into());
        }
    } else {
        guarded()?;
        card.atomic_commit(AtomicCommitFlags::ALLOW_MODESET,request)?;
    }
    guarded()?;
    verify_pair(card,master,baseline,timings,to)?;
    Ok(receipt)
}
