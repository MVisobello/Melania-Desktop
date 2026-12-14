//! A retained Wayland SHM change prepared for one multi-output KMS epoch.
//! This shares owned backing for unchanged windows. No client callback or
//! output membership may be published until the transaction commits.
use crate::{
    native_output_dispatch::{MultiOutputFlipReceipt,MultiOutputScanoutEpoch,MultiOutputSceneBarrier},
    output_scale::{ScaledDesktopLayout,ScanoutProjection},
    owned_shm::OwnedClientPixels,
    retained_gpu_layout::{GpuRect,NativeSceneBand,RecoverableLogicalScene},
};
use std::collections::BTreeSet;

pub struct PreparedShmOutputUpdate {
    epoch:MultiOutputScanoutEpoch,
    layout_revision:u64,
    layout:Vec<ScanoutProjection>,
    generation:u64,
    direct_ticket:Option<crate::continuous_redraw::PlannedSceneFrame>,
    before:RecoverableLogicalScene,
    candidate:RecoverableLogicalScene,
    damage:Vec<GpuRect>,
    outputs:BTreeSet<u32>,
    receipts:MultiOutputSceneBarrier,
}

/// The SHM-only operations shared by a presenter and its Wayland producer.
/// Treat a no-op or a wholly offscreen change as non-presentable, never as
/// evidence with which to complete an existing frame ticket.
pub enum ShmOutputAction {
    Upsert {rect:GpuRect,pixels:OwnedClientPixels},
    LayerUpsert {rect:GpuRect,pixels:OwnedClientPixels,output:u32,layer:crate::layer_surface_layout::ShellLayer},
    Resize {rect:GpuRect,pixels:OwnedClientPixels},
    Move {x:i32,y:i32},
    Visibility {visible:bool},
    Raise,
    Remove,
    RemoveLayer {output:u32,layer:crate::layer_surface_layout::ShellLayer},
}

impl PreparedShmOutputUpdate {
    pub fn stage(
        epoch:MultiOutputScanoutEpoch,generation:u64,
        layout:&ScaledDesktopLayout,scene:&RecoverableLogicalScene,
        role:u64,rect:GpuRect,pixels:OwnedClientPixels,
    )->Result<Self,String> {
        Self::stage_action(epoch,generation,layout,scene,role,
            ShmOutputAction::Upsert{rect,pixels})
    }

    /// Convert one ordinary direct-bridge job without cloning its source.
    /// A caller must supply the bridge's admitted logical placement for a
    /// new SHM window; subsequent contents retain its committed geometry.
    /// DMA-BUF and replay need separate ownership/protocol handling.
    pub fn stage_direct(
        epoch:MultiOutputScanoutEpoch,layout:&ScaledDesktopLayout,
        scene:&RecoverableLogicalScene,frame:crate::continuous_kms_stream::DirectGpuFrame,
        new_placement:Option<GpuRect>,
    )->Result<Self,String> {
        use crate::continuous_kms_stream::DirectGpuUpdate::*;
        let (ticket,role,update)=frame;
        let action=match update {
            Shm(source)=>{
                let rect=scene.get(role).map(|w|w.rect).or(new_placement)
                    .ok_or("new SHM role lacks an admitted output placement")?;
                ShmOutputAction::Upsert{rect,pixels:source.into_owned_pixels()}
            }
            ShmLogical{source,rect,..}=>ShmOutputAction::Upsert{rect,pixels:source.into_owned_pixels()},
            ShmLayer{pixels,rect,output,layer}=>ShmOutputAction::LayerUpsert{rect,pixels,output,layer},
            ShmResize{source,rect}=>ShmOutputAction::Resize{rect,pixels:source.into_owned_pixels()},
            Move{x,y}=>ShmOutputAction::Move{x,y},
            Visibility{visible}=>ShmOutputAction::Visibility{visible},
            Raise=>ShmOutputAction::Raise,
            Remove=>ShmOutputAction::Remove,
            RemoveLayer{output,layer}=>ShmOutputAction::RemoveLayer{output,layer},
            Buffer(_)|Resize{..}|ReplayConfirmedShm(_)=>
                return Err("unsupported transport in multi-output SHM transaction".into()),
        };
        let mut prepared=Self::stage_action(epoch,ticket.generation,layout,scene,role,action)?;
        prepared.direct_ticket=Some(ticket);
        Ok(prepared)
    }

