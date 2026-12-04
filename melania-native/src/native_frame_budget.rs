//! Stage91: configure long-running QEMU scene presentations without changing
//! production login gates or the historic twelve-frame acceptance tests.
//!
//! The DRM receiver already accepts a bounded 8..=64-frame stream. This
//! parser lets the Smithay bridge and *real* Wayland client agree on a larger
//! target; both retain twelve frames by default. Limits intentionally fit
//! the receiver's existing framebuffer and timeout protections.
pub const DEFAULT_QEMU_FRAMES:u64=12;
pub const MAX_QEMU_FRAMES:u64=64;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
pub enum FrameBudgetError { InvalidDefault, InvalidValue }

pub fn frame_budget(raw:Option<&str>,default:u64)->Result<u64,FrameBudgetError> {
    if !(DEFAULT_QEMU_FRAMES..=MAX_QEMU_FRAMES).contains(&default) {
        return Err(FrameBudgetError::InvalidDefault);
    }
    match raw {
        None=>Ok(default),
        Some(value)=>{
            // Do not silently ignore an invalid opt-in: the DRM worker must
            // agree with the client on its count, or both must fail closed.
            let parsed=value.parse::<u64>().map_err(|_|FrameBudgetError::InvalidValue)?;
            if !(DEFAULT_QEMU_FRAMES..=MAX_QEMU_FRAMES).contains(&parsed) {
                return Err(FrameBudgetError::InvalidValue);
            }
            Ok(parsed)
        }
    }
}


/// The external DRM/KMS receiver must reject invalid settings rather than
/// silently falling back to 12 and deadlocking against a different sender.
/// Historical (pre-Stage91) VM trials may request 8..=11 frames; GTK-only
/// captures may request *exactly* 1, 2 or 3 when explicitly selected.
pub fn receiver_frame_budget(
    raw: Option<&str>, gtk_expected: Option<u64>,
) -> Result<u64, FrameBudgetError> {
    let count = match raw {
        Some(value) => {
            if value.is_empty() || !value.bytes().all(|b| b.is_ascii_digit()) {
                return Err(FrameBudgetError::InvalidValue);
            }
            value.parse::<u64>().map_err(|_| FrameBudgetError::InvalidValue)?
        }
        None if gtk_expected.is_some() => return Err(FrameBudgetError::InvalidValue),
        None => DEFAULT_QEMU_FRAMES,
    };
    let valid = if let Some(gtk) = gtk_expected {
        (1..=3).contains(&gtk) && count == gtk
    } else {
        (8..=MAX_QEMU_FRAMES).contains(&count)
    };
    if !valid { return Err(FrameBudgetError::InvalidValue); }
    Ok(count)
}

/// Direct GBM has two distinct finite acceptance contracts. The additional
/// frame in retained mode is compositor-only XDG destruction, not an extra
/// DMA-BUF import. Refuse missing, arbitrary or mismatched configuration.
pub fn direct_gpu_frame_budget_matches(multi:Option<&str>,frames:Option<&str>)->bool {
    matches!((multi,frames),(None,Some("12"))|(Some("YES_QEMU_VM"),Some("13")))
}

/// No fixture frame count may leak into the opt-in persistent retained GPU
/// receiver. This only validates a disposable VM mode, not physical/login
/// readiness. The Wayland producer needs a separate integration gate.
pub fn persistent_direct_gpu_mode_matches(
    opt_in:Option<&str>,persistent_kms:Option<&str>,persistent_gpu:Option<&str>,
    multi:Option<&str>,motion:Option<&str>,frames:Option<&str>,
    target:Option<&str>,rolling:Option<&str>,
)->bool {
    opt_in==Some("YES_DISPOSABLE_QEMU") &&
    persistent_kms==Some("YES_DISPOSABLE_QEMU") &&
    persistent_gpu==Some("YES_DISPOSABLE_QEMU") &&
    multi==Some("YES_QEMU_VM") && motion.is_none() &&
    frames.is_none() && target.is_none() && rolling==Some("YES_QEMU_VM")
}

/// Scoped renderer admission for copied SHM over the retained GPU channel,
/// independent of the legacy client DMA-BUF experimental mode.
pub fn direct_shm_only_qemu_mode()->Result<bool,&'static str> {
    validate_direct_shm_only_mode(|key|std::env::var_os(key))
}

