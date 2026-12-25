//! Wayland publication of confirmed output membership. No global is
//! registered here: the session must first be able to render the scale and
//! viewport it advertises.
use crate::output_scale::{ScaledDesktopLayout,ScanoutProjection,SurfaceOutputAssignment};
use smithay::{
    output::Output,
    reexports::wayland_server::{protocol::{wl_surface::WlSurface,wl_output::WlOutput},Resource},
    wayland::{compositor::with_states,fractional_scale::with_fractional_scale},
};
use std::collections::{BTreeMap,VecDeque};

/// A disabled wl_registry global stays bindable for a short grace
/// period so an already-sent bind cannot collide with immediate removal.
/// It is no longer advertised, nor present in current output membership.
/// This does not claim that every stalled client acknowledged removal;
/// the existing Wayland backend does not expose a per-client ack here.
pub struct DeferredOutputGlobalRetirement<T> {
    entries:VecDeque<(T,std::time::Instant)>,
}
impl<T> Default for DeferredOutputGlobalRetirement<T> {
    fn default()->Self {Self{entries:VecDeque::new()}}
}
impl<T:PartialEq> DeferredOutputGlobalRetirement<T> {
    const LIMIT:usize=16;
    const GRACE:std::time::Duration=std::time::Duration::from_secs(5);
    pub fn schedule(&mut self,global:T,now:std::time::Instant)->Result<(),&'static str>{
        if self.entries.len()>=Self::LIMIT || self.entries.iter().any(|(old,_)|old==&global) {
            return Err("retiring output global queue is full or duplicated");
        }
        let deadline=now.checked_add(Self::GRACE).ok_or("retiring output global clock overflow")?;
        if self.entries.back().is_some_and(|(_,prior)|deadline<*prior) {
            return Err("retiring output global clock went backwards");
        }
        self.entries.push_back((global,deadline));
        Ok(())
    }
    pub fn due(&mut self,now:std::time::Instant)->Vec<T> {
        let mut due=Vec::new();
        while self.entries.front().is_some_and(|(_,deadline)|now>=*deadline) {
            due.push(self.entries.pop_front().expect("checked retirement").0);
        }
        due
    }
}

#[cfg(test)]
#[test]
fn retired_output_global_grace_is_bounded_and_non_repeating() {
    use std::time::{Instant,Duration};
    let now=Instant::now();
    let mut q=DeferredOutputGlobalRetirement::default();
    q.schedule(10,now).unwrap();
    assert!(q.schedule(10,now).is_err());
    q.schedule(11,now+Duration::from_secs(1)).unwrap();
    assert!(q.due(now+Duration::from_secs(4)).is_empty());
    assert_eq!(q.due(now+Duration::from_secs(5)),vec![10]);
    assert!(q.due(now+Duration::from_secs(5)).is_empty());
    assert_eq!(q.due(now+Duration::from_secs(6)),vec![11]);
    for name in 0..16 {q.schedule(name,now+Duration::from_secs(6)).unwrap();}
    assert!(q.schedule(17,now+Duration::from_secs(6)).is_err());
    assert_eq!(q.due(now+Duration::from_secs(11)).len(),16);
}

#[derive(Default)]
struct NativeSurfaceOutputs {
    confirmed:SurfaceOutputAssignment,
}

impl NativeSurfaceOutputs {
    /// Must be called by the session on the event-loop thread *after* the
    /// scene generation and all its affected output receipts are confirmed.
    /// On hot-unplug keep the old Output object until leave has been sent.
    /// If there is no preferred head, preserve the last scale object value;
    /// there is no valid offscreen scale or synthetic output.
    fn publish_confirmed(
        &mut self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,
        next:SurfaceOutputAssignment,
    )->Result<(),&'static str> {
        self.validate_assignment(surface,outputs,&next)?;
        self.emit_assignment(surface,outputs,next);
        Ok(())
    }

    fn validate_assignment(
        &self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,next:&SurfaceOutputAssignment,
    )->Result<(),&'static str> {
        if !surface.is_alive() {return Err("cannot publish output assignment for a dead surface");}
        if next.entered.windows(2).any(|pair|pair[0]>=pair[1]) ||
            next.preferred.map_or(!next.entered.is_empty(),|(id,_)|!next.entered.contains(&id)) ||
            self.confirmed.entered.iter().chain(&next.entered).any(|id|!outputs.contains_key(id)) {
            return Err("output assignment does not match the live protocol inventory");
        }
        Ok(())
    }

    fn emit_assignment(
        &mut self,surface:&WlSurface,outputs:&BTreeMap<u32,Output>,next:SurfaceOutputAssignment,
    ) {
        for id in self.confirmed.entered.iter().filter(|id|!next.entered.contains(id)) {
            outputs[id].leave(surface);
        }
        for id in next.entered.iter().filter(|id|!self.confirmed.entered.contains(id)) {
            outputs[id].enter(surface);
        }
        if let Some((_,scale))=next.preferred {
            // Smithay deduplicates numeric hints, even when the surface
            // leaves both outputs and later reenters at the same scale.
            with_states(surface,|states|with_fractional_scale(states,|data|
                data.set_preferred_scale(f64::from(scale.numerator())/120.0)));
        }
        self.confirmed=next;
    }
}

/// Server-selected layer route, pinned to the live protocol object and
/// display projection. Reusing the same numeric connector after hotplug
/// does not make an old layer/configure eligible for another output.
pub struct LayerOutputBinding {
    output:Output,
    projection:ScanoutProjection,
    revision:u64,
    automatic:bool,
}

impl LayerOutputBinding {
    pub fn connector(&self)->u32 {self.projection.native_head().id}
    pub fn automatic_output(&self)->bool {self.automatic}

    pub fn place(&self,request:crate::layer_surface_layout::LayerRequest)
        ->Result<(crate::retained_gpu_layout::GpuRect,Option<crate::retained_gpu_layout::GpuRect>),
            crate::layer_surface_layout::LayoutError> {
        use crate::layer_surface_layout::{LayoutError,place_on_output};
        let geometry=self.projection.desktop_head().logical_rect().ok_or(LayoutError::InvalidOutput)?;
        place_on_output(request,geometry)
    }

    /// Use the same exact anchor projection for configure, hit-test and SHM.
    /// The caller pins a fully confirmed same-output bottom panel footprint.
    pub fn place_above_panel(&self,request:crate::layer_surface_layout::LayerRequest,
        panel:crate::retained_gpu_layout::GpuRect)
        ->Result<(crate::retained_gpu_layout::GpuRect,Option<crate::retained_gpu_layout::GpuRect>),
            crate::layer_surface_layout::LayoutError> {
        use crate::layer_surface_layout::{LayoutError,place_above_bottom_panel};
        let geometry=self.projection.desktop_head().logical_rect().ok_or(LayoutError::InvalidOutput)?;
        place_above_bottom_panel(request,geometry,panel)
    }

    pub fn still_current(&self,membership:&NativeOutputMembership,
        live:&ScaledDesktopLayout)->bool {
        live.logical().revision()==self.revision &&
            membership.outputs.get(&self.connector())==Some(&self.output) &&
            live.projections().contains(&self.projection)
    }

