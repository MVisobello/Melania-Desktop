//! Pair two completed KMS flips with the exact two framebuffers whose
//! opaque black pixels were checked. This proof asserts coverage only;
//! the caller must still check its live lease and stable topology.
use crate::native_output_dispatch::MultiOutputFlipReceipt;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Front {connector:u32, crtc:u32, framebuffer:u32}

/// Frozen live routes for one protected presentation. The renderer stages
/// each checked background before delivering its verified KMS completion.
/// The caller still owns the lease and must recheck it before publication.
pub(crate) struct ProtectedScanoutSet {
    generation: u64,
    outputs: Vec<((u32, u32), Option<u32>, Option<MultiOutputFlipReceipt>)>,
}

impl ProtectedScanoutSet {
    pub(crate) fn new(
        generation: u64,
        routes: impl IntoIterator<Item = (u32, u32)>,
    ) -> Result<Self, &'static str> {
        if generation == 0 { return Err("invalid protected scanout generation"); }
        let mut outputs = Vec::new();
        for (connector, crtc) in routes {
            if outputs.len() == crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS
                || connector == 0 || crtc == 0
                || outputs.iter().any(|&((c, r), _, _)| c == connector || r == crtc)
            { return Err("invalid protected output routes"); }
            outputs.push(((connector, crtc), None, None));
        }
        if outputs.is_empty() { return Err("protected scanout has no outputs"); }
        Ok(Self { generation, outputs })
    }

    pub(crate) fn stage(&mut self, connector: u32, crtc: u32, fb: u32) -> Result<(), &'static str> {
        if fb == 0 || self.outputs.iter().any(|(_, expected, seen)|
            *expected == Some(fb) || seen.is_some()) {
            return Err("invalid or duplicate protected framebuffer");
        }
        let (_, expected, _) = self.outputs.iter_mut()
            .find(|(route, _, _)| *route == (connector, crtc))
            .ok_or("protected framebuffer not on a configured route")?;
        if expected.is_some() { return Err("protected route already staged"); }
        *expected = Some(fb);
        Ok(())
    }

    pub(crate) fn record(&mut self, receipt: MultiOutputFlipReceipt) -> Result<(), &'static str> {
        if receipt.generation != self.generation
            || self.outputs.iter().any(|(_, expected, _)| expected.is_none())
        { return Err("stale or premature protected scanout receipt"); }
        let (connector, crtc, fb) = (receipt.connector.into(), receipt.crtc.into(), receipt.framebuffer.into());
        let (_, expected, seen) = self.outputs.iter_mut()
            .find(|(route, _, _)| *route == (connector, crtc))
            .ok_or("protected scanout receipt not on a configured route")?;
        if *expected != Some(fb) || seen.is_some() {
            return Err("wrong or duplicate protected scanout receipt");
        }
        *seen = Some(receipt);
        Ok(())
    }

    pub(crate) fn finish(self) -> Result<Vec<MultiOutputFlipReceipt>, &'static str> {
        self.outputs.into_iter().map(|(_, _, seen)|
            seen.ok_or("protected scanout missing one or more live fronts")).collect()
    }
}

