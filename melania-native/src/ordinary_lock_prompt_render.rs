//! Synthetic, dormant compositor-owned lock prompt render intent.
//! Uses the pure lock gate's accepted black state but does not produce a
//! kernel receipt, a framebuffer, an output commit or a permission.
use super::{Cohort, FrameUse, Gate, Generation, Live, Phase, Route};
use std::{
    collections::BTreeMap,
    time::{Duration, Instant},
};

const MAX_HEADS: usize = 8;
const MAX_SIDE: u16 = 16_384;
const MAX_OBSERVATION_AGE: Duration = Duration::from_millis(250);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Extent {
    width: u16,
    height: u16,
}

impl Extent {
    fn bounded(self) -> bool {
        (1..=MAX_SIDE).contains(&self.width) && (1..=MAX_SIDE).contains(&self.height)
    }
}

type Extents = BTreeMap<Route, Extent>;

// Inputs below are synthetic samples, not trusted or validated kernel facts.
// A future renderer would need a separate exact mode/timing and presented
// route witness from its live acquisition; these values cannot issue one.
struct SyntheticReadback<'a> {
    captured: Instant,
    fronts: &'a Cohort,
    extents: &'a Extents,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Rect {
    x: u16,
    y: u16,
    width: u16,
    height: u16,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Layer {
    // Must cover the full output regardless of any decoration's position.
    ClearOpaqueBlack { full: Extent },
    // Fixed opaque neutral indicator, independent of editor, length and
    // authentication state. No text/glyph/color, texture or scene reference.
    FillPresenceRectangle { rect: Rect },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct HeadIntent {
    route: Route,
    layers: [Layer; 2],
}

#[derive(PartialEq, Eq, Debug)]
struct RenderPlan<'a> {
    heads: Vec<HeadIntent>,
    // A caller cannot borrow the pure gate mutably while planning from it.
    // This is NOT a fence against hardware, hotplug or a compositor event.
    _protected: std::marker::PhantomData<&'a Gate>,
}

#[derive(PartialEq, Eq, Debug)]
enum Refusal {
    Scope,
    State,
    Age,
    Coverage,
    Geometry,
}

fn plan<'a>(
    gate: &'a Gate,
    generation: Generation,
    current: &Live,
    now: Instant,
    expected_extent: &Extents,
    observed: SyntheticReadback<'_>,
) -> Result<RenderPlan<'a>, Refusal> {
    if !gate
        .context
        .as_ref()
        .is_some_and(|(id, live)| *id == generation && live == current)
    {
        return Err(Refusal::Scope);
    }
    let Phase::Black(black) = &gate.phase else {
        return Err(Refusal::State);
    };
    if gate.seen.is_none_or(|f| f > observed.captured)
        || now
            .checked_duration_since(observed.captured)
            .is_none_or(|age| age >= MAX_OBSERVATION_AGE)
    {
        return Err(Refusal::Age);
    }
    let expected_routes = &current.outputs;
    if !(1..=MAX_HEADS).contains(&expected_routes.len())
        || !black.keys().copied().eq(expected_routes.iter().copied())
        || !expected_extent
            .keys()
            .copied()
            .eq(expected_routes.iter().copied())
        || black != observed.fronts
        || black.values().any(|f| f.purpose != FrameUse::Black)
    {
        return Err(Refusal::Coverage);
    }
    if expected_extent != observed.extents || expected_extent.values().any(|e| !e.bounded()) {
        return Err(Refusal::Geometry);
    }

    let heads = expected_extent
        .iter()
        .map(|(route, full)| {
            let width = full.width.min(72);
            let height = full.height.min(12);
            HeadIntent {
                route: *route,
                layers: [
                    Layer::ClearOpaqueBlack { full: *full },
                    Layer::FillPresenceRectangle {
                        rect: Rect {
                            x: (full.width - width) / 2,
                            y: (full.height - height) / 2,
                            width,
                            height,
                        },
                    },
                ],
            }
        })
        .collect();
    Ok(RenderPlan {
        heads,
        _protected: std::marker::PhantomData,
    })
}