    pub fn stage_action(
        epoch:MultiOutputScanoutEpoch,generation:u64,layout:&ScaledDesktopLayout,
        scene:&RecoverableLogicalScene,role:u64,action:ShmOutputAction,
    )->Result<Self,String> {
        let mut candidate=scene.clone();
        let original=scene.get(role);
        let ordinary_mutation=matches!(&action,ShmOutputAction::Move{..} |
            ShmOutputAction::Visibility{..} | ShmOutputAction::Remove);
        if ordinary_mutation && original.is_some_and(|window|window.layer_output().is_some()) {
            return Err("ordinary window mutation cannot change a retained layer".into());
        }
        let mut layer_output=None;
        match action {
            ShmOutputAction::Upsert{rect,pixels}=>candidate.upsert(role,rect,pixels)?,
            ShmOutputAction::LayerUpsert{rect,pixels,output,layer}=>{
                let bounds=layout.logical().get(output).ok_or("layer target is not a live output")?;
                if crate::layer_surface_layout::clip_to_output(rect,bounds).is_none() {
                    return Err("offscreen layer needs explicit retirement, not a pixel update".into());
                }
                candidate.upsert_layer(role,rect,pixels,output,layer)?;
                layer_output=Some(output);
            }
            ShmOutputAction::Resize{rect,pixels}=>{
                if !original.is_some_and(|w|w.visible) {
                    return Err("SHM resize references missing or hidden role".into());
                }
                candidate.upsert(role,rect,pixels)?;
            }
            ShmOutputAction::Move{x,y}=>{
                if original.is_some_and(|w|(w.rect.x,w.rect.y)==(x,y)) {
                    return Err("SHM move does not change the scene".into());
                }
                candidate.move_to(role,x,y)?;
            }
            ShmOutputAction::Visibility{visible}=>{
                if original.is_some_and(|w|w.visible==visible) {
                    return Err("SHM visibility does not change the scene".into());
                }
                candidate.set_visible(role,visible)?;
            }
            ShmOutputAction::Raise=>{
                if scene.windows().iter().rfind(|w|w.visible && w.band()==NativeSceneBand::Toplevel).is_some_and(|w|w.id==role) {
                    return Err("SHM role is already at the front".into());
                }
                candidate.raise(role)?;
            }
            ShmOutputAction::RemoveLayer{output,layer}=>{
                if !original.is_some_and(|w|w.layer_output()==Some(output) &&
                    w.band()==NativeSceneBand::from(layer) && w.visible) || !candidate.remove(role) {
                    return Err("layer removal references a foreign or missing retained role".into());
                }
                layer_output=Some(output);
            }
            ShmOutputAction::Remove=>{
                if !candidate.remove(role) {
                    return Err("SHM removal references missing role".into());
                }
            }
        }
        let bounds=layer_output.map(|output|layout.logical().get(output)
            .ok_or("layer damage target is not a live output")).transpose()?;
        let clip=|rect| match bounds {
            Some(bounds)=>crate::layer_surface_layout::clip_to_output(rect,bounds),
            None=>Some(rect),
        };
        let mut damage=Vec::with_capacity(2);
        if let Some(rect)=scene.get(role).filter(|window|window.visible).and_then(|w|clip(w.rect)) {
            damage.push(rect);
        }
        if let Some(rect)=candidate.get(role).filter(|window|window.visible).and_then(|w|clip(w.rect)) {
            if !damage.contains(&rect){damage.push(rect);}
        }
        let outputs=damage.iter().flat_map(|rect|
            layout.damage(rect.x,rect.y,rect.width as u32,rect.height as u32)
                .into_iter().map(|(id,_)|id)).collect::<BTreeSet<_>>();
        if layer_output.is_some_and(|output|outputs.len()!=1 || !outputs.contains(&output)) {
            return Err("layer update lacks damage on its admitted output".into());
        }
        let receipts=MultiOutputSceneBarrier::new(generation,outputs.iter().copied())?;
        Ok(Self{epoch,layout_revision:layout.logical().revision(),layout:layout.projections().to_vec(),
            generation,direct_ticket:None,before:scene.clone(),candidate,damage,outputs,receipts})
    }

