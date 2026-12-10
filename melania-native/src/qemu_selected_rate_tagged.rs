//! Private destructive-to-the-disposable-VM fixture only. No UI, clients,
//! arbitrary property lists, legacy event reader, or fallback modeset.
use super::*;
use crate::{
    native_mode_preview::ModePreviewEpoch,
    native_selected_refresh_event::{ArmedSelectedRefreshEvent, MatchedSelectedRefreshEvent,
        SelectedRefreshEventScope, SelectedRefreshLeg},
};
use std::num::NonZeroU64;
use std::{io, mem, os::fd::AsRawFd, time::{Duration, Instant}};
use rustix::event::{PollFd, PollFlags, poll};
use std::sync::atomic::{AtomicBool, Ordering};

const ATOMIC:libc::c_ulong=0xc038_64bc;
const _:()={
    assert!(mem::size_of::<drm_ffi::drm_mode_atomic>()==56);
    assert!(mem::offset_of!(drm_ffi::drm_mode_atomic,user_data)==48);
    assert!(mem::size_of::<drm_ffi::drm_event_vblank>()==32);
    assert!(mem::offset_of!(drm_ffi::drm_event_vblank,crtc_id)==28);
};

fn exact_event(bytes:&[u8],crtc:u32,cookie:u64)->bool {
    drm::control::from_u32(crtc).zip(std::num::NonZeroU64::new(cookie))
        .is_some_and(|(crtc,cookie)|
           crate::native_drm_flip::SelectedModeEvent::new(crtc,cookie).verify(bytes).is_ok())
}

fn poll_flags(card:&DrmDeviceFd, millis:i32)->io::Result<PollFlags>{
    let mut fds=[PollFd::new(card,PollFlags::IN)];
    poll(&mut fds,millis).map_err(io::Error::from)?;
    Ok(fds[0].revents())
}

fn submit_with_attempt_boundary(
    attempted:&AtomicBool,before:impl FnOnce()->io::Result<()>,
    ioctl:impl FnOnce()->io::Result<()>,
)->io::Result<Instant>{
    before()?;
    let deadline=Instant::now()+Duration::from_secs(2);
    // An ioctl error cannot itself establish the hardware outcome.
    attempted.store(true,Ordering::Release);
    ioctl()?;
    Ok(deadline)
}

/// Minted only after a raw exact cookie/CRTC event on the exclusive worker
/// queue. This is not a route/front readback or a permission to submit.
#[doc(hidden)]
pub struct VerifiedTaggedModeCompletion {
    crtc:crtc::Handle,
    cookie:std::num::NonZeroU64,
    submitted:Instant,
    verified:Instant,
}

impl VerifiedTaggedModeCompletion {
    pub fn identity(&self)->(crtc::Handle,std::num::NonZeroU64,Instant,Instant) {
        (self.crtc,self.cookie,self.submitted,self.verified)
    }
}

