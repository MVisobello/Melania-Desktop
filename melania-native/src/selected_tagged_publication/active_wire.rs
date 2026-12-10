//! Active receiver bridge driver, dormant until a separate disposable
//! launcher owns both worker ends, live seat/udev dispatch and failure cage.
use super::*;
use super::super::qemu_selected_wayland_peer::OriginalWirePeer;
use drm::control::Device as ControlDevice;
use melania_native::native_atomic_output_test::{RetainedBridgeControl,TaggedPhase};
use std::os::fd::{AsFd,BorrowedFd};

const RECEIPT_LIMIT:Duration=Duration::from_secs(8);

fn current(state:&BridgeState,epoch:ModePreviewEpoch)->Option<ModePreviewEpoch>{
    (!state.gpu_watch.revoked()).then_some(epoch).filter(|epoch|
        state.native_presentation_guard.accepts(epoch.presentation,state.lifecycle.seat_active()))
}

fn check(state:&BridgeState,parked:&ParkedBridgeProducers,epoch:ModePreviewEpoch)->Result<(),Box<dyn Error>>{
    state.continuous_submission_failure.check()?;
    if current(state,epoch).is_none() || parked.epoch!=epoch.presentation ||
        !state.selected_frame_producers_parked || !state.pointer_buttons_held.is_empty() ||
        state.window_interaction.active_key().is_some() || authenticated_park_roles(state)?!=parked.roles {
        return Err("active retained wire lost exact seat/udev epoch or original two-role park".into());
    }
    Ok(())
}

fn wait<T>(
    state:&mut BridgeState,parked:&ParkedBridgeProducers,epoch:ModePreviewEpoch,
    limit:Option<Instant>,pulse:&mut impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
    mut test:impl FnMut(&mut BridgeState)->Result<Option<T>,Box<dyn Error>>,
)->Result<T,Box<dyn Error>>{
    loop {
        // Caller pumps the real event loop, not a sleep or alternate expiry clock.
        pulse(state)?;
        check(state,parked,epoch)?;
        if limit.is_some_and(|end|Instant::now()>=end){return Err("retained wire receipt expired".into());}
        if let Some(value)=test(state)? {return Ok(value);}
    }
}

fn readback(fd:BorrowedFd<'_>)->Result<ObservedCohort,Box<dyn Error>>{
    melania_native::native_drm_master::verify_drm_master(fd)?;
    let cohort=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&ReadOnlyKmsFd(fd))?;
    melania_native::native_drm_master::verify_drm_master(fd)?;
    Ok(cohort)
}

fn wire_peer(state:&mut BridgeState)->Result<&mut OriginalWirePeer,Box<dyn Error>>{
    state.selected_wire_peer.as_mut().ok_or_else(||"active retained observer lost its attached peer".into())
}