    /// Stage a new serial only while the original output resource and
    /// exact projection remain identical. The caller adopts this binding
    /// exclusively with the independently verified KMS publication.
    pub fn stage_unchanged_output_revision(&self,membership:&NativeOutputMembership,
        live:&ScaledDesktopLayout,next:&ScaledDesktopLayout)->Result<Self,&'static str>{
        if !self.still_current(membership,live) ||
            live.logical().revision().checked_add(1)!=Some(next.logical().revision()) ||
            !next.projections().contains(&self.projection) {
            return Err("retained layer binding changed during display publication");
        }
        Ok(Self{output:self.output.clone(),projection:self.projection,revision:next.logical().revision(),automatic:self.automatic})
    }

    /// Stage the replacement projection only for a server-admitted
    /// layer covered by the exact complete reflow plan. Same original
    /// output resource; the caller adopts after verified KMS publication.
    pub fn stage_reflow_revision(&self,membership:&NativeOutputMembership,
        live:&ScaledDesktopLayout,next:&ScaledDesktopLayout,
        plan:&crate::layer_surface_layout::PreparedLayerReflow,slot:u64,
    )->Result<Self,&'static str>{
        if !self.still_current(membership,live) ||
            live.logical().revision().checked_add(1)!=Some(next.logical().revision()) {
            return Err("retained reflow lost original layer resource");
        }
        let geometry=plan.geometry_if_current(live,next).map_err(|_|"stale layer reflow binding plan")?;
        if !geometry.iter().any(|entry|entry.role.slot==slot && entry.role.connector==self.connector()) {
            return Err("retained reflow lacks original layer slot");
        }
        let projection=next.projections().iter().find(|p|p.native_head().id==self.connector())
            .copied().ok_or("reflow replaced bound connector")?;
        Ok(Self{output:self.output.clone(),projection,revision:next.logical().revision(),automatic:self.automatic})
    }

    /// Stage a new binding before the bridge retires the removed global.
    /// Only an automatically placed layer may move to another output;
    /// an explicitly selected removed wl_output must be closed/recreated.
    pub fn stage_withdrawal_revision(&self,membership:&NativeOutputMembership,
        live:&ScaledDesktopLayout,next:&ScaledDesktopLayout,
        plan:&crate::layer_surface_layout::PreparedLayerWithdrawal,slot:u64,
    )->Result<Self,&'static str>{
        if !self.still_current(membership,live) ||
            live.logical().revision().checked_add(1)!=Some(next.logical().revision()) {
            return Err("retained withdrawal lost original layer resource");
        }
        let geometry=plan.geometry_if_current(live,next).map_err(|_|"stale layer withdrawal binding plan")?;
        let target=geometry.iter().find(|entry|entry.role.slot==slot && entry.role.connector==self.connector())
            .ok_or("retained withdrawal lacks original layer slot")?.target_connector;
        if target!=self.connector() && !self.automatic {
            return Err("explicitly bound removed layer must be closed before reconfiguration");
        }
        let output=membership.outputs.get(&target).cloned().ok_or("withdrawal lost original surviving wl_output")?;
        let projection=next.projections().iter().find(|p|p.native_head().id==target)
            .copied().ok_or("withdrawal lost surviving projection")?;
        Ok(Self{output,projection,revision:next.logical().revision(),automatic:self.automatic})
    }

    /// Build the producer-side retained job from an actual, owned buffer.
    /// The caller passes only committed buffer state and the last
    /// acknowledged layer size (not a pending/rejected configure).
    /// A completely hidden role returns None; retiring its last frame is
    /// a distinct operation and must not emit a fake frame callback.
    pub fn prepare_shm(&self,membership:&NativeOutputMembership,live:&ScaledDesktopLayout,
        request:crate::layer_surface_layout::LayerRequest,geometry:CommittedLayerBuffer,
        pixels:crate::owned_shm::OwnedClientPixels)
        ->Result<Option<crate::continuous_kms_stream::DirectGpuUpdate>,&'static str>{
        self.prepare_shm_with_panel(membership,live,request,geometry,pixels,None)
    }

    pub fn prepare_shm_with_panel(&self,membership:&NativeOutputMembership,live:&ScaledDesktopLayout,
        request:crate::layer_surface_layout::LayerRequest,geometry:CommittedLayerBuffer,
        pixels:crate::owned_shm::OwnedClientPixels,panel:Option<crate::retained_gpu_layout::GpuRect>)
        ->Result<Option<crate::continuous_kms_stream::DirectGpuUpdate>,&'static str>{
        if !self.still_current(membership,live) {
            return Err("retained layer configure targets an expired output");
        }
        let (rect,visible)=match panel {
            Some(rect)=>self.place_above_panel(request,rect),
            None=>self.place(request),
        }.map_err(|_|"invalid retained layer placement")?;
        let acknowledged=(rect.width,rect.height);
        if geometry.acknowledged!=acknowledged || geometry.buffer_scale<1 ||
            geometry.transform!=smithay::reexports::wayland_server::protocol::wl_output::Transform::Normal ||
            geometry.cropped {
            return Err("layer buffer does not match acknowledged configure");
        }
        let (width,height)=(i32::try_from(pixels.width).map_err(|_|"layer buffer width overflow")?,
            i32::try_from(pixels.height).map_err(|_|"layer buffer height overflow")?);
        let scale=geometry.buffer_scale;
        if width<=0 || height<=0 || width%scale!=0 || height%scale!=0 {
            return Err("layer buffer has invalid integral scale");
        }
        // Full image, no arbitrary source crop. GTK may use a fractional
        // physical buffer and viewport destination, or an integer buffer scale.
        let extent=(width/scale,height/scale);
        let logical=geometry.viewport_destination.unwrap_or(extent);
        if logical!=acknowledged || logical.0>extent.0 || logical.1>extent.1 {
            return Err("layer buffer viewport does not match acknowledged size");
        }
        if visible.is_none(){return Ok(None);}
        Ok(Some(crate::continuous_kms_stream::DirectGpuUpdate::ShmLayer{
            pixels,rect,output:self.connector(),layer:request.layer,
        }))
    }
}

/// Projection-relevant state captured atomically with the source buffer.
#[derive(Clone,Copy)]
pub struct CommittedLayerBuffer {
    pub acknowledged:(i32,i32),
    pub buffer_scale:i32,
    pub transform:smithay::reexports::wayland_server::protocol::wl_output::Transform,
    pub cropped:bool,
    pub viewport_destination:Option<(i32,i32)>,
}

/// A new layer may only use an actual output resource owned by this
/// Wayland peer. A name, a numeric object ID or a released proxy is not
/// enough to assert that ownership.
pub fn live_layer_output_resource(surface:&WlSurface,requested:&WlOutput)->bool {
    surface.is_alive() && requested.is_alive() &&
        surface.client().zip(requested.client()).is_some_and(|(surface,output)|surface.id()==output.id())
}

/// Event-loop-owned connector and per-surface membership inventory.
/// Layout changes are supplied only after receipt of the actual rendered
/// scene; registration alone never publishes surface membership.
#[derive(Default)]
pub struct NativeOutputMembership {
    outputs:BTreeMap<u32,Output>,
    surfaces:Vec<(WlSurface,NativeSurfaceOutputs)>,
}

impl NativeOutputMembership {
    pub fn register(&mut self,connector:u32,output:Output)->Result<(),&'static str> {
        use std::collections::btree_map::Entry;
        if connector==0 {return Err("invalid protocol connector identity");}
        match self.outputs.entry(connector) {
            Entry::Vacant(slot)=>{slot.insert(output);Ok(())}
            Entry::Occupied(_)=>Err("protocol connector is already registered"),
        }
    }

    pub fn registered_output(&self,connector:u32)->Option<Output> {
        self.outputs.get(&connector).cloned()
    }

    pub fn bind_layer_output(&self,surface:&WlSurface,requested:Option<&WlOutput>,
        compositor_primary:Option<u32>,live:&ScaledDesktopLayout)->Result<LayerOutputBinding,&'static str>{
        if !surface.is_alive(){return Err("dead layer surface");}
        let (id,output)=if let Some(resource)=requested {
            if !live_layer_output_resource(surface,resource) {
                return Err("layer output resource belongs to a different or dead client");
            }
            let owner=Output::from_resource(resource).ok_or("unknown layer output resource")?;
            let mut candidates=self.outputs.iter().filter(|(_,output)|**output==owner && output.owns(resource));
            let (id,output)=candidates.next().ok_or("requested layer output is not registered")?;
            if candidates.next().is_some(){return Err("requested layer output identity is ambiguous");}
            (*id,output)
        } else {
            let id=compositor_primary.ok_or("no compositor-selected default layer output")?;
            (id,self.outputs.get(&id).ok_or("default layer output is not registered")?)
        };
        let projection=live.projections().iter().find(|p|p.native_head().id==id).copied()
            .ok_or("chosen layer output has no live projection")?;
        Ok(LayerOutputBinding{output:output.clone(),projection,revision:live.logical().revision(),automatic:requested.is_none()})
    }

    /// Keep the existing connector global, coordinates, transform and
    /// surface membership. Only the matching selected refresh is sent.
    pub fn publish_selected_refresh(
        &self,
        notice: &crate::native_output_dispatch::SelectedRefreshPublication,
        live: Option<crate::native_presentation_guard::PresentationToken>,
        routing_revision: u64,
    ) -> Result<crate::native_output_dispatch::SelectedRefreshPublished, &'static str> {
        use crate::native_selected_refresh_event::SelectedRefreshLeg;
        use crate::outputs::ExactModeKey;
        use smithay::output::Mode;
        use std::time::Instant;
        let now = Instant::now();
        if live != Some(notice.scope.preview.presentation) ||
            routing_revision != notice.scope.preview.routing_revision ||
            now < notice.confirmed || now.duration_since(notice.confirmed) >= crate::native_refresh_confirmation::MAX_PUBLICATION_DELAY ||
            self.outputs.len() != notice.spectators.len().saturating_add(1)
        {
            return Err("refresh publication does not match the live Wayland output inventory");
        }
        let to_mode = |key: ExactModeKey| -> Result<Mode, &'static str> {
            if key.width == 0 || key.height == 0 || key.refresh_millihz == 0 {
                return Err("invalid mode label for selected refresh");
            }
            Ok(Mode {
                size: (i32::from(key.width), i32::from(key.height)).into(),
                refresh: i32::try_from(key.refresh_millihz).map_err(|_| "invalid refresh label")?,
            })
        };
        let old = to_mode(notice.old)?;
        let next = to_mode(notice.next)?;
        let target = self.outputs.get(&notice.selected).ok_or("selected Wayland global vanished")?;
        // The apply may have expired before the bridge published it. A
        // proved restore may keep an already advertised original mode.
        let current = target.current_mode();
        let already_restored = notice.scope.leg == SelectedRefreshLeg::Restore && current == Some(next);
        if (!already_restored && current != Some(old)) || old.size != next.size || old.refresh == next.refresh {
            return Err("refresh would mutate geometry or does not match the selected global");
        }
        let mut seen = std::collections::BTreeSet::from([notice.selected]);
        for &(id, key) in &notice.spectators {
            let mode = to_mode(key)?;
            if !seen.insert(id) || self.outputs.get(&id).and_then(Output::current_mode) != Some(mode) {
                return Err("refresh publication spectator output changed");
            }
        }
        if !already_restored {
            target.change_current_state(Some(next), None, None, None);
        }
        if target.current_mode() != Some(next) { return Err("selected Wayland global did not accept refresh"); }
        Ok(crate::native_output_dispatch::SelectedRefreshPublished { scope: notice.scope, cookie: notice.cookie })
    }

    pub fn assignment(&self,surface:&WlSurface)->Option<&SurfaceOutputAssignment> {
        self.surfaces.iter().find(|(role,_)|role==surface).map(|(_,route)|&route.confirmed)
    }

    pub fn mapped_count(&self)->usize {
        self.surfaces.iter().filter(|(surface,route)|surface.is_alive() &&
            !route.confirmed.entered.is_empty()).count()
    }

    pub fn publish_confirmed(&mut self,surface:&WlSurface,next:SurfaceOutputAssignment)
        ->Result<(),&'static str> {
        if let Some((_,route))=self.surfaces.iter_mut().find(|(role,_)|role==surface) {
            return route.publish_confirmed(surface,&self.outputs,next);
        }
        let mut route=NativeSurfaceOutputs::default();
        route.publish_confirmed(surface,&self.outputs,next)?;
        self.surfaces.push((surface.clone(),route));
        Ok(())
    }

    pub fn retire_surface(&mut self,surface:&WlSurface)->Result<(),&'static str> {
        if let Some(index)=self.surfaces.iter().position(|(role,_)|role==surface) {
            // A destroyed resource cannot receive leave. A retired xdg role
            // can still own a live wl_surface and must hear the last leave.
            if surface.is_alive() {
                self.surfaces[index].1.publish_confirmed(
                    surface,&self.outputs,SurfaceOutputAssignment::default())?;
            }
            self.surfaces.remove(index);
        }
        Ok(())
    }

    /// Register the actual returning output and atomically validate the
    /// complete original mapped surface cohort before sending membership.
    /// The caller has already verified the physical two-head repaint.
    /// Do not advertise a new global or emit an enter based on a partial
    /// update. A new Output object never revives an expired wl_output.
    pub fn reconnect_confirmed<T>(
        &mut self,returning:u32,output:Output,
        updates:Vec<(&WlSurface,SurfaceOutputAssignment)>,
        advertise:impl FnOnce(&Output)->T,
    )->Result<T,&'static str> {
        if self.outputs.len()!=1 || returning==0 || self.outputs.contains_key(&returning) {
            return Err("returning protocol output is not a new known identity");
        }
        let survivor=*self.outputs.keys().next().ok_or("reconnect has no surviving output")?;
        self.outputs.insert(returning,output);
        let staged=(||->Result<Vec<(usize,SurfaceOutputAssignment)>,&'static str>{
            let mut staged=Vec::with_capacity(updates.len());
            for (surface,next) in updates {
                let index=self.surfaces.iter().position(|(role,_)|role==surface)
                    .ok_or("reconnect update references an untracked surface")?;
                let prior=&self.surfaces[index].1.confirmed;
                if staged.iter().any(|(known,_)|*known==index) ||
                    prior.entered.as_slice()!=[survivor] || !next.entered.contains(&survivor) {
                    return Err("reconnect omitted or changed the original surviving role");
                }
                self.surfaces[index].1.validate_assignment(surface,&self.outputs,&next)?;
                staged.push((index,next));
            }
            if self.surfaces.iter().enumerate().any(|(index,(surface,route))|
                surface.is_alive() && !route.confirmed.entered.is_empty() &&
                    !staged.iter().any(|(known,_)|*known==index)) {
                return Err("reconnect omitted a live original member surface");
            }
            Ok(staged)
        })();
        let staged=match staged {
            Ok(staged)=>staged,
            Err(error)=>{
                self.outputs.remove(&returning);
                return Err(error);
            }
        };
        let global=advertise(self.outputs.get(&returning).expect("returning registration validated"));
        for (index,next) in staged {
            let (surface,route)=&mut self.surfaces[index];
            route.emit_assignment(surface,&self.outputs,next);
        }
        self.surfaces.retain(|(surface,_)|surface.is_alive());
        Ok(global)
    }

    /// Reject incomplete or duplicate affected-surface updates before any
    /// leave/enter is sent. The old Output is returned so the caller can
    /// keep it alive while removing its advertised global and flushing.
    pub fn withdraw_confirmed(&mut self,retiring:u32,updates:Vec<(&WlSurface,SurfaceOutputAssignment)>)
        ->Result<Output,&'static str> {
        if !self.outputs.contains_key(&retiring) {return Err("withdrawn protocol output is not registered");}
        let mut staged=Vec::with_capacity(updates.len());
        for (surface,next) in updates {
            let index=self.surfaces.iter().position(|(role,_)|role==surface)
                .ok_or("withdrawal update references an untracked surface")?;
            if staged.iter().any(|(known,_)|*known==index) || next.entered.contains(&retiring) {
                return Err("duplicate surface or retiring output in confirmed withdrawal");
            }
            self.surfaces[index].1.validate_assignment(surface,&self.outputs,&next)?;
            staged.push((index,next));
        }
        for (index,(surface,route)) in self.surfaces.iter().enumerate() {
            if surface.is_alive() && route.confirmed.entered.contains(&retiring) &&
                !staged.iter().any(|(known,_)|*known==index) {
                return Err("confirmed withdrawal omitted a live member surface");
            }
        }
        for (index,next) in staged {
            let (surface,route)=&mut self.surfaces[index];
            route.emit_assignment(surface,&self.outputs,next);
        }
        self.surfaces.retain(|(surface,_)|surface.is_alive());
        Ok(self.outputs.remove(&retiring).expect("retiring protocol connector was checked"))
    }
}

