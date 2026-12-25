//! Nonblocking SHM presentation driver for an already acquired multi-head
//! DRM/GBM seat. The calling backend owns DRM/udev/libseat polling, GPU
//! textures, swapchains and restoring every CRTC on failure. This does not
//! acquire a seat or advertise a display by itself.
use crate::{
    continuous_kms_stream::DirectGpuFrame,
    continuous_redraw::PlannedSceneFrame,
    damage_regions::OutputDamageFrame,
    native_output_dispatch::{MultiOutputFlipReceipt,MultiOutputScanoutEpoch,NativeMultiOutputFlips},
    native_shm_output_scene::PreparedShmOutputUpdate,
    output_scale::{ScaledOutput,ScanoutProjection},
    retained_gpu_layout::{GpuRect,RecoverableLogicalScene},
};
use drm::control::{framebuffer,Device as ControlDevice};
use std::{collections::BTreeSet,time::{Duration,Instant}};

/// One transaction in flight across every affected CRTC. Rather than
/// waiting synchronously for DRM during a Wayland commit, submit on the
/// event-loop thread and resume only upon DRM FD readiness. The producer
/// cannot drain another frame until the returned ticket is consumed.
#[derive(Default)]
pub struct NativeShmMultiPresenter {
    pending:Option<Pending>,
}
struct Pending {
    epoch:MultiOutputScanoutEpoch,
    ticket:PlannedSceneFrame,
    update:PreparedShmOutputUpdate,
    remaining:BTreeSet<u32>,
}

impl NativeShmMultiPresenter {
    pub fn pending(&self)->Option<PlannedSceneFrame> {
        self.pending.as_ref().map(|pending|pending.ticket)
    }

