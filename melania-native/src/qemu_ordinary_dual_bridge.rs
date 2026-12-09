//! A trusted real Wayland locker supplies the advertised primary lock role.
//! BOTH real CRTCs have to be black although the secondary has no lock role.
//! The ordinary session input gate is never opened.
use super::*;
use super::qemu_ordinary_lock_echo::EchoChannel;
use super::qemu_ordinary_lock_gate::{Front,OrdinaryLock};
use super::qemu_ordinary_lock_role_optics::fresh_nonce;
use melania_native::native_gbm_scanout::{OrdinaryDualHead,qemu_ordinary_dual_optics};

fn challenge(phase:&str,pair:[OrdinaryDualHead;2],nonce:[u8;16],deadline:Instant,
    verify:&dyn Fn()->Result<(),Box<dyn Error>>)->Result<[u8;16],Box<dyn Error>> {
    verify()?;
    let channel=EchoChannel::open_private()?;
    for head in pair {
        println!("MELANIA_NATIVE_ORDINARY_DUAL_HEAD phase={phase} index={} connector={} encoder={} crtc={} old_fb={} fb={} size={}x{}",
            head.head,head.connector,head.encoder,head.crtc,head.previous_fb,head.fb,head.mode.size().0,head.mode.size().1);
    }
    let tag=nonce.iter().map(|b|format!("{b:02x}")).collect::<Vec<_>>().join("");
    println!("MELANIA_NATIVE_ORDINARY_DUAL_AWAITING phase={phase} nonce={tag}");
    std::io::stdout().flush()?;
    let ack=channel.receive(nonce,deadline)?.into_nonce();
    verify()?;
    if ack!=nonce || Instant::now()>=deadline {return Err("invalid dual echo or deadline".into());}
    println!("MELANIA_NATIVE_ORDINARY_DUAL_RECEIVED={phase}");
    Ok(ack)
}