pub use probe::QemuHotplugWire;

mod probe {
    use super::*;
    use crate::native_gbm_scanout::QemuPresentedOutputScene;
    use crate::output_scale::ScaledOutput;
    use crate::outputs::{ActiveOutputModes,ExactModeKey};
    #[cfg(test)]
    use crate::output_scale::{OutputScale120,ScaledDesktopLayout};
    use crate::continuous_kms_stream::{DirectGpuFrame,DirectGpuUpdate};
    use crate::continuous_redraw::ContinuousRedraw;
    use crate::owned_shm::{OwnedClientPixels,RetainedShmPixels,copy_retained_gpu_client_shm};
    use smithay::output::{Mode,PhysicalProperties,Scale,Subpixel};
    use smithay::reexports::wayland_server::{
        backend::ClientData,protocol::{wl_buffer,wl_callback::WlCallback},Client,Display,
    };
    use smithay::wayland::{
        buffer::BufferHandler,
        compositor::{BufferAssignment,CompositorClientState,CompositorHandler,CompositorState,SurfaceAttributes},
        fractional_scale::{FractionalScaleHandler,FractionalScaleManagerState},
        output::{OutputHandler,OutputManagerState},
        shm::{with_buffer_contents,ShmHandler,ShmState},
        viewporter::{ViewportCachedState,ViewporterState},
    };
    use std::{io::Write,os::{fd::AsFd,unix::net::UnixStream},
        sync::{mpsc,Arc},thread,time::{Duration,Instant}};
    use wayland_client::{Connection,Dispatch,QueueHandle,delegate_noop,
        protocol::{wl_buffer as client_buffer,wl_callback as client_callback,wl_compositor,wl_output,wl_registry,
            wl_shm,wl_shm_pool,wl_surface}, EventQueue,Proxy};
    use wayland_protocols::wp::{
        fractional_scale::v1::client::{wp_fractional_scale_manager_v1 as manager,wp_fractional_scale_v1 as scale},
        viewporter::client::{wp_viewport,wp_viewporter},
    };

    #[derive(Default)]
    struct ClientState(CompositorClientState);
    impl ClientData for ClientState {}

    type ViewportCommit=((i32,i32),Option<(i32,i32)>,i32,bool);