fn selected_tagged_commit(
    card:&DrmDeviceFd,selected:crtc::Handle,key:property::Handle,blob:u64,cookie:u64,
    attempted:&AtomicBool,mut guard:impl FnMut()->Result<(),String>,
    scope:Option<SelectedRefreshEventScope>,
)->Result<(VerifiedTaggedModeCompletion,Option<MatchedSelectedRefreshEvent>),Box<dyn Error>>{
    if blob==0 || !poll_flags(card,0)?.is_empty() {
        return Err("tagged fixture event queue was not empty at submit".into());
    }
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let armed=scope.map(|scope|ArmedSelectedRefreshEvent::new(
        scope,selected,Instant::now(),Duration::from_secs(2))).transpose()?;
    let nonzero_cookie=match &armed {
        Some(armed)=>armed.cookie(),
        None=>NonZeroU64::new(cookie).ok_or("missing tagged cookie")?,
    };
    let object=[u32::from(selected)];
    let properties=[u32::from(key)];
    let counts=[1u32];
    let values=[blob];
    let mut raw=drm_ffi::drm_mode_atomic{
        flags:(AtomicCommitFlags::ALLOW_MODESET|AtomicCommitFlags::PAGE_FLIP_EVENT|AtomicCommitFlags::NONBLOCK).bits(),
        count_objs:1,objs_ptr:object.as_ptr() as usize as u64,count_props_ptr:counts.as_ptr() as usize as u64,
        props_ptr:properties.as_ptr() as usize as u64,prop_values_ptr:values.as_ptr() as usize as u64,
        reserved:0,user_data:nonzero_cookie.get(),
    };
    // These fixed-size request arrays outlive the syscall's copy. No buffer
    // or kernel data are accessed out of bounds, and no retry can duplicate it.
    let deadline=submit_with_attempt_boundary(attempted,||{
        guard().map_err(io::Error::other)?;
        crate::native_drm_master::verify_drm_master(card.as_fd()).map_err(io::Error::other)
    },||{
        if unsafe{libc::ioctl(card.as_fd().as_raw_fd(),ATOMIC,&mut raw)}==0 {
            Ok(())
        } else {Err(io::Error::last_os_error())}
    })?;
    loop {
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        if Instant::now()>=deadline {return Err("tagged selected completion timed out".into());}
        let ready=poll_flags(card,10)?;
        if ready.is_empty() {continue;}
        if ready!=PollFlags::IN {return Err("foreign tagged DRM queue status".into());}
        let mut bytes=[0u8;64];
        // SEAT uses NONBLOCK, verified before entering the diagnostic, and
        // the worker owns the only event reader during its loan.
        let len=unsafe{libc::read(card.as_fd().as_raw_fd(),bytes.as_mut_ptr().cast(),bytes.len())};
        if len<0 {return Err(io::Error::last_os_error().into());}
        if !poll_flags(card,0)?.is_empty() {
            return Err("foreign, stale, coalesced or trailing DRM event".into());
        }
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let verified=Instant::now();
        if verified>=deadline {return Err("tagged completion exceeded submit-relative bound".into());}
        let matched=if let Some(armed)=armed {
            Some(armed.match_event(scope,verified,&bytes[..len as usize])?)
        } else {
            if !exact_event(&bytes[..len as usize],u32::from(selected),nonzero_cookie.get()) {
                return Err("unmatched legacy tagged DRM event".into());
            }
            None
        };
        return Ok((VerifiedTaggedModeCompletion{crtc:selected,cookie:nonzero_cookie,
            submitted:deadline-Duration::from_secs(2),verified},matched));
    }
}

