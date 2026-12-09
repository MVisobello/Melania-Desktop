//! Dormant contract for a new disposable neutral→PAM replay fixture.
//! The real bridge must supply its live pinned client/source/KMS evidence and
//! authenticated private optical echoes. This policy neither reads passwords
//! nor creates PAM receipts, renderer work, focus, input or release authority.
use super::{ReplayMode, Current};
use super::super::qemu_ordinary_lock_gate::{Front, OrdinaryLock};
use std::time::Instant;

type Nonce = [u8; 16];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct Route {
    pub dual_pam: bool,
    pub replay: bool,
    pub desktop_admission: bool,
    pub two_original_notes: bool,
    pub preprompt: bool,
    pub strict_roundtrip: bool,
    pub neutral_prompt: bool,
    pub denial: bool,
    pub prepare_only: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct Selected { owner_uid:u32 }

impl Selected {
    pub(super) fn select(
        flag: Option<&str>, mode: ReplayMode, real_uid: u32, effective_uid: u32, route: Route,
    ) -> Result<Option<Self>, &'static str> {
        if flag.is_none() {
            return Ok(None); // Existing modes retain their independent constraints.
        }
        let required = Route { dual_pam: true, replay: true, desktop_admission: true,
            two_original_notes: true, preprompt: true, strict_roundtrip: true,
            neutral_prompt: true, denial: false, prepare_only: false };
        if flag != Some("YES_DISPOSABLE_QEMU") || mode != ReplayMode::ScopedInput ||
            real_uid == 0 || real_uid != effective_uid || route != required {
            return Err("combined positive fixture requires its exact disposable neutral/replay route");
        }
        Ok(Some(Self {owner_uid:real_uid}))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Phase { Preprompt, Prompt, OriginalBlack, Complete, Invalid }

pub(super) struct PromptJoin<'a, L, P, M> {
    held: &'a OrdinaryLock<L, P, M>,
    initial: Current<'a, L, P, M>,
    phase: Phase,
    // Existing visible, black, dead, blocked-input; then preprompt, actual
    // neutral prompt, original-black optical echoes. No reset at PAM handoff.
    history: Vec<Nonce>,
    last_observed: Instant,
    handoff_deadline: Option<Instant>,
}

impl<'a, L: Copy+Eq, P: Eq, M: Copy+Eq> PromptJoin<'a,L,P,M> {
    pub(super) fn bind(
        single_selection: Selected, held: &'a OrdinaryLock<L,P,M>,
        initial: Current<'a,L,P,M>, history: [Nonce;4], now: Instant,
    ) -> Option<Self> {
        if initial.owner!=single_selection.owner_uid || initial.scenes[0]==initial.scenes[1] ||
            !held.post_death_coverage_for(initial.lease,initial.peer,&initial.black) ||
            history.iter().enumerate().any(|(i, n)| *n==[0;16] || history[..i].contains(n)) {
            return None;
        }
        Some(Self {held,initial,phase:Phase::Preprompt,history:history.into(),last_observed:now,handoff_deadline:None})
    }

    fn same_scope(&self,live:&Current<'_,L,P,M>)->bool {
        live.lease==self.initial.lease && live.peer==self.initial.peer &&
        live.owner==self.initial.owner && live.black==self.initial.black &&
        live.scenes==self.initial.scenes &&
        self.held.post_death_coverage_for(live.lease,live.peer,&live.black)
    }

    /// The caller must pass the actual optical nonce already consumed from the
    /// private exact-pair exchange, plus the real live KMS readback, not log data.
    /// The supplied deadline must be the existing phase’s original deadline.
    pub(super) fn record(
        &mut self, live:&Current<'_,L,P,M>, phase:Phase, readback:[Front<M>;2],
        echo:Nonce, now:Instant, existing_deadline:Instant,
    )->bool {
        let protected_prompt=phase==Phase::Prompt && readback[0].fb!=readback[1].fb &&
            readback.iter().zip(self.initial.black).all(|(got,black)|
                got.fb!=0 && !self.initial.black.iter().any(|old|old.fb==got.fb) &&
                (Front {fb:black.fb,..*got})==black);
        let held_black=matches!(phase,Phase::Preprompt|Phase::OriginalBlack) &&
            readback==self.initial.black;
        if phase!=self.phase || !self.same_scope(live) || (!protected_prompt&&!held_black) ||
            echo==[0;16] || self.history.contains(&echo) || now<self.last_observed ||
            now>=existing_deadline {
            self.phase=Phase::Invalid;
            return false;
        }
        self.history.push(echo);
        self.last_observed=now;
        self.phase=match phase {
            Phase::Preprompt=>Phase::Prompt,
            Phase::Prompt=>Phase::OriginalBlack,
            Phase::OriginalBlack=>{self.handoff_deadline=Some(existing_deadline);Phase::Complete},
            Phase::Complete|Phase::Invalid=>Phase::Invalid,
        };
        self.phase!=Phase::Invalid
    }

    /// Consumes the join once, supplying only challenge history for the existing
    /// independently gated PAM supervisor. Cannot open/consume a PAM attempt.
    pub(super) fn handoff(
        self, live:&Current<'_,L,P,M>, now:Instant,
    )->Option<Vec<Nonce>> {
        (self.phase==Phase::Complete && self.same_scope(live) && now>=self.last_observed &&
         self.handoff_deadline.is_some_and(|end|now<end)).then_some(self.history)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{num::NonZeroU64,time::Duration};

    const ROUTE:Route=Route{dual_pam:true,replay:true,desktop_admission:true,two_original_notes:true,
        preprompt:true,strict_roundtrip:true,neutral_prompt:true,denial:false,prepare_only:false};
    const OLD:[Front<u8>;2]=[Front{connector:1,encoder:2,crtc:3,fb:4,timing:60},
        Front{connector:5,encoder:6,crtc:7,fb:8,timing:75}];
    const BLACK:[Front<u8>;2]=[Front{fb:9,..OLD[0]},Front{fb:10,..OLD[1]}];
    const PROMPT:[Front<u8>;2]=[Front{fb:11,..OLD[0]},Front{fb:12,..OLD[1]}];
    const HISTORY:[Nonce;4]=[[1;16],[2;16],[3;16],[4;16]];
    static PEER:u64=25;
    type Live=Current<'static,u64,u64,u8>;
    fn selected()->Selected { Selected::select(Some("YES_DISPOSABLE_QEMU"),ReplayMode::ScopedInput,1001,1001,ROUTE).unwrap().unwrap() }
    fn live()->Live { Current { lease:7,peer:&PEER,owner:1001,black:BLACK,
        scenes:[NonZeroU64::new(31).unwrap(),NonZeroU64::new(32).unwrap()] } }
    fn held(t:Instant,dead:bool)->OrdinaryLock<u64,u64,u8> {
        let mut h=OrdinaryLock::begin(7,PEER,&OLD,t).unwrap();
        assert!(h.record_black(7,t,OLD[0].fb,BLACK[0]));
        assert!(h.record_black(7,t,OLD[1].fb,BLACK[1]));
        assert!(h.arm_capture(7,t,&BLACK,HISTORY[1]));
        assert!(h.confirm(7,t,&PEER,&BLACK,HISTORY[1],||{}));
        if dead { assert!(h.locker_died(7,&PEER,&BLACK)); }
        h
    }

    #[test]
    fn exact_exclusive_nonroot_combined_selection_preserves_unselected_modes() {
        for mode in [ReplayMode::Baseline,ReplayMode::Fault,ReplayMode::ScopedInput] {
            assert_eq!(Selected::select(None,mode,0,0,Route::default()),Ok(None));
        }
        assert!(Selected::select(Some("true"),ReplayMode::ScopedInput,1001,1001,ROUTE).is_err());
        for route in [Route{dual_pam:false,..ROUTE},Route{replay:false,..ROUTE},
            Route{desktop_admission:false,..ROUTE},Route{two_original_notes:false,..ROUTE},
            Route{preprompt:false,..ROUTE},Route{strict_roundtrip:false,..ROUTE},
            Route{neutral_prompt:false,..ROUTE},Route{denial:true,..ROUTE},Route{prepare_only:true,..ROUTE}] {
            assert!(Selected::select(Some("YES_DISPOSABLE_QEMU"),ReplayMode::ScopedInput,1001,1001,route).is_err());
        }
        for (u,e,mode) in [(0,0,ReplayMode::ScopedInput),(1001,1002,ReplayMode::ScopedInput),
            (1001,1001,ReplayMode::Fault),(1001,1001,ReplayMode::Baseline)] {
            assert!(Selected::select(Some("YES_DISPOSABLE_QEMU"),mode,u,e,ROUTE).is_err());
        }
        let _=selected();
    }

    #[test]
    fn full_order_retains_prior_nonces_and_requires_exact_original_before_handoff() {
        let t=Instant::now();
        let ends=t+Duration::from_secs(2);
        let h=held(t,true);
        let expected=live();
        assert!(PromptJoin::bind(selected(),&held(t,false),expected,HISTORY,t).is_none());
        assert!(PromptJoin::bind(selected(),&h,Current {owner:1002,..expected},HISTORY,t).is_none());
        let mut repeated=HISTORY; repeated[2]=repeated[1];
        assert!(PromptJoin::bind(selected(),&h,expected,repeated,t).is_none());
        let orphan=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
        assert!(orphan.handoff(&expected,t).is_none());
        let mut exact=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
        assert!(exact.record(&expected,Phase::Preprompt,BLACK,[5;16],t,ends));
        assert!(exact.record(&expected,Phase::Prompt,PROMPT,[6;16],t,ends));
        assert!(exact.record(&expected,Phase::OriginalBlack,BLACK,[7;16],t,ends));
        assert_eq!(exact.handoff(&expected,t),Some((1..=7).map(|i|[i;16]).collect()));
        let mut expired=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
        assert!(expired.record(&expected,Phase::Preprompt,BLACK,[5;16],t,ends));
        assert!(expired.record(&expected,Phase::Prompt,PROMPT,[6;16],t,ends));
        assert!(expired.record(&expected,Phase::OriginalBlack,BLACK,[7;16],t,ends));
        assert!(expired.handoff(&expected,ends).is_none());
    }

    #[test]
    fn reordered_stale_or_reused_optics_and_current_scope_changes_permanently_refuse() {
        let t=Instant::now();
        let ends=t+Duration::from_secs(2);
        let h=held(t,true);
        let expected=live();
        let bad_inputs=[
            (Phase::OriginalBlack,BLACK,[5;16],expected,t),
            (Phase::Preprompt,BLACK,[2;16],expected,t),
            (Phase::Preprompt,BLACK,[5;16],expected,ends),
            (Phase::Preprompt,BLACK,[5;16],Current {lease:8,..expected},t),
            (Phase::Preprompt,BLACK,[5;16],Current {peer:&26,..expected},t),
            (Phase::Preprompt,BLACK,[5;16],Current {owner:1002,..expected},t),
            (Phase::Preprompt,BLACK,[5;16],Current {scenes:[expected.scenes[1],expected.scenes[0]],..expected},t),
        ];
        for (phase,fronts,nonce,scope,received) in bad_inputs {
            let mut j=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
            assert!(!j.record(&scope,phase,fronts,nonce,received,ends));
            assert!(!j.record(&expected,Phase::Preprompt,BLACK,[5;16],t,ends));
            assert!(j.handoff(&expected,t).is_none());
        }
        for wrong in [[PROMPT[0],BLACK[1]],[PROMPT[0],Front{timing:1,..PROMPT[1]}]] {
            let mut j=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
            assert!(j.record(&expected,Phase::Preprompt,BLACK,[5;16],t,ends));
            assert!(!j.record(&expected,Phase::Prompt,wrong,[6;16],t,ends));
        }
        let mut exact=PromptJoin::bind(selected(),&h,expected,HISTORY,t).unwrap();
        assert!(exact.record(&expected,Phase::Preprompt,BLACK,[5;16],t,ends));
        assert!(exact.record(&expected,Phase::Prompt,PROMPT,[6;16],t,ends));
        assert!(!exact.record(&expected,Phase::OriginalBlack,PROMPT,[7;16],t,ends));
    }
}
