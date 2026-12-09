//! Exact timings for the separately opted-in stock QEMU refresh fixture.
//! No acceptance of rounded labels, a second connector or a made-up mode.

use drm::control::{Mode, ModeFlags};

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct Timing {
    clock: u32,
    horizontal: (u16,u16,u16,u16),
    vertical: (u16,u16,u16,u16),
    scan: u16,
    progressive: bool,
}

impl From<&Mode> for Timing {
    fn from(mode:&Mode)->Self {
        let (width,height)=mode.size();
        let (hs,he,ht)=mode.hsync();
        let (vs,ve,vt)=mode.vsync();
        Self {
            clock:mode.clock(),horizontal:(width,hs,he,ht),vertical:(height,vs,ve,vt),
            scan:mode.vscan(),
            progressive:!mode.flags().intersects(ModeFlags::INTERLACE|ModeFlags::DBLSCAN),
        }
    }
}

fn classify(timing:Timing)->Option<u32> {
    let Timing{clock,horizontal:(w,hs,he,ht),vertical:(h,vs,ve,vt),scan,progressive}=timing;
    if (w,h)!=(1024,768) || !progressive || scan>1 || !(w<hs && hs<he && he<ht && h<vs && vs<ve && ve<vt) {
        return None;
    }
    match (clock,ht,vt) {
        (82290,1382,794)=>Some(74993),
        (65000,1344,806)=>Some(60004),
        _=>None,
    }
}

fn indices<T>(current:&T,modes:&[T],timing:impl Fn(&T)->Timing)->Result<usize,&'static str>
where T:Eq {
    if modes.is_empty() || modes.len()>512 || classify(timing(current))!=Some(74993) {
        return Err("refresh fixture needs the exact active 1024x768 boot timing");
    }
    let mut before=None;
    let mut candidate=None;
    for (index,mode) in modes.iter().enumerate() {
        let kind=classify(timing(mode));
        let target=match kind {
            Some(74993)=>&mut before,
            Some(60004)=>&mut candidate,
            _=>continue,
        };
        if target.replace(index).is_some() {
            return Err("refresh fixture needs unique same-connector mode rows");
        }
    }
    if before.is_none_or(|index|&modes[index]!=current) {
        return Err("refresh fixture's active full boot timing is not advertised");
    }
    candidate.ok_or("refresh fixture's same-connector alternate timing is not advertised")
}

pub(super) fn select(current:&Mode,modes:&[Mode])->Result<Mode,&'static str> {
    let mode=modes[indices(current,modes,|mode|Timing::from(mode))?];
    let actual=crate::outputs::exact_mode_key(&mode)
        .ok_or("refresh fixture candidate lacks a valid exact kernel rate")?;
    if (actual.width,actual.height,actual.refresh_millihz)!=(1024,768,60004) ||
        crate::outputs::exact_mode_key(current).map(|key|key.refresh_millihz)!=Some(74993) {
        return Err("refresh fixture's raw KMS rates do not match the inventory");
    }
    Ok(mode)
}

#[cfg(test)]
mod tests {
    use super::*;
    const BOOT:Timing=Timing{
        clock:82290,horizontal:(1024,1280,1310,1382),vertical:(768,771,774,794),scan:0,progressive:true,
    };
    const TRIAL:Timing=Timing{
        clock:65000,horizontal:(1024,1048,1184,1344),vertical:(768,771,777,806),scan:0,progressive:true,
    };
    #[test]
    fn exact_refresh_rows_are_private_to_one_real_inventory() {
        assert_eq!(indices(&BOOT,&[TRIAL,BOOT],|m|*m),Ok(0));
        assert!(indices(&BOOT,&[TRIAL],|m|*m).is_err());
        assert!(indices(&BOOT,&[BOOT],|m|*m).is_err());
        assert!(indices(&BOOT,&[BOOT,TRIAL,TRIAL],|m|*m).is_err());
        assert!(indices(&BOOT,&[BOOT,BOOT,TRIAL],|m|*m).is_err());
        assert!(indices(&TRIAL,&[BOOT,TRIAL],|m|*m).is_err());
    }
    #[test]
    fn exact_single_route_refresh_expires_only_after_verified_scanout() {
        use crate::{native_mode_preview::{ModePreviewEpoch,NativeModePreview,OutputMode,
            OutputOrientation,PreviewError,PreviewState},native_output_dispatch::MultiOutputFlipReceipt,
            native_presentation_guard::NativePresentationGuard};
        use std::time::{Duration,Instant};
        let mut owner=NativePresentationGuard::default();
        owner.arm_initial(true).unwrap();
        let lease=Some(ModePreviewEpoch{presentation:owner.ticket(true).unwrap(),routing_revision:1});
        let boot=OutputMode{connector:36,crtc:35,timing:BOOT,orientation:OutputOrientation::Normal};
        let candidate=OutputMode{timing:TRIAL,..boot.clone()};
        let found=Instant::now();
        let visible=found+Duration::from_secs(2);
        let mut model=NativeModePreview::new(lease.unwrap(),1,vec![boot.clone()],vec![candidate.clone()],found).unwrap();
        let ack=|generation|MultiOutputFlipReceipt{
            connector:drm::control::from_u32(36).unwrap(),crtc:drm::control::from_u32(35).unwrap(),
            framebuffer:drm::control::from_u32(42).unwrap(),generation,vblank:0,
        };
        assert!(!model.observe(&ack(2),lease,visible));
        assert_eq!(model.verify_scanout(vec![candidate.clone()],lease,visible),Err(PreviewError::UnverifiedReadback));
        assert!(model.observe(&ack(1),lease,visible));
        let expires=visible+Duration::from_secs(50);
        assert_eq!(model.verify_scanout(vec![candidate],lease,visible),Ok(PreviewState::AwaitingConfirmation(expires)));
        assert_eq!(model.begin_restore(2,lease,expires-Duration::from_millis(1)),Err(PreviewError::InvalidState));
        assert_eq!(model.tick(lease,expires),PreviewState::RestoreRequired);
        assert_eq!(model.confirm(1,lease,expires),Err(PreviewError::InvalidState));
        assert_eq!(model.begin_restore(2,lease,expires).unwrap(),&[boot.clone()]);
        assert!(!model.observe(&ack(1),lease,expires));
        assert!(model.observe(&ack(2),lease,expires));
        assert_eq!(model.verify_scanout(vec![boot],lease,expires),Ok(PreviewState::Restored));
    }

    #[test]
    fn approximate_rates_and_inexact_full_rollback_are_refused() {
        let wrong_clock=Timing{clock:65100,..TRIAL};
        let stale=Timing{horizontal:(1024,1279,1310,1382),..BOOT};
        let interlaced=Timing{progressive:false,..TRIAL};
        let bad_scan=Timing{scan:2,..TRIAL};
        assert_eq!(classify(stale),Some(74993));
        assert!(indices(&BOOT,&[stale,TRIAL],|m|*m).is_err());
        for mode in [wrong_clock,interlaced,bad_scan] {
            assert!(indices(&BOOT,&[BOOT,mode],|m|*m).is_err());
        }
    }
}