fn validate_direct_shm_only_mode(mut flag:impl FnMut(&str)->Option<std::ffi::OsString>)->Result<bool,&'static str> {
    let Some(mode)=flag("MELANIA_NATIVE_DIRECT_SHM_ONLY") else {return Ok(false);};
    let required=[
        ("MELANIA_NATIVE_IN_PROCESS_KMS","YES_QEMU_VM"),
        ("MELANIA_NATIVE_GPU_WAYLAND_KMS","YES_DISPOSABLE_QEMU"),
        ("MELANIA_NATIVE_PERSISTENT_KMS","YES_DISPOSABLE_QEMU"),
        ("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND","YES_DISPOSABLE_QEMU"),
        ("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW","YES_QEMU_VM"),
        ("MELANIA_NATIVE_RETAINED_SHM_GPU","YES_QEMU_VM"),
    ];
    let incompatible=[
        "MELANIA_NATIVE_PERSISTENT_DIRECT_GPU",
        "MELANIA_NATIVE_DIRECT_CLIENT_GBM",
        "MELANIA_NATIVE_CLIENT_DMABUF",
        "MELANIA_NATIVE_CLIENT_DMABUF_KMS",
        "MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU",
        "MELANIA_NATIVE_EXPLICIT_SYNC",
        "MELANIA_NATIVE_DIRECT_GPU_MOVE",
        "MELANIA_NATIVE_GPU_ROLLING_RETIRE",
        "MELANIA_NATIVE_VM_REBUILD_SHM_CONTEXT",
        "MELANIA_NATIVE_VM_RETAIN_DMA_RECOVERY",
        "MELANIA_NATIVE_VM_REBUILD_MIXED_CONTEXT",
        "MELANIA_QEMU_KMS_REVOKE_DRAIN_PROBE",
        "MELANIA_QEMU_GPU_AERO_BLUR",
        "MELANIA_QEMU_CONTINUOUS_FRAMES",
        "MELANIA_NATIVE_QEMU_FRAME_TARGET",
    ];
    let vt=flag("MELANIA_NATIVE_PREPARED_VT");
    if mode.as_os_str()!=std::ffi::OsStr::new("YES_DISPOSABLE_QEMU") ||
       (vt.is_some() && vt.as_deref()!=Some(std::ffi::OsStr::new("DIRECT_SHM_IDLE_LOSS_DISPOSABLE_QEMU"))) ||
       required.into_iter().any(|(key,value)|flag(key).as_deref()!=Some(std::ffi::OsStr::new(value))) ||
       incompatible.into_iter().any(|key|flag(key).is_some()) {
        return Err("retained SHM-only GPU mode requires isolated QEMU without DMA-BUF, VT or finite flags");
    }
    Ok(true)
}

/// The second boot fixture is deliberately only available to the isolated
/// direct SHM proof. This returns the expected size but never programs it.
pub fn qemu_gpu_boot_size(direct_shm_only:bool)->Result<(u16,u16),&'static str> {
    let flag=std::env::var("MELANIA_NATIVE_DIRECT_SHM_ALT_MODE");
    qemu_gpu_boot_size_for(direct_shm_only,flag.as_deref(),
        std::env::var_os("MELANIA_NATIVE_PREPARED_VT").is_some())
}

fn qemu_gpu_boot_size_for(direct_shm_only:bool,flag:Result<&str,&std::env::VarError>,vt:bool)
    ->Result<(u16,u16),&'static str> {
    match flag {
        Err(std::env::VarError::NotPresent)=>Ok((1280,800)),
        Ok("1024x768_DISPOSABLE_QEMU") if direct_shm_only && !vt=>Ok((1024,768)),
        _=>Err("alternate GPU boot mode requires isolated direct SHM without VT"),
    }
}

#[cfg(test)]
#[test]
fn alternate_gpu_boot_is_bounded_and_excludes_vt_and_other_backends() {
    assert_eq!(qemu_gpu_boot_size_for(false,Err(&std::env::VarError::NotPresent),false),Ok((1280,800)));
    assert_eq!(qemu_gpu_boot_size_for(true,Ok("1024x768_DISPOSABLE_QEMU"),false),Ok((1024,768)));
    assert!(qemu_gpu_boot_size_for(false,Ok("1024x768_DISPOSABLE_QEMU"),false).is_err());
    assert!(qemu_gpu_boot_size_for(true,Ok("1024x768_DISPOSABLE_QEMU"),true).is_err());
}

