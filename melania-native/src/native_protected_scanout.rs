//! Pair two completed KMS flips with the exact two framebuffers whose
//! opaque black pixels were checked. This proof asserts coverage only;
//! the caller must still check its live lease and stable topology.
use crate::native_output_dispatch::MultiOutputFlipReceipt;

#[derive(Clone,Copy,Debug,PartialEq,Eq)]
struct Front {connector:u32, crtc:u32, framebuffer:u32}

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