pub(super) fn observe(
    fd:OwnedFd,eligible:&dyn Fn()->bool,requested:Instant,
    state:&mut BridgeState,display:&mut Display<BridgeState>,events:&mut calloop::EventLoop<'_,BridgeState>,
)->Result<(),Box<dyn Error>> {
    let locker=state.lock_wire_pending.as_ref().ok_or("dual fixture lacks its pending locker")?;
    let lock=locker.ext_session_lock().clone();
    let client=lock.client().ok_or("dual locker died before black")?;
    let peer=client.id();
    let watched=client.get_data::<BridgeClientState>().and_then(|data|data.lock_held_disconnected.clone())
        .ok_or("missing exact dual locker watcher")?;
    let role=state.lock_wire_surface.as_ref().ok_or("missing real Wayland lock role")?.wl_surface().clone();
    if !role.client().is_some_and(|owner|owner.id()==peer) {return Err("dual locker role is foreign".into());}
    let notes=state.ordinary_dual_notes.as_ref().map(|slots|->Result<_,Box<dyn Error>>{
        let snapshot=|i:usize|->Result<_,Box<dyn Error>>{
            let slot=&slots[i];
            let top=slot.role.clone().filter(|top|top.alive()).ok_or("unknown original dual Notes role")?;
            let client=top.wl_surface().client().filter(|c|c.id()!=peer &&
                c.get_data::<BridgeClientState>().and_then(|d|d.kernel_peer_pid)==Some(slot.pid))
                .ok_or("dual Notes role lacks exact nonlocker peer")?;
            Ok((top,client.id(),slot.pixels.clone().ok_or("missing dual Notes SHM")?))
        };
        let pair=[snapshot(0)?,snapshot(1)?];
        if pair[0].1==pair[1].1 || pair[0].2.bytes()==pair[1].2.bytes() ||
           slots.iter().any(|slot|slot.frame.is_none()) {
            return Err("duplicate or already retired ordinary dual Notes evidence".into());
        }
        Ok(pair)
    }).transpose()?;
    let notes_live=|| notes.as_ref().is_none_or(|pair|pair.iter().all(|(top,client,_)|
        top.alive() && top.wl_surface().is_alive() &&
        top.wl_surface().client().is_some_and(|owner|owner.id()==*client)));
    let lease=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .ok_or("missing live dual seat token")?;
    let deadline=requested.checked_add(Duration::from_secs(8)).ok_or("invalid ordinary dual deadline")?;
    if Instant::now()>=deadline {return Err("dual configure deadline expired".into());}
    let published=std::cell::Cell::new(false);
    let (mut proof,mut pre_nonce)=(None,None);
    let pump=|state:&mut BridgeState,display:&mut Display<BridgeState>,
        events:&mut calloop::EventLoop<'_,BridgeState>,wait:Duration,
        verify:&dyn Fn()->Result<(),Box<dyn Error>>|->Result<(),Box<dyn Error>> {
        events.dispatch(Some(wait),state)?;
        display.dispatch_clients(state)?;
        // The trusted locker performs a sync roundtrip after receiving LOCKED.
        // Send its callback as part of each protected dispatch, not only once.
        display.flush_clients()?;
        verify()?;
        if !notes_live() || state.lock_wire_error || !state.lock_input.input_blocked() || state.focused.is_some() ||
            state.delivered_keys!=0 || state.delivered_buttons!=0 ||
            state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(lease) {
            return Err("dual optics lost exact seat or isolated input".into());
        }
        Ok(())
    };
    let notes_pixels=notes.as_ref().map(|pair|[pair[0].2.as_ref(),pair[1].2.as_ref()]);
    qemu_ordinary_dual_optics(fd,eligible,&published,notes_pixels,&mut |black,heads,verify|{
        if !notes_live() {return Err("dual Notes original role vanished".into());}
        let fronts=heads.map(|h|Front{connector:h.connector,encoder:h.encoder,crtc:h.crtc,
            fb:h.fb,timing:(h.mode,h.position)});
        if !black {
            if proof.is_some() {return Err("duplicate dual visible phase".into());}
            let nonce=fresh_nonce(&[])?;
            challenge("visible",heads,nonce,deadline,verify)?;
            pump(state,display,events,Duration::ZERO,verify)?;
            if let Some(slots)=state.ordinary_dual_notes.as_mut() {
                for (index,slot) in slots.iter_mut().enumerate() {
                    let (buffer,callback)=slot.frame.take().ok_or("missing original dual Notes callback")?;
                    buffer.release();
                    callback.done(0);
                    println!("MELANIA_NATIVE_ORDINARY_DUAL_NOTES_FRONT_PRESENTED={index}");
                }
                display.flush_clients()?;
            }
            proof=OrdinaryLock::begin(lease,peer.clone(),&fronts,requested);
            pre_nonce=Some(nonce);
            return Ok(());
        }
        let gate=proof.as_mut().ok_or("missing complete dual visible proof")?;
        for i in 0..2 {
            if !gate.record_black(lease,Instant::now(),heads[i].previous_fb,fronts[i]) {
                return Err("black receipt did not replace exact visible head".into());
            }
        }
        let prev=pre_nonce.ok_or("no dual prior challenge")?;
        let nonce=fresh_nonce(&[prev])?;
        if !gate.arm_capture(lease,Instant::now(),&fronts,nonce) {
            return Err("ordinary dual requires complete current coverage".into());
        }
        let ack=challenge("black",heads,nonce,deadline,verify)?;
        pump(state,display,events,Duration::ZERO,verify)?;
        if watched.load(Ordering::Acquire) || !lock.is_alive() || !role.is_alive() ||
            !role.client().is_some_and(|owner|owner.id()==peer) {
            return Err("dual locker died before kernel and host verification".into());
        }
        let locker=state.lock_wire_pending.take().ok_or("dual locker vanished")?;
        if !gate.confirm(lease,Instant::now(),&peer,&fronts,ack,||{
            if state.lock_input.confirm_outputs_covered(true,true) {
                locker.lock();
                published.set(true);
            }
        }) || !published.get() {return Err("dual proof rejected LOCKED".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_PUBLISHED=true");
        display.flush_clients()?;
        let end=Instant::now()+Duration::from_secs(5);
        while !watched.load(Ordering::Acquire) {
            if Instant::now()>=end {return Err("dual locker did not close exact connection".into());}
            pump(state,display,events,Duration::from_millis(12),verify)?;
        }
        pump(state,display,events,Duration::ZERO,verify)?;
        if lock.is_alive() || !gate.locker_died(lease,&peer,&fronts) ||
            !gate.post_death_coverage(lease,&fronts) {return Err("dual role-death mismatch".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_EXACT_DISCONNECT=true");
        let post=fresh_nonce(&[prev,nonce])?;
        challenge("dead",heads,post,Instant::now()+Duration::from_secs(5),verify)?;
        pump(state,display,events,Duration::ZERO,verify)?;
        if state.blocked_keys!=0 || state.blocked_buttons!=0 {return Err("unplanned dual input".into());}
        println!("MELANIA_NATIVE_ORDINARY_DUAL_INPUT_ARMED=true");
        std::io::stdout().flush()?;
        let end=Instant::now()+Duration::from_secs(5);
        while state.blocked_keys!=2 || state.blocked_buttons!=2 {
            if Instant::now()>=end || state.blocked_keys>2 || state.blocked_buttons>2 {
                return Err("did not block exactly 2+2 real dual input events".into());
            }
            pump(state,display,events,Duration::from_millis(12),verify)?;
        }
        println!("MELANIA_NATIVE_ORDINARY_DUAL_INPUT_DROPPED=2,2 forwarded=0,0");
        let after=fresh_nonce(&[prev,nonce,post])?;
        challenge("input",heads,after,Instant::now()+Duration::from_secs(5),verify)?;
        pump(state,display,events,Duration::ZERO,verify)?;
        if !gate.post_death_coverage(lease,&fronts) {return Err("dual black lost after input".into());}
        println!("MELANIA_NATIVE_SESSION_READY=false");
        println!("MELANIA_NATIVE_ORDINARY_DUAL_PASS=true");
        std::io::stdout().flush()?;
        Ok(())
    })
}