#[derive(Default)]
pub(crate) struct QemuDualBlackProof {
    expected:[Option<Front>;2],
    seen:[Option<MultiOutputFlipReceipt>;2],
}
impl QemuDualBlackProof {
    /// Record only after complete opaque-black pixel verification.
    pub(crate) fn stage(&mut self,connector:u32,crtc:u32,framebuffer:u32)->Result<(),&'static str>{
        if connector==0 || crtc==0 || framebuffer==0 || self.seen.iter().any(Option::is_some) ||
            self.expected.iter().flatten().any(|front|
                front.connector==connector || front.crtc==crtc || front.framebuffer==framebuffer) {
            return Err("invalid or duplicate protected scanout");
        }
        let slot=self.expected.iter_mut().find(|f|f.is_none()).ok_or("too many protected scanouts")?;
        *slot=Some(Front{connector,crtc,framebuffer});
        Ok(())
    }

    /// The caller supplies only the coordinator's successful DRM event
    /// and matching live kernel readback. A Wayland ACK cannot count.
    pub(crate) fn record(&mut self,generation:u64,receipt:MultiOutputFlipReceipt)->Result<(),&'static str>{
        let front=Front{connector:receipt.connector.into(),crtc:receipt.crtc.into(),
            framebuffer:receipt.framebuffer.into()};
        if generation==0 || receipt.generation!=generation || self.expected[1].is_none() ||
            self.seen.iter().flatten().any(|r|r.generation!=generation) {
            return Err("invalid protected scanout generation");
        }
        let index=self.expected.iter().position(|f|*f==Some(front))
            .ok_or("protected frame does not match the live KMS front")?;
        if self.seen[index].is_some() {return Err("duplicate protected KMS receipt");}
        self.seen[index]=Some(receipt);
        Ok(())
    }

    pub(crate) fn finish(self)->Result<[MultiOutputFlipReceipt;2],&'static str>{
        match self.seen {
            [Some(first),Some(second)]=>Ok([first,second]),
            _=>Err("protected scanout missing one or more live fronts"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn receipt(connector:u32,crtc:u32,fb:u32,generation:u64)->MultiOutputFlipReceipt {
        MultiOutputFlipReceipt{
            connector:drm::control::from_u32(connector).unwrap(),
            crtc:drm::control::from_u32(crtc).unwrap(),
            framebuffer:drm::control::from_u32(fb).unwrap(),generation,vblank:1,
        }
    }
    #[test]
    fn protected_route_set_covers_every_head_in_the_frozen_topology() {
        let routes = [(1, 11), (2, 12), (3, 13)];
        let mut all = ProtectedScanoutSet::new(9, routes).unwrap();
        assert!(all.stage(1, 12, 101).is_err());
        assert!(all.stage(1, 11, 101).is_ok());
        assert!(all.record(receipt(1, 11, 101, 9)).is_err());
        assert!(all.stage(2, 12, 101).is_err());
        all.stage(2, 12, 102).unwrap();
        all.stage(3, 13, 103).unwrap();
        assert!(all.record(receipt(3, 13, 103, 8)).is_err());
        assert!(all.record(receipt(1, 11, 103, 9)).is_err());
        let expected = [receipt(1, 11, 101, 9), receipt(2, 12, 102, 9), receipt(3, 13, 103, 9)];
        all.record(expected[2]).unwrap();
        all.record(expected[0]).unwrap();
        assert!(all.record(expected[0]).is_err());
        all.record(expected[1]).unwrap();
        assert_eq!(all.finish().unwrap(), expected);

        let mut partial = ProtectedScanoutSet::new(9, routes).unwrap();
        for (index, (connector, crtc)) in routes.into_iter().enumerate() {
            partial.stage(connector, crtc, 101 + index as u32).unwrap();
        }
        partial.record(expected[1]).unwrap();
        partial.record(expected[0]).unwrap();
        assert!(partial.finish().is_err());
    }
    #[test]
    fn protected_route_set_rejects_empty_aliased_and_unbounded_topologies() {
        assert!(ProtectedScanoutSet::new(0, [(1, 11)]).is_err());
        assert!(ProtectedScanoutSet::new(1, []).is_err());
        assert!(ProtectedScanoutSet::new(1, [(0, 11)]).is_err());
        assert!(ProtectedScanoutSet::new(1, [(1, 11), (1, 12)]).is_err());
        assert!(ProtectedScanoutSet::new(1, [(1, 11), (2, 11)]).is_err());
        let max = crate::native_output_topology::MAX_ACTIVE_DRM_OUTPUTS as u32;
        assert!(ProtectedScanoutSet::new(1, (1..=max).map(|id| (id, id + max))).is_ok());
        assert!(ProtectedScanoutSet::new(1, (1..=max + 1).map(|id| (id, id + max))).is_err());
    }

    fn pair()->QemuDualBlackProof {
        let mut p=QemuDualBlackProof::default();
        p.stage(1,11,101).unwrap();
        p.stage(2,12,102).unwrap();
        p
    }
    #[test]
    fn both_exact_routes_can_arrive_in_either_order(){
        let mut p=pair();
        let first=receipt(1,11,101,3);
        let second=receipt(2,12,102,3);
        p.record(3,second).unwrap();
        p.record(3,first).unwrap();
        assert_eq!(p.finish(),Ok([first,second]));
    }
    #[test]
    fn does_not_complete_on_a_partial_or_duplicate_receipt(){
        let mut p=pair();
        let first=receipt(1,11,101,3);
        p.record(3,first).unwrap();
        assert!(p.record(3,first).is_err());
        assert!(p.finish().is_err());
    }
    #[test]
    fn rejects_wrong_routes_and_mixed_generations(){
        let mut p=pair();
        assert!(p.record(3,receipt(1,12,101,3)).is_err());
        assert!(p.record(3,receipt(1,11,102,3)).is_err());
        assert!(p.record(3,receipt(1,11,101,2)).is_err());
        p.record(3,receipt(1,11,101,3)).unwrap();
        assert!(p.record(4,receipt(2,12,102,4)).is_err());
        assert!(p.finish().is_err());
    }
    #[test]
    fn rejects_aliasing_framebuffers_or_controllers(){
        let mut p=QemuDualBlackProof::default();
        p.stage(1,11,101).unwrap();
        assert!(p.stage(2,12,101).is_err());
        assert!(p.stage(2,11,102).is_err());
        assert!(p.stage(1,12,102).is_err());
        assert!(p.finish().is_err());
    }
}