pub fn direct_gpu_move_budget_matches(multi:Option<&str>,motion:Option<&str>,frames:Option<&str>)->bool {
    match motion {None=>direct_gpu_frame_budget_matches(multi,frames),
        Some("YES_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("14"),
        Some("LIVE_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("15"),
        Some("VISIBILITY_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("17"),
        Some("STACK_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("19"),
        Some("RESIZE_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("20"),
        Some("LIVE_RESIZE_QEMU_VM")=>multi==Some("YES_QEMU_VM") && frames==Some("21"),_=>false}
}

impl std::fmt::Display for FrameBudgetError {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        write!(f,"invalid QEMU continuous frame budget")
    }
}
impl std::error::Error for FrameBudgetError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn direct_gpu_exact_mode_budget_rejects_cross_mode_and_invalid_counts() {
        assert!(direct_gpu_frame_budget_matches(None,Some("12")));
        assert!(direct_gpu_frame_budget_matches(Some("YES_QEMU_VM"),Some("13")));
        for mode in [None,Some("YES_QEMU_VM"),Some("NO"),Some("")] {
            for count in [None,Some("0"),Some("12"),Some("13"),Some("013"),Some("14"),Some("24"),Some("64")] {
                let expected=matches!((mode,count),(None,Some("12"))|(Some("YES_QEMU_VM"),Some("13")));
                assert_eq!(direct_gpu_frame_budget_matches(mode,count),expected);
            }
        }
    }
    #[test]
    fn persistent_direct_receiver_needs_explicit_mode_and_no_finite_budget() {
        let valid=[Some("YES_DISPOSABLE_QEMU"),Some("YES_DISPOSABLE_QEMU"),
            Some("YES_DISPOSABLE_QEMU"),Some("YES_QEMU_VM"),None,None,None,Some("YES_QEMU_VM")];
        let check=|v:[Option<&str>;8]|persistent_direct_gpu_mode_matches(
            v[0],v[1],v[2],v[3],v[4],v[5],v[6],v[7]);
        assert!(check(valid));
        for i in 0..valid.len() {
            let mut wrong=valid;
            wrong[i]=Some("invalid");
            assert!(!check(wrong));
            if valid[i].is_some() {
                wrong=valid;
                wrong[i]=None;
                assert!(!check(wrong));
            }
        }
        for frames in ["12","13","14","15","17","19","20","21","24","64"] {
            let mut finite=valid;
            finite[5]=Some(frames);
            assert!(!check(finite));
            finite=valid;
            finite[6]=Some(frames);
            assert!(!check(finite));
        }
    }
    #[test]
    fn retained_shm_only_has_no_client_dma_or_legacy_direct_flag() {
        let options=std::collections::BTreeMap::from([
            ("MELANIA_NATIVE_DIRECT_SHM_ONLY","YES_DISPOSABLE_QEMU"),
            ("MELANIA_NATIVE_IN_PROCESS_KMS","YES_QEMU_VM"),
            ("MELANIA_NATIVE_GPU_WAYLAND_KMS","YES_DISPOSABLE_QEMU"),
            ("MELANIA_NATIVE_PERSISTENT_KMS","YES_DISPOSABLE_QEMU"),
            ("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND","YES_DISPOSABLE_QEMU"),
            ("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW","YES_QEMU_VM"),
            ("MELANIA_NATIVE_RETAINED_SHM_GPU","YES_QEMU_VM"),
        ]);
        assert_eq!(validate_direct_shm_only_mode(|_|None),Ok(false));
        assert_eq!(validate_direct_shm_only_mode(|key|options.get(key).map(|v|(*v).into())),Ok(true));
        for forbidden in ["MELANIA_NATIVE_CLIENT_DMABUF","MELANIA_NATIVE_CLIENT_DMABUF_KMS",
            "MELANIA_NATIVE_DIRECT_CLIENT_GBM","MELANIA_NATIVE_PREPARED_VT","MELANIA_QEMU_CONTINUOUS_FRAMES"] {
            assert!(validate_direct_shm_only_mode(|key|if key==forbidden {
                Some("".into())
            } else {options.get(key).map(|v|(*v).into())}).is_err());
        }
    }

    #[test]
    fn drag_budget_requires_exact_retained_opt_in() {
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("STACK_QEMU_VM"),Some("19")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("RESIZE_QEMU_VM"),Some("20")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("LIVE_RESIZE_QEMU_VM"),Some("21")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("LIVE_RESIZE_QEMU_VM"),Some("20")));
        assert!(!direct_gpu_move_budget_matches(None,Some("LIVE_RESIZE_QEMU_VM"),Some("21")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("RESIZE_QEMU_VM"),Some("19")));
        assert!(!direct_gpu_move_budget_matches(None,Some("RESIZE_QEMU_VM"),Some("20")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("STACK_QEMU_VM"),Some("20")));
        assert!(!direct_gpu_move_budget_matches(None,Some("STACK_QEMU_VM"),Some("19")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("STACK_QEMU_VM"),Some("17")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("VISIBILITY_QEMU_VM"),Some("19")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("VISIBILITY_QEMU_VM"),Some("17")));
        assert!(!direct_gpu_move_budget_matches(None,Some("VISIBILITY_QEMU_VM"),Some("17")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("VISIBILITY_QEMU_VM"),Some("15")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("LIVE_QEMU_VM"),Some("17")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("LIVE_QEMU_VM"),Some("15")));
        assert!(!direct_gpu_move_budget_matches(None,Some("LIVE_QEMU_VM"),Some("15")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("LIVE_QEMU_VM"),Some("14")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("YES_QEMU_VM"),Some("15")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),None,Some("15")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("YES_QEMU_VM"),Some("14")));
        assert!(!direct_gpu_move_budget_matches(None,Some("YES_QEMU_VM"),Some("14")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),None,Some("14")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("NO"),Some("14")));
        assert!(!direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),Some("YES_QEMU_VM"),Some("13")));
        assert!(direct_gpu_move_budget_matches(Some("YES_QEMU_VM"),None,Some("13")));
    }
    #[test]
    fn old_twelve_frame_proof_unchanged() {
        assert_eq!(frame_budget(None,DEFAULT_QEMU_FRAMES),Ok(12));
        assert_eq!(frame_budget(Some("12"),12),Ok(12));
    }

    #[test]
    fn longer_scenarios_within_receiver_capacity() {
        for count in [13u64,20,24,32,48,64] {
            assert_eq!(frame_budget(Some(&count.to_string()),12),Ok(count));
        }
        assert_eq!(frame_budget(Some("65"),12),Err(FrameBudgetError::InvalidValue));
        assert_eq!(frame_budget(Some("1000000000"),12),Err(FrameBudgetError::InvalidValue));
    }

    #[test]
    fn receiver_rejects_mismatch_and_invalid_opt_in() {
        assert_eq!(receiver_frame_budget(None, None), Ok(12));
        for count in [8u64, 11, 12, 24, 64] {
            assert_eq!(receiver_frame_budget(Some(&count.to_string()), None), Ok(count));
        }
        for invalid in ["", "-1", "0", "7", "65", "NaN", "24x", " 24", "24 ",
                        "18446744073709551616"] {
            assert_eq!(receiver_frame_budget(Some(invalid), None),
                       Err(FrameBudgetError::InvalidValue));
        }
        assert_eq!(receiver_frame_budget(None, Some(1)),
                   Err(FrameBudgetError::InvalidValue));
        assert_eq!(receiver_frame_budget(Some("1"), None),
                   Err(FrameBudgetError::InvalidValue));
        assert_eq!(receiver_frame_budget(Some("1"), Some(1)), Ok(1));
        assert_eq!(receiver_frame_budget(Some("2"), Some(2)), Ok(2));
        assert_eq!(receiver_frame_budget(Some("3"), Some(3)), Ok(3));
        assert_eq!(receiver_frame_budget(Some("12"), Some(1)),
                   Err(FrameBudgetError::InvalidValue));
        assert_eq!(receiver_frame_budget(Some("2"), Some(3)),
                   Err(FrameBudgetError::InvalidValue));
    }

    #[test]
    fn invalid_or_injected_values_never_fall_back_silently() {
        for bad in ["", "0", "8", "-1", "12x", " 24", "24 ", "1e2", "nan"] {
            assert_eq!(frame_budget(Some(bad),12),Err(FrameBudgetError::InvalidValue));
        }
        assert_eq!(frame_budget(None,11),Err(FrameBudgetError::InvalidDefault));
        assert_eq!(frame_budget(None,65),Err(FrameBudgetError::InvalidDefault));
    }
}