struct HeldModeBlobs<'a> {
    inner:TrialModeBlobs<'a>,
    attempted:&'a AtomicBool,
}
impl Drop for HeldModeBlobs<'_> {
    fn drop(&mut self) {
        if self.attempted.load(Ordering::Acquire) {
            // Suppress TrialModeBlobs' destroy ioctls on ambiguous hardware.
            // Device/file refs live until terminal disposable process exit.
            self.inner.ids.clear();
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
#[doc(hidden)]
pub enum TaggedPhase { Candidate, Restored }

/// Owned observations, not the rollback blob or any operational descriptor.
#[doc(hidden)]
pub struct TaggedFronts {
    pub(super) phase:TaggedPhase,
    pub(super) event:VerifiedTaggedModeCompletion,
    pub(super) selected:connector::Handle,
    pub(super) routes:crate::native_output_topology::NativeOutputTopology,
    pub(super) before:Vec<crate::native_output_topology::ActiveOutputTiming<Mode>>,
    pub(super) target:Vec<crate::native_output_topology::ActiveOutputTiming<Mode>>,
}

impl TaggedFronts {
    pub fn phase(&self)->TaggedPhase {self.phase}
    pub fn event(&self)->&VerifiedTaggedModeCompletion {&self.event}
    pub fn selected(&self)->connector::Handle {self.selected}
    pub fn routes(&self)->&crate::native_output_topology::NativeOutputTopology {&self.routes}
    pub fn modes(&self)->(&[crate::native_output_topology::ActiveOutputTiming<Mode>],
        &[crate::native_output_topology::ActiveOutputTiming<Mode>]) {(&self.before,&self.target)}
}

pub(super) enum CandidateDisposition {
    Reverse,
    Keep,
    /// Only the scoped preview ordinary-frame pump may supply this, after
    /// consuming the exact selected CRTC's real new client presentation.
    #[allow(dead_code)]
    ReverseAfterFrame {
        generation:u64,
        receipt:crate::native_output_dispatch::MultiOutputFlipReceipt,
    },
}

/// A retained result exists only after the selected DRM state has been
/// verified both before and after closing the temporary mode handles.
pub(super) struct KeptRefresh {
    pub(super) selected:connector::Handle,
    pub(super) routes:crate::native_output_topology::NativeOutputTopology,
    pub(super) target:Vec<crate::native_output_topology::ActiveOutputTiming<Mode>>,
}

pub(super) fn exercise(
    card:&DrmDeviceFd,attempted:&AtomicBool,guard:impl FnMut()->Result<(),String>,
)->Result<(),Box<dyn Error>> {
    exercise_classified(card,attempted,guard,None,None,None).map(|_|())
}

/// The callback is entered only after real tagged completion and full
/// verified scanout. Both explicit mode blobs stay live across it. Errors
/// leave the armed ambiguity flag for the enclosing *terminal* VM owner:
/// there is deliberately no best-effort detach, reverse or blob cleanup.
pub(super) fn exercise_classified(
    card:&DrmDeviceFd,attempted:&AtomicBool,mut guard:impl FnMut()->Result<(),String>,
    mut presenter:Option<&mut crate::native_output_dispatch::NativeMultiOutputFlips<'_,DrmDeviceFd>>,
    transaction:Option<(ModePreviewEpoch,NonZeroU64)>,
    mut settle:Option<&mut dyn FnMut(TaggedFronts,&mut dyn FnMut()->Result<(),String>,
        &mut crate::native_output_dispatch::NativeMultiOutputFlips<'_,DrmDeviceFd>)
        ->Result<CandidateDisposition,Box<dyn Error>>>,
)->Result<Option<KeptRefresh>,Box<dyn Error>>{
    use crate::native_output_topology::{inspect_stable_active_outputs_with_timings,verify_unchanged_scanout_epoch};
    use crate::native_mode_preview::OutputOrientation;
    guard()?;
    crate::native_drm_master::verify_drm_master(card.as_fd())?;
    let fd_flags=unsafe{libc::fcntl(card.as_fd().as_raw_fd(),libc::F_GETFL)};
    if fd_flags<0 || fd_flags&libc::O_NONBLOCK==0 {return Err("tagged diagnostic needs existing nonblocking seat FD".into());}
    let (mut routes,modes)=inspect_stable_active_outputs_with_timings(card)?;
    if routes.active.len()!=2 {return Err("tagged diagnostic requires exactly two acquired routes".into());}
    let mut virtual_heads=[None,None];
    for head in &routes.active {
        let c=card.get_connector(head.connector,false)?;
        if c.interface()!=connector::Interface::Virtual || !matches!(c.interface_id(),1|2) ||
            c.state()!=connector::State::Connected || c.current_encoder()!=Some(head.original_encoder) {
            return Err("tagged diagnostic lost acquired virtual connector identity".into());
        }
        if virtual_heads[(c.interface_id()-1) as usize].replace(*head).is_some(){
            return Err("tagged diagnostic ambiguous virtual connector".into());
        }
    }
    let [Some(left),Some(right)]=virtual_heads else {return Err("tagged diagnostic lost original pair".into());};
    let before=modes.iter().find(|mode|mode.crtc==right.crtc).ok_or("missing selected incumbent")?.mode;
    let left_mode=modes.iter().find(|mode|mode.crtc==left.crtc).ok_or("missing spectator timing")?.mode;
    if crate::outputs::exact_mode_key(&left_mode).is_none_or(|key|(key.width,key.height,key.refresh_millihz)!=(1280,800,74994))
        || left.original_fb==right.original_fb {return Err("tagged diagnostic lost spectator or unique fronts".into());}
    let after=guardless_exact_r0_pair(card,right,before)?;
    if settle.is_some()!=presenter.is_some() || transaction.is_some()!=presenter.is_some() {
        return Err("retained diagnostic requires the original presenter before submission".into());
    }
    let prepared=if let Some(presenter)=presenter.as_deref_mut() {
        let prepared=presenter.prepare_selected_refresh(right.connector,after)?;
        presenter.test_prepared_selected_refresh(&prepared,&mut guard)?;
        println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_GENERIC_TEST_ONLY=true");
        println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_PRESENTER_TEST_ONLY=true");
        Some(prepared)
    } else {None};
    let (key,incumbent)=get_property(card,right.crtc,b"MODE_ID")?;
    let property=card.get_property(key)?;
    if incumbent==0 || !property.mutable() || property.value_type()!=property::ValueType::Blob {
        return Err("tagged diagnostic lacks mutable incumbent MODE_ID".into());
    }
    let mut blobs=HeldModeBlobs{inner:TrialModeBlobs{card,ids:Vec::new()},attempted};
    let legacy_targets=if prepared.is_none() {
        let candidate_blob=blobs.inner.create(&after)?;
        let rollback_blob=blobs.inner.create(&before)?;
        if candidate_blob==rollback_blob || incumbent==candidate_blob || incumbent==rollback_blob {
            return Err("tagged diagnostic did not retain distinct owned candidate/recovery blobs".into());
        }
        Some((candidate_blob,rollback_blob))
    } else {None};
    let mut candidate_modes=modes.clone();
    candidate_modes.iter_mut().find(|mode|mode.crtc==right.crtc).ok_or("lost selected mode")?.mode=after;
    let verify=|routes:&crate::native_output_topology::NativeOutputTopology,expected:&[_],id:u64,
        guard:&mut dyn FnMut()->Result<(),String>|->Result<(),Box<dyn Error>>{
        guard()?;
        crate::native_drm_master::verify_drm_master(card.as_fd())?;
        let live=inspect_stable_active_outputs_with_timings(card)?;
        verify_unchanged_scanout_epoch(routes,expected,&live.0,&live.1)?;
        // Plane lookup is keyed by CRTC *and the current FB*. Scope-check
        // the complete sample above, then use its front rather than the
        // framebuffer that the selected app displayed before the preview.
        let current=|original:ActiveOutputRoute|live.0.active.iter()
            .find(|route|route.connector==original.connector && route.crtc==original.crtc)
            .copied().ok_or("selected refresh lost the verified current primary plane route");
        let (current_left,current_right)=(current(left)?,current(right)?);
        if get_property(card,right.crtc,b"MODE_ID")?!=(key,id)
           || read_orientation(card,current_left)?!=OutputOrientation::Normal || read_orientation(card,current_right)?!=OutputOrientation::Normal
           || guardless_exact_r0_pair(card,current_right,before)?!=after {
            return Err("tagged diagnostic mode/route/projection changed or was not applied".into());
        }
        guard()?;
        Ok(())
    };
    let pid=u64::from(std::process::id())<<32;
    let mut source=incumbent;
    let per_leg_uncertainty=AtomicBool::new(false);
    for (phase,expected_source,expected_result,cookie) in [
        (TaggedPhase::Candidate,modes.as_slice(),candidate_modes.as_slice(),pid|1),
        (TaggedPhase::Restored,candidate_modes.as_slice(),modes.as_slice(),pid|2),
    ] {
        verify(&routes,expected_source,source,&mut guard)?;
        let leg=match phase {TaggedPhase::Candidate=>SelectedRefreshLeg::Apply,TaggedPhase::Restored=>SelectedRefreshLeg::Restore};
        let current_scope=||->Result<Option<SelectedRefreshEventScope>,String>{
            let Some((preview,operation))=transaction else {return Ok(None);};
            let scanout=presenter.as_deref().and_then(|owner|owner.presentation_epoch())
                .ok_or("selected refresh presenter lost its scanout acquisition")?;
            Ok(Some(SelectedRefreshEventScope{preview,scanout,operation,leg}))
        };
        let label=match phase {TaggedPhase::Candidate=>"candidate",TaggedPhase::Restored=>"restored"};
        let (event,target)=if let Some(prepared)=prepared.as_ref() {
            let expected=current_scope()?.ok_or("lost selected phase scope")?;
            let proof=presenter.as_deref_mut().ok_or("lost original selected presenter")?
                .write_prepared_selected_refresh_leg(
                    prepared,expected,&per_leg_uncertainty,attempted,||{
                        guard()?;
                        Ok(transaction.map(|(preview,operation)|SelectedRefreshEventScope{
                            preview,scanout:expected.scanout,operation,leg
                        }))
                    })?;
            println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_PRESENTER_LEG={label} cookie:{}",proof.cookie);
            verify(&routes,expected_result,proof.mode_blob,&mut guard)?;
            println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_SCOPED_EVENT={label} cookie:{}",proof.cookie);
            println!("MELANIA_NATIVE_QEMU_ACTIVE_SELECTED_NATIVE_WRITER={label} cookie:{} crtc:{} sequence:{}",
                     proof.cookie,u32::from(proof.crtc),proof.sequence);
            (VerifiedTaggedModeCompletion{crtc:proof.crtc,cookie:proof.cookie,
                submitted:proof.submitted,verified:proof.verified},proof.mode_blob)
        } else {
            let (candidate,rollback)=legacy_targets.ok_or("lost disposable mode blobs")?;
            let target=match phase {TaggedPhase::Candidate=>candidate,TaggedPhase::Restored=>rollback};
            card.atomic_commit(AtomicCommitFlags::TEST_ONLY|AtomicCommitFlags::ALLOW_MODESET,
                selected_mode_id_r0_request(right.crtc,key,target))?;
            verify(&routes,expected_source,source,&mut guard)?;
            let (event,_)=selected_tagged_commit(card,right.crtc,key,target,cookie,attempted,&mut guard,None)?;
            verify(&routes,expected_result,target,&mut guard)?;
            (event,target)
        };
        source=target;
        let (_,cookie,_,_)=event.identity();
        let right_front=routes.active.iter().find(|r|r.connector==right.connector)
            .ok_or("verified selected refresh lost its scanout front")?.original_fb;
        println!("MELANIA_NATIVE_QEMU_SELECTED_TAGGED_RATE={label} right:{}:{}:{} left:{}:{}:{} cookie:{cookie}",
            u32::from(right.connector),u32::from(right.crtc),u32::from(right_front),
            u32::from(left.connector),u32::from(left.crtc),u32::from(left.original_fb));
        if let Some(callback)=settle.as_mut() {
            let disposition=callback(TaggedFronts{phase,event,selected:right.connector,routes:routes.clone(),
                before:expected_source.to_vec(),target:expected_result.to_vec()},&mut guard,
                presenter.as_deref_mut().ok_or("lost retained scene presenter")?)?;
            if let CandidateDisposition::ReverseAfterFrame{generation,ref receipt}=disposition {
                if phase!=TaggedPhase::Candidate ||
                    !presenter.as_deref_mut().ok_or("lost selected ordinary-frame presenter")?
                        .verify_quiescent_topology()? {
                    return Err("only a settled candidate may change its selected client front".into());
                }
                guard()?;
                let (live,live_modes)=inspect_stable_active_outputs_with_timings(card)?;
                routes=crate::native_output_topology::advance_selected_preview_front(
                    &routes,expected_result,right.connector,generation,receipt,&live,&live_modes)?;
            }
            // A callback or a long wait cannot turn a changed peer/route/FB into
            // a valid source for reverse, or a stale restore into cleanup.
            verify(&routes,expected_result,target,&mut guard)?;
            if matches!(disposition,CandidateDisposition::Keep) {
                if phase!=TaggedPhase::Candidate {return Err("only a live candidate can be kept".into());}
                blobs.inner.close()?;
                verify(&routes,expected_result,target,&mut guard)?;
                return Ok(Some(KeptRefresh{selected:right.connector,routes:routes.clone(),target:expected_result.to_vec()}));
            }
        }
    }
    verify(&routes,&modes,source,&mut guard)?;
    blobs.inner.close()?;
    verify(&routes,&modes,source,&mut guard)?;
    Ok(None)
}

#[cfg(test)]
#[test]
fn raw_completion_never_infers_cookie_or_crtc_from_queue_position(){
    let mut event=[0u8;32];
    event[..4].copy_from_slice(&drm_ffi::DRM_EVENT_FLIP_COMPLETE.to_ne_bytes());
    event[4..8].copy_from_slice(&32u32.to_ne_bytes());
    event[8..16].copy_from_slice(&(1u64<<40).to_ne_bytes());
    event[28..32].copy_from_slice(&42u32.to_ne_bytes());
    assert!(exact_event(&event,42,1<<40));
    assert!(!exact_event(&event,43,1<<40));
    assert!(!exact_event(&event,42,0));
    assert!(!exact_event(&event,42,(1<<40)+1));
    assert!(!exact_event(&event[..31],42,1<<40));
    assert!(!exact_event(&[event,event].concat(),42,1<<40));
}

#[cfg(test)]
#[test]
fn ambiguity_boundary_distinguishes_pre_submit_refusal_and_unsettled_ioctl() {
    let attempted=AtomicBool::new(false);
    assert!(submit_with_attempt_boundary(&attempted,
        ||Err(io::Error::other("lost guard")),||panic!("no ioctl before the final fence")).is_err());
    assert!(!attempted.load(Ordering::Acquire));
    assert!(submit_with_attempt_boundary(&attempted,||Ok(()),||{
        assert!(attempted.load(Ordering::Acquire));
        Err(io::Error::other("unknown ioctl result"))
    }).is_err());
    assert!(attempted.load(Ordering::Acquire));
    assert!(submit_with_attempt_boundary(&attempted,
        ||Err(io::Error::other("cannot verify original after candidate")),||panic!("no rollback fallback")).is_err());
    assert!(attempted.load(Ordering::Acquire));
}