    struct Server {
        compositor:CompositorState,
        _manager:FractionalScaleManagerState,
        _viewporter:ViewporterState,
        shm:ShmState,
        surface:Option<WlSurface>,
        commits:Vec<ViewportCommit>,
        capture:bool,
        captured:Option<(wl_buffer::WlBuffer,Option<RetainedShmPixels>,Option<WlCallback>)>,
        failed:bool,
    }
    impl CompositorHandler for Server {
        fn compositor_state(&mut self)->&mut CompositorState {&mut self.compositor}
        fn client_compositor_state<'a>(&self,client:&'a Client)->&'a CompositorClientState {
            &client.get_data::<ClientState>().expect("private client").0
        }
        fn new_surface(&mut self,surface:&WlSurface) {self.surface=Some(surface.clone());}
        fn commit(&mut self,surface:&WlSurface) {
            let (buffer,buffer_scale,viewport,mut frames)=with_states(surface,|states| {
                let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                let attrs=attrs.current();
                (attrs.buffer.take(),attrs.buffer_scale,viewport,std::mem::take(&mut attrs.frame_callbacks))
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=buffer {
                let px=with_buffer_contents(&buffer,|_,_,meta|(meta.width,meta.height))
                    .expect("real SHM buffer");
                self.commits.push((px,viewport.dst.map(|dst|(dst.w,dst.h)),
                    buffer_scale,viewport.src.is_none()));
                if self.capture {
                    if self.captured.is_some() || self.commits.len()>3 ||
                        frames.len()!=usize::from(self.commits.len()>1) ||
                        self.commits.last()!=Some(&((320,200),Some((160,100)),1,true)) {
                        self.failed=true;
                        return;
                    }
                    match with_buffer_contents(&buffer,copy_retained_gpu_client_shm) {
                        Ok(Ok(pixels))=>self.captured=Some((buffer,Some(pixels),frames.pop())),
                        _=>self.failed=true,
                    }
                } else {
                    buffer.release();
                }
            }
        }
    }
    impl BufferHandler for Server {
        fn buffer_destroyed(&mut self,_:&wl_buffer::WlBuffer) {}
    }
    impl ShmHandler for Server {
        fn shm_state(&self)->&ShmState {&self.shm}
    }
    impl FractionalScaleHandler for Server {}
    impl OutputHandler for Server {}
    smithay::delegate_compositor!(Server);
    smithay::delegate_output!(Server);
    smithay::delegate_fractional_scale!(Server);
    smithay::delegate_viewporter!(Server);
    smithay::delegate_shm!(Server);

    #[derive(Default)]
    struct WireClient {
        compositor:Option<wl_compositor::WlCompositor>,
        manager:Option<manager::WpFractionalScaleManagerV1>,
        viewporter:Option<wp_viewporter::WpViewporter>,
        shm:Option<wl_shm::WlShm>,
        outputs:Vec<(wl_output::WlOutput,Option<u32>,u32)>,
        current_modes:Vec<(wl_output::WlOutput,(i32,i32,i32))>,
        events:Vec<WireEvent>,
        releases:usize,
        frame_done:Vec<u32>,
    }
    impl WireClient {
        fn confirms_mode(&self,proxy:&wl_output::WlOutput,key:ExactModeKey)->bool {
            let Ok(refresh)=i32::try_from(key.refresh_millihz) else {return false;};
            self.current_modes.iter().find(|(output,_)|output==proxy)
                .is_some_and(|(_,mode)|*mode==(i32::from(key.width),i32::from(key.height),refresh))
        }
    }

    fn wired_mode(geometry:ScaledOutput,modes:&ActiveOutputModes)->Result<ExactModeKey,&'static str> {
        let key=modes.get(geometry.id).ok_or("Wayland head was not acquired by KMS")?;
        if (u32::from(key.width),u32::from(key.height))!=(geometry.physical_width,geometry.physical_height) ||
            !(1..=i32::MAX as u32).contains(&key.refresh_millihz) {
            return Err("Wayland head does not match exact CRTC mode");
        }
        Ok(key)
    }

    #[derive(Debug,PartialEq,Eq)]
    enum WireEvent{Enter(u32),Leave(u32),Preferred(u32),Removed(u32)}
    impl Dispatch<wl_registry::WlRegistry,()> for WireClient {
        fn event(s:&mut Self,r:&wl_registry::WlRegistry,e:wl_registry::Event,_:&(),_:&Connection,q:&QueueHandle<Self>) {
            if let wl_registry::Event::Global{name,interface,version}=e {
                match interface.as_str() {
                    "wl_compositor"=>s.compositor=Some(r.bind(name,version.min(4),q,())),
                    "wp_fractional_scale_manager_v1"=>s.manager=Some(r.bind(name,1,q,())),
                    "wp_viewporter"=>s.viewporter=Some(r.bind(name,1,q,())),
                    "wl_shm"=>s.shm=Some(r.bind(name,1,q,())),
                    "wl_output"=>s.outputs.push((r.bind(name,version.min(4),q,()),None,name)),
                    _=>{},
                }
            } else if let wl_registry::Event::GlobalRemove{name}=e {
                if let Some((_,Some(id),_))=s.outputs.iter().find(|(_,_,global)|*global==name) {
                    s.events.push(WireEvent::Removed(*id));
                }
            }
        }
    }
    delegate_noop!(WireClient: ignore wl_compositor::WlCompositor);
    impl Dispatch<wl_output::WlOutput,()> for WireClient {
        fn event(s:&mut Self,o:&wl_output::WlOutput,e:wl_output::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            match e {
                wl_output::Event::Name{name}=>{
                    let id=name.strip_prefix("MELANIA-SCALE-").unwrap().parse().unwrap();
                    s.outputs.iter_mut().find(|(output,_,_)|output==o).unwrap().1=Some(id);
                }
                wl_output::Event::Mode{flags:wayland_client::WEnum::Value(flags),width,height,refresh}
                    if flags.contains(wl_output::Mode::Current)=>{
                    if let Some((_,reported))=s.current_modes.iter_mut().find(|(output,_)|output==o) {
                        *reported=(width,height,refresh);
                    } else {s.current_modes.push((o.clone(),(width,height,refresh)));}
                }
                _=>{}
            }
        }
    }
    delegate_noop!(WireClient: ignore wl_shm::WlShm);
    delegate_noop!(WireClient: ignore wl_shm_pool::WlShmPool);
    delegate_noop!(WireClient: ignore manager::WpFractionalScaleManagerV1);
    delegate_noop!(WireClient: ignore wp_viewporter::WpViewporter);
    delegate_noop!(WireClient: ignore wp_viewport::WpViewport);
    impl Dispatch<client_buffer::WlBuffer,()> for WireClient {
        fn event(s:&mut Self,_:&client_buffer::WlBuffer,e:client_buffer::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if matches!(e,client_buffer::Event::Release) {s.releases+=1;}
        }
    }
    impl Dispatch<client_callback::WlCallback,()> for WireClient {
        fn event(s:&mut Self,_:&client_callback::WlCallback,e:client_callback::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if let client_callback::Event::Done{callback_data}=e {s.frame_done.push(callback_data);}
        }
    }
    impl Dispatch<wl_surface::WlSurface,()> for WireClient {
        fn event(s:&mut Self,_:&wl_surface::WlSurface,e:wl_surface::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            let id=|output:&wl_output::WlOutput|
                s.outputs.iter().find(|(o,_,_)|o==output).and_then(|(_,id,_)|*id)
                    .expect("known output name");
            let event=match e {
                wl_surface::Event::Enter{output}=>WireEvent::Enter(id(&output)),
                wl_surface::Event::Leave{output}=>WireEvent::Leave(id(&output)),
                _=>return,
            };
            s.events.push(event);
        }
    }
    impl Dispatch<scale::WpFractionalScaleV1,()> for WireClient {
        fn event(s:&mut Self,_:&scale::WpFractionalScaleV1,e:scale::Event,_:&(),_:&Connection,_:&QueueHandle<Self>) {
            if let scale::Event::PreferredScale{scale}=e {s.events.push(WireEvent::Preferred(scale));}
        }
    }

    enum ProbeCommand {
        FetchPixels,
        Add(ScaledOutput,ExactModeKey),
        Route{next:SurfaceOutputAssignment,withdrawn:Option<u32>},
        Release(Option<u32>),
    }

    /// The CI client and the Smithay server use a private socket pair. The
    /// scene outlives DRM leases, and so do the original Wayland objects.
    /// No public display socket, new seat or input device is created.
    pub struct QemuHotplugWire {
        _connection:Connection,
        queue:EventQueue<WireClient>,
        client:WireClient,
        commands:mpsc::Sender<ProbeCommand>,
        responses:mpsc::Receiver<Result<Option<RetainedShmPixels>,String>>,
        _surface:wl_surface::WlSurface,
        _viewport:wp_viewport::WpViewport,
        _scale:scale::WpFractionalScaleV1,
        _buffer:client_buffer::WlBuffer,
        _pool:wl_shm_pool::WlShmPool,
        left:u32,
        right:u32,
        scale120:u32,
        released:bool,
        withdrawn:bool,
        reconnected:bool,
        redraw:Option<(client_buffer::WlBuffer,wl_shm_pool::WlShmPool,client_callback::WlCallback)>,
        redraws:u8,
        redraw_clock:ContinuousRedraw,
    }

    impl QemuHotplugWire {
        pub fn start(outputs:&[ScaledOutput],modes:&ActiveOutputModes)
            ->Result<(Self,OwnedClientPixels),Box<dyn std::error::Error>> {
            let [left,right]=outputs else {return Err("live Wayland proof requires two heads".into());};
            let (left,right)=if left.logical_x<right.logical_x {(*left,*right)} else {(*right,*left)};
            if (left.scale.numerator(),right.scale.numerator())!=(120,180) {
                return Err("live Wayland proof requires 100% and 150%".into());
            }
            let left_mode=wired_mode(left,modes)?;
            let right_mode=wired_mode(right,modes)?;
            let (socket,client_socket)=UnixStream::pair()?;
            let (commands,rx)=mpsc::channel();
            let (tx,responses)=mpsc::channel();
            thread::spawn(move || {
                let run=||->Result<(),Box<dyn std::error::Error>> {
                    let mut display=Display::<Server>::new()?;
                    let mut handle=display.handle();
                    let _output_manager=OutputManagerState::new_with_xdg_output::<Server>(&handle);
                    let mut state=Server {
                        compositor:CompositorState::new::<Server>(&handle),
                        _manager:FractionalScaleManagerState::new::<Server>(&handle),
                        _viewporter:ViewporterState::new::<Server>(&handle),
                        shm:ShmState::new::<Server>(&handle,Vec::new()),surface:None,
                        commits:Vec::new(),capture:true,captured:None,failed:false,
                    };
                    let mut routing=NativeOutputMembership::default();
                    let mut globals=BTreeMap::new();
                    let make=|geometry:ScaledOutput,key:ExactModeKey|{
                        let name=format!("MELANIA-SCALE-{}",geometry.id);
                        let output=Output::new(name,PhysicalProperties{
                            size:(0,0).into(),subpixel:Subpixel::Unknown,
                            make:"Melania".into(),model:"Private hotplug probe".into(),
                        });
                        let mode=Mode{size:(i32::from(key.width),i32::from(key.height)).into(),refresh:key.refresh_millihz as i32};
                        output.change_current_state(Some(mode),None,
                            Some(Scale::Fractional(f64::from(geometry.scale.numerator())/120.0)),
                            Some((geometry.logical_x,geometry.logical_y).into()));
                        output.set_preferred(mode);
                        output
                    };
                    for (head,key) in [(left,left_mode),(right,right_mode)] {
                        let output=make(head,key);
                        globals.insert(head.id,output.create_global::<Server>(&handle));
                        routing.register(head.id,output)?;
                    }
                    handle.insert_client(socket,Arc::new(ClientState::default()))?;
                    let deadline=Instant::now()+Duration::from_secs(22);
                    while Instant::now()<deadline {
                        display.dispatch_clients(&mut state)?;
                        match rx.try_recv() {
                            Ok(command)=>{
                                let reply=(||->Result<Option<RetainedShmPixels>,String>{
                                    if state.failed {return Err("invalid wire fixture commit".into());}
                                    match command {
                                        ProbeCommand::FetchPixels=>state.captured.as_mut()
                                            .and_then(|(_,pixels,_)|pixels.take()).map(Some)
                                            .ok_or("Wayland client did not commit pixels".into()),
                                        ProbeCommand::Add(head,key)=>{
                                            let output=make(head,key);
                                            routing.register(head.id,output.clone())?;
                                            globals.insert(head.id,output.create_global::<Server>(&handle));
                                            Ok(None)
                                        },
                                        ProbeCommand::Route{next,withdrawn}=>{
                                            let surface=state.surface.as_ref().ok_or("missing live wire surface")?;
                                            if let Some(retiring)=withdrawn {
                                                if !globals.contains_key(&retiring) {
                                                    return Err("missing retiring global".into());
                                                }
                                                let _old_output=routing.withdraw_confirmed(retiring,vec![(surface,next)])?;
                                                handle.remove_global::<Server>(globals.remove(&retiring).unwrap());
                                                display.flush_clients().map_err(|error|error.to_string())?;
                                            } else {
                                                routing.publish_confirmed(surface,next)?;
                                            }
                                            Ok(None)
                                        },
                                        ProbeCommand::Release(stamp)=>{
                                            let (buffer,pixels,callback)=state.captured.take().ok_or("missing client buffer")?;
                                            if pixels.is_some() || callback.is_some()!=stamp.is_some() {
                                                return Err("wrong completion type for this client commit".into());
                                            }
                                            buffer.release();
                                            if let Some((callback,stamp))=callback.zip(stamp) {
                                                callback.done(stamp);
                                            }
                                            Ok(None)
                                        },
                                    }
                                })();
                                display.flush_clients()?;
                                tx.send(reply)?;
                            },
                            Err(mpsc::TryRecvError::Disconnected)=>return Ok(()),
                            Err(mpsc::TryRecvError::Empty)=>{},
                        }
                        display.flush_clients()?;
                        thread::sleep(Duration::from_millis(2));
                    }
                    Err("private Wayland hotplug server timed out".into())
                };
                if let Err(error)=run(){eprintln!("MELANIA_NATIVE_HOTPLUG_WIRE_SERVER_ERROR={error}");}
            });
            let connection=Connection::from_socket(client_socket)?;
            let mut queue=connection.new_event_queue();
            let q=queue.handle();
            let _registry=connection.display().get_registry(&q,());
            let mut client=WireClient::default();
            queue.roundtrip(&mut client)?;
            queue.roundtrip(&mut client)?;
            if client.outputs.iter().filter_map(|row|row.1).collect::<std::collections::BTreeSet<_>>()!=
                [left.id,right.id].into_iter().collect() {
                return Err("wire output inventory differs from the KMS layout".into());
            }
            for (head,key) in [(left,left_mode),(right,right_mode)] {
                let (proxy,_,_)=client.outputs.iter().find(|(_,id,_)|*id==Some(head.id))
                    .ok_or("missing bound Wayland output mode")?;
                if !client.confirms_mode(proxy,key) {return Err("Wayland current mode differs from the kernel CRTC timing".into());}
                println!("MELANIA_NATIVE_HOTPLUG_WIRE_CURRENT_MODE connector={} size={}x{} refresh_millihz={}",
                    head.id,key.width,key.height,key.refresh_millihz);
            }
            let surface=client.compositor.as_ref().ok_or("missing wire compositor")?.create_surface(&q,());
            let scale=client.manager.as_ref().ok_or("missing wire fractional manager")?
                .get_fractional_scale(&surface,&q,());
            let viewport=client.viewporter.as_ref().ok_or("missing wire viewporter")?.get_viewport(&surface,&q,());
            let (pool,buffer)=Self::pattern_buffer(&client,&q,0)?;
            viewport.set_destination(160,100);
            surface.set_buffer_scale(1);
            surface.attach(Some(&buffer),0,0);
            surface.damage_buffer(0,0,320,200);
            surface.commit();
            queue.roundtrip(&mut client)?;
            let this=Self{_connection:connection,queue,client,commands,responses,
                _surface:surface,_viewport:viewport,_scale:scale,_buffer:buffer,_pool:pool,
                left:left.id,right:right.id,scale120:0,released:false,withdrawn:false,reconnected:false,
                redraw:None,redraws:0,redraw_clock:ContinuousRedraw::default()};
            let pixels=this.request(ProbeCommand::FetchPixels)?.ok_or("missing client-owned source")?;
            if !this.client.events.is_empty() || this.client.releases!=0 {
                return Err("Wayland fixture acquired membership or release before KMS".into());
            }
            println!("MELANIA_NATIVE_HOTPLUG_WIRE_CLIENT_SHM width=320 height=200 surface={}",this._surface.id().protocol_id());
            Ok((this,pixels.into_owned_pixels()))
        }

        fn pattern_buffer(client:&WireClient,q:&QueueHandle<WireClient>,pattern:u8)
            ->Result<(wl_shm_pool::WlShmPool,client_buffer::WlBuffer),Box<dyn std::error::Error>> {
            let mut file=std::fs::File::from(
                smithay::reexports::rustix::fs::memfd_create(c"melania-hotplug-wayland",
                    smithay::reexports::rustix::fs::MemfdFlags::CLOEXEC)?);
            let mut row=Vec::with_capacity(320*4);
            let (a,b)=match pattern {
                0=>([0x20,0x80,0xe0,0xff],[0xe0,0x90,0x20,0xff]),
                1=>([0xe0,0x90,0x20,0xff],[0x20,0x80,0xe0,0xff]),
                2=>([0xa0,0x24,0xb0,0xff],[0x44,0xcc,0xc0,0xff]),
                _=>return Err("unexpected client pattern".into()),
            };
            for x in 0..320 {row.extend_from_slice(if (x/20)%2==0 {&a}else{&b});}
            for _ in 0..200 {file.write_all(&row)?;}
            let pool=client.shm.as_ref().ok_or("missing wire wl_shm")?.create_pool(file.as_fd(),320*200*4,q,());
            let buffer=pool.create_buffer(0,320,200,320*4,wl_shm::Format::Xrgb8888,q,());
            Ok((pool,buffer))
        }

        fn commit_redraw(&mut self,generation:u64)->Result<DirectGpuFrame,String> {
            let q=self.queue.handle();
            let (pool,buffer)=Self::pattern_buffer(&self.client,&q,self.redraws+1).map_err(|e|e.to_string())?;
            if buffer.id()==self._buffer.id() || self.redraw.is_some() {
                return Err("redraw needs a new Wayland buffer".into());
            }
            let callback=self._surface.frame(&q,());
            self._surface.attach(Some(&buffer),0,0);
            self._surface.damage_buffer(0,0,320,200);
            self._surface.commit();
            self.queue.roundtrip(&mut self.client).map_err(|e|e.to_string())?;
            if self.client.releases!=usize::from(self.redraws)+1 ||
                self.client.frame_done.len()!=usize::from(self.redraws) {
                return Err("new client commit was acknowledged before KMS".into());
            }
            self.redraw=Some((buffer,pool,callback));
            let surface=self._surface.id().protocol_id();
            if self.redraws==0 {
                println!("MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_COMMIT surface={surface}");
            } else {
                println!("MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_COMMIT surface={surface} generation={generation}");
            }
            let pixels=self.request(ProbeCommand::FetchPixels)?.ok_or("missing redrawn client pixels")?;
            if self.redraws==0 {self.redraw_clock.set_seat_active(true);}
            if !self.redraw_clock.scene_changed(generation) {
                return Err("client redraw ticket already scheduled".into());
            }
            let frame=self.redraw_clock.next_frame().ok_or("missing scheduled redraw ticket")?;
            Ok((frame,1,DirectGpuUpdate::Shm(pixels)))
        }

        fn request(&self,command:ProbeCommand)->Result<Option<RetainedShmPixels>,String> {
            self.commands.send(command).map_err(|e|e.to_string())?;
            self.responses.recv_timeout(Duration::from_millis(900)).map_err(|e|e.to_string())?
        }

        pub fn presented(&mut self,frame:QemuPresentedOutputScene<'_>)->Result<Option<DirectGpuFrame>,String> {
            use WireEvent::{Enter,Leave,Preferred,Removed};
            if let Some(ticket)=frame.client_redraw {
                let expected_generation=2+2*u64::from(self.redraws);
                if !self.reconnected || self.redraw.is_none() || self.redraws>=2 ||
                    self.client.releases!=usize::from(self.redraws)+1 ||
                    self.client.frame_done.len()!=usize::from(self.redraws) ||
                    frame.generation!=expected_generation {
                    return Err("unexpected receipt for client redraw".into());
                }
                if ticket.generation!=frame.generation || !self.redraw_clock.presented(ticket) {
                    return Err("stale KMS ticket for the live Wayland callback".into());
                }
                let stamp=u32::try_from(frame.generation).map_err(|e|e.to_string())?.saturating_mul(16);
                self.request(ProbeCommand::Release(Some(stamp)))?;
                self.queue.roundtrip(&mut self.client).map_err(|e|e.to_string())?;
                self.redraws+=1;
                self.redraw.take();
                let expected_stamps=&[32,64][..usize::from(self.redraws)];
                if self.client.releases!=usize::from(self.redraws)+1 || self.client.frame_done.as_slice()!=expected_stamps {
                    return Err("missing or duplicate Wayland redraw completion".into());
                }
                let surface=self._surface.id().protocol_id();
                let generation=frame.generation;
                if self.redraws==1 {
                    println!("MELANIA_NATIVE_HOTPLUG_WIRE_REDRAW_DONE surface={surface} generation={generation}");
                } else {
                    println!("MELANIA_NATIVE_HOTPLUG_WIRE_SPAN_DONE surface={surface} generation={generation}");
                }
                return Ok(None);
            }
            if frame.withdrawn.is_some() {return Ok(None);} // simulated logical blank, not kernel unplug
            let expected;
            let retiring;
            let mut announce=None;
            let next=frame.assignment(1,Some(if self.scale120==180 {self.right}else{self.left}))
                .ok_or("missing actual Wayland role")?;
            let (head,scale)=next.preferred.ok_or("no visible output for the client")?;
            if frame.layout.outputs().len()==1 {
                let survivor=*frame.layout.outputs().first().ok_or("missing surviving output")?;
                let key=wired_mode(survivor,frame.modes)?;
                let (proxy,_,_)=self.client.outputs.iter().find(|(_,id,_)|*id==Some(survivor.id))
                    .ok_or("missing original survivor output proxy")?;
                if !self.client.confirms_mode(proxy,key) {return Err("surviving Wayland output changed mode".into());}
                if self.withdrawn || !self.released || self.scale120!=180 || head!=self.left {
                    return Err("invalid survivor transition for live Wayland role".into());
                }
                retiring=Some(self.right);
                expected=vec![Leave(self.right),Enter(self.left),Preferred(120),Removed(self.right)];
                announce=Some("WITHDRAWN");
            } else if self.withdrawn {
                if self.reconnected {
                    // The preceding verified move now spans 100% and 150%
                    // while retaining a preferred scale of 150%.
                    if frame.generation==3 {
                        if self.redraws!=1 || head!=self.right || next.entered.len()!=2 ||
                            !next.entered.contains(&self.left) || !next.entered.contains(&self.right) {
                            return Err("spanning surface lost a confirmed monitor".into());
                        }
                        self.request(ProbeCommand::Route{next,withdrawn:None})?;
                        self.queue.roundtrip(&mut self.client).map_err(|error|error.to_string())?;
                        if std::mem::take(&mut self.client.events)!=[Enter(self.left)] {
                            return Err("surface did not enter the left output before drawing across both".into());
                        }
                        return self.commit_redraw(4).map(Some);
                    }
                    if frame.generation==5 {
                        if self.redraws!=2 || head!=self.right || next.entered!=[self.right] {
                            return Err("surface did not return wholly to the right output".into());
                        }
                        self.request(ProbeCommand::Route{next,withdrawn:None})?;
                        self.queue.roundtrip(&mut self.client).map_err(|error|error.to_string())?;
                        if std::mem::take(&mut self.client.events)!=[Leave(self.left)] {
                            return Err("surface did not leave the left output after moving back".into());
                        }
                    }
                    return Ok(None);
                }
                if head!=self.right || next.entered!=[self.right] {
                    return Err("first recovered frame did not restore the Wayland role to the returning head".into());
                }
                let returning=*frame.layout.outputs().iter().find(|o|o.id==self.right)
                    .ok_or("missing returning KMS connector")?;
                let prior=self.client.outputs.iter().find(|row|row.1==Some(self.right))
                    .map(|row|row.0.id()).ok_or("missing old right output proxy")?;
                let key=wired_mode(returning,frame.modes)?;
                self.request(ProbeCommand::Add(returning,key))?;
                self.queue.roundtrip(&mut self.client).map_err(|e|e.to_string())?;
                self.queue.roundtrip(&mut self.client).map_err(|e|e.to_string())?;
                let bound=self.client.outputs.iter().filter(|row|row.1==Some(self.right))
                    .map(|row|row.0.id()).collect::<Vec<_>>();
                if bound.len()!=2 || bound[0]!=prior || bound[1]==prior {
                    return Err("client did not bind a new output proxy".into());
                }
                let (proxy,_,_)=self.client.outputs.iter().find(|(output,_,_)|output.id()==bound[1])
                    .ok_or("returning output proxy lost before mode check")?;
                if !self.client.confirms_mode(proxy,key) {
                    return Err("reconnected Wayland output published a mode not seen by KMS".into());
                }
                println!("MELANIA_NATIVE_HOTPLUG_WIRE_RETURN_MODE connector={} size={}x{} refresh_millihz={}",
                    returning.id,key.width,key.height,key.refresh_millihz);
                retiring=None;
                expected=vec![Leave(self.left),Enter(self.right),Preferred(180)];
                announce=Some("RECONNECTED");
            } else if frame.generation==1 {
                if next.entered.len()!=2 || head!=self.left {return Err("invalid initial spanning assignment".into());}
                retiring=None;
                expected=next.entered.iter().copied().map(Enter).chain([Preferred(120)]).collect();
            } else if self.scale120==120 && head==self.right {
                retiring=None;
                expected=vec![Leave(self.left),Preferred(180)];
            } else {return Ok(None);};
            self.request(ProbeCommand::Route{next,withdrawn:retiring})?;
            if !self.released {
                self.request(ProbeCommand::Release(None))?;
                self.released=true;
            }
            self.queue.roundtrip(&mut self.client).map_err(|e|e.to_string())?;
            let got=std::mem::take(&mut self.client.events);
            if got!=expected || self.client.releases!=1 {
                return Err(format!("Wayland hotplug events {got:?}, expected {expected:?}; releases={}",self.client.releases));
            }
            self.scale120=scale.numerator();
            if let Some(phase)=announce {
                self.withdrawn=true;
                self.reconnected=phase=="RECONNECTED";
                println!("MELANIA_NATIVE_HOTPLUG_WIRE_{phase} surface={} scale120={}",
                    self._surface.id().protocol_id(),self.scale120);
                if self.reconnected {
                    let generation=frame.generation.checked_add(1).ok_or("client redraw generation exhausted")?;
                    return self.commit_redraw(generation).map(Some);
                }
            }
            Ok(None)
        }

        pub fn restored(&self)->bool {self.withdrawn && self.reconnected && self.scale120==180 && self.redraws==2}
    }

    #[cfg(test)]
    enum Command{Move(i32),Withdraw,Reconnect,ReportCommits,Stop}

    // Wire test, not a graphics test. The enclosing native KMS fixture
    // separately proves that these two scales can be drawn and presented.
    #[derive(Default)]
    struct LateBindClient {
        globals:Vec<u32>,
        removed:Vec<u32>,
        modes:Vec<(u32,i32,i32)>,
    }
    impl Dispatch<wl_registry::WlRegistry,()> for LateBindClient {
        fn event(s:&mut Self,_:&wl_registry::WlRegistry,e:wl_registry::Event,
            _:&(),_:&Connection,_:&QueueHandle<Self>) {
            match e {
                wl_registry::Event::Global{name,interface,..} if interface=="wl_output"=>s.globals.push(name),
                wl_registry::Event::GlobalRemove{name}=>s.removed.push(name),
                _=>{},
            }
        }
    }
    impl Dispatch<wl_output::WlOutput,()> for LateBindClient {
        fn event(s:&mut Self,proxy:&wl_output::WlOutput,event:wl_output::Event,
            _:&(),_:&Connection,_:&QueueHandle<Self>) {
            if let wl_output::Event::Mode{width,height,..}=event {
                s.modes.push((proxy.id().protocol_id(),width,height));
            }
        }
    }
    #[test]
    fn retired_output_global_grace_accepts_real_late_bind_without_new_advertisement() {
        let (a_socket,a_client)=UnixStream::pair().unwrap();
        let (b_socket,b_client)=UnixStream::pair().unwrap();
        let (commands,rx)=mpsc::channel::<u8>();
        let (response,replies)=mpsc::channel::<u8>();
        let worker=thread::spawn(move || {
            let mut display=Display::<Server>::new().unwrap();
            let mut handle=display.handle();
            let _output_manager=OutputManagerState::new_with_xdg_output::<Server>(&handle);
            let mut state=Server {
                compositor:CompositorState::new::<Server>(&handle),
                _manager:FractionalScaleManagerState::new::<Server>(&handle),
                _viewporter:ViewporterState::new::<Server>(&handle),
                shm:ShmState::new::<Server>(&handle,Vec::new()),
                surface:None,commits:Vec::new(),capture:false,captured:None,failed:false,
            };
            let make=|name:&str,width:i32,height:i32|{
                let output=Output::new(name.into(),PhysicalProperties{
                    size:(0,0).into(),subpixel:Subpixel::Unknown,
                    make:"Melania".into(),model:"retirement test".into(),
                });
                let mode=Mode{size:(width,height).into(),refresh:60_000};
                output.change_current_state(Some(mode),None,Some(Scale::Integer(1)),Some((0,0).into()));
                output.set_preferred(mode);
                output
            };
            let old=make("original",800,600);
            let global=old.create_global::<Server>(&handle);
            handle.insert_client(a_socket,Arc::new(ClientState::default())).unwrap();
            handle.insert_client(b_socket,Arc::new(ClientState::default())).unwrap();
            let mut retiring=DeferredOutputGlobalRetirement::default();
            let mut disabled_at=None;
            let mut fresh=None;
            let deadline=Instant::now()+Duration::from_secs(10);
            while Instant::now()<deadline {
                display.dispatch_clients(&mut state).unwrap();
                match rx.try_recv(){
                    Ok(1)=>{
                        let now=Instant::now();
                        retiring.schedule(global.clone(),now).unwrap();
                        handle.disable_global::<Server>(global.clone());
                        disabled_at=Some(now);
                    },
                    Ok(2)=>{
                        let returned=make("returned",1024,768);
                        let _new=returned.create_global::<Server>(&handle);
                        fresh=Some(returned);
                    },
                    Ok(3)=>{
                        let now=disabled_at.expect("disabled original");
                        assert!(retiring.due(now+Duration::from_secs(4)).is_empty());
                        let removals=retiring.due(now+Duration::from_secs(5));
                        assert_eq!(removals.len(),1);
                        for id in removals {handle.remove_global::<Server>(id);}
                    },
                    Ok(4)=>{assert!(fresh.is_some());return;},
                    Ok(_)=>panic!("unexpected retirement test command"),
                    Err(mpsc::TryRecvError::Empty)=>{
                        display.flush_clients().unwrap();
                        thread::sleep(Duration::from_millis(1));
                        continue;
                    },
                    Err(mpsc::TryRecvError::Disconnected)=>return,
                }
                display.flush_clients().unwrap();
                response.send(1).unwrap();
            }
            panic!("retirement test server timed out");
        });
        let a=Connection::from_socket(a_client).unwrap();
        let mut qa=a.new_event_queue::<LateBindClient>();
        let ar=a.display().get_registry(&qa.handle(),());
        let mut ca=LateBindClient::default();
        qa.roundtrip(&mut ca).unwrap();
        let old=*ca.globals.first().unwrap();
        commands.send(1).unwrap();replies.recv_timeout(Duration::from_secs(2)).unwrap();
        // The global_remove is sent, but this client has deliberately not
        // dispatched it yet. Bind the previously advertised name now.
        let old_proxy:wl_output::WlOutput=ar.bind(old,3,&qa.handle(),());
        qa.roundtrip(&mut ca).unwrap();
        assert_eq!(ca.removed,vec![old]);
        assert!(old_proxy.is_alive());
        assert!(ca.modes.contains(&(old_proxy.id().protocol_id(),800,600)));
        // A newly enumerating registry must not receive the disabled output.
        let b=Connection::from_socket(b_client).unwrap();
        let mut qb=b.new_event_queue::<LateBindClient>();
        let br=b.display().get_registry(&qb.handle(),());
        let mut cb=LateBindClient::default();
        qb.roundtrip(&mut cb).unwrap();
        assert!(cb.globals.is_empty());
        commands.send(2).unwrap();replies.recv_timeout(Duration::from_secs(2)).unwrap();
        qa.roundtrip(&mut ca).unwrap();qb.roundtrip(&mut cb).unwrap();
        let next=*cb.globals.first().unwrap();
        assert_ne!(old,next);
        assert!(ca.globals.contains(&next));
        let new_proxy:wl_output::WlOutput=br.bind(next,3,&qb.handle(),());
        qb.roundtrip(&mut cb).unwrap();
        assert!(cb.modes.contains(&(new_proxy.id().protocol_id(),1024,768)));
        commands.send(3).unwrap();replies.recv_timeout(Duration::from_secs(2)).unwrap();
        qa.roundtrip(&mut ca).unwrap();qb.roundtrip(&mut cb).unwrap();
        assert!(old_proxy.is_alive() && new_proxy.is_alive());
        commands.send(4).unwrap();worker.join().unwrap();
    }

    #[test]
    fn native_fractional_scale_wire_switches_outputs_and_commits_shm_viewport() {
        let (socket,client_socket)=UnixStream::pair().unwrap();
        let (commands,rx)=mpsc::channel();
        let (response,replies)=mpsc::channel();
        let start=thread::spawn(move || {
            let mut display=Display::<Server>::new().unwrap();
            let mut handle=display.handle();
            let _output_manager=OutputManagerState::new_with_xdg_output::<Server>(&handle);
            let mut state=Server {
                compositor:CompositorState::new::<Server>(&handle),
                _manager:FractionalScaleManagerState::new::<Server>(&handle),
                _viewporter:ViewporterState::new::<Server>(&handle),
                shm:ShmState::new::<Server>(&handle,Vec::new()),
                surface:None,commits:Vec::new(),capture:false,captured:None,failed:false,
            };
            let mut routing=NativeOutputMembership::default();
            let mut globals=BTreeMap::new();
            let mut geometry=Vec::new();
            let make_output=|id:u32,x:i32,w:i32,h:i32,units:u32| {
                let output=Output::new(format!("MELANIA-SCALE-{id}"),PhysicalProperties{
                    size:(0,0).into(),subpixel:Subpixel::Unknown,
                    make:"Melania".into(),model:"Wayland test output".into(),
                });
                let mode=Mode{size:(w,h).into(),refresh:if id==1 {59_940}else{74_994}};
                output.change_current_state(Some(mode),None,Some(Scale::Fractional(f64::from(units)/120.0)),Some((x,0).into()));
                output.set_preferred(mode);
                (output,ScaledOutput{id,logical_x:x,logical_y:0,
                    physical_width:w as u32,physical_height:h as u32,
                    scale:OutputScale120::new(units).unwrap()})
            };
            for (id,x,w,h,units) in [(1,0,800,600,120),(2,800,1200,900,180)] {
                let (output,rect)=make_output(id,x,w,h,units);
                globals.insert(id,output.create_global::<Server>(&handle));
                routing.register(id,output).unwrap();
                geometry.push(rect);
            }
            let mut layout=ScaledDesktopLayout::default();
            layout.reconfigure(geometry).unwrap();
            handle.insert_client(socket,Arc::new(ClientState::default())).unwrap();
            let mut layer_binding=None;
            let mut old_layer_resource=None;
            let deadline=Instant::now()+Duration::from_secs(8);
            while Instant::now()<deadline {
                display.dispatch_clients(&mut state).unwrap();
                match rx.try_recv() {
                    Ok(Command::Move(x))=>{
                        let surface=state.surface.as_ref().unwrap();
                        if layer_binding.is_none() {
                            let client=surface.client().unwrap();
                            let output=routing.registered_output(2).unwrap();
                            let resource=output.client_outputs(&client).next().unwrap();
                            let binding=routing.bind_layer_output(surface,Some(&resource),Some(1),&layout).unwrap();
                            assert!(!binding.automatic_output());
                            assert_eq!(binding.connector(),2);
                            assert!(binding.still_current(&routing,&layout));
                            let automatic=routing.bind_layer_output(surface,None,Some(1),&layout).unwrap();
                            assert_eq!(automatic.connector(),1);
                            assert!(automatic.automatic_output());
                            assert!(routing.bind_layer_output(surface,None,None,&layout).is_err());
                            let mut unchanged=layout.clone();
                            unchanged.reconfigure(vec![make_output(1,0,720,600,120).1,layout.outputs()[1]]).unwrap();
                            let refreshed=binding.stage_unchanged_output_revision(&routing,&layout,&unchanged).unwrap();
                            assert!(refreshed.still_current(&routing,&unchanged));
                            assert!(!binding.still_current(&routing,&unchanged));
                            let mut changed=layout.clone();
                            changed.reconfigure(vec![layout.outputs()[0],make_output(2,800,1024,768,180).1]).unwrap();
                            assert!(binding.stage_unchanged_output_revision(&routing,&layout,&changed).is_err());
                            use crate::layer_surface_layout::{Anchors,Insets,LayerRequest,ShellLayer};
                            let (rect,shown)=binding.place(LayerRequest{layer:ShellLayer::Top,
                                anchors:Anchors{bottom:true,left:true,right:true,top:false},
                                width:0,height:52,margins:Insets::default(),exclusive_zone:52}).unwrap();
                            assert_eq!((rect.x,rect.y,rect.width,rect.height),(800,548,800,52));
                            assert_eq!(shown,Some(rect));

                            // Exercise the real protocol routing object
                            // through the producer and the existing retained
                            // scene transaction, using explicitly synthetic
                            // KMS receipts here, never a hardware claim.
                            use crate::{continuous_kms_stream::DirectGpuUpdate,
                                continuous_redraw::ContinuousRedraw,
                                native_output_dispatch::{MultiOutputFlipReceipt,MultiOutputScanoutEpoch},
                                native_shm_output_scene::PreparedShmOutputUpdate,
                                owned_shm::{AlphaType,OwnedClientPixels},
                                retained_gpu_layout::RecoverableLogicalScene};
                            let pixels=||OwnedClientPixels{width:1200,height:78,
                                alpha:AlphaType::Premultiplied,data:vec![0;1200*78*4]};
                            let geometry=CommittedLayerBuffer{acknowledged:(800,52),buffer_scale:1,
                                transform:smithay::reexports::wayland_server::protocol::wl_output::Transform::Normal,
                                cropped:false,viewport_destination:Some((800,52))};
                            let request=LayerRequest{layer:ShellLayer::Top,
                                anchors:Anchors{bottom:true,left:true,right:true,top:false},
                                width:0,height:52,margins:Insets::default(),exclusive_zone:52};
                            let prepare=|g|binding.prepare_shm(&routing,&layout,request,g,pixels());
                            assert!(prepare(CommittedLayerBuffer{acknowledged:(800,51),..geometry}).is_err());
                            assert!(prepare(CommittedLayerBuffer{cropped:true,..geometry}).is_err());
                            assert!(prepare(CommittedLayerBuffer{viewport_destination:None,..geometry}).is_err());
                            let update=prepare(geometry).unwrap().unwrap();
                            assert!(matches!(&update,DirectGpuUpdate::ShmLayer{output:2,..}));
                            let mut clock=ContinuousRedraw::default();
                            clock.set_seat_active(true);
                            assert!(clock.scene_changed(8));
                            let ticket=clock.next_frame().unwrap();
                            let epoch=MultiOutputScanoutEpoch::allocate().unwrap();
                            let mut scene=RecoverableLogicalScene::default();
                            let mut pending=PreparedShmOutputUpdate::stage_direct(
                                epoch,&layout,&scene,(ticket,3,update),None).unwrap();
                            assert!(scene.get(3).is_none());
                            let receipt=|id|MultiOutputFlipReceipt{
                                connector:drm::control::from_u32(id).unwrap(),
                                crtc:drm::control::from_u32(id+4).unwrap(),
                                framebuffer:drm::control::from_u32(id+8).unwrap(),generation:8,vblank:1,
                            };
                            assert!(!pending.observe_verified(epoch,&receipt(1)));
                            assert!(pending.observe_verified(epoch,&receipt(2)));
                            pending.commit_direct(ticket,Some(epoch),&layout,&mut scene).unwrap();
                            assert_eq!(scene.get(3).unwrap().rect,rect);
                            layer_binding=Some(binding);
                            old_layer_resource=Some(resource);
                        }
                        let next=layout.surface_output_assignment(x,10,160,100,
                            routing.assignment(surface).and_then(|route|route.preferred).map(|(id,_)|id));
                        routing.publish_confirmed(surface,next).unwrap();
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::Withdraw)=>{
                        let surface=state.surface.as_ref().unwrap();
                        let rejected=routing.assignment(surface).unwrap().clone();
                        assert!(routing.withdraw_confirmed(2,vec![(surface,rejected)]).is_err());
                        assert!(routing.withdraw_confirmed(2,Vec::new()).is_err());
                        assert_eq!(routing.assignment(surface).unwrap().entered,vec![2]);
                        assert_eq!(routing.mapped_count(),1);
                        layout.reconfigure(vec![make_output(1,0,800,600,120).1]).unwrap();
                        let next=layout.surface_output_assignment(640,10,160,100,None);
                        assert!(routing.withdraw_confirmed(2,vec![(surface,next.clone()),(surface,next.clone())]).is_err());
                        let _old=routing.withdraw_confirmed(2,vec![(surface,next)]).unwrap();
                        // Same socket and surface; remove only after the
                        // original wl_output object has emitted leave.
                        handle.remove_global::<Server>(globals.remove(&2).unwrap());
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::Reconnect)=>{
                        let (output,right)=make_output(2,800,1200,900,180);
                        globals.insert(2,output.create_global::<Server>(&handle));
                        routing.register(2,output).unwrap();
                        layout.reconfigure(vec![make_output(1,0,800,600,120).1,right]).unwrap();
                        let surface=state.surface.as_ref().unwrap();
                        assert!(!layer_binding.as_ref().unwrap().still_current(&routing,&layout));
                        assert!(routing.bind_layer_output(surface,old_layer_resource.as_ref(),Some(1),&layout).is_err());
                        display.flush_clients().unwrap();
                        response.send(Vec::new()).unwrap();
                    },
                    Ok(Command::ReportCommits)=>{response.send(state.commits.clone()).unwrap();},
                    Ok(Command::Stop)|Err(mpsc::TryRecvError::Disconnected)=>return,
                    Err(mpsc::TryRecvError::Empty)=>{},
                }
                display.flush_clients().unwrap();
                thread::sleep(Duration::from_millis(2));
            }
            panic!("native fractional-scale test server timed out");
        });
        let conn=Connection::from_socket(client_socket).unwrap();
        let mut queue=conn.new_event_queue();
        let q=queue.handle();
        let _registry=conn.display().get_registry(&q,());
        let mut client=WireClient::default();
        queue.roundtrip(&mut client).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(client.outputs.len(),2);
        for (connector,width,height,refresh_millihz) in [(1,800,600,59_940),(2,1200,900,74_994)] {
            let (proxy,_,_)=client.outputs.iter().find(|(_,id,_)|*id==Some(connector)).unwrap();
            assert!(client.confirms_mode(proxy,ExactModeKey{width,height,refresh_millihz}));
            assert!(!client.confirms_mode(proxy,ExactModeKey{width,height,refresh_millihz:60_000}));
        }
        let surface=client.compositor.as_ref().unwrap().create_surface(&q,());
        let _scale=client.manager.as_ref().unwrap().get_fractional_scale(&surface,&q,());
        let viewport=client.viewporter.as_ref().unwrap().get_viewport(&surface,&q,());
        queue.roundtrip(&mut client).unwrap();
        assert!(client.events.is_empty());
        use WireEvent::{Enter,Leave,Preferred};
        for (x,wanted) in [
            (100,vec![Enter(1),Preferred(120)]),
            (720,vec![Enter(2)]), // exact 80/80 tie: keep the current scale
            (810,vec![Leave(1),Preferred(180)]),
            (1700,vec![Leave(2)]), // offscreen, no fake scale
            (810,vec![Enter(2)]), // no duplicate fractional-scale event
        ] {
            commands.send(Command::Move(x)).unwrap();
            replies.recv_timeout(Duration::from_secs(2)).unwrap();
            queue.roundtrip(&mut client).unwrap();
            assert_eq!(std::mem::take(&mut client.events),wanted);
        }

        // Send a real Wayland SHM buffer and a distinct logical destination.
        // Match the received 150% recommendation; leave buffer_scale=1.
        let (w,h)=(240,150);
        let bytes=w*h*4;
        let mut file=std::fs::File::from(
            smithay::reexports::rustix::fs::memfd_create(c"melania-scale-test",
                smithay::reexports::rustix::fs::MemfdFlags::CLOEXEC).unwrap());
        file.write_all(&vec![0u8;bytes as usize]).unwrap();
        let pool=client.shm.as_ref().unwrap().create_pool(file.as_fd(),bytes,&q,());
        let buffer=pool.create_buffer(0,w,h,w*4,wl_shm::Format::Xrgb8888,&q,());
        viewport.set_destination(160,100);
        surface.set_buffer_scale(1);
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,w,h);
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        commands.send(Command::ReportCommits).unwrap();
        assert_eq!(replies.recv_timeout(Duration::from_secs(2)).unwrap(),
            vec![((240,150),Some((160,100)),1,true)]);
        assert_eq!(client.releases,1);
        commands.send(Command::Withdraw).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(std::mem::take(&mut client.events),
            vec![Leave(2),Enter(1),Preferred(120),WireEvent::Removed(2)]);
        commands.send(Command::Reconnect).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert!(client.events.is_empty());
        assert_eq!(client.outputs.len(),3);
        assert_ne!(client.outputs[1].0,client.outputs[2].0);
        commands.send(Command::Move(810)).unwrap();
        replies.recv_timeout(Duration::from_secs(2)).unwrap();
        queue.roundtrip(&mut client).unwrap();
        assert_eq!(std::mem::take(&mut client.events),vec![Leave(1),Enter(2),Preferred(180)]);
        // The socket has not reconnected: the original SHM objects and
        // surface can commit again after the new output global arrives.
        surface.attach(Some(&buffer),0,0);
        surface.damage_buffer(0,0,w,h);
        surface.commit();
        queue.roundtrip(&mut client).unwrap();
        commands.send(Command::ReportCommits).unwrap();
        assert_eq!(replies.recv_timeout(Duration::from_secs(2)).unwrap().len(),2);
        assert_eq!(client.releases,2);
        commands.send(Command::Stop).unwrap();
        start.join().unwrap();
    }
}