    /// Requires an initialized, already presented desktop, with no
    /// unrelated dirty rectangles. Eliminate old pending/stale state
    /// before scheduling any ioctl. Never render into an owned front BO.
    pub fn submit<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,scene:&RecoverableLogicalScene,
        job:DirectGpuFrame,new_placement:Option<GpuRect>,timeout:Duration,
        mut guard:impl FnMut()->Result<(),String>,
        mut render:impl FnMut(&RecoverableLogicalScene,ScaledOutput,framebuffer::Handle,
            &OutputDamageFrame)->Result<(),String>,
    )->Result<(),String> {
        let ticket=job.0;
        let epoch=flips.presentation_epoch().ok_or("lost SHM presentation epoch")?;
        let update=PreparedShmOutputUpdate::stage_direct(
            epoch,flips.scaled_layout(),scene,job,new_placement)?;
        self.submit_prepared(flips,ticket,update,timeout,&mut guard,&mut render)
    }

    pub(crate) fn submit_projected<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,scene:&RecoverableLogicalScene,
        job:DirectGpuFrame,new_placement:Option<GpuRect>,timeout:Duration,
        guard:impl FnMut()->Result<(),String>,
        render:impl FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle,
            &OutputDamageFrame)->Result<(),String>,
    )->Result<(),String> {
        let ticket=job.0;
        let epoch=flips.presentation_epoch().ok_or("lost SHM presentation epoch")?;
        let update=PreparedShmOutputUpdate::stage_direct(
            epoch,flips.scaled_layout(),scene,job,new_placement)?;
        self.submit_prepared_projected(flips,ticket,update,timeout,guard,render)
    }

    pub(crate) fn submit_prepared<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,ticket:PlannedSceneFrame,
        update:PreparedShmOutputUpdate,timeout:Duration,
        guard:impl FnMut()->Result<(),String>,
        mut render:impl FnMut(&RecoverableLogicalScene,ScaledOutput,framebuffer::Handle,
            &OutputDamageFrame)->Result<(),String>,
    )->Result<(),String> {
        use crate::native_mode_preview::OutputOrientation::Normal;
        if flips.scaled_layout().projections().iter().any(|mapping|mapping.orientation()!=Normal) {
            return Err("unoriented SHM renderer cannot schedule a projected output".into());
        }
        self.submit_prepared_projected(flips,ticket,update,timeout,guard,|scene,mapping,fb,damage|
            render(scene,mapping.native_head(),fb,damage))
    }

    pub(crate) fn submit_prepared_projected<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,ticket:PlannedSceneFrame,
        update:PreparedShmOutputUpdate,timeout:Duration,
        mut guard:impl FnMut()->Result<(),String>,
        mut render:impl FnMut(&RecoverableLogicalScene,ScanoutProjection,framebuffer::Handle,
            &OutputDamageFrame)->Result<(),String>,
    )->Result<(),String> {
        if self.pending.is_some() {
            return Err("multi-output SHM presenter already has work in flight".into());
        }
        guard()?;
        if timeout.is_zero() || !flips.pending_generations().is_empty() ||
            !flips.dirty_outputs().is_empty() || !flips.verify_quiescent_topology()? {
            return Err("SHM presentation requires a clean and initialized display".into());
        }
        let epoch=flips.presentation_epoch().ok_or("lost SHM presentation epoch")?;
        if !update.matches_direct(epoch,ticket,flips.scaled_layout()) {
            return Err("prepared SHM frame belongs to a different DRM epoch, ticket or layout".into());
        }
        let outputs=update.outputs().clone();
        let result=(||->Result<(),String>{
            for rect in update.damage() {
                flips.invalidate_logical(rect.x,rect.y,rect.width as u32,rect.height as u32);
            }
            if flips.dirty_outputs().into_iter().collect::<BTreeSet<_>>()!=outputs {
                return Err("SHM damage did not match acquired output inventory".into());
            }
            let count=flips.render_projected_dirty_outputs(ticket.generation,timeout,|mapping,fb,damage|{
                guard()?;
                render(update.candidate(),mapping,fb,damage)?;
                // Pump ownership and hotplug watches again after drawing
                // but before the dispatcher queues the page flip.
                guard()?;
                Ok(())
            })?;
            let submitted=flips.pending_generations();
            if count!=outputs.len() || submitted.len()!=outputs.len() ||
                submitted.iter().any(|(id,generation)|!outputs.contains(id) || *generation!=ticket.generation) {
                return Err("incomplete SHM scanout submission".into());
            }
            Ok(())
        })();
        if let Err(error)=result {
            self.revoke(flips);
            return Err(error);
        }
        self.pending=Some(Pending{epoch,ticket,update,remaining:outputs});
        Ok(())
    }

    /// Run only when DRM is readable. No ticket is returned on partial
    /// completion, changed topology, lease revocation or a mismatched FB.
    /// The caller can send Wayland events only after receiving this ticket.
    pub fn on_drm_readable<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,scene:&mut RecoverableLogicalScene,
        guard:impl FnMut()->Result<(),String>,
    )->Result<Option<PlannedSceneFrame>,String> {
        self.on_drm_readable_with(flips,scene,guard,|_|Ok(()))
    }

    pub(crate) fn on_drm_readable_with<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,scene:&mut RecoverableLogicalScene,
        mut guard:impl FnMut()->Result<(),String>,
        mut on_receipt:impl FnMut(&MultiOutputFlipReceipt)->Result<(),String>,
    )->Result<Option<PlannedSceneFrame>,String> {
        let work=(||->Result<Option<PlannedSceneFrame>,String>{
            let pending=self.pending.as_mut().ok_or("unexpected DRM event without a direct SHM ticket")?;
            guard()?;
            if flips.presentation_epoch()!=Some(pending.epoch) {
                return Err("direct SHM DRM lease changed".into());
            }
            for receipt in flips.receive_ready()? {
                if !pending.remaining.remove(&u32::from(receipt.connector)) ||
                    !pending.update.observe_verified(pending.epoch,&receipt) {
                    return Err("foreign or duplicate direct SHM receipt".into());
                }
                on_receipt(&receipt)?;
            }
            guard()?;
            if !pending.remaining.is_empty() {return Ok(None);}
            if !flips.pending_generations().is_empty() || !flips.verify_quiescent_topology()? {
                return Err("outputs were not settled after the final SHM receipt".into());
            }
            guard()?;
            let Pending{ticket,update,..}=self.pending.take().ok_or("lost SHM completion")?;
            update.commit_direct(ticket,flips.presentation_epoch(),flips.scaled_layout(),scene)?;
            Ok(Some(ticket))
        })();
        if work.is_err() {self.revoke(flips);}
        work
    }

    pub fn check_deadline<C:ControlDevice>(
        &mut self,flips:&mut NativeMultiOutputFlips<'_,C>,now:Instant,
    )->Result<(),String> {
        let work=flips.check_deadlines(now);
        if work.is_err() {self.revoke(flips);}
        work
    }

    /// Drop permission to publish, not the underlying buffers. The caller
    /// must keep the original and pending BO/FB owners alive through rollback.
    pub fn revoke<C:ControlDevice>(&mut self,flips:&mut NativeMultiOutputFlips<'_,C>) {
        self.pending=None;
        flips.revoke();
    }
}