pub(in super::super) fn exercise_active_wire(
    state:&mut BridgeState,handle:&DisplayHandle,owner:&OwnedSeatCard,
    controller:&mut RetainedBridgeControl,
    require_settings_try:bool,
    mut pulse:impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
)->Result<(),Box<dyn Error>>{
    let manual_revert=match std::env::var("MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_REVERT").as_deref(){
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if require_settings_try=>true,
        _=>return Err("retained Revert requires the isolated Settings request fixture".into()),
    };
    let allow_keep=match std::env::var("MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_KEEP").as_deref(){
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if require_settings_try && !manual_revert=>true,
        _=>return Err("retained Keep requires its own isolated Settings request fixture".into()),
    };
    let fresh_frame=match std::env::var("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRAME").as_deref(){
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if require_settings_try && !manual_revert && !allow_keep=>true,
        _=>return Err("selected client frame needs isolated Settings timeout mode".into()),
    };
    let epoch=controller.epoch();
    let mut held=Some(park_bridge_frame_producers(state)?);
    let result=(||->Result<(),Box<dyn Error>>{
        let parked=held.as_ref().unwrap();
        check(state,parked,epoch)?;
        let fd=owner.live_fd()?.as_fd();
        let mut verified_pulse=|state:&mut BridgeState|->Result<(),Box<dyn Error>>{
            pulse(state)?;
            owner.verify_identity()?;
            melania_native::native_drm_master::verify_drm_master(fd)?;
            Ok(())
        };
        let initial=readback(fd)?;
        let mut heads=[None,None];
        for route in &initial.0.active {
            let connector=ReadOnlyKmsFd(fd).get_connector(route.connector,false)?;
            let side=connector.interface_id();
            if connector.interface()!=connector::Interface::Virtual || !matches!(side,1|2) ||
                connector.current_encoder()!=Some(route.original_encoder) ||
                heads[(side-1) as usize].replace(route.connector).is_some(){
                return Err("active retained wire requires original exact virtual connector pair".into());
            }
        }
        let [Some(left),Some(right)]=heads else {return Err("missing original two wire outputs".into());};
        let [(1,first),(2,second)]=parked.roles.as_slice()
            else {return Err("missing original two wire roles in exact slot order".into());};
        let output=|id|state.presented_output_membership.registered_output(u32::from(id))
            .ok_or("missing existing registered wire output");
        let (spectator,selected)=(output(left)?,output(right)?);
        let global=OriginalWirePeer::register(state,handle,[first.clone(),second.clone()],&spectator,&selected)?;
        wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
            Ok(wire_peer(state)?.attached().then_some(())))?;
        let mut revert_endpoint=None;
        if require_settings_try {
            // No modeset before an exact catalogue choice from the normal
            // bounded Settings IPC. A revoked epoch still aborts the fixture.
            let card=ReadOnlyKmsFd(fd);
            let mut choice=melania_native::native_mode_preview_ipc::QemuRetainedRefreshSelection::open(
                &card,epoch,right,||owner.verify_identity().map(|_|()))?;
            choice.announce();
            std::io::stdout().flush()?;
            wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
                Ok(choice.poll(&card,current(state,epoch),||owner.verify_identity().map(|_|()))?.then_some(())))?;
            println!("MELANIA_NATIVE_QEMU_ACTIVE_SETTINGS_TRY_VERIFIED=true");
            if manual_revert || allow_keep {revert_endpoint=Some(choice);}
        }
        controller.start(current(state,epoch))?;
        let candidate=wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
           Ok(controller.take_fronts(TaggedPhase::Candidate,current(state,epoch))?))?;
        let (modes,new_modes)=candidate.modes();
        verify_unchanged_scanout_epoch(&initial.0,&initial.1,candidate.routes(),modes)?;
        if candidate.selected()!=right {return Err("retained worker selected a different real connector".into());}
        let (_,candidate_cookie,_,_)=candidate.event().identity();
        let candidate_request=SelectedPublication{epoch:epoch.presentation,queue:controller.queue(),
            cookie:candidate_cookie,selected:right,routes:candidate.routes(),before:modes,target:new_modes};
        let (mut policy,ack)=publish_verified_candidate_and_arm_policy(state,parked,&candidate_request,
            fd,epoch.routing_revision,1,candidate.event())?;
        controller.candidate_metadata(current(state,epoch),candidate_cookie,ack.shown)?;
        wire_peer(state)?.challenge(candidate_cookie,74993)?;
        let observed=wait(state,parked,epoch,Some(ack.shown+RECEIPT_LIMIT),&mut verified_pulse,|state|
            wire_peer(state)?.take_receipt(candidate_cookie))?;
        controller.original_client_observed(current(state,epoch),candidate_cookie,observed)?;
        // The Keep fixture uses the candidate observation as its sole
        // release. Hold it until the dispatcher actually adopts the mode.
        if !allow_keep && !fresh_frame {wire_peer(state)?.acknowledge(candidate_cookie)?;}
        let deadline=ack.shown.checked_add(melania_native::native_mode_preview::MODE_CONFIRMATION_WINDOW)
            .ok_or("retained confirmation deadline overflow")?;
        let mut reverse_fronts=candidate.routes().clone();
        if fresh_frame {
            let frame=wait(state,parked,epoch,Some(deadline),&mut verified_pulse,|state|
                Ok(controller.take_frame_offer(current(state,epoch),candidate_cookie,right,deadline)?))?;
            let frame_bound=(Instant::now()+RECEIPT_LIMIT).min(frame.deadline);
            let original_roles=parked.roles.clone();
            let original_right=original_roles[1].1.clone();
            return_bridge_frame_producers(state,&mut held)?;
            state.selected_one_frame=Some((original_right,epoch.presentation,frame_bound,false));
            controller.admit_frame(current(state,epoch),frame)?;
            wire_peer(state)?.acknowledge(candidate_cookie)?;
            let mut shown=None;
            let completion=loop {
                verified_pulse(state)?;
                state.continuous_submission_failure.check()?;
                if current(state,epoch).is_none() || Instant::now()>=frame_bound ||
                    !wire_peer(state)?.attached() || authenticated_park_roles(state)?!=original_roles ||
                    !state.pointer_buttons_held.is_empty() || state.window_interaction.active_key().is_some() {
                    return Err("selected preview lost the original client or active seat during frame".into());
                }
                if shown.is_none(){shown=controller.take_frame_receipt(current(state,epoch),frame)?;}
                if let Some(receipt)=shown.filter(|_|state.continuous_frame_count==3 && state.frame_callback_count==3) {
                    break receipt;
                }
            };
            let (live,live_modes)=readback(fd)?;
            let expected_generation=state.continuous_redraw.presented_generation().ok_or("no current presented client frame")?;
            let original_front=candidate.routes().active.iter().find(|r|r.connector==right)
                .ok_or("no original selected front before the fresh frame")?.original_fb;
            reverse_fronts=melania_native::native_output_topology::advance_selected_preview_front(
                candidate.routes(),new_modes,right,expected_generation,&completion,&live,&live_modes)?;
            policy.record_verified_front(candidate_cookie,original_front,&completion,current(state,epoch),Instant::now())
                .map_err(|why|format!("preview new front could not carry through reverse: {why:?}"))?;
            held=Some(park_bridge_frame_producers_at(state,true)?);
            state.selected_one_frame=None;
            check(state,held.as_ref().unwrap(),epoch)?;
            controller.confirm_frame_parked(current(state,epoch),frame)?;
            println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_CLIENT_FRONT_VERIFIED=generation={} connector={} crtc={} old_fb={} fb={}",
                completion.generation,u32::from(right),u32::from(completion.crtc),
                u32::from(original_front),u32::from(completion.framebuffer));
        }
        let parked=held.as_ref().ok_or("selected preview lost its reparked producers")?;
        use melania_native::native_mode_preview_ipc::QemuRetainedModeDecision;
        enum Disposition {
            Expired,
            Manual(melania_native::native_mode_preview::QemuSelectedManualRestore),
            Keep(melania_native::native_mode_preview::QemuSelectedKeep),
        }
        let restore=wait(state,parked,epoch,None,&mut verified_pulse,|state|{
            if !wire_peer(state)?.attached(){return Err("original wire peer retired before expiry".into());}
            let current=current(state,epoch);
            if let Some(endpoint)=revert_endpoint.as_mut() {
                if let Some(decision)=endpoint.poll_decision(current,1,deadline,allow_keep)? {
                    let now=Instant::now();
                    if now<deadline {
                        let disposition=match decision {
                            QemuRetainedModeDecision::Revert(received)=>Disposition::Manual(
                                policy.begin_manual_restore(1,2,current,received,now)
                                    .map_err(|why|format!("retained manual Revert refused: {why:?}"))?),
                            QemuRetainedModeDecision::Keep(received)=>Disposition::Keep(
                                policy.authorize_keep(1,current,received,now)
                                    .map_err(|why|format!("retained Keep refused: {why:?}"))?),
                        };
                        return Ok(Some(disposition));
                    }
                }
            }
            Ok(policy.begin_expired_restore(2,current,Instant::now())
                .map_err(|why|format!("retained expiry refused: {why:?}"))?.then_some(Disposition::Expired))
        })?;
        match restore {
            Disposition::Expired=>{
                controller.authorized_expiry(current(state,epoch),candidate_cookie)?;
                println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_POLICY_EXPIRED_MS={}",ack.shown.elapsed().as_millis());
            }
            Disposition::Manual(authorization)=>{
                controller.authorized_manual_restore(current(state,epoch),authorization)?;
                println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_MANUAL_RESTORE_MS={}",ack.shown.elapsed().as_millis());
            }
            Disposition::Keep(authorization)=>{
                controller.authorized_keep(current(state,epoch),authorization)?;
                println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_REQUEST_MS={}",ack.shown.elapsed().as_millis());
                wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
                    Ok(controller.kept(current(state,epoch))?.then_some(())))?;
                let (live_routes,live_modes)=readback(fd)?;
                verify_unchanged_scanout_epoch(candidate.routes(),new_modes,&live_routes,&live_modes)?;
                return_bridge_frame_producers(state,&mut held)?;
                wire_peer(state)?.acknowledge(candidate_cookie)?;
                handle.disable_global::<BridgeState>(global);
                state.selected_wire_peer.take();
                println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_KEEP_ADOPTED=true");
                return Ok(());
            }
        }

        if allow_keep {wire_peer(state)?.acknowledge(candidate_cookie)?;}
        let restored=wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
            Ok(controller.take_fronts(TaggedPhase::Restored,current(state,epoch))?))?;
        let (reverse_source,reverse_target)=restored.modes();
        verify_unchanged_scanout_epoch(&reverse_fronts,new_modes,restored.routes(),reverse_source)?;
        verify_unchanged_scanout_epoch(&reverse_fronts,&initial.1,restored.routes(),reverse_target)?;
        let actual=readback(fd)?;
        verify_unchanged_scanout_epoch(&reverse_fronts,&initial.1,&actual.0,&actual.1)?;
        let (reverse_crtc,reverse_cookie,_,event_at)=restored.event().identity();
        let right_crtc=initial.0.active.iter().find(|r|r.connector==right).ok_or("old right CRTC disappeared")?.crtc;
        if restored.selected()!=right || reverse_crtc!=right_crtc || event_at>Instant::now() {
            return Err("retained reverse delivery belongs to another route".into());
        }
        policy.verify_restored(2,reverse_cookie,(u32::from(right),u32::from(reverse_crtc)),
            cohort_policy_heads(&actual.0,&actual.1)?,current(state,epoch),Instant::now())
            .map_err(|why|format!("exact retained reverse was not verified: {why:?}"))?;
        let reverse_request=SelectedPublication{epoch:epoch.presentation,queue:controller.queue(),
            cookie:reverse_cookie,selected:right,routes:restored.routes(),before:reverse_source,target:reverse_target};
        let restored_ack=publish_existing_selected_global(state,parked,&reverse_request,fd,||current(state,epoch).is_some())?;
        wire_peer(state)?.challenge(reverse_cookie,60004)?;
        wait(state,parked,epoch,Some(restored_ack.shown+RECEIPT_LIMIT),&mut verified_pulse,|state|
            wire_peer(state)?.take_receipt(reverse_cookie))?;
        controller.restored_metadata(current(state,epoch),reverse_cookie,restored_ack.shown)?;
        wait(state,parked,epoch,Some(Instant::now()+RECEIPT_LIMIT),&mut verified_pulse,|state|
            Ok(controller.rejoined(current(state,epoch))?.then_some(())))?;
        return_bridge_frame_producers(state,&mut held)?;
        wire_peer(state)?.acknowledge(reverse_cookie)?;
        handle.disable_global::<BridgeState>(global);
        state.selected_wire_peer.take();
        Ok(())
    })();
    if result.is_err(){controller.abort();}
    result
}
