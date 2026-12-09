//! Disposable dual-head protected scanout and black return. Only fixed
//! synthetic pixels; no input, unlock events, text, secrets or auth authority.
use super::{commit_pair, prompt_prepare, verify_pair, BlackRoundtripObserver, BlackRoundtripPhase, ProtectedRoundtripContent, OrdinaryDualHead, Timing, Topology};
use crate::session_lock::BlackoutCoverage;
use drm::control::crtc;
use smithay::backend::drm::DrmDeviceFd;
use std::{error::Error, io::Write, mem::ManuallyDrop, panic::{catch_unwind, AssertUnwindSafe},
    thread, time::{Duration, Instant}};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const STAGE: Duration = Duration::from_secs(2);

/// Can only be constructed after actual strict both-CRTC rollback. A callback
/// still needs independent fresh QMP optics for both exact current fronts.
#[derive(Debug, Eq, PartialEq)]
pub(super) struct OriginalBlackRestored {
    fronts: [OrdinaryDualHead; 2],
    crtc_sequences: [u32; 2],
}

impl OriginalBlackRestored {
    pub(super) fn into_evidence(self) -> ([OrdinaryDualHead; 2], [u32; 2]) {
        (self.fronts, self.crtc_sequences)
    }
}

/// Intended caller: the existing held-lock render owner after the exclusive
/// preprompt nonce, with original GBM BO owners still live higher on this
/// same stack. Pending flip events must already be drained before this call.
/// This is only called by the protected diagnostic render owner.
pub(super) fn commit_black_roundtrip(
    card: &DrmDeviceFd,
    master: &dyn Fn() -> Result<()>,
    baseline: &Topology,
    timings: &[Timing],
    original: [OrdinaryDualHead; 2],
    coverage: &BlackoutCoverage<crtc::Handle>,
    // Must issue an independently verified fresh challenge and pump protected
    // events; it may not read the DRM completion queue or touch any framebuffer.
    content: ProtectedRoundtripContent,
    observe: &mut BlackRoundtripObserver<'_>,
) -> Result<()> {
    if std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_BLACK_ROUNDTRIP").as_deref()
        != Ok("YES_DISPOSABLE_QEMU") {
        return Err("black roundtrip is not the selected disposable diagnostic".into());
    }
    let deadline = |now: Instant| now.checked_add(STAGE).ok_or("black roundtrip clock overflow");
    let forward_phase=match (content,std::env::var("MELANIA_NATIVE_QEMU_ORDINARY_NEUTRAL_PROMPT_OPTICS")) {
        (ProtectedRoundtripContent::Black,Err(std::env::VarError::NotPresent))=>BlackRoundtripPhase::Replacement,
        (ProtectedRoundtripContent::NeutralPrompt|ProtectedRoundtripContent::NeutralPromptForScopedReplay,Ok(v)) if v=="YES_DISPOSABLE_QEMU" => BlackRoundtripPhase::Prompt,
        _=>return Err("protected roundtrip content is not the selected private diagnostic".into()),
    };
    let owned = prompt_prepare::prepare_protected_replacement(card, master, baseline, timings,
        original, coverage, deadline(Instant::now())?, content)?;
    let candidate = owned.heads();
    let returned = std::array::from_fn(|i| OrdinaryDualHead {
        previous_fb: candidate[i].fb,
        ..original[i]
    });
    let empty_completion_queue = || -> Result<()> {
        if super::super::multi_worker::drm_readable(card)? {
            return Err("unrelated pending DRM event before strict black transition".into());
        }
        Ok(())
    };
    empty_completion_queue()?;
    let enter_by = deadline(Instant::now())?;
    // A public caller never receives BO/fd ownership. From this point until
    // strict restoration the owner must not unwind, even on panic. Unknown
    // completion may still have installed a protected FB on either head.
    let mut owned = ManuallyDrop::new(owned);
    let secure = catch_unwind(AssertUnwindSafe(|| -> Result<_> {
        let candidate_events = commit_pair(card, master, baseline, timings, original, candidate, Some(enter_by))?;
        let candidate_by = deadline(Instant::now())?;
        let verify_candidate=|| verify_pair(card, master, baseline, timings, candidate);
        let independent = catch_unwind(AssertUnwindSafe(||
            observe(forward_phase, candidate, candidate_events, candidate_by, &verify_candidate)))
            .map_err(|_| -> Box<dyn Error> { "independent replacement-black observation panicked".into() })
            .and_then(|result| result)
            .and_then(|_| if Instant::now() < candidate_by { Ok(()) }
                else { Err("expired replacement black optics".into()) });
        // Even a missing/rejected host capture must not bypass strict return
        // to the retained original, if the prior KMS pair truly completed.
        empty_completion_queue()?;
        let restore_by = deadline(Instant::now())?;
        let sequences = commit_pair(card, master, baseline, timings, candidate, returned, Some(restore_by))?;
        Ok((independent, OriginalBlackRestored { fronts: returned, crtc_sequences: sequences }))
    }));
    let (independent, receipt) = match secure {
        Ok(Ok(evidence)) => evidence,
        _ => {
            // Do not write to guessed/stale routes or release either pair. Host
            // always owns termination; this durable protected hold is not PASS.
            let _ = writeln!(std::io::stderr(),
                "MELANIA_NATIVE_ORDINARY_DUAL_FAIL=strict paired black roundtrip lost completion or panicked");
            loop { thread::park(); }
        }
    };
    // SAFETY: the successful result above proves that neither candidate FB is
    // a current front and both true paired CRTC events have been drained.
    unsafe { ManuallyDrop::take(&mut owned) }.discard()?;
    let final_by = deadline(Instant::now())?;
    let (fronts, sequences) = receipt.into_evidence();
    let verify_returned=|| verify_pair(card, master, baseline, timings, returned);
    catch_unwind(AssertUnwindSafe(||
        observe(BlackRoundtripPhase::Original, fronts, sequences, final_by, &verify_returned)))
        .map_err(|_| -> Box<dyn Error> { "independent original-black observation panicked".into() })??;
    if Instant::now() >= final_by { return Err("expired fresh original black verification".into()); }
    verify_pair(card, master, baseline, timings, returned)?;
    independent
}
