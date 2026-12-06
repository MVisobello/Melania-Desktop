//! A retained Wayland SHM change prepared for one multi-output KMS epoch.
//! This shares owned backing for unchanged windows. No client callback or
//! output membership may be published until the transaction commits.
use crate::{
    native_output_dispatch::{MultiOutputFlipReceipt,MultiOutputScanoutEpoch,MultiOutputSceneBarrier},
    output_scale::{ScaledDesktopLayout,ScaledOutput},
    owned_shm::OwnedClientPixels,
    retained_gpu_layout::{GpuRect,RecoverableLogicalScene},
};
use std::collections::BTreeSet;

pub struct PreparedShmOutputUpdate {
    epoch:MultiOutputScanoutEpoch,
    layout_revision:u64,
    layout:Vec<ScaledOutput>,
    generation:u64,
    before:RecoverableLogicalScene,
    candidate:RecoverableLogicalScene,
    damage:Vec<GpuRect>,
    outputs:BTreeSet<u32>,
    receipts:MultiOutputSceneBarrier,
}

impl PreparedShmOutputUpdate {
    pub fn stage(
        epoch:MultiOutputScanoutEpoch,generation:u64,
        layout:&ScaledDesktopLayout,scene:&RecoverableLogicalScene,
        role:u64,rect:GpuRect,pixels:OwnedClientPixels,
    )->Result<Self,String> {
        let mut candidate=scene.clone();
        candidate.upsert(role,rect,pixels)?;
        let mut damage=Vec::with_capacity(2);
        if let Some(window)=scene.get(role).filter(|window|window.visible){damage.push(window.rect);}
        if let Some(window)=candidate.get(role).filter(|window|window.visible) {
            if !damage.contains(&window.rect){damage.push(window.rect);}
        }
        let outputs=damage.iter().flat_map(|rect|
            layout.damage(rect.x,rect.y,rect.width as u32,rect.height as u32)
                .into_iter().map(|(id,_)|id)).collect::<BTreeSet<_>>();
        let receipts=MultiOutputSceneBarrier::new(generation,outputs.iter().copied())?;
        Ok(Self{epoch,layout_revision:layout.logical().revision(),layout:layout.outputs().to_vec(),
            generation,before:scene.clone(),candidate,damage,outputs,receipts})
    }

    pub fn candidate(&self)->&RecoverableLogicalScene {&self.candidate}
    pub fn damage(&self)->&[GpuRect] {&self.damage}
    pub fn outputs(&self)->&BTreeSet<u32> {&self.outputs}

    /// Accept only receipts already validated against the sampled KMS FB
    /// by the presenter. A future frame or mismatched lease cannot satisfy
    /// this exact client commit, even if its connector ID is unchanged.
    pub fn observe_verified(&mut self,epoch:MultiOutputScanoutEpoch,receipt:&MultiOutputFlipReceipt)->bool {
        epoch==self.epoch && receipt.generation==self.generation && self.receipts.observe(receipt)
    }

    pub fn commit(self,epoch:Option<MultiOutputScanoutEpoch>,layout:&ScaledDesktopLayout,
        current:&mut RecoverableLogicalScene)->Result<(),&'static str> {
        if epoch!=Some(self.epoch) || self.layout_revision!=layout.logical().revision() ||
            self.layout!=layout.outputs() || !self.receipts.ready() {
            return Err("unconfirmed SHM scene or changed scanout epoch");
        }
        if self.before.windows().len()!=current.windows().len() ||
            !self.before.windows().iter().zip(current.windows()).all(|(a,b)|
                a.id==b.id && a.rect==b.rect && a.visible==b.visible &&
                std::ptr::eq(a.pixels(),b.pixels())) {
            return Err("retained SHM scene changed while presenting candidate");
        }
        *current=self.candidate;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{output_scale::OutputScale120,owned_shm::AlphaType};

    fn layout()->ScaledDesktopLayout {
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![
            ScaledOutput{id:6,logical_x:-800,logical_y:0,physical_width:800,physical_height:600,
                scale:OutputScale120::new(120).unwrap()},
            ScaledOutput{id:9,logical_x:0,logical_y:0,physical_width:1200,physical_height:900,
                scale:OutputScale120::new(180).unwrap()},
        ]).unwrap();
        layout
    }
    fn image(value:u8)->OwnedClientPixels {
        OwnedClientPixels{width:8,height:8,alpha:AlphaType::Opaque,data:vec![value;8*8*4]}
    }
    fn receipt(id:u32,generation:u64)->MultiOutputFlipReceipt {
        MultiOutputFlipReceipt{connector:drm::control::from_u32(id).unwrap(),
            crtc:drm::control::from_u32(id+100).unwrap(),
            framebuffer:drm::control::from_u32(id+200).unwrap(),generation,vblank:1}
    }
    const LEFT:GpuRect=GpuRect{x:-30,y:20,width:16,height:16};
    const RIGHT:GpuRect=GpuRect{x:30,y:20,width:16,height:16};

    #[test]
    fn native_shm_cross_output_update_waits_for_exact_generation_on_both_crtcs() {
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,LEFT,image(1)).unwrap();
        scene.upsert(2,RIGHT,image(4)).unwrap();
        let other=scene.clone();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let layout=layout();
        let mut p=PreparedShmOutputUpdate::stage(epoch,8,&layout,&scene,1,RIGHT,image(2)).unwrap();
        assert_eq!(p.damage(),&[LEFT,RIGHT]);
        assert_eq!(p.outputs(),&[6,9].into_iter().collect::<BTreeSet<_>>());
        assert_eq!(p.candidate().get(1).unwrap().pixels().data[0],2);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(!p.observe_verified(epoch,&receipt(9,9)));
        assert!(!p.observe_verified(MultiOutputScanoutEpoch::allocate().unwrap(),&receipt(9,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        p.commit(Some(epoch),&layout,&mut scene).unwrap();
        assert_eq!(scene.get(1).unwrap().rect,RIGHT);
        assert!(std::ptr::eq(scene.get(2).unwrap().pixels(),other.get(2).unwrap().pixels()));
    }

    #[test]
    fn native_shm_output_update_does_not_replace_scene_on_missing_ack_or_stale_state() {
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,LEFT,image(1)).unwrap();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let mut layout=layout();
        let stage=|layout:&ScaledDesktopLayout,scene:&RecoverableLogicalScene|
            PreparedShmOutputUpdate::stage(epoch,8,layout,scene,1,RIGHT,image(2)).unwrap();
        let mut p=stage(&layout,&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.commit(Some(epoch),&layout,&mut scene).is_err());
        assert_eq!(scene.get(1).unwrap().pixels().data[0],1);
        let mut p=stage(&layout,&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        scene.move_to(1,-40,20).unwrap();
        assert!(p.commit(Some(epoch),&layout,&mut scene).is_err());
        let mut p=stage(&layout,&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        let old=layout.outputs().to_vec();
        layout.reconfigure(vec![old[0]]).unwrap();
        layout.reconfigure(old).unwrap();
        assert!(p.commit(Some(epoch),&layout,&mut scene).is_err());
        assert_eq!(scene.get(1).unwrap().rect.x,-40);
        let mut p=stage(&layout,&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        assert!(p.commit(None,&layout,&mut scene).is_err());
        assert_eq!(scene.get(1).unwrap().pixels().data[0],1);
    }
}