#[cfg(test)]
mod tests {
    use super::super::{Front, Owner};
    use super::*;
    use std::{
        collections::BTreeSet,
        num::{NonZeroU32, NonZeroU64},
    };
    fn n32(x: u32) -> NonZeroU32 {
        NonZeroU32::new(x).unwrap()
    }
    fn n64(x: u64) -> NonZeroU64 {
        NonZeroU64::new(x).unwrap()
    }
    fn route(i: u32) -> Route {
        Route {
            device: n64(5),
            connector: n32(i),
            crtc: n32(30 + i),
        }
    }
    fn live(heads: u32) -> Live {
        Live {
            owner: Owner {
                session: n64(2),
                uid: n32(1000),
            },
            lease: n64(4),
            topology: n64(6),
            locker: n64(8),
            outputs: (1..=heads).map(route).collect::<BTreeSet<_>>(),
        }
    }
    fn frames(live: &Live, present: u64) -> Cohort {
        live.outputs
            .iter()
            .map(|r| {
                (
                    *r,
                    Front {
                        framebuffer: n32(100 + r.connector.get() + present as u32),
                        present: n64(present),
                        purpose: FrameUse::Black,
                    },
                )
            })
            .collect()
    }
    fn ext(live: &Live, w: u16, h: u16) -> Extents {
        live.outputs
            .iter()
            .map(|r| {
                (
                    *r,
                    Extent {
                        width: w,
                        height: h,
                    },
                )
            })
            .collect()
    }
    fn locked(live: &Live, t: Instant, present: u64) -> (Gate, Generation, Cohort) {
        let mut gate = Gate::new(live.owner);
        let id = gate.begin(live, t).unwrap();
        let fronts = frames(live, present);
        gate.prove_black(id, live, t, &fronts, fronts.clone())
            .unwrap();
        (gate, id, fronts)
    }
    fn observation<'a>(
        t: Instant,
        fronts: &'a Cohort,
        extents: &'a Extents,
    ) -> SyntheticReadback<'a> {
        SyntheticReadback {
            captured: t,
            fronts,
            extents,
        }
    }
    #[test]
    fn exact_all_heads_are_opaque_first_and_indicator_is_bounded_even_on_tiny_output() {
        let live = live(2);
        let t = Instant::now();
        let (g, id, fronts) = locked(&live, t, 20);
        let extents = BTreeMap::from([
            (
                route(1),
                Extent {
                    width: 1280,
                    height: 800,
                },
            ),
            (
                route(2),
                Extent {
                    width: 1,
                    height: 1,
                },
            ),
        ]);
        let result = plan(
            &g,
            id,
            &live,
            t,
            &extents,
            observation(t, &fronts, &extents),
        )
        .unwrap();
        assert_eq!(result.heads.len(), 2);
        for (intent, (route, extent)) in result.heads.iter().zip(extents.iter()) {
            assert_eq!(intent.route, *route);
            assert_eq!(intent.layers[0], Layer::ClearOpaqueBlack { full: *extent });
            let Layer::FillPresenceRectangle { rect } = intent.layers[1] else {
                panic!("expected fixed opaque mark")
            };
            assert!(rect.width > 0 && rect.height > 0);
            assert!(rect.x + rect.width <= extent.width && rect.y + rect.height <= extent.height);
        }
    }

    #[test]
    fn foreign_partial_changing_or_unverified_frame_never_produces_any_plan() {
        let live = live(2);
        let t = Instant::now();
        let (g, id, fronts) = locked(&live, t, 20);
        let extents = ext(&live, 1280, 800);
        for kind in 0..5 {
            let mut observed = fronts.clone();
            match kind {
                0 => {
                    observed.remove(&route(2));
                }
                1 => {
                    observed.insert(route(3), fronts[&route(2)]);
                }
                2 => {
                    observed.get_mut(&route(2)).unwrap().present = n64(19);
                }
                3 => {
                    observed.get_mut(&route(2)).unwrap().framebuffer = n32(500);
                }
                _ => {
                    observed.get_mut(&route(2)).unwrap().purpose = FrameUse::Desktop;
                }
            }
            assert_eq!(
                plan(
                    &g,
                    id,
                    &live,
                    t,
                    &extents,
                    observation(t, &observed, &extents)
                )
                .unwrap_err(),
                Refusal::Coverage
            );
        }
        let mut newer = live.clone();
        newer.lease = n64(10);
        assert_eq!(
            plan(
                &g,
                id,
                &newer,
                t,
                &extents,
                observation(t, &fronts, &extents)
            )
            .unwrap_err(),
            Refusal::Scope
        );
        newer.lease = live.lease;
        newer.topology = n64(14);
        assert_eq!(
            plan(
                &g,
                id,
                &newer,
                t,
                &extents,
                observation(t, &fronts, &extents)
            )
            .unwrap_err(),
            Refusal::Scope
        );
    }

    #[test]
    fn readiness_requires_complete_black_and_is_not_resumed_after_invalidating() {
        let live = live(2);
        let t = Instant::now();
        let e = ext(&live, 1280, 800);
        let mut gate = Gate::new(live.owner);
        let id = gate.begin(&live, t).unwrap();
        let fronts = frames(&live, 20);
        assert_eq!(
            plan(&gate, id, &live, t, &e, observation(t, &fronts, &e)).unwrap_err(),
            Refusal::State
        );
        gate.prove_black(id, &live, t, &fronts, fronts.clone())
            .unwrap();
        let _attempt = gate
            .start_auth(id, &live, t, Duration::from_secs(2), &fronts)
            .unwrap();
        assert_eq!(
            plan(&gate, id, &live, t, &e, observation(t, &fronts, &e)).unwrap_err(),
            Refusal::State
        );
        gate.invalidate();
        assert_eq!(
            plan(&gate, id, &live, t, &e, observation(t, &fronts, &e)).unwrap_err(),
            Refusal::Scope
        );
    }

    #[test]
    fn old_or_future_readback_and_geometry_change_refuse() {
        let live = live(2);
        let t = Instant::now();
        let (g, id, fronts) = locked(&live, t, 20);
        let extents = ext(&live, 1280, 800);
        for (now, sample) in [
            (t, t - Duration::from_millis(1)),
            (t, t + Duration::from_millis(1)),
            (t + MAX_OBSERVATION_AGE, t),
        ] {
            assert_eq!(
                plan(
                    &g,
                    id,
                    &live,
                    now,
                    &extents,
                    observation(sample, &fronts, &extents)
                )
                .unwrap_err(),
                Refusal::Age
            );
        }
        let mut changed = extents.clone();
        changed.get_mut(&route(2)).unwrap().height = 640;
        assert_eq!(
            plan(
                &g,
                id,
                &live,
                t,
                &extents,
                observation(t, &fronts, &changed)
            )
            .unwrap_err(),
            Refusal::Geometry
        );
        changed.remove(&route(2));
        assert_eq!(
            plan(
                &g,
                id,
                &live,
                t,
                &changed,
                observation(t, &fronts, &changed)
            )
            .unwrap_err(),
            Refusal::Coverage
        );
        let large = ext(&live, MAX_SIDE + 1, 800);
        assert_eq!(
            plan(&g, id, &live, t, &large, observation(t, &fronts, &large)).unwrap_err(),
            Refusal::Geometry
        );
        let empty = ext(&live, 0, 800);
        assert_eq!(
            plan(&g, id, &live, t, &empty, observation(t, &fronts, &empty)).unwrap_err(),
            Refusal::Geometry
        );
    }

    #[test]
    fn no_pixels_or_identifiers_from_black_frame_or_editor_affect_the_emitted_intent() {
        let live = live(2);
        let t = Instant::now();
        let sizes = ext(&live, 1280, 800);
        let (g, id, fronts) = locked(&live, t, 20);
        let (fresh, other_id, updated) = locked(&live, t, 999);
        let first = plan(&g, id, &live, t, &sizes, observation(t, &fronts, &sizes)).unwrap();
        let second = plan(
            &fresh,
            other_id,
            &live,
            t,
            &sizes,
            observation(t, &updated, &sizes),
        )
        .unwrap();
        assert_ne!(fronts, updated);
        assert_eq!(first, second);
        assert_eq!(format!("{first:?}"), format!("{second:?}"));
        // Closed OutputIntent schema: only route + two opaque geometry commands.
        // No editor or normal scene is an input to the planner.
    }

    #[test]
    fn inventory_above_static_head_bound_yields_no_partial_output() {
        let live = live((MAX_HEADS + 1) as u32);
        let t = Instant::now();
        let (g, id, fronts) = locked(&live, t, 20);
        let sizes = ext(&live, 1280, 800);
        assert_eq!(
            plan(&g, id, &live, t, &sizes, observation(t, &fronts, &sizes)).unwrap_err(),
            Refusal::Coverage
        );
    }
}

#[cfg(test)]
#[path = "ordinary_lock_prompt_receipt.rs"]
mod ordinary_lock_prompt_receipt;