    pub(crate) fn matches_direct(&self,epoch:MultiOutputScanoutEpoch,
        frame:crate::continuous_redraw::PlannedSceneFrame,layout:&ScaledDesktopLayout)->bool {
        self.epoch==epoch && self.direct_ticket==Some(frame) &&
            self.layout_revision==layout.logical().revision() && self.layout==layout.projections()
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
        if self.direct_ticket.is_some() {
            return Err("direct SHM update requires its exact transport ticket");
        }
        self.commit_verified(epoch,layout,current)
    }

    pub fn commit_direct(self,frame:crate::continuous_redraw::PlannedSceneFrame,
        epoch:Option<MultiOutputScanoutEpoch>,layout:&ScaledDesktopLayout,
        current:&mut RecoverableLogicalScene)->Result<(),&'static str> {
        if self.direct_ticket!=Some(frame) {
            return Err("stale or foreign direct SHM ticket");
        }
        self.commit_verified(epoch,layout,current)
    }

    fn commit_verified(self,epoch:Option<MultiOutputScanoutEpoch>,layout:&ScaledDesktopLayout,
        current:&mut RecoverableLogicalScene)->Result<(),&'static str> {
        if epoch!=Some(self.epoch) || self.layout_revision!=layout.logical().revision() ||
            self.layout!=layout.projections() || !self.receipts.ready() {
            return Err("unconfirmed SHM scene or changed scanout epoch");
        }
        if self.before.windows().len()!=current.windows().len() ||
            !self.before.windows().iter().zip(current.windows()).all(|(a,b)|
                a.id==b.id && a.rect==b.rect && a.visible==b.visible &&
                a.band()==b.band() && a.layer_output()==b.layer_output() &&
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
    use crate::{output_scale::{OutputScale120,ScaledOutput},owned_shm::AlphaType};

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

    #[test]
    fn native_shm_same_rect_half_turn_invalidates_old_prepared_pixels() {
        use crate::{damage_regions::DamageRect,native_mode_preview::OutputOrientation::*};
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,LEFT,image(1)).unwrap();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let mut live=layout();
        let original=live.outputs().to_vec();
        let normal_revision=live.logical().revision();
        let mut staged=PreparedShmOutputUpdate::stage(epoch,8,&live,&scene,1,RIGHT,image(2)).unwrap();
        assert!(staged.observe_verified(epoch,&receipt(6,8)));
        assert!(staged.observe_verified(epoch,&receipt(9,8)));
        let turned=original.iter().map(|&head|
            ScanoutProjection::new(head,if head.id==9 {Degrees180}else{Normal}).unwrap())
            .collect::<Vec<_>>();
        let mut independently_turned=ScaledDesktopLayout::default();
        assert!(independently_turned.reconfigure_projected(turned.clone()).unwrap());
        assert_eq!(independently_turned.logical().revision(),normal_revision);
        let mut separate=PreparedShmOutputUpdate::stage(epoch,8,&live,&scene,1,RIGHT,image(2)).unwrap();
        assert!(separate.observe_verified(epoch,&receipt(6,8)));
        assert!(separate.observe_verified(epoch,&receipt(9,8)));
        assert!(separate.commit(Some(epoch),&independently_turned,&mut scene).is_err());
        assert!(live.reconfigure_projected(turned.clone()).unwrap());
        assert_eq!(live.outputs(),original);
        assert_ne!(live.logical().revision(),normal_revision);
        assert_eq!(live.damage(30,20,16,16),
            [(9,DamageRect{x:1131,y:846,width:24,height:24})]);
        assert!(staged.commit(Some(epoch),&live,&mut scene).is_err());
        assert_eq!(scene.get(1).unwrap().pixels().data[0],1);
        let new_revision=live.logical().revision();
        assert!(!live.reconfigure_projected(turned.clone()).unwrap());
        assert!(live.reconfigure_projected(vec![turned[1],turned[1]]).is_err());
        assert_eq!(live.logical().revision(),new_revision);
        assert_eq!(live.projections(),turned);
        assert!(live.reconfigure(original).unwrap());
        assert_ne!(live.logical().revision(),new_revision);
        assert_eq!(live.damage(30,20,16,16),
            [(9,DamageRect{x:45,y:30,width:24,height:24})]);
    }

    #[test]
    fn native_shm_bridge_move_requires_its_original_ticket_and_both_outputs() {
        use crate::{continuous_kms_stream::DirectGpuUpdate,continuous_redraw::ContinuousRedraw};
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,LEFT,image(1)).unwrap();
        let original=scene.clone();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let layout=layout();
        let mut clock=ContinuousRedraw::default();
        clock.set_seat_active(true);
        assert!(clock.scene_changed(8));
        let frame=clock.next_frame().unwrap();
        assert!(clock.presented(frame));
        clock.invalidate_output();
        let stale=clock.next_frame().unwrap();
        assert_eq!(frame.generation,stale.generation);
        assert_ne!(frame,stale);
        let prepare=|scene:&RecoverableLogicalScene|PreparedShmOutputUpdate::stage_direct(
            epoch,&layout,scene,(frame,1,DirectGpuUpdate::Move{x:RIGHT.x,y:RIGHT.y}),None).unwrap();
        let mut p=prepare(&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.commit_direct(frame,Some(epoch),&layout,&mut scene).is_err());
        let mut p=prepare(&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        assert!(p.commit_direct(stale,Some(epoch),&layout,&mut scene).is_err());
        let mut p=prepare(&scene);
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        assert!(p.commit(Some(epoch),&layout,&mut scene).is_err());
        assert_eq!(scene.get(1).unwrap().rect,LEFT);
        let mut p=prepare(&scene);
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        assert!(p.observe_verified(epoch,&receipt(6,8)));
        p.commit_direct(frame,Some(epoch),&layout,&mut scene).unwrap();
        assert_eq!(scene.get(1).unwrap().rect,RIGHT);
        assert!(std::ptr::eq(scene.get(1).unwrap().pixels(),original.get(1).unwrap().pixels()));
    }

    #[test]
    fn native_shm_layer_uses_live_target_and_exact_verified_presentation() {
        use crate::{continuous_kms_stream::DirectGpuUpdate,continuous_redraw::ContinuousRedraw,
            layer_surface_layout::ShellLayer};
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,RIGHT,image(1)).unwrap();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let layout=layout();
        let mut clock=ContinuousRedraw::default();
        clock.set_seat_active(true);
        assert!(clock.scene_changed(8));
        let frame=clock.next_frame().unwrap();
        let stage=|scene:&RecoverableLogicalScene,role,output,rect| PreparedShmOutputUpdate::stage_direct(
            epoch,&layout,scene,(frame,role,DirectGpuUpdate::ShmLayer{
                pixels:image(2),rect,output,layer:ShellLayer::Top}),None);
        assert!(stage(&scene,2,6,RIGHT).is_err());
        assert!(stage(&scene,2,99,RIGHT).is_err());
        assert!(stage(&scene,2,9,LEFT).is_err());
        let overlap=GpuRect{x:-4,..RIGHT};
        let staged=stage(&scene,2,9,overlap).unwrap();
        assert_eq!(staged.damage(),&[GpuRect{x:0,width:12,..RIGHT}]);
        assert_eq!(staged.outputs(),&[9].into_iter().collect::<BTreeSet<_>>());
        assert_eq!(staged.candidate().get(2).unwrap().rect,overlap);
        assert!(staged.candidate().get(2).unwrap().visible_on_output(9));
        assert!(!staged.candidate().get(2).unwrap().visible_on_output(6));
        assert!(stage(&scene,1,9,RIGHT).is_err());
        let mut p=stage(&scene,2,9,RIGHT).unwrap();
        assert_eq!(p.outputs(),&[9].into_iter().collect::<BTreeSet<_>>());
        assert_eq!(p.candidate().get(2).unwrap().band(),NativeSceneBand::Top);
        assert!(!p.observe_verified(epoch,&receipt(6,8)));
        assert!(p.commit_direct(frame,Some(epoch),&layout,&mut scene).is_err());
        assert!(scene.get(2).is_none());
        let mut p=stage(&scene,2,9,RIGHT).unwrap();
        assert!(p.observe_verified(epoch,&receipt(9,8)));
        p.commit_direct(frame,Some(epoch),&layout,&mut scene).unwrap();
        assert_eq!(scene.windows().last().unwrap().id,2);
        assert!(stage(&scene,2,6,LEFT).is_err());
        assert_eq!(scene.get(2).unwrap().layer_output(),Some(9));
        assert!(clock.presented(frame));
        assert!(clock.scene_changed(9));
        let removal_frame=clock.next_frame().unwrap();
        let remove=|scene:&RecoverableLogicalScene,update|PreparedShmOutputUpdate::stage_direct(
            epoch,&layout,scene,(removal_frame,2,update),None);
        assert!(remove(&scene,DirectGpuUpdate::Move{x:LEFT.x,y:LEFT.y}).is_err());
        assert!(remove(&scene,DirectGpuUpdate::Visibility{visible:false}).is_err());
        assert!(remove(&scene,DirectGpuUpdate::Remove).is_err());
        assert!(remove(&scene,DirectGpuUpdate::RemoveLayer{output:6,layer:ShellLayer::Top}).is_err());
        assert!(remove(&scene,DirectGpuUpdate::RemoveLayer{output:9,layer:ShellLayer::Overlay}).is_err());
        let mut p=remove(&scene,DirectGpuUpdate::RemoveLayer{output:9,layer:ShellLayer::Top}).unwrap();
        assert_eq!(p.damage(),&[RIGHT]);
        assert!(!p.observe_verified(epoch,&receipt(6,9)));
        assert!(!p.observe_verified(epoch,&receipt(9,8)));
        assert!(p.observe_verified(epoch,&receipt(9,9)));
        p.commit_direct(removal_frame,Some(epoch),&layout,&mut scene).unwrap();
        assert!(scene.get(2).is_none());
        assert_eq!(scene.used_bytes(),8*8*4);
    }

    #[test]
    fn native_shm_visibility_and_removal_damage_only_the_committed_output() {
        let mut scene=RecoverableLogicalScene::default();
        scene.upsert(1,LEFT,image(1)).unwrap();
        scene.upsert(2,RIGHT,image(4)).unwrap();
        let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
        let layout=layout();
        let stage=|generation,scene:&RecoverableLogicalScene,role,action|
            PreparedShmOutputUpdate::stage_action(epoch,generation,&layout,scene,role,action);
        assert!(stage(1,&scene,1,ShmOutputAction::Visibility{visible:true}).is_err());
        assert!(stage(1,&scene,99,ShmOutputAction::Remove).is_err());
        let mut hide=stage(1,&scene,1,ShmOutputAction::Visibility{visible:false}).unwrap();
        assert_eq!(hide.damage(),&[LEFT]);
        assert!(!hide.observe_verified(epoch,&receipt(9,1)));
        assert!(hide.observe_verified(epoch,&receipt(6,1)));
        hide.commit(Some(epoch),&layout,&mut scene).unwrap();
        assert!(!scene.get(1).unwrap().visible);
        assert!(stage(2,&scene,1,ShmOutputAction::Remove).is_err());
        let mut remove=stage(2,&scene,2,ShmOutputAction::Remove).unwrap();
        assert_eq!(remove.damage(),&[RIGHT]);
        assert!(remove.observe_verified(epoch,&receipt(9,2)));
        remove.commit(Some(epoch),&layout,&mut scene).unwrap();
        assert!(scene.get(2).is_none());
    }

}