#[cfg(test)]
mod selected_refresh_publication_tests {
    use super::*;
    use crate::{
        native_mode_preview::ModePreviewEpoch,
        native_output_dispatch::{MultiOutputScanoutEpoch, SelectedRefreshPublication},
        native_presentation_guard::NativePresentationGuard,
        native_selected_refresh_event::{SelectedRefreshEventScope, SelectedRefreshLeg},
        outputs::ExactModeKey,
    };
    use smithay::output::{Mode, PhysicalProperties, Scale, Subpixel};
    use smithay::utils::Transform;
    use std::{num::NonZeroU64, time::{Duration, Instant}};

    #[test]
    fn selected_refresh_publication_preserves_the_original_spectator_and_transform() {
        let make = |name: &str, x, rate, scale, transform| {
            let output = Output::new(name.into(), PhysicalProperties {
                size: (0, 0).into(), subpixel: Subpixel::Unknown,
                make: "Melania".into(), model: "fixture".into(),
            });
            output.change_current_state(Some(Mode { size: (800, 600).into(), refresh: rate }),
                Some(transform), Some(scale), Some((x, 0).into()));
            output
        };
        let left = make("left", 0, 60_004, Scale::Integer(1), Transform::Normal);
        let right = make("right", 800, 60_004, Scale::Fractional(1.5), Transform::_180);
        let left_mode = left.current_mode();
        let right_mode = right.current_mode();
        let scale = right.current_scale();
        let position = right.current_location();
        let mut membership = NativeOutputMembership::default();
        membership.register(36, left.clone()).unwrap();
        membership.register(43, right.clone()).unwrap();
        let mut owner = NativePresentationGuard::default();
        owner.arm_initial(true).unwrap();
        let epoch = owner.ticket(true).unwrap();
        let scope = SelectedRefreshEventScope {
            preview: ModePreviewEpoch { presentation: epoch, routing_revision: 9 },
            scanout: MultiOutputScanoutEpoch::allocate().unwrap(),
            operation: NonZeroU64::new(1).unwrap(), leg: SelectedRefreshLeg::Apply,
        };
        let key = |refresh_millihz| ExactModeKey { width: 800, height: 600, refresh_millihz };
        let mut notice = SelectedRefreshPublication {
            scope, cookie: NonZeroU64::new((1 << 63) | 2).unwrap(), confirmed: Instant::now(),
            selected: 43, old: key(60_004), next: key(74_993), spectators: vec![(36, key(55_000))],
        };
        assert!(membership.publish_selected_refresh(&notice, Some(epoch), 9).is_err());
        assert_eq!(right.current_mode(), right_mode);
        notice.spectators[0].1 = key(60_004);
        assert!(membership.publish_selected_refresh(&notice, Some(epoch), 10).is_err());
        notice.confirmed -= Duration::from_secs(8);
        assert!(membership.publish_selected_refresh(&notice, Some(epoch), 9).is_err());
        notice.confirmed = Instant::now();
        notice.next.width += 1;
        assert!(membership.publish_selected_refresh(&notice, Some(epoch), 9).is_err());
        assert_eq!(right.current_mode(), right_mode);
        notice.next = key(74_993);
        let ack = membership.publish_selected_refresh(&notice, Some(epoch), 9).unwrap();
        assert_eq!(ack.scope, scope);
        assert_eq!(ack.cookie, notice.cookie);
        assert_eq!(left.current_mode(), left_mode);
        assert_eq!(right.current_mode(), Some(Mode {size:(800,600).into(),refresh:74_993}));
        assert_eq!(right.current_transform(), Transform::_180);
        assert_eq!(right.current_scale().fractional_scale(), scale.fractional_scale());
        assert_eq!(right.current_scale().integer_scale(), scale.integer_scale());
        assert_eq!(right.current_location(), position);
        assert!(membership.publish_selected_refresh(&notice, Some(epoch), 9).is_err());
        let reverse = SelectedRefreshPublication {
            scope: SelectedRefreshEventScope { leg: SelectedRefreshLeg::Restore, ..scope },
            cookie: NonZeroU64::new((1 << 63) | 3).unwrap(), old: key(74_993), next: key(60_004),
            ..notice
        };
        assert_eq!(membership.publish_selected_refresh(&reverse, Some(epoch), 9).unwrap().cookie,
            reverse.cookie);
        assert_eq!(right.current_mode(), right_mode);
        assert!(membership.publish_selected_refresh(&reverse, Some(epoch), 9).is_ok());
        assert_eq!(left.current_mode(), left_mode);
    }
}
