//! QEMU-only native Wayland seat/keyboard/pointer bridge.
 //!
 //! This is a real Smithay wl_compositor + wl_seat endpoint receiving libinput
 //! from libseat in a dedicated VM console, NOT a full graphical compositor.
 //! A client can create a wl_surface and receive keyboard/pointer events, but
 //! KMS scanout of client buffers and native login remain OFF. A separate
//! QEMU-only shell mode checks real xdg_toplevel and layer-surface configure
//! roundtrips without claiming these clients are displayed.
#[path="qemu_x11_sleep_identity.rs"]
mod qemu_x11_sleep_identity;
#[path="native_shell_child.rs"]
mod native_shell_child;
#[path="native_portal_child.rs"]
mod native_portal_child;
#[path="native_portal_controller.rs"]
mod native_portal_controller;
use native_shell_child::ShellProcessRole;

use std::{
    borrow::Cow,
    error::Error,
    collections::BTreeSet,
    fs,
    io::{Read,Write},
    os::unix::{fs::PermissionsExt,net::{UnixDatagram,UnixListener,UnixStream}},
    path::{Path,PathBuf},
    sync::{Arc,atomic::{AtomicBool,AtomicU32,Ordering}},
    time::{Duration,Instant},
};
use smithay::{
    backend::{
        input::{InputEvent, ButtonState, KeyboardKeyEvent, PointerButtonEvent, PointerMotionEvent,
                AbsolutePositionEvent, PointerAxisEvent, Axis, AxisSource, Event, KeyState},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        allocator::{gbm::GbmDevice,dmabuf::Dmabuf,Buffer},
        drm::DrmDeviceFd,
        egl::{EGLContext,EGLDisplay},
        renderer::gles::{GlesRenderer,GlesTexture},
        session::{libseat::LibSeatSession, Session, Event as SessionEvent},
        udev::{UdevBackend,UdevEvent},
    },
    delegate_compositor, delegate_seat, delegate_xdg_shell, delegate_layer_shell, delegate_shm, delegate_output,
    delegate_dmabuf, delegate_drm_syncobj,
    delegate_data_device, delegate_primary_selection,
    delegate_text_input_manager, delegate_input_method_manager, delegate_session_lock,
    input::{keyboard::{FilterResult,KeyboardTarget,KeysymHandle,ModifiersState}, pointer::{AxisFrame, ButtonEvent, CursorImageStatus,
           MotionEvent}, Seat, SeatHandler, SeatState},
    reexports::{
        input::{self as libinput, DeviceCapability, Libinput},
        wayland_server::{
            backend::{ClientData,ClientId,DisconnectReason,GlobalId,ObjectId},
            protocol::{wl_buffer,wl_callback::WlCallback,wl_surface::WlSurface,wl_seat,wl_output::{self,WlOutput}},
            Client, Display, DisplayHandle, Resource, ListeningSocket,
        },
    },
    utils::{DeviceFd,IsAlive,Logical, Point, Serial, Transform, SERIAL_COUNTER},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    wayland::{
        seat::WaylandFocus,
        buffer::BufferHandler,
        dmabuf::{DmabufState,DmabufGlobal,DmabufHandler,ImportNotifier},
        drm_syncobj::{DrmSyncobjState,DrmSyncobjHandler,DrmSyncobjCachedState,DrmSyncPoint,supports_syncobj_eventfd},
        compositor::{with_states,with_surface_tree_downward,TraversalAction,BufferAssignment,SurfaceAttributes,CompositorClientState,CompositorHandler,CompositorState},
        shm::{ShmState,ShmHandler,with_buffer_contents},
        selection::{SelectionHandler,SelectionSource,SelectionTarget,
            data_device::{DataDeviceHandler,DataDeviceState,
            ClientDndGrabHandler,ServerDndGrabHandler,set_data_device_focus,
            clear_data_device_selection,current_data_device_selection_userdata,
            request_data_device_client_selection,set_data_device_selection},
            primary_selection::{PrimarySelectionHandler,PrimarySelectionState,
                set_primary_focus,clear_primary_selection}},
        output::{OutputHandler,OutputManagerState},
        fractional_scale::{with_fractional_scale,FractionalScaleHandler,FractionalScaleManagerState},
        viewporter::{ensure_viewport_valid,ViewportCachedState,ViewporterState},
        text_input::TextInputManagerState,
        session_lock::{SessionLockHandler,SessionLockManagerState,SessionLocker,LockSurface},
        input_method::{InputMethodHandler,InputMethodManagerState,
            PopupSurface as InputMethodPopupSurface},
        shell::{xdg::{XdgShellState,XdgShellHandler,ToplevelSurface,PopupSurface,PositionerState,XdgToplevelSurfaceData,XdgPopupSurfaceData,Configure},
                wlr_layer::{WlrLayerShellState,WlrLayerShellHandler,
                           LayerSurface as WlrLayerSurface,Layer as WlrLayer,
                           Anchor as WlrAnchor,LayerSurfaceCachedState}},
    },
};
use melania_native::layer_surface_layout::{self,Anchors,Insets,LayerRequest,ShellLayer};
use melania_native::gtk_layer_geometry;
use melania_native::scene::Layer as SceneLayer;
use melania_native::{NativeLifecycle,DeviceChange,native_gpu_watch::NativeGpuWatch,render_scheduler::{FrameTicket,RenderScheduler},continuous_redraw::{ContinuousRedraw,PlannedSceneFrame},continuous_kms_stream::{ContinuousKmsWorker,ContinuousKmsJob},client_commit_ledger::{ClientCommitLedger,GpuClientQueue,GpuQueueAdmission},multi_window_scene::MultiWindowScene,dynamic_window_scene::{DynamicWindowScene,WindowPixels,WindowBatchUpdate},window_slots::{WindowSlots,GpuRemovalQueue},async_kms_stream::{AsyncKmsWorker,FrameJob},window_interaction::{WindowInteraction,WindowRect,InteractionKind,ResizeDirection},managed_window::{ManagedWindow,WindowDisplayState,DownShortcutAction}};
use smithay::backend::input::Device as InputDevice;
use wayland_protocols::xdg::shell::server::xdg_toplevel;
use crate::{native_client_frame,qemu_continuous_receiver};
use smithay::reexports::rustix::fs::OFlags;
use std::os::fd::OwnedFd;
use crate::seat_drm_lease::OwnedSeatCard;
use melania_control::{start_toggle_socket_path,SOCKET_ENV,
    Command as ControlCommand,WindowInfo,ACK,respond_list,respond_workspace,respond_error};
use melania_native::control_io::NativeControlPoller;
use melania_native::native_presentation_guard::{NativePresentationGuard,PresentationToken};
use melania_native::native_sleep_dispatch::{spawn_repeating_system_sleep_dispatch,spawn_system_sleep_dispatch,SleepDispatch};
use melania_native::native_gbm_scanout::{qemu_protect_after_system_sleep,QemuSleepRestoreProof,QemuSleepRoute};
use melania_native::native_system_sleep::{SleepClockSample,SleepEpoch,SystemSleepGate};

use melania_native::native_frame_budget;
use melania_native::native_surface_output_wire::NativeOutputMembership;
use melania_native::native_absolute_output::{ABSOLUTE_OUTPUT_PROPERTY,AbsoluteOutputDevices,AbsoluteOutputNames,output_local_absolute};
use melania_native::output_scale::{OutputScale120,ScaledDesktopLayout,ScaledOutput,SurfaceOutputAssignment};
use melania_native::continuous_kms_stream::DirectGpuUpdate;
use melania_native::retained_gpu_layout::{ConfirmedPointerScene,GpuRect,GpuViewport,PendingPointerScene,RetainedGpuLayout};
use melania_native::native_explicit_acquire::{WaylandAcquireGate,cancel_acquire_transaction};
use smithay::wayland::compositor::{BlockerState,add_pre_commit_hook};
use smithay::backend::renderer::sync::Fence;
use melania_native::auto_tiling::{AutoTiling,TileAxis,TileDirection};
use melania_native::tile_swap_shortcuts::{TileSwapKeyHandler,SwapKeyAction};
use melania_native::auto_tiling_shortcuts::{AutoTileKeyHandler,AutoTileKeyAction};
use melania_native::tab_groups::TabGroups;
use melania_native::tab_resize_transaction::TabResizeTransaction;
use melania_native::tab_tiling_plan::plan_tab_stacks;
use melania_native::tab_stack_shortcuts::{TabKeyHandler,TabKeyAction};
use melania_native::native_popup_layout::PopupPlacement;
use melania_native::snap_layout::{SnapZone,EdgeDrop,edge_drop_target};
use melania_native::snap_shortcuts::{SnapKeyHandler,SnapKeyAction};
use smithay::utils::Rectangle;
use melania_native::keyboard_window_cycle::{KeyboardWindowCycle,ShortcutResult};
use melania_native::focus_follows_pointer::{HoverFocusGate,should_focus_on_motion};
use signal_hook::consts::signal::{SIGINT,SIGTERM,SIGUSR1,SIGUSR2};

/// Publish a QEMU-only post-DRM-ACK receipt atomically. The Wayland test
/// client polls for the final path: writing there directly lets it observe an
/// empty or partially written file and incorrectly reject a verified flip.
fn publish_verified_crtc_receipt(path:&Path)->std::io::Result<()> {
    let pending=path.with_extension("pending");
    let mut receipt=fs::OpenOptions::new()
        .write(true).create_new(true).open(&pending)?;
    receipt.write_all(b"verified CRTC route and framebuffer ACK\n")?;
    receipt.sync_all()?;
    drop(receipt);
    fs::rename(&pending,path)
}

struct NativeControlSocket(PathBuf);
impl Drop for NativeControlSocket {
    fn drop(&mut self){let _=fs::remove_file(&self.0);}
}

/// QEMU-only: peer socket completion is not proof of a UTF-8 commit.
/// The guest independently validates the actual text-input-v3 events and
/// input-method-v2 deactivation before allowing an end-to-end pass.
#[derive(Default)]
struct ImeGuestLifecycle {
    trusted_disconnects: AtomicU32,
    ordinary_disconnects: AtomicU32,
}
impl ImeGuestLifecycle {
    fn all_three_disconnected(&self, trusted_accepts:u32, ordinary_accepts:u32)->bool {
        trusted_accepts==1 && ordinary_accepts==2 &&
        self.trusted_disconnects.load(Ordering::Acquire)==1 &&
        self.ordinary_disconnects.load(Ordering::Acquire)==2
    }
}

#[derive(Default)]
struct BridgeClientState {
    compositor: CompositorClientState,
    // Only the kernel can assign this value. The per-client state is
    // attached at accept() and cannot be forged via a Wayland request.
    // None for clients outside the isolated IME probe; fail closed.
    kernel_peer_pid: Option<u32>,
    // Only present in the explicitly disposable, three-process IME probe.
    ime_guest_lifecycle: Option<(Arc<ImeGuestLifecycle>,bool)>,
}

/// A Wayland registry global is filtered using immutable SO_PEERCRED
/// captured at accept(), never an app-supplied PID or the compositor PID.
/// A missing/invalid credential cannot grant the privileged IME global.
fn trusted_ime_peer(kernel_peer_pid:Option<u32>,allowed_pid:u32)->bool {
    allowed_pid>1 && kernel_peer_pid==Some(allowed_pid)
}
impl ClientData for BridgeClientState {
    fn initialized(&self,_:ClientId) {}
    fn disconnected(&self,_:ClientId,_:DisconnectReason) {
        if let Some((lifecycle,trusted))=&self.ime_guest_lifecycle {
            let counter=if *trusted {
                &lifecycle.trusted_disconnects
            } else {
                &lifecycle.ordinary_disconnects
            };
            counter.fetch_add(1,Ordering::AcqRel);
        }
    }
}

/// One isolated handoff only. Outside the idle-revocation experiment an
/// unsolicited pause is fatal; any GPU change remains fatal; this does not enable native login or general-purpose VT recovery.
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum PreparedVt { Off, Armed, IdleRevoked, PendingRevoked, AwaitPause, Paused, Reacquire, FirstScanout, Complete, Failed }

impl PreparedVt {
    fn blocks_input(self)->bool {
        !matches!(self, Self::Off | Self::Armed | Self::Complete)
    }
}

struct QemuWakeFrame {
    buffer:wl_buffer::WlBuffer,
    callback:Option<WlCallback>,
    pixels:melania_native::owned_shm::RetainedShmPixels,
}

#[path="bin/qemu_s3_dmabuf/scoped_global.rs"]
mod qemu_s3_scoped_peer;

// A one-use protocol probe. This slot is never the ordinary DMA-BUF
// epoch. Only the exact retained right surface can attach to this local presenter.
struct QemuS3DmaProtocol {
    peer:qemu_s3_scoped_peer::RetainedPeer,
    role:WlSurface,
    old:DmabufGlobal,
    fresh:Option<DmabufGlobal>,
    renderer:Option<GlesRenderer>,
    imported:Option<(wl_buffer::WlBuffer,GlesTexture,Dmabuf)>,
    pending:Option<WlCallback>,
    pre_epoch:Option<PresentationToken>,
    pre_buffer:Option<wl_buffer::WlBuffer>,
    pre_presented:bool,
    presented:bool,
    old_failed:bool,
    returned:bool,
    failed:bool,
}

// Only active inside a disposable, authenticated S3 scope. This is not
// a token for the regular client queues, nor does it readmit the seat.
struct QemuWakeFrameSlot {
    role:WlSurface,
    size:(i32,i32),
    x11:bool,
    x11_callback:Option<WlCallback>,
    x11_red_buffer_discarded:bool,
    frame:Option<QemuWakeFrame>,
    failed:bool,
}

/// Geometry and Wayland role selected on submission, never inferred
/// later from pointer motion or the compositor's mutable scene.
struct DirectOutputMembershipUpdate {
    role:WlSurface,
    slot:u64,
    assignment:SurfaceOutputAssignment,
    client_buffer:bool,
    first:bool,
}

#[derive(Clone)]
struct DirectOutputLayout {
    layout:ScaledDesktopLayout,
    // Existing single-CRTC QEMU backend arranges physical-pixel windows.
    // The logical multi-output presenter does not apply this conversion.
    legacy_physical_scale:Option<OutputScale120>,
}

impl DirectOutputLayout {
    fn assignment(&self,rect:GpuRect,previous:Option<u32>)->Result<SurfaceOutputAssignment,&'static str> {
        let (x,y,w,h)=if let Some(scale)=self.legacy_physical_scale {
            let [output]=self.layout.outputs() else {
                return Err("physical-pixel direct placement requires exactly one output");
            };
            if (output.logical_x,output.logical_y)!=(0,0) || output.scale!=scale {
                return Err("physical-pixel direct placement does not match the output origin or scale");
            }
            if rect.width<=0 || rect.height<=0 {return Err("invalid direct placement size");}
            let project=|origin:i32,size:i32,extent:u32|->Result<Option<(i32,u32)>,&'static str> {
                let left=i64::from(origin).max(0);
                let right=(i64::from(origin)+i64::from(size)).min(i64::from(extent));
                if left>=right {return Ok(None);}
                let head=scale.physical_to_logical(left as f64).ok_or("invalid physical origin")?.floor();
                let end=scale.physical_to_logical(right as f64).ok_or("invalid physical edge")?.ceil();
                Ok(Some((head as i32,(end-head) as u32)))
            };
            let Some((x,w))=project(rect.x,rect.width,output.physical_width)? else {
                return Ok(SurfaceOutputAssignment::default());
            };
            let Some((y,h))=project(rect.y,rect.height,output.physical_height)? else {
                return Ok(SurfaceOutputAssignment::default());
            };
            (x,y,w,h)
        } else {
            (rect.x,rect.y,u32::try_from(rect.width).map_err(|_|"invalid logical width")?,
                u32::try_from(rect.height).map_err(|_|"invalid logical height")?)
        };
        Ok(self.layout.surface_output_assignment(x,y,w,h,previous))
    }
}

#[cfg(test)]
#[test]
fn direct_output_layout_uses_committed_logical_geometry_at_a_mixed_scale_seam() {
    let one=OutputScale120::new(120).unwrap();
    let fractional=OutputScale120::new(180).unwrap();
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,
        physical_width:800,physical_height:600,scale:one};
    let right=ScaledOutput{id:43,logical_x:800,logical_y:0,
        physical_width:1200,physical_height:900,scale:fractional};
    let mut layout=ScaledDesktopLayout::default();
    layout.reconfigure(vec![right,left]).unwrap();
    let mut direct=DirectOutputLayout{layout,legacy_physical_scale:None};
    let spanning=GpuRect{x:790,y:10,width:20,height:30};
    let route=direct.assignment(spanning,Some(43)).unwrap();
    assert_eq!(route.entered,[36,43]);
    assert_eq!(route.preferred,Some((43,fractional)));
    let moved=direct.assignment(GpuRect{x:810,..spanning},Some(36)).unwrap();
    assert_eq!(moved.entered,[43]);
    assert_eq!(moved.preferred,Some((43,fractional)));
    direct.legacy_physical_scale=Some(fractional);
    assert!(direct.assignment(spanning,None).is_err());
    let single=ScaledOutput{id:43,logical_x:0,physical_width:1280,..right};
    direct.layout.reconfigure(vec![single]).unwrap();
    let at_last_pixel=GpuRect{x:1279,y:0,width:1,height:1};
    assert_eq!(direct.assignment(at_last_pixel,None).unwrap().entered,[43]);
    assert!(direct.assignment(GpuRect{x:1280,..at_last_pixel},None).unwrap().entered.is_empty());
}

// A retained layer owns one renderer band on its bound output. This
// identity is independent of the supervised executable: admitting another
// surface from the Panel process must never reuse the taskbar's slot.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum RetainedShellSurface {
    Panel,
    Desktop,
    Start,
}

impl RetainedShellSurface {
    const COUNT: usize = 3;

    fn index(self) -> usize {
        match self { Self::Panel => 0, Self::Desktop => 1, Self::Start => 2 }
    }

    fn from_namespace(namespace: &str) -> Option<Self> {
        match namespace {
            "melania-panel" => Some(Self::Panel),
            "melania-desktop" => Some(Self::Desktop),
            "melania-start" => Some(Self::Start),
            _ => None,
        }
    }

    fn wire_layer(self) -> WlrLayer {
        match self { Self::Panel => WlrLayer::Top, Self::Desktop => WlrLayer::Background, Self::Start => WlrLayer::Overlay }
    }

    fn band(self) -> ShellLayer {
        match self { Self::Panel => ShellLayer::Top, Self::Desktop => ShellLayer::Background, Self::Start => ShellLayer::Overlay }
    }

    fn remove_from(self, output: u32) -> DirectGpuUpdate {
        DirectGpuUpdate::RemoveLayer { output, layer: self.band() }
    }

    fn label(self) -> &'static str {
        match self { Self::Panel => "PANEL", Self::Desktop => "DESKTOP", Self::Start => "START" }
    }
}

#[cfg(test)]
#[test]
fn retained_shell_identity_has_unique_slots_and_retires_only_its_band() {
    let panel = RetainedShellSurface::from_namespace("melania-panel").unwrap();
    let desktop = RetainedShellSurface::from_namespace("melania-desktop").unwrap();
    assert_ne!(panel.index(), desktop.index());
    let start = RetainedShellSurface::from_namespace("melania-start").unwrap();
    assert_ne!(start.index(), panel.index());
    assert_ne!(start.index(), desktop.index());
    assert_eq!(start.wire_layer(), WlrLayer::Overlay);
    assert!(matches!(start.remove_from(36),
        DirectGpuUpdate::RemoveLayer { output: 36, layer: ShellLayer::Overlay }));
    assert_eq!(RetainedShellSurface::from_namespace("melania-panel-extra"), None);
    assert_eq!(panel.wire_layer(), WlrLayer::Top);
    assert_eq!(desktop.wire_layer(), WlrLayer::Background);
    assert!(matches!(panel.remove_from(36),
        DirectGpuUpdate::RemoveLayer { output: 36, layer: ShellLayer::Top }));
    assert!(matches!(desktop.remove_from(43),
        DirectGpuUpdate::RemoveLayer { output: 43, layer: ShellLayer::Background }));
}

// One independently admitted role in the installed VM shell.
struct RetainedPanelProbe {
    role:RetainedShellSurface,
    surface:WlrLayerSurface,
    binding:melania_native::native_surface_output_wire::LayerOutputBinding,
    slot:u64,
    configure:Option<(Serial,(i32,i32))>,
    acknowledged:Option<(i32,i32)>,
    deferred:Option<DeferredPanelBuffer>,
    pending:Option<(DirectGpuUpdate,RetainedPanelFlight)>,
    inflight:Option<RetainedPanelFlight>,
    mapped:bool,
    destroyed:bool,
    pointer_area:Option<ConfirmedShellPointerArea>,
    reflow_pending:Option<(u64,Serial,(i32,i32))>,
    // Same-output taskbar geometry from the frame confirmed before admission.
    // None is ordinary placement; only Start uses a separately pinned area.
    above_panel:Option<(u32,GpuRect)>,
}
struct DeferredPanelBuffer {
    serial:Serial,
    request:LayerRequest,
    geometry:melania_native::native_surface_output_wire::CommittedLayerBuffer,
    pixels:melania_native::owned_shm::OwnedClientPixels,
    source:wl_buffer::WlBuffer,
    callbacks:Vec<WlCallback>,
}

#[derive(Clone,Copy)]
struct ConfirmedShellPointerArea {
    rect:GpuRect,
    clipped:GpuRect,
}
impl ConfirmedShellPointerArea {
    fn origin_at(self,point:Point<f64,Logical>)->Option<Point<f64,Logical>> {
        let left=f64::from(self.clipped.x);
        let top=f64::from(self.clipped.y);
        (point.x>=left && point.y>=top &&
            point.x<left+f64::from(self.clipped.width) &&
            point.y<top+f64::from(self.clipped.height))
            .then_some((f64::from(self.rect.x),f64::from(self.rect.y)).into())
    }
}

#[cfg(test)]
#[test]
fn shell_hit_tests_clip_to_the_confirmed_output_but_keep_the_original_origin() {
    let area=ConfirmedShellPointerArea{
        rect:GpuRect{x:-20,y:720,width:100,height:100},
        clipped:GpuRect{x:0,y:740,width:80,height:60},
    };
    assert_eq!(area.origin_at((0.0,740.0).into()),Some((-20.0,720.0).into()));
    assert_eq!(area.origin_at((79.5,799.5).into()),Some((-20.0,720.0).into()));
    for point in [(-0.1,750.0),(80.0,750.0),(30.0,739.9),(30.0,800.0),(f64::NAN,750.0)] {
        assert!(area.origin_at(point.into()).is_none());
    }
}

enum RetainedPanelFlight {
    Pixels(wl_buffer::WlBuffer,Vec<WlCallback>,ConfirmedShellPointerArea),
    Remove,
}

// A natural same-card change may race a same-geometry redraw of the
// existing primary shell. Retire only a verified old kernel receipt into
// private retained state; never release its callback or client buffer
// until a newly verified surviving CRTC has presented that retained scene.
struct InstalledWithdrawalShellDrain {
    index:usize,slot:u64,planned:PlannedSceneFrame,connector:u32,
    surface:WlSurface,area:ConfirmedShellPointerArea,
    rendered:Option<(wl_buffer::WlBuffer,Vec<WlCallback>)>,
}
impl InstalledWithdrawalShellDrain {
    fn identity(&self)->melania_native::native_frame_order::FrameIdentity {
        melania_native::native_frame_order::FrameIdentity::new(
            self.planned.ticket.epoch,self.planned.ticket.sequence,self.planned.generation)
    }
}

// Scope: one already mapped XDG SHM pixel update with unchanged
// extent and original output membership, no resize/move/removal or
// imported DMA-BUF. A genuine old worker receipt may drain, but its
// client notification and buffer release await verified survivor pixels.
struct InstalledWithdrawalAppDrain {
    slot:u64,planned:PlannedSceneFrame,surface:WlSurface,
    buffer:wl_buffer::WlBuffer,extent:(i32,i32),rendered:Option<bool>,
}
impl InstalledWithdrawalAppDrain {
    fn identity(&self)->melania_native::native_frame_order::FrameIdentity {
        melania_native::native_frame_order::FrameIdentity::new(
            self.planned.ticket.epoch,self.planned.ticket.sequence,self.planned.generation)
    }
}
struct DirectOutputFlight {
    membership:Option<DirectOutputMembershipUpdate>,
    multihead_geometry:Option<PendingPointerScene>,
}
type ContinuousFlight=(PlannedSceneFrame,Vec<(WlSurface,wl_buffer::WlBuffer)>,
    Option<DirectOutputFlight>);

/// Private, time-bounded input fence while a verified tentative display
/// transaction settles. It is not a published lock or a PAM authority.
struct PendingDisplayProtection {
    gesture:melania_native::native_lock_gesture::InstalledLockIntent,
    device:String,
    deadline:Instant,
}

struct BridgeState {
    qemu_wake_frame:Option<QemuWakeFrameSlot>,
    qemu_s3_dma_protocol:Option<QemuS3DmaProtocol>,
    prepared_vt:PreparedVt,
    // Preserve only copied SHM client ownership, never a DRM/scheduler
    // ticket. This is replayed after check of the entirely fresh route.
    vt_pending_shm:Option<(WlSurface,wl_buffer::WlBuffer)>,
    compositor: CompositorState,
    qemu_x11_sleep_identity:bool,
    qemu_x11_sleep_replay:bool,
    qemu_x11_sleep_painted:bool,
    native_xwayland_shell:Option<smithay::wayland::xwayland_shell::XWaylandShellState>,
    native_xwm:Option<smithay::xwayland::X11Wm>,
    native_x11_clipboard_loop:Option<calloop::LoopHandle<'static,BridgeState>>,
    native_x11_clipboard_revision:u64,
    native_x11_clipboard_offer:Option<(X11ClipboardOffer,Vec<String>)>,
    native_wayland_clipboard:Option<(PresentationToken,Vec<String>)>,
    native_x11_roles:Vec<(WlSurface,smithay::xwayland::X11Surface)>,
    // Wayland attach and XWM serial pairing can complete in either order.
    native_x11_initial_buffers:Vec<(WlSurface,wl_buffer::WlBuffer,PresentationToken,Instant)>,
    native_x11_resize:Option<(WlSurface,GpuRect,Instant)>,
    // Managed mode is committed only on the matching GPU presentation.
    native_x11_mode_pending:Option<(u64,GpuRect,Option<GpuRect>,bool)>,
    native_x11_mode_inflight:Option<(u64,Option<GpuRect>,bool)>,
    shm:ShmState,
    // No linux-dmabuf global exists unless the isolated QEMU bridge has
    // independently acquired a real, active libseat-owned GBM/EGL renderer.
    dmabuf:DmabufState,
    client_dmabuf_global:Option<DmabufGlobal>,
    client_dmabuf_epochs:melania_native::native_presentation_guard::DmabufEpochs<ObjectId>,
    explicit_syncobj:Option<DrmSyncobjState>,
    explicit_acquires:Vec<(Client,WaylandAcquireGate,Instant)>,
    explicit_release:Option<(wl_buffer::WlBuffer,DrmSyncPoint)>,
    explicit_sync_error:Option<String>,
    explicit_release_count:u64,
    client_dmabuf_renderer:Option<GlesRenderer>,
    // Hold wl_buffer + imported texture together until client destruction
    // or *permanent* seat revocation; never leave EGL image FDs after close.
    client_dmabuf_imports:Vec<(wl_buffer::WlBuffer,GlesTexture)>,
    direct_gpu_sender:Option<std::sync::mpsc::SyncSender<melania_native::continuous_kms_stream::DirectGpuFrame>>,
    direct_gpu_pending:Option<(u64,DirectGpuUpdate)>,
    direct_gpu_clients:GpuClientQueue<WlSurface,wl_buffer::WlBuffer>,
    // Only waiting SHM sources live here. Transfer ownership (not a copy)
    // to the typed presenter channel when the common queue activates.
    candidate_copy:Option<(PresentationToken,std::sync::mpsc::SyncSender<
        melania_native::native_mode_preview::QemuModeClientFrame>)>,
    candidate_callback:Option<(PresentationToken,WlSurface,WlCallback)>,
    candidate_observed:Option<(PresentationToken,WlSurface,std::sync::mpsc::SyncSender<PresentationToken>)>,
    direct_gpu_shm_waiting:Vec<(wl_buffer::WlBuffer,melania_native::owned_shm::RetainedShmPixels,Option<(i32,i32)>)>,
    direct_gpu_shm_inflight:Option<wl_buffer::WlBuffer>,
    direct_gpu_layout:RetainedGpuLayout,
    // Speculative XDG updates live in direct_gpu_layout. An ordinary
    // multihead pointer only hits the last matching real KMS scene.
    confirmed_multihead_pointer_layout:ConfirmedPointerScene,
    absolute_output_names:Option<AbsoluteOutputNames>,
    absolute_output_devices:AbsoluteOutputDevices,
    direct_gpu_move_inflight:Option<(u64,i32,i32)>,
    persistent_xdg_resize_receipt:Option<(u64,Serial,GpuRect,&'static str)>,
    direct_gpu_visibility_inflight:Option<(u64,bool)>,
    direct_gpu_raise_inflight:Option<u64>,
    direct_gpu_selected:Option<u64>,
    gpu_forwarded_left:Option<WlSurface>,
    gpu_resize_pending:Option<(WlSurface,Serial,GpuRect,bool)>,
    gpu_resize_latest:Option<(u64,GpuRect,bool)>,
    gpu_restore_rects:std::collections::BTreeMap<u64,GpuRect>,
    // Mode to publish in the next XDG configure; geometry still waits for
    // the actual acknowledged, correctly-sized buffer and KMS presentation.
    gpu_managed_configure:Option<(u64,bool)>,
    gpu_visibility_queue:std::collections::BTreeMap<u64,bool>,
    gpu_forwarded_keys:BTreeSet<u32>,
    direct_gpu_slots:std::collections::BTreeSet<u64>,
    direct_gpu_removal_inflight:Option<u64>,
    direct_gpu_removal_queue:GpuRemovalQueue,
    // GTK4's GDK Wayland backend requires wl_data_device_manager even
    // before it creates its first layer-shell window. This is a protocol
    // global, NOT proof of native clipboard/DnD integration or login.
    data_device:DataDeviceState,
    // Smithay primary selection (highlight + middle-click paste) is scoped to
    // the real keyboard-focus client and cleared on seat/device revocation.
    primary_selection:PrimarySelectionState,
    // Focus clipboard offers on real client ownership within this Wayland display.
    display_handle:DisplayHandle,
    output:Output,
    output_manager:OutputManagerState,
    // These globals are absent in the normal bridge; only the fixed-size,
    // one-output direct SHM proof can publish a matching 150% viewport.
    fractional_qemu:Option<(u32,FractionalScaleManagerState,ViewporterState)>,
    multihead_fractional:Option<(FractionalScaleManagerState,ViewporterState)>,
    verified_shm_outputs:Option<DirectOutputLayout>,
    presented_output_membership:NativeOutputMembership,
    retired_output_globals:melania_native::native_surface_output_wire::DeferredOutputGlobalRetirement<GlobalId>,
    pixel_probe:bool,
    pixel_ready:bool,
    live_stream:bool,
    frame_callbacks_probe:bool,
    frame_callback_count:u32,
    render_scheduler:RenderScheduler,
    continuous_redraw:ContinuousRedraw,
    continuous_pending:Option<PlannedSceneFrame>,
    // Opt-in, disposable QEMU continuous renderer; the legacy proof is intact.
    continuous_kms_mode:bool,
    // Strictly disposable QEMU mode: continue dispatching damage until a
    // real SIGINT/SIGTERM, then drain ACKs and restore the owned CRTC.
    persistent_kms_mode:bool,
    installed_renderer_transport:bool,
    installed_scale_frame_fence:bool,
    installed_display_lock_experiment:bool,
    installed_display_transaction_busy:bool,
    installed_display_lock_pending:Option<PendingDisplayProtection>,
    installed_withdrawal_parked:bool,
    installed_withdrawal_shell_drain:Option<InstalledWithdrawalShellDrain>,
    installed_withdrawal_app_drain:Option<InstalledWithdrawalAppDrain>,
    installed_reconnect_eligible:bool,
    installed_x11_topology_experiment:bool,
    installed_scale_last_frame:Option<melania_native::native_frame_order::FrameIdentity>,
    persistent_shutdown_requested:bool,
    persistent_shutdown_signal:Arc<AtomicBool>,
    continuous_worker:Option<ContinuousKmsWorker>,
    // Keep one pending wl_shm buffer per real client surface, not globally.
    continuous_inflight:Option<ContinuousFlight>,
    // Stage89: the token is minted at worker enqueue time. A frame ACK
    // after libseat/VT revocation must never release clients or callbacks.
    continuous_presentation_token:Option<PresentationToken>,
    // A Wayland callback cannot return a transport error to the main loop.
    // Preserve the first fatal submission failure until the owner rolls back.
    continuous_submission_failure:melania_native::native_submission_failure::SubmissionFailure,
    native_presentation_guard:NativePresentationGuard,
    continuous_client_ledger:ClientCommitLedger<WlSurface,wl_buffer::WlBuffer>,
    continuous_frame_count:u64,
    copied_ack_trace:Option<Vec<(u64,u64,u64)>>,
    continuous_frame_target:u64,
    continuous_reopen_mode:bool,
    continuous_close_frame_presented:bool,
    continuous_reopen_frame_presented:bool,
    continuous_two_window_presented:bool,
    multi_window_mode:bool,
    async_kms_mode:bool,
    drag_redraw_mode:bool,
    close_redraw_mode:bool,
    close_frame_presented:bool,
    reopen_redraw_mode:bool,
    reopen_frame_presented:bool,
    presented_layout_generation:u64,
    // Store proof of a successful KMS presentation separately from the
    // current scene: a client may destroy its toplevel after the frame ACK.
    drag_frame_presented:bool,
    two_window_frame_presented:bool,
    async_stream:Option<AsyncKmsWorker>,
    async_pending:Option<PendingAsyncFrame>,
    multi_scene:MultiWindowScene,
    // Stage53 is opt-in within disposable QEMU. The original two fixed
    // window scene and its verified KMS experiments remain unchanged.
    dynamic_window_mode:bool,
    dynamic_scene:DynamicWindowScene,
    // Only the KMS-confirmed owned CPU image is eligible for damage-based
    // repaint. Ownership returns from the transport worker after the real
    // CRTC/FB_ID ACK; no duplicate full-frame staging Vec is retained.
    dynamic_confirmed_frame:Option<Vec<u8>>,
    // Explicit, VM-only xdg_toplevel configure/ack resize protocol.
    // Unrelated nested Wayland applications use their existing policy.
    dynamic_xdg_resize_mode:bool,
    // Real QMP tablet drag AFTER xdg resize; needs one compositor-only KMS frame.
    dynamic_pointer_proof_mode:bool,
    dynamic_toplevels:Vec<ToplevelSurface>,
    // Opt-in VM-only bridge of real xdg_toplevel requests to Stage77.
    managed_xdg_mode:bool,
    managed_windows:Vec<(WlSurface,ManagedWindow)>,
    // Explicit QEMU opt-in: one output/workspace until native multi-output exists.
    auto_tiling:AutoTiling,
    auto_tile_keys:AutoTileKeyHandler,
    tile_swap_keys:TileSwapKeyHandler,
    // Guest opt-in: real owned wl_shm tab visibility; no host login impact.
    tab_stack_mode:bool,
    tab_groups:TabGroups,
    tab_resize_transaction:TabResizeTransaction,
    combined_tab_tiling_mode:bool,
    tab_resize_started_at:Option<Instant>,
    // Owned group images are staged until all XDG roles have ACKed and
    // committed their new correctly sized client-owned buffers.
    tab_resize_images:Vec<WindowBatchUpdate>,
    tab_keys:TabKeyHandler,
    // A configure alone is not a displayed resize: wait for the matching
    // wl_shm client image before changing the retained KMS scene.
    managed_pending_sizes:Vec<(WlSurface,(usize,usize))>,
    // A top/left edge moves only with the matching new client buffer.
    managed_pending_resize:Vec<(WlSurface,WindowRect)>,
    // Configured xdg_popup children; only ACKed client pixels enter KMS.
    // Parent identity is retained to follow real parent drags/destroy.
    native_popup_roles:Vec<(PopupSurface,WlSurface)>,
    // XDG popup.grab is scoped to a real seat/button serial. The stack is
    // limited by native_popup_roles (8) and never grants a DRM/login permit.
    grabbed_popup_roles:Vec<WlSurface>,
    last_popup_press:Option<(WlSurface,Serial)>,
    suppressed_popup_button:Option<u32>,
    window_interaction:WindowInteraction,
    keyboard_window_cycle:KeyboardWindowCycle,
    snap_keys:SnapKeyHandler,
    popup_escape_held:bool,
    // One-shot move authorization minted from a real libinput left click,
    // scoped to its Wayland surface and the exact wl_pointer button serial.
    last_xdg_press:Option<(WlSurface,Serial)>,
    focus_follows_pointer_mode:bool,
    pointer_buttons_held:BTreeSet<u32>,
    known_window_surfaces:WindowSlots<WlSurface>,
    stream:Option<UnixStream>,
    pixel_frame_count:u8,
    pixel_frame_target:u8,
    xdg_shell: XdgShellState,
    layer_shell: WlrLayerShellState,
    // Real wlr-layer wl_shm is opt-in in a disposable QEMU guest only.
    layer_pixels_mode:bool,
    retained_panel_probe_enabled:bool,
    native_shell_child_pid:Option<u32>,
    native_shell_bootstrap_painted:bool,
    native_desktop_child_pid:Option<u32>,
    native_desktop_bootstrap_painted:bool,
    native_desktop_pointer_fixture:bool,
    native_start_fixture:bool,
    native_start_search_fixture:bool,
    native_start_settings_fixture:bool,
    native_start_search_held:Option<u32>,
    native_start_left_device:Option<String>,
    native_desktop_right_device:Option<String>,
    retained_panel_probe:[Option<RetainedPanelProbe>;RetainedShellSurface::COUNT],
    retained_next_role:usize,
    retained_ticket:Option<(usize,u64,PlannedSceneFrame)>,
    // Five named GTK surfaces are accepted only in the explicit QEMU opt-in.
    gtk_layer_mode:bool,
    // Stage84 is a separate, strictly QEMU-only real GTK -> wl_shm -> DRM proof.
    real_gtk_pixel_kms_mode:bool,
    layer_surfaces:Vec<(String,WlrLayerSurface)>,
    xdg_toplevel_count: u32,
    layer_surface_count: u32,
    seats: SeatState<Self>,
    seat: Seat<Self>,
    focused: Option<WlSurface>,
    pointer_position: Point<f64,Logical>,
    lifecycle: NativeLifecycle,
    // Real libseat/udev seat monitor. Any DRM topology change permanently
    // revokes this QEMU resource generation until a fresh acquisition.
    gpu_watch:NativeGpuWatch,
    delivered_keys: u32,
    lock_input_probe:bool,
    live_lock_hold:Option<LiveLockSender>,
    lock_wire_manager:Option<SessionLockManagerState>,
    lock_wire_pending:Option<SessionLocker>,
    lock_wire_surface:Option<LockSurface>,
    lock_wire_requested_at:Option<Instant>,
    lock_wire_finished_at:Option<Instant>,
    lock_wire_error:bool,
    lock_input:melania_native::session_lock::SessionLock,
    session_reauth:melania_native::session_lock::SessionReauth,
    qemu_prompt_keyboard:Option<melania_native::session_lock::QemuPromptKeyboard>,
    qemu_prompt_auth:bool,
    qemu_lock_shortcut:bool,
    installed_lock:Option<melania_native::session_lock::InstalledSessionLockController>,
    installed_lock_gesture:melania_native::native_lock_gesture::InstalledLockGesture,
    installed_lock_layout:Option<String>,
    installed_lock_primary:Option<u32>,
    installed_lock_focus:Option<WlSurface>,
    qemu_lock_gesture:melania_native::native_lock_gesture::NativeLockGesture,
    qemu_prompt_submission:Option<melania_native::native_wake_auth::Password>,
    blocked_keys:u32,
    blocked_buttons:u32,
    // Only the disposable QEMU Stage87 experiment tracks one Super key.
    // Any intervening key press cancels the standalone-press shortcut.
    qemu_start_super_down:Option<u32>,
    delivered_buttons: u32,
    delivered_motions: u32,
    delivered_scroll_frames: u32,
}

fn xdg_resize_direction(edge:xdg_toplevel::ResizeEdge)->Option<ResizeDirection>{
    use xdg_toplevel::ResizeEdge as Edge;
    Some(match edge {
        Edge::Top=>ResizeDirection::Top,
        Edge::Bottom=>ResizeDirection::Bottom,
        Edge::Left=>ResizeDirection::Left,
        Edge::Right=>ResizeDirection::Right,
        Edge::TopLeft=>ResizeDirection::TopLeft,
        Edge::TopRight=>ResizeDirection::TopRight,
        Edge::BottomLeft=>ResizeDirection::BottomLeft,
        Edge::BottomRight=>ResizeDirection::BottomRight,
        _=>return None,
    })
}

// A client-provided serial alone is never permission to move another window.
// Consume even an incorrect/replayed token; no request may reuse a click.
fn take_xdg_pointer_press<T:PartialEq>(
    token:&mut Option<(T,Serial)>, surface:&T, serial:Serial,
)->bool {
    token.take().is_some_and(|(pressed,issued)|&pressed==surface && issued==serial)
}

struct PendingAsyncFrame {
    client:Option<(WlSurface,wl_buffer::WlBuffer)>,
    layout_generation:u64,
    ticket:FrameTicket,
    ordinal:u8,
}

/// Send wl_surface.frame completions only after the KMS presenter has
/// acknowledged that client-owned pixels actually reached the VM CRTC.
/// Traverse subsurfaces so a client does not stall an animated surface tree.
// A toplevel role request cannot present old pixels at a new geometry.
// The actual imported wl_shm buffer must satisfy the last configure size.
fn accepts_managed_role_buffer(expected:Option<(usize,usize)>,actual:(usize,usize))->bool {
    expected.is_none_or(|size|size==actual)
}

fn complete_presented_frame(surface:&WlSurface,elapsed_ms:u32)->u32 {
    let mut delivered=0u32;
    with_surface_tree_downward(
        surface,(),
        |_,_,&()|TraversalAction::DoChildren(()),
        |_,attributes,&()|{
            for callback in attributes.cached_state.get::<SurfaceAttributes>()
                .current().frame_callbacks.drain(..) {
                callback.done(elapsed_ms);
                delivered=delivered.saturating_add(1);
            }
        },
        |_,_,&()|true,
    );
    delivered
}

impl BridgeState {
    // Stage43: observe the *actual* scene changes in the QEMU Wayland
    // event loop. The stable ordinal-based KMS presenter remains unchanged;
    // this second, generation-based ledger audits its real ACKs before any
    // wl_surface.frame callback or buffer.release is emitted.
    fn note_scene_change(&mut self) {
        if self.async_kms_mode || self.continuous_kms_mode {
            let generation=if self.dynamic_window_mode {
                self.dynamic_scene.generation()
            } else {
                self.multi_scene.layout_generation()
            };
            self.continuous_redraw.scene_changed(generation);
        }
    }

    // Stage88: a real keyboard focus may only follow a committed GTK4 Start
    // wl_shm buffer, not a mere layer-shell configure or a QMP host marker.
    // This remains opt-in for the disposable native QEMU compositor.
    fn refresh_qemu_gtk_start_focus(&mut self,surface:&WlSurface,on_screen:bool) {
        if !self.real_gtk_pixel_kms_mode ||
           std::env::var("MELANIA_NATIVE_GTK_START_FOCUS")
               .as_deref()!=Ok("YES_QEMU_VM") {
            return;
        }
        if on_screen {
            // A new GTK Start wl_shm commit may arrive after a libseat pause
            // or a fatal DRM epoch. Never resurrect keyboard focus then:
            // this is the same epoch boundary enforced by SeatHandler.
            if !self.lifecycle.seat_active() ||
                self.native_presentation_guard.permanently_revoked() {
                eprintln!("MELANIA_NATIVE_GTK_START_FOCUS_DENIED_INACTIVE_EPOCH=true");
                return;
            }
            if self.focused.as_ref()==Some(surface) {return;}
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let target=self.native_keyboard_target(Some(surface.clone()));
            keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
            self.focused=Some(surface.clone());
            println!("MELANIA_NATIVE_GTK_START_REAL_KEYBOARD_FOCUS=true");
        } else if self.focused.as_ref()==Some(surface) {
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            keyboard.set_focus(self,None,SERIAL_COUNTER.next_serial());
            self.focused=None;
            println!("MELANIA_NATIVE_GTK_START_KEYBOARD_FOCUS_RELEASED=true");
        }
        let _=std::io::stdout().flush();
    }

    // Stage46: in this isolated mode ContinuousRedraw is authoritative.
    // All DRM socket writes and ACK reads happen off the Smithay thread.
    fn submit_continuous_frame(&mut self)->Result<(),Box<dyn Error>> {
        self.continuous_submission_failure.check()?;
        let result=self.try_submit_continuous_frame();
        if let Err(error)=&result {
            self.continuous_submission_failure.record(error.to_string());
        }
        result
    }

    // calloop can deliver input after the signal handler fires but before
    // the outer loop enters its drain. Use the same latch at work admission.
    // Once a job has been admitted, drain still requires its real KMS ACK.
    fn persistent_stop_pending(&self)->bool {
        self.persistent_shutdown_requested || self.persistent_shutdown_signal.load(Ordering::Relaxed)
    }

    fn stage_direct_output_membership(&self,slot:u64,update:&DirectGpuUpdate)
        ->Result<Option<DirectOutputMembershipUpdate>,Box<dyn Error>> {
        let Some(outputs)=self.verified_shm_outputs.as_ref() else {return Ok(None);};
        let client_buffer=matches!(update,DirectGpuUpdate::Shm(_)|DirectGpuUpdate::ShmResize{..}|DirectGpuUpdate::ShmLogical{..});
        if !client_buffer && !matches!(update,DirectGpuUpdate::Move{..}|DirectGpuUpdate::Visibility{..}) {
            return Ok(None);
        }
        let Some(role)=self.known_window_surfaces.get(slot) else {return Ok(None);};
        let before=self.presented_output_membership.assignment(role);
        if !client_buffer && before.is_none() {return Ok(None);}
        let rect=self.direct_gpu_layout.geometry(slot).ok_or("missing submitted direct SHM placement")?;
        let assignment=if self.direct_gpu_layout.is_visible(slot)==Some(true) {
            outputs.assignment(rect,before.and_then(|route|route.preferred.map(|(head,_)|head)))?
        } else { SurfaceOutputAssignment::default() };
        if before==Some(&assignment) || (before.is_none() && assignment.entered.is_empty()) {
            return Ok(None);
        }
        if before.is_none() && self.fractional_qemu.is_some() &&
            ((rect.width,rect.height)!=(360,224) || self.presented_output_membership.mapped_count()>=2) {
            return Err("fractional SHM submission geometry does not match the fixed viewport".into());
        }
        Ok(Some(DirectOutputMembershipUpdate{
            role:role.clone(),slot,assignment,client_buffer,first:before.is_none(),
        }))
    }

    fn publish_direct_output_membership(&mut self,update:DirectOutputMembershipUpdate)
        ->Result<(),Box<dyn Error>> {
        if self.known_window_surfaces.get(update.slot)!=Some(&update.role) || !update.role.is_alive() {
            // Legitimate closing of a role while its old frame was in flight
            // never grants membership to a replacement or dead object.
            return Ok(());
        }
        let preferred=update.assignment.preferred;
        let heads=update.assignment.entered.len();
        self.presented_output_membership.publish_confirmed(&update.role,update.assignment)?;
        let slot=update.slot;
        println!("MELANIA_NATIVE_DIRECT_SHM_MEMBERSHIP_ACK slot={slot} heads={heads}");
        if update.first {
            let (connector,scale)=preferred.ok_or("first presented SHM membership has no head")?;
            println!("MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot={slot} connector={connector} scale120={}",scale.numerator());
            if self.fractional_qemu.is_some() {
                println!("MELANIA_NATIVE_FRACTIONAL_SHM_KMS_ENTER={slot} logical=240x149 physical=360x224 scale120=180");
            }
        }
        Ok(())
    }

    /// A scale transaction fences *sampling*, not client commits. A
    /// live toolkit may enqueue a same-sized repaint while the worker is
    /// awaiting the bridge's independently verified KMS receipt. Waiting
    /// for the whole queue to drain would deadlock against this fence.
    fn installed_scale_deferred_shm_is_safe(&self)->bool {
        self.installed_scale_frame_fence &&
            self.continuous_inflight.is_none() && self.continuous_pending.is_none() &&
            self.continuous_client_ledger.waiting_len()==0 &&
            self.direct_gpu_pending.is_none() && self.direct_gpu_shm_inflight.is_none() &&
            self.direct_gpu_removal_queue.is_empty() && self.direct_gpu_removal_inflight.is_none() &&
            self.direct_gpu_move_inflight.is_none() && self.direct_gpu_raise_inflight.is_none() &&
            self.direct_gpu_visibility_inflight.is_none() &&
            self.direct_gpu_clients.waiting_len()==self.direct_gpu_shm_waiting.len() &&
            self.direct_gpu_clients.fenced_waiting_matches(|surface,buffer|{
                if !surface.is_alive() || !buffer.is_alive() ||
                    self.presented_output_membership.assignment(surface).is_none() {
                    return false;
                }
                let Some(slot)=self.known_window_surfaces.id_of(surface) else {return false;};
                if slot<=2 || !self.direct_gpu_slots.contains(&slot) {return false;}
                let Some(rect)=self.direct_gpu_layout.geometry(slot) else {return false;};
                let mut sources=self.direct_gpu_shm_waiting.iter().filter(|(known,_,_)|known==buffer);
                let Some((_,source,logical))=sources.next() else {return false;};
                sources.next().is_none() &&
                    logical.unwrap_or_else(||source.dimensions())==(rect.width,rect.height)
            })
    }

    fn try_submit_continuous_frame(&mut self)->Result<(),Box<dyn Error>> {
        if !self.continuous_kms_mode || self.continuous_inflight.is_some()
            || self.installed_scale_frame_fence || self.persistent_stop_pending() {
            return Ok(());
        }
        // Preserve the actual KMS retirement of existing work, but admit no
        // new ordinary scene while the lock request owns the output path.
        if self.lock_input.input_blocked() {return Ok(());}
        // A fresh frame must originate from the currently active libseat
        // generation. An automatic seat resume never re-arms old GPU state.
        let presentation_token=self.native_presentation_guard
            .ticket(self.lifecycle.seat_active())
            .ok_or("native KMS frame blocked: libseat presentation revoked")?;
        // Stage86 is a bounded *three-frame* VM proof. GTK may repaint the
        // taskbar more than once after frame two, before its Start layer is
        // mapped. Do not consume the third KMS slot with another taskbar-only
        // frame: wait until Smithay actually owns the Start wl_shm surface.
        // Once the third CRTC ACK has arrived, never submit a fourth frame
        // into the deliberately terminating DRM receiver.
        if self.real_gtk_pixel_kms_mode {
            let start_proof=std::env::var("MELANIA_NATIVE_REAL_GTK_START_KMS")
                .as_deref()==Ok("YES_QEMU_VM");
            if self.continuous_frame_count>=self.continuous_frame_target ||
                (start_proof && self.continuous_frame_count>=2 &&
                 !self.layer_surfaces.iter().any(|(name,role)|{
                     name=="melania-start" &&
                     self.known_window_surfaces.get(2)==Some(role.wl_surface())
                 })) {
                return Ok(());
            }
        }
        // Persistent mode serializes each queued role removal into its own
        // scene generation. Existing finite proof scheduling is unchanged.
        if self.persistent_kms_mode && self.direct_gpu_sender.is_some() &&
            self.direct_gpu_pending.is_none() {
            if let Some(slot)=self.direct_gpu_removal_queue.pop() {
                if !self.known_window_surfaces.is_retiring(slot) {
                    return Err("queued GPU removal lost reserved role".into());
                }
                self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Remove));
                self.multi_scene.note_external_gpu_frame();
                self.note_scene_change();
            }
        }
        if self.persistent_gpu_resize() && self.direct_gpu_pending.is_none() {
            // Do not hide a surface while its configure is awaiting a
            // resized buffer. Other windows may still change visibility.
            let eligible=self.gpu_visibility_queue.iter().find(|(slot,_)|
                self.known_window_surfaces.get(**slot).is_some_and(|surface|
                    !self.gpu_resize_pending.as_ref().is_some_and(|(role,_,_,_)|role==surface) &&
                    !self.native_x11_resize.as_ref().is_some_and(|(role,_,_)|role==surface)))
                .map(|(slot,visible)|(*slot,*visible));
            if let Some((slot,visible))=eligible {
                self.gpu_visibility_queue.remove(&slot);
                if self.direct_gpu_layout.set_visible(slot,visible)==Ok(true) {
                    if !visible {
                        if self.window_interaction.active_key()==Some(slot) {self.window_interaction.cancel();}
                        if let Some(surface)=self.known_window_surfaces.get(slot).cloned() {
                            if self.last_xdg_press.as_ref().is_some_and(|(role,_)|role==&surface) {
                                self.last_xdg_press=None;
                            }
                            if self.focused.as_ref()==Some(&surface) {
                                let keyboard=self.seat.get_keyboard().expect("keyboard");
                                keyboard.set_focus(self,None,SERIAL_COUNTER.next_serial());
                                self.focused=None;
                            }
                            let pointer=self.seat.get_pointer().expect("pointer");
                            let point=self.pointer_position;
                            let target=self.pointer_target(point);
                            pointer.motion(self,target,&MotionEvent{location:point,
                                serial:SERIAL_COUNTER.next_serial(),time:0});
                            pointer.frame(self);
                        }
                    }
                    self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Visibility{visible}));
                    self.multi_scene.note_external_gpu_frame();
                    self.note_scene_change();
                }
            }
        }
        // Once a reconfigured shell layer has supplied its fresh
        // acknowledged pixels, admit that bounded reflow job ahead of
        // ordinary application redraws. Do not block applications while
        // waiting for an absent client buffer, and never bypass removal
        // or the active presentation/lock/fence checks above.
        if self.direct_gpu_pending.is_none() {
            for offset in 0..self.retained_panel_probe.len() {
                let index=(self.retained_next_role+offset)%self.retained_panel_probe.len();
                let Some(layer)=self.retained_panel_probe[index].as_mut() else {continue;};
                let Some((_,serial,extent))=layer.reflow_pending else {continue;};
                if layer.inflight.is_some() || layer.pending.is_none(){continue;}
                if layer.destroyed || !layer.mapped ||
                    layer.configure!=Some((serial,extent)) || layer.acknowledged!=Some(extent) ||
                    self.known_window_surfaces.get(layer.slot)!=Some(layer.surface.wl_surface()) ||
                    !layer.pending.as_ref().is_some_and(|(_,flight)|matches!(flight,
                        RetainedPanelFlight::Pixels(source,_,area) if source.is_alive() &&
                            (area.rect.width,area.rect.height)==extent)) {
                    return Err("prioritized reflow lacks the exact fresh acknowledged layer buffer".into());
                }
                let (update,flight)=layer.pending.take().expect("checked fresh reflow buffer");
                let slot=layer.slot;
                self.direct_gpu_pending=Some((slot,update));
                layer.inflight=Some(flight);
                self.retained_next_role=(index+1)%self.retained_panel_probe.len();
                println!("MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_PRIORITY slot={slot}");
                self.multi_scene.note_external_gpu_frame();
                self.note_scene_change();
                break;
            }
        }
        if self.persistent_kms_mode && self.direct_gpu_sender.is_some() &&
            self.direct_gpu_pending.is_none() {
            if let Some((surface,buffer))=self.direct_gpu_clients.activate_next() {
                let (update,width,height,logical_shm)=if let Some(index)=self.direct_gpu_shm_waiting.iter()
                    .position(|(known,_,_)|known==&buffer) {
                    if self.direct_gpu_shm_inflight.is_some() {
                        return Err("persistent SHM sampling receipt collision".into());
                    }
                    let (_,source,logical)=self.direct_gpu_shm_waiting.remove(index);
                    let (width,height)=logical.unwrap_or_else(||source.dimensions());
                    self.direct_gpu_shm_inflight=Some(buffer.clone());
                    (DirectGpuUpdate::Shm(source),width,height,logical.is_some())
                } else {
                    if !self.client_dmabuf_epochs.admits(&buffer.id(),Some(presentation_token)) {
                        return Err("queued GPU buffer belongs to a revoked or unknown lease".into());
                    }
                    let dmabuf=smithay::wayland::dmabuf::get_dmabuf(&buffer)
                        .map_err(|_|"queued GPU client has no DMA-BUF")?.clone();
                    if !self.client_dmabuf_imports.iter().any(|(known,_)|known==&buffer) {
                        return Err("queued GPU client lost EGL import".into());
                    }
                    let size=dmabuf.size();
                    (DirectGpuUpdate::Buffer(dmabuf),size.w,size.h,false)
                };
                let slot=self.known_window_surfaces.register(surface.clone())
                    .map_err(|_|"persistent GPU surface registry full")?;
                let xdg_resize=self.gpu_resize_pending.as_ref().and_then(|(role,serial,rect,acked)|
                    (role==&surface && *acked && (width,height)==(rect.width,rect.height))
                        .then_some((*serial,*rect)));
                let target=xdg_resize.map(|(_,rect)|rect);
                let x11_target=self.native_x11_resize.as_ref().and_then(|(role,rect,_)|
                    (role==&surface && (width,height)==(rect.width,rect.height)).then_some(*rect));
                let update=if let Some(rect)=target.or(x11_target) {
                    self.direct_gpu_layout.commit_resize(slot,rect,width,height)?;
                    if target.is_some() {self.gpu_resize_pending=None;}
                    if x11_target.is_some() {self.native_x11_resize=None;}
                    match update {
                        DirectGpuUpdate::Buffer(buffer)=>DirectGpuUpdate::Resize{buffer,rect},
                        DirectGpuUpdate::Shm(source)=>DirectGpuUpdate::ShmResize{source,rect},
                        _=>return Err("unexpected queued resize buffer".into()),
                    }
                } else {
                    let (rect,initial_output)=if let Some(outputs)=self.verified_shm_outputs.as_ref()
                        .filter(|known|known.legacy_physical_scale.is_none()) {
                        let launch_output=if self.native_start_settings_fixture &&
                            self.direct_gpu_layout.geometry(slot).is_none() &&
                            surface.client().and_then(|client|
                                client.get_data::<BridgeClientState>().and_then(|data|data.kernel_peer_pid))
                                .is_some_and(|pid|std::fs::read_link(format!("/proc/{pid}/exe")).ok().as_deref()==
                                    Some(std::path::Path::new("/mnt/melania-native-package/melania-settings")))
                        {
                            Some(self.current_start_panel_geometry()
                                .ok_or("Settings activation lost its confirmed launch output")?.0)
                        } else {None};
                        let rect=self.direct_gpu_layout.place_multihead_buffer_on(
                            slot,width,height,outputs.layout.outputs(),launch_output)?;
                        (rect,launch_output)
                    } else {
                        (self.direct_gpu_layout.update_buffer(slot,width,height)?,None)
                    };
                    // Preserve the same launch-output selection in the
                    // worker ticket even at integer (1:1) buffer scale.
                    if logical_shm || initial_output.is_some() {
                        let DirectGpuUpdate::Shm(source)=update else {return Err("logical SHM source changed type".into());};
                        DirectGpuUpdate::ShmLogical{source,rect,initial_output}
                    } else {update}
                };
                // Only the exact selected update enters the ACK ledger.
                // Other clients remain in the bounded sampling queue.
                if !matches!(self.continuous_client_ledger.stage(surface,buffer),Ok(None)) {
                    return Err("persistent GPU client receipt ledger collision".into());
                }
                if let Some((serial,rect))=xdg_resize {
                    // The matching Wayland ACK and resized client buffer are
                    // prerequisites; publish only after this frame's KMS ACK.
                    let transport=if matches!(&update,DirectGpuUpdate::ShmResize{..}) {
                        "shm"
                    } else {"dmabuf"};
                    self.persistent_xdg_resize_receipt=Some((slot,serial,rect,transport));
                }
                self.direct_gpu_slots.insert(slot);
                self.direct_gpu_pending=Some((slot,update));
                self.multi_scene.note_external_gpu_frame();
                self.note_scene_change();
            }
        }
        if self.direct_gpu_pending.is_none() {
            for offset in 0..self.retained_panel_probe.len() {
                let index=(self.retained_next_role+offset)%self.retained_panel_probe.len();
                let Some(layer)=self.retained_panel_probe[index].as_mut() else {continue;};
                if layer.inflight.is_some(){continue;}
                let Some((update,flight))=layer.pending.take() else {continue;};
                self.direct_gpu_pending=Some((layer.slot,update));
                layer.inflight=Some(flight);
                self.retained_next_role=(index+1)%self.retained_panel_probe.len();
                self.multi_scene.note_external_gpu_frame();
                self.note_scene_change();
                break;
            }
        }
        // A retained shell update is GPU work even when no application
        // submitted a buffer this cycle. Only declare the direct renderer
        // idle after all of its producers have had a chance to stage work.
        if self.persistent_kms_mode && self.direct_gpu_sender.is_some() &&
            self.direct_gpu_pending.is_none() {
            return Ok(());
        }
        let Some(planned)=self.continuous_redraw.next_frame() else {return Ok(());};
        let generation=if self.dynamic_window_mode {
            self.dynamic_scene.generation()
        } else {
            self.multi_scene.layout_generation()
        };
        if planned.generation!=generation {
            self.continuous_redraw.failed(planned);
            return Err("continuous KMS scene changed during planning".into());
        }
        if let Some((slot,dmabuf))=self.direct_gpu_pending.take() {
            let removal=matches!(&dmabuf,DirectGpuUpdate::Remove);
            // Do not submit a removal of an identity that is already free
            // for reuse. The real, matched worker receipt is its only release.
            if removal && !self.known_window_surfaces.is_retiring(slot) {
                self.continuous_redraw.failed(planned);
                return Err("GPU removal submitted without reserved role slot".into());
            }
            let movement=match &dmabuf {DirectGpuUpdate::Move{x,y}=>Some((slot,*x,*y)),_=>None};
            let visibility=match &dmabuf {DirectGpuUpdate::Visibility{visible}=>Some((slot,*visible)),_=>None};
            let raise=matches!(&dmabuf,DirectGpuUpdate::Raise).then_some(slot);
            let mode_ready=self.native_x11_mode_pending.as_ref().is_some_and(|(id,target,_,_)|
                *id==slot && self.direct_gpu_layout.geometry(slot)==Some(*target) &&
                matches!(&dmabuf,DirectGpuUpdate::Move{..}|DirectGpuUpdate::Resize{..}|DirectGpuUpdate::ShmResize{..}));
            let membership=self.stage_direct_output_membership(slot,&dmabuf)?;
            let multihead_geometry=self.verified_shm_outputs.as_ref()
                .filter(|known|known.legacy_physical_scale.is_none())
                .map(|_|self.confirmed_multihead_pointer_layout.stage(&self.direct_gpu_layout));
            let output_flight=(membership.is_some() || multihead_geometry.is_some())
                .then_some(DirectOutputFlight{membership,multihead_geometry});
            let retained_index=self.retained_panel_probe.iter().position(|layer|
                layer.as_ref().is_some_and(|layer|layer.slot==slot && layer.inflight.is_some()));
            if self.retained_ticket.is_some() {
                return Err("retained shell already has a submitted ticket".into());
            }
            let sent=self.direct_gpu_sender.as_ref().is_some_and(|sender|
                sender.try_send((planned,slot,dmabuf)).is_ok());
            if !sent {
                self.continuous_redraw.failed(planned);
                return Err("direct GPU presenter channel unavailable".into());
            }
            let submitted=self.continuous_worker.as_ref().is_some_and(|worker|
                worker.submit(ContinuousKmsJob{planned,pixels:Vec::new()}).is_ok());
            if !submitted {
                self.continuous_redraw.failed(planned);
                return Err("direct GPU ticket transport rejected".into());
            }
            self.continuous_presentation_token=Some(presentation_token);
            self.continuous_inflight=Some((
                planned,self.continuous_client_ledger.take_for_presentation(),output_flight
            ));
            self.retained_ticket=retained_index.map(|index|(index,slot,planned));
            self.direct_gpu_removal_inflight=if removal {Some(slot)} else {None};
            self.direct_gpu_move_inflight=movement;
            self.direct_gpu_visibility_inflight=visibility;
            self.direct_gpu_raise_inflight=raise;
            if mode_ready {
                let (id,_,restore,maximized)=self.native_x11_mode_pending.take().expect("matching X11 mode");
                self.native_x11_mode_inflight=Some((id,restore,maximized));
            }
            println!("MELANIA_NATIVE_DIRECT_GPU_TICKET_SUBMITTED={} generation={}",
                     planned.ticket.sequence,planned.generation);
            println!("MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED={} generation={}",
                     planned.ticket.sequence,planned.generation);
            let _=std::io::stdout().flush();
            return Ok(());
        }
        let composed=if self.dynamic_window_mode {
            if let Some(mut previous)=self.dynamic_confirmed_frame.take() {
                // The presenter owns the old baseline exclusively until
                // the verified ACK. A failed flip aborts safely; a newer
                // client commit cannot accidentally reuse unconfirmed pixels.
                self.dynamic_scene.composite_damaged_into(&mut previous)
                    .map(|_|previous).map_err(|_|"dynamic partial composition failed")
            } else {
                self.dynamic_scene.composite().map_err(|_|"dynamic scene failed")
            }
        } else {
            self.multi_scene.composite().map_err(|_|"fixed scene failed")
        };
        let pixels=match composed {
            Ok(pixels)=>pixels,
            Err(_)=>{
                self.continuous_redraw.failed(planned);
                return Err("continuous native scene composition failed".into());
            }
        };
        let Some(worker)=self.continuous_worker.as_ref() else {
            self.continuous_redraw.failed(planned);
            return Err("continuous QEMU KMS transport unavailable".into());
        };
        // Move, never clone, the complete scene into the bounded transport.
        // The exact allocation returns with its presentation receipt.
        if worker.submit(ContinuousKmsJob{planned,pixels}).is_err() {
            self.continuous_redraw.failed(planned);
            return Err("continuous QEMU KMS worker rejected frame".into());
        }
        self.continuous_presentation_token=Some(presentation_token);
        self.continuous_inflight=Some((
            planned,self.continuous_client_ledger.take_for_presentation(),None
        ));
        println!("MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED={} generation={}",
                 planned.ticket.sequence,planned.generation);
        let _=std::io::stdout().flush();
        Ok(())
    }

    fn poll_continuous_kms(&mut self)->Result<(),Box<dyn Error>> {
        // Never process even a valid-looking queued ACK after an error.
        self.continuous_submission_failure.check()?;
        if !self.continuous_kms_mode {return Ok(());}
        if self.native_presentation_guard
            .ticket(self.lifecycle.seat_active()).is_none() {
            return Err("native KMS ACK blocked after libseat/VT revocation".into());
        }
        let Some(worker)=self.continuous_worker.as_ref() else {return Ok(());};
        let reply=match worker.try_result() {
            Ok(Some(reply))=>reply,
            Ok(None)=>return Ok(()),
            Err(error)=>return Err(format!("continuous KMS worker disconnected: {error}").into()),
        };
        let (planned,clients,output_flight)=self.continuous_inflight.take()
            .ok_or("continuous KMS reply with no pending frame")?;
        let ticket=self.continuous_presentation_token.take()
            .ok_or("continuous KMS reply without a seat presentation token")?;
        if !self.native_presentation_guard.accepts(ticket,self.lifecycle.seat_active()) {
             self.continuous_redraw.failed(planned);
            return Err("stale native KMS ACK from revoked libseat generation".into());
        }
        if reply.planned!=planned {
             self.continuous_redraw.failed(planned);
            return Err("continuous QEMU KMS ACK ticket mismatch".into());
        }
        if let Err(error)=reply.status {
             self.continuous_redraw.failed(planned);
            return Err(format!("continuous KMS presentation rejected: {error}").into());
        }
        // The DRM receiver verifies the actual CRTC FB_ID before MLA1.
        if !self.continuous_redraw.presented(planned) {
             self.dynamic_confirmed_frame=None;
            return Err("continuous KMS stale ACK after seat/output transition".into());
        }
        if self.dynamic_window_mode {
            // The worker returned the exact submitted Vec. Only this
            // generation's successful real DRM receipt authorizes it
            // as the next damage-based scene baseline.
            self.dynamic_confirmed_frame=Some(reply.pixels);
        }
        // Stage59: a damage snapshot is retired only after the real KMS
        // CRTC FB_ID receiver verified this exact frame. A newer client
        // commit or pointer motion keeps its regions dirty for the successor.
        if self.dynamic_window_mode {
            self.dynamic_scene.confirm_presented_damage(planned.generation);
        }
        self.continuous_frame_count=self.continuous_frame_count.saturating_add(1);
        self.presented_layout_generation=planned.generation;
        if self.installed_renderer_transport {
            self.installed_scale_last_frame=Some(melania_native::native_frame_order::FrameIdentity::new(
                planned.ticket.epoch,planned.ticket.sequence,planned.generation));
        }
        self.confirm_retained_panel(planned)?;
        if let Some(trace)=self.copied_ack_trace.as_mut() {
            // Read only after acceptance of the real KMS receipt. This is
            // userspace receipt time, not scanout time or callback time.
            // A bad sample invalidates evidence, never the display path.
            if trace.len()<50 {
                let mut now=libc::timespec {tv_sec:0,tv_nsec:0};
                let ns=if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut now)}==0 {
                    u64::try_from(now.tv_sec).ok().and_then(|seconds|seconds.checked_mul(1_000_000_000))
                        .and_then(|seconds|seconds.checked_add(u64::try_from(now.tv_nsec).ok()?))
                        .unwrap_or(0)
                } else {0};
                trace.push((self.continuous_frame_count,planned.generation,ns));
            }
        }
        // Stage99: after a VERIFIED CRTC/connector ACK only, expose a
        // guest-local synchronization marker for the real Wayland client.
        // Unlike a protocol-only role ACK, frame 13/14 must have reached
        // the VM's physical display before the next IPC action is allowed.
        if std::env::var("MELANIA_NATIVE_MANAGED_MINIMIZE_QMP")
            .as_deref()==Ok("YES_QEMU_VM") &&
           matches!(self.continuous_frame_count,13|14) {
            let visible=self.continuous_frame_count==14;
            let first=self.known_window_surfaces.get(1)
                .ok_or("managed minimize lost the first real Wayland surface")?;
            let model=self.managed_windows.iter()
                .find(|(surface,_)|surface==first)
                .ok_or("managed minimize lost the first xdg role")?;
            if self.dynamic_scene.window_count()!=2 ||
               self.dynamic_scene.is_visible(1)!=Some(visible) ||
               self.dynamic_scene.is_visible(2)!=Some(true) ||
               (model.1.state()==WindowDisplayState::Minimized)==visible {
                return Err("managed minimize CRTC ACK has inconsistent retained window state".into());
            }
            let marker=format!("/run/melania-native-qemu/managed-minimize-frame{}-acked",
                self.continuous_frame_count);
            // Publish only a fully written, fsynced receipt after KMS ACK.
            // A reader must never race File::create() and mistake an empty
            // receipt for a failed DRM transition (seen in PR #274 QEMU).
            publish_verified_crtc_receipt(Path::new(&marker))?;
            println!("MELANIA_NATIVE_MANAGED_MINIMIZE_KMS_ACK={} visible={}",
                     self.continuous_frame_count,visible);
            let _=std::io::stdout().flush();
        }
        if self.dynamic_pointer_proof_mode && self.continuous_frame_count==12 {
            // Unique *post-ACK* signal: prior scenarios in this same QEMU
            // guest also present frame 12, so the host must not use a
            // generic ordinal to inject input into the wrong test.
            println!("MELANIA_NATIVE_DYNAMIC_POINTER_READY_AFTER_KMS12=true");
            std::io::stdout().flush()?;
        }
        if self.dynamic_pointer_proof_mode && self.continuous_frame_count==13 {
            let (x,y,width,height)=self.dynamic_scene.geometry(2)
                .ok_or("QMP pointer drag lost resized client B")?;
            if (x-740).abs()>3 || (y-270).abs()>3 ||
               width!=220 || height!=180 || self.dynamic_scene.window_count()!=2 {
                return Err("QMP pointer drag did not preserve resized B geometry".into());
            }
            // Signal only after the real CRTC FB_ID success ACK. Keep the
            // client alive until this proof, otherwise disconnect clears B.
            std::fs::write("/run/melania-native-qemu/dynamic-pointer-frame13-acked",b"real KMS ACK\n")?;
            println!("MELANIA_NATIVE_DYNAMIC_POINTER_KMS13_ACKED=true");
            let _=std::io::stdout().flush();
        }
        if self.dynamic_xdg_resize_mode && self.continuous_frame_count==6 {
            // Before the next client commits, issue REAL xdg_toplevel
            // configure events. Clients must ack xdg_surface.configure
            // before attaching the corresponding smaller wl_shm images.
            if self.dynamic_toplevels.len()!=2 {
                return Err("xdg resize: expected two configured toplevel roles".into());
            }
            for (index,top) in self.dynamic_toplevels.iter().enumerate() {
                let (width,height)=if index==0 {(320,192)} else {(220,180)};
                top.with_pending_state(|state| {
                    state.size=Some((width,height).into());
                    state.states.set(xdg_toplevel::State::Resizing);
                });
                top.send_pending_configure();
            }
            println!("MELANIA_NATIVE_DYNAMIC_XDG_RESIZE_CONFIGURES_SENT=true");
            let _=std::io::stdout().flush();
        }
        // Keep the proof at the verified FB_ID ACK, since the clients may
        // destroy their xdg_toplevels after receiving frame.done.
        let two_visible=if self.dynamic_window_mode {
            self.dynamic_scene.window_count()==2
        } else {
            self.multi_scene.window_count()==2
        };
        if self.multi_window_mode && two_visible &&
           self.known_window_surfaces.live_count()==2 {
            if self.continuous_frame_count==12 {
                self.continuous_two_window_presented=true;
            }
            if self.continuous_reopen_mode && self.continuous_frame_count==14 {
                self.continuous_reopen_frame_presented=true;
            }
        }
        if self.continuous_reopen_mode && self.continuous_frame_count==13 {
            if self.multi_scene.window_count()!=1 ||
               self.known_window_surfaces.get(1).is_some() {
                return Err("continuous close KMS ACK did not remove slot one".into());
            }
            // The surviving B client explicitly requested a frame callback
            // before A was destroyed. Never complete it before KMS FB_ID ACK.
            let survivor=self.known_window_surfaces.get(2).cloned()
                .ok_or("continuous close removed the surviving client")?;
            let delivered=complete_presented_frame(&survivor,13*16);
            if delivered!=1 {
                return Err("continuous close did not complete survivor callback".into());
            }
            self.frame_callback_count=self.frame_callback_count.saturating_add(delivered);
            self.continuous_close_frame_presented=true;
            println!("MELANIA_NATIVE_CONTINUOUS_CLOSE_FRAME13_CALLBACK=true");
        }
        let mut output_update=None;
        if let Some(output_flight)=output_flight {
            if let Some(geometry)=output_flight.multihead_geometry {
                self.confirmed_multihead_pointer_layout.confirm_frame(geometry);
            }
            output_update=output_flight.membership;
        }
        // A move/hide/show does not own a client buffer. Its membership
        // still changes only on the matching visible KMS scene ticket.
        if output_update.as_ref().is_some_and(|update|!update.client_buffer) {
            self.publish_direct_output_membership(output_update.take().expect("checked scene update"))?;
        }
        // Each surface is independently eligible for a callback. Newer
        // commits of A must not starve an already presented B.
        for completed in self.continuous_client_ledger.acknowledged(clients) {
            if let Some(drain)=self.installed_withdrawal_app_drain.as_mut() {
                if drain.planned!=planned || drain.rendered.is_some() ||
                    completed.key!=drain.surface || completed.resource!=drain.buffer ||
                    self.direct_gpu_shm_inflight.as_ref()!=Some(&drain.buffer) ||
                    self.gpu_watch.connector_reprobe_pending().is_none() ||
                    !self.installed_scale_frame_fence || output_update.is_some() ||
                    self.known_window_surfaces.get(drain.slot)!=Some(&drain.surface) ||
                    self.direct_gpu_layout.geometry(drain.slot).is_none_or(|rect|
                        (rect.width,rect.height)!=drain.extent) ||
                    !self.direct_gpu_clients.finish(&completed.key,&completed.resource) {
                    return Err("unrelated app receipt during connector quarantine".into());
                }
                self.direct_gpu_shm_inflight.take();
                // Exact original KMS ACK retired into private scene state.
                // Neither callback nor wl_buffer.release is sent here.
                drain.rendered=Some(completed.notify_frame);
                println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_DRAIN_RETAINED sequence={} slot={}",planned.ticket.sequence,drain.slot);
                continue;
            }
            // The first (and in the double-GPU VM proof, second) KMS
            // frame must be a real Wayland client DMA-BUF. A destroyed
            // buffer cannot silently downgrade into a wl_shm ACK.
            let double_gpu=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU")
                .as_deref()==Ok("YES_QEMU_VM");
            let required_gpu_client=
                (melania_native::native_client_dmabuf::qemu_gpu_frame_required(
                    self.continuous_frame_count,double_gpu
                ) || std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW")
                    .as_deref()==Ok("YES_QEMU_VM")) &&
                    std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_KMS")
                    .as_deref()==Ok("YES_QEMU_VM");
            let is_gpu_client=smithay::wayland::dmabuf::get_dmabuf(&completed.resource).is_ok();
            let is_shm_client=self.direct_gpu_shm_inflight.as_ref()
                .is_some_and(|resource|resource==&completed.resource);
            if self.direct_gpu_shm_inflight.is_some() && (!is_shm_client || is_gpu_client) {
                return Err("persistent SHM receipt does not match submitted source".into());
            }
            if required_gpu_client && !is_gpu_client && !is_shm_client {
                return Err("required GPU DMA-BUF disappeared before KMS frame completion".into());
            }
            // A previously imported Wayland DMA-BUF must remain owned by
            // THIS EGL/libseat epoch through the real kernel CRTC ACK.
            // Destruction/seat-revocation during an in-flight KMS flip must
            // never be mistaken for a valid Wayland client completion.
            if is_gpu_client &&
               !self.client_dmabuf_imports.iter()
                   .any(|(known,_)|known==&completed.resource) {
                return Err("GPU DMA-BUF KMS ACK has no retained EGL client import".into());
            }
            let is_live=self.known_window_surfaces.id_of(&completed.key).is_some();
            let persistent_direct=self.persistent_kms_mode && self.direct_gpu_sender.is_some();
            if persistent_direct &&
                !self.direct_gpu_clients.finish(&completed.key,&completed.resource) {
                return Err("persistent GPU client receipt does not match active sampling".into());
            }
            if is_live && self.native_start_settings_fixture && persistent_direct {
                if let Some(pid)=completed.key.client().and_then(|client|
                    client.get_data::<BridgeClientState>().and_then(|data|data.kernel_peer_pid))
                {
                    if std::fs::read_link(format!("/proc/{pid}/exe")).ok().as_deref()==
                        Some(std::path::Path::new("/mnt/melania-native-package/melania-settings"))
                    {
                        println!("MELANIA_NATIVE_START_SETTINGS_KMS_ACK_PID={pid}");
                    }
                }
            }
            if is_shm_client {
                self.direct_gpu_shm_inflight.take();
                println!("MELANIA_NATIVE_RETAINED_SHM_KMS_ACK={}",self.continuous_frame_count);
                if self.installed_renderer_transport {
                    #[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
                    let x11=self.native_x11_roles.iter().any(|(surface,window)|
                        surface==&completed.key && surface.is_alive() && window.alive() &&
                        window.is_mapped() && !window.is_override_redirect() &&
                        self.native_x11_admitted(surface));
                    #[cfg(not(all(feature="installed-session-preview",melania_staged_xwayland)))]
                    let x11=false;
                    if x11 {
                        println!("MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET={} {} {}",
                            planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                    } else {
                        println!("MELANIA_NATIVE_INSTALLED_SHM_KMS_ACK_TICKET={} {} {}",
                            planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                    }
                }
            }
            let newer_gpu_update=persistent_direct &&
                self.direct_gpu_clients.has_waiting_for(&completed.key);
            // Drop the GPU texture BEFORE sending the wl_buffer.release.
            // After the verified kernel ACK the owned CPU/KMS image is the
            // only remaining scene owner, so the client may now reuse its BO.
            if is_gpu_client {
                self.client_dmabuf_imports.retain(|(known,_)|
                    known!=&completed.resource);
            }
            // Real KMS ACK and GPU import retirement precede release.
            let explicit_buffer=self.explicit_release.as_ref()
                .is_some_and(|(resource,_)|resource==&completed.resource);
            if explicit_buffer {
                let (_,point)=self.explicit_release.take().expect("matching release receipt");
                point.signal()?;
                self.explicit_release_count+=1;
                println!("MELANIA_NATIVE_WAYLAND_EXPLICIT_RELEASE_ACK={}",self.continuous_frame_count);
            } else if is_gpu_client && self.explicit_syncobj.is_some() {
                return Err("explicit GPU ACK has no matching release point".into());
            }
            if is_shm_client && output_update.as_ref().is_some_and(|update|update.role==completed.key) {
                self.publish_direct_output_membership(output_update.take().expect("checked SHM update"))?;
            }
            let scoped_pre=self.qemu_s3_dma_protocol.as_ref().filter(|scope|
                scope.pre_buffer.as_ref()==Some(&completed.resource));
            if let Some(scope)=scoped_pre {
                if !is_gpu_client || scope.role!=completed.key || self.continuous_frame_count!=3 ||
                    self.frame_callback_count!=2 || !is_live || newer_gpu_update ||
                    !completed.notify_frame || !completed.resource.is_alive() ||
                    self.native_presentation_guard.ticket(self.lifecycle.seat_active())!=scope.pre_epoch {
                    return Err("pre-S3 DMA-BUF ACK mismatch".into());
                }
            }
            if completed.notify_frame && is_live && !newer_gpu_update {
                let delivered=complete_presented_frame(
                    &completed.key,(self.continuous_frame_count as u32).saturating_mul(16)
                );
                self.frame_callback_count=self.frame_callback_count.saturating_add(delivered);
            }
            if !explicit_buffer {completed.resource.release();}
            if let Some(scope)=self.qemu_s3_dma_protocol.as_mut().filter(|scope|
                scope.pre_buffer.as_ref()==Some(&completed.resource)) {
                if self.frame_callback_count!=3 {return Err("pre-S3 DMA-BUF lost its callback".into());}
                scope.pre_presented=true;
                println!("MELANIA_NATIVE_S3_PRE_DMA_ACK surface={} buffer={}",
                    scope.role.id().protocol_id(),completed.resource.id().protocol_id());
            }
            if is_gpu_client {
                println!("MELANIA_NATIVE_CLIENT_DMABUF_KMS_ACKED={}",
                         self.continuous_frame_count);
            }
        }
        if output_update.is_some() {
            return Err("confirmed direct SHM output update has no matching client receipt".into());
        }
        if self.gpu_resize_probe() && self.continuous_frame_count>=20 {
            if u64::from(self.frame_callback_count)!=self.continuous_frame_count-7 ||
                self.gpu_resize_pending.is_some() || self.direct_gpu_layout.geometry(1).is_none() {
                return Err("GPU resize missing real client callback or committed geometry".into());
            }
            if self.continuous_frame_count==20 {
                if self.gpu_live_resize_probe() {
                    if !self.pointer_buttons_held.contains(&0x110) {
                        return Err("intermediate GPU resize was not presented while held".into());
                    }
                    println!("MELANIA_NATIVE_GPU_XDG_LIVE_RESIZE_HELD_ACK=20");
                }
                println!("MELANIA_NATIVE_GPU_XDG_RESIZE_KMS_ACK=20");
            } else {
                if self.pointer_buttons_held.contains(&0x110) {
                    return Err("final GPU resize presented before release".into());
                }
                println!("MELANIA_NATIVE_GPU_XDG_RESIZE_KMS_ACK=21");
            }
            self.gpu_resize_flush();
        }
        if let Some(slot)=self.direct_gpu_removal_inflight.take() {
            if (!self.persistent_kms_mode &&
                (self.continuous_frame_count!=13 || slot!=2 || self.frame_callback_count!=12)) ||
               self.known_window_surfaces.get(slot).is_some() ||
               !self.known_window_surfaces.is_retiring(slot) {
                return Err("retained GPU close ACK inconsistent with live role or callback ledger".into());
            }
            // poll_continuous_kms has already verified the active libseat
            // epoch, exact ticket, worker receipt and redraw generation.
            // Never recycle a slot on submission, timeout or failed ACK.
            if !self.known_window_surfaces.finish_retirement(slot) {
                return Err("GPU role retirement receipt lost reservation".into());
            }
            println!("MELANIA_NATIVE_GPU_ROLE_SLOT_RELEASED_KMS_ACK={slot}");
            if !self.persistent_kms_mode {
                publish_verified_crtc_receipt(Path::new("/run/melania-native-qemu/retained-gpu-close-acked"))?;
                println!("MELANIA_NATIVE_RETAINED_GPU_CLOSE_KMS_ACK={slot}");
            }
        }
        if let Some((slot,x,y))=self.direct_gpu_move_inflight.take() {
            if self.persistent_gpu_resize() {
                // A close may have reserved this slot while the immutable
                // move was in flight. Its removal follows in ticket order.
                if self.known_window_surfaces.get(slot).is_none() &&
                    !self.known_window_surfaces.is_retiring(slot) {
                    return Err("persistent GPU move ACK lost its role reservation".into());
                }
                // Synchronize the X11 root position only after the actual
                // kernel-confirmed move. Keep its current client size.
                if let Some(surface)=self.known_window_surfaces.get(slot) {
                    if let Some((_,x11))=self.native_x11_roles.iter().find(|(role,_)|role==surface) {
                        let mut geo=x11.geometry();
                        geo.loc.x=x;
                        geo.loc.y=y;
                        if let Err(error)=x11.configure(geo) {
                            eprintln!("native X11 move configure failed: {error}");
                        }
                    }
                }
                println!("MELANIA_NATIVE_PERSISTENT_GPU_MOVE_ACK={} slot={slot} x={x} y={y}",self.continuous_frame_count);
            } else {
            let live=self.gpu_live_drag_probe();
            if slot!=1 || self.frame_callback_count!=12 ||
                !(14..=self.continuous_frame_target).contains(&self.continuous_frame_count) ||
                self.direct_gpu_layout.geometry(slot).is_none() {
                return Err("GPU motion ACK did not match the retained role and callback ledger".into());
            }
            // ACK describes the submitted immutable ticket, not a newer
            // coalesced position that may already be waiting.
            if live && self.continuous_frame_count==14 {
                if !self.pointer_buttons_held.contains(&0x110) ||
                    self.window_interaction.active_key()!=Some(slot) {
                    return Err("intermediate GPU frame was not presented during a held drag".into());
                }
                println!("MELANIA_NATIVE_RETAINED_GPU_HELD_DRAG_ACK=14");
            }
            println!("MELANIA_NATIVE_RETAINED_GPU_MOVE_POSITION_ACK={} slot={} x={} y={}",self.continuous_frame_count,slot,x,y);
            if self.gpu_stack_probe() && self.continuous_frame_count==18 {
                if self.direct_gpu_layout.geometry(slot).map(|r|(r.x,r.y))!=Some((x,y)) {
                    return Err("GPU overlap move ACK geometry mismatch".into());
                }
                println!("MELANIA_NATIVE_RETAINED_GPU_OVERLAP_ACK=18");
            }
            if self.continuous_frame_count==self.continuous_frame_target.min(15) {
                publish_verified_crtc_receipt(Path::new("/run/melania-native-qemu/retained-gpu-move-acked"))?;
                println!("MELANIA_NATIVE_RETAINED_GPU_MOVE_KMS_ACK={slot}");
            }
            }
        }
        if let Some((slot,visible))=self.direct_gpu_visibility_inflight.take() {
            if self.persistent_gpu_resize() {
                if self.known_window_surfaces.get(slot).is_none() &&
                    !self.known_window_surfaces.is_retiring(slot) {
                    return Err("persistent GPU visibility ACK lost its role reservation".into());
                }
                if let Some(surface)=self.known_window_surfaces.get(slot) {
                    if let Some((_,x11))=self.native_x11_roles.iter().find(|(role,_)|role==surface) {
                        let _=x11.set_suspended(!visible);
                    }
                }
                if visible && self.direct_gpu_selected==Some(slot) &&
                    self.direct_gpu_layout.is_visible(slot)==Some(true) {
                    if let Some(surface)=self.known_window_surfaces.get(slot).cloned() {
                        let keyboard=self.seat.get_keyboard().expect("keyboard");
                        let target=self.native_keyboard_target(Some(surface.clone()));
                        keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
                        self.focused=Some(surface);
                    }
                }
                println!("MELANIA_NATIVE_PERSISTENT_GPU_VISIBILITY_ACK={} slot={slot} visible={visible}",self.continuous_frame_count);
            } else {
            if !self.gpu_visibility_probe() || slot!=1 ||
                self.continuous_frame_count!=(if visible {17} else {16}) ||
                self.frame_callback_count!=12 ||
                self.known_window_surfaces.get(slot).is_none() ||
                self.direct_gpu_layout.is_visible(slot)!=Some(visible) {
                return Err("GPU visibility ACK inconsistent with live role or callback ledger".into());
            }
            println!("MELANIA_NATIVE_RETAINED_GPU_VISIBILITY_ACK={} slot={} visible={}",self.continuous_frame_count,slot,visible);
            if visible {
                publish_verified_crtc_receipt(Path::new("/run/melania-native-qemu/retained-gpu-visibility-acked"))?;
            }
            }
        }
        if let Some(slot)=self.direct_gpu_raise_inflight.take() {
            if !self.gpu_stack_probe() || self.continuous_frame_count!=19 ||
                self.frame_callback_count!=12 || self.known_window_surfaces.get(slot).is_none() ||
                self.direct_gpu_layout.is_visible(slot)!=Some(true) ||
                self.direct_gpu_layout.bottom_to_top().last().map(|(id,_)|id)!=Some(slot) {
                return Err("GPU raise ACK inconsistent with live role or callback ledger".into());
            }
            publish_verified_crtc_receipt(Path::new("/run/melania-native-qemu/retained-gpu-raise-acked"))?;
            println!("MELANIA_NATIVE_RETAINED_GPU_RAISE_ACK=19 slot={slot}");
        }
        if let Some((slot,restore,maximized))=self.native_x11_mode_inflight.take() {
            if let Some(surface)=self.known_window_surfaces.get(slot) {
                if let Some((_,x11))=self.native_x11_roles.iter().find(|(role,_)|role==surface) {
                    if let Some(rect)=restore {self.gpu_restore_rects.insert(slot,rect);}
                    else {self.gpu_restore_rects.remove(&slot);}
                    if let Err(error)=x11.set_maximized(maximized) {
                        eprintln!("native X11 mode state notification failed: {error}");
                    }
                    println!("MELANIA_NATIVE_X11_MANAGED_MODE_KMS_ACK={slot} maximized={maximized}");
                }
            }
        }
        println!("MELANIA_NATIVE_CONTINUOUS_KMS_ACK={} generation={}",
                 self.continuous_frame_count,planned.generation);
        let _=std::io::stdout().flush();
        if let Some((slot,serial,rect,transport))=self.persistent_xdg_resize_receipt.take() {
            let serial:u32=serial.into();
            println!("MELANIA_NATIVE_PERSISTENT_XDG_RESIZE_PRESENTED={} generation={} slot={slot} serial={serial} transport={transport} x={} y={} w={} h={}",
                self.continuous_frame_count,planned.generation,rect.x,rect.y,rect.width,rect.height);
            let _=std::io::stdout().flush();
        }
        // A persistent resize may coalesce many pointer motions while KMS
        // is in flight. Send the next configure only after the actual ACK.
        if self.persistent_gpu_resize() {self.gpu_resize_flush();}
        // If more damage arrived while KMS was in flight, render the latest.
        self.submit_continuous_frame()?;
        Ok(())
    }

    fn begin_generation_proof(&mut self,expected:u64)->Result<(),Box<dyn Error>> {
        if !self.async_kms_mode { return Ok(()); }
        if self.continuous_pending.is_some() {
            return Err("continuous redraw proof already has an outstanding frame".into());
        }
        let candidate=self.continuous_redraw.next_frame()
            .ok_or("continuous redraw proof has no eligible dirty scene")?;
        if candidate.generation!=expected {
            self.continuous_redraw.failed(candidate);
            return Err("continuous redraw proof disagrees with composed scene generation".into());
        }
        self.continuous_pending=Some(candidate);
        Ok(())
    }

    fn reject_generation_proof(&mut self) {
        if let Some(candidate)=self.continuous_pending.take() {
            self.continuous_redraw.failed(candidate);
        }
    }

    fn confirm_generation_proof(&mut self,actual:u64)->Result<(),Box<dyn Error>> {
        if !self.async_kms_mode { return Ok(()); }
        let candidate=self.continuous_pending.take()
            .ok_or("KMS ACK without a planned continuous scene generation")?;
        if candidate.generation!=actual ||
           !self.continuous_redraw.presented(candidate) {
            return Err("KMS ACK does not match the outstanding scene generation".into());
        }
        println!("MELANIA_NATIVE_SCENE_GENERATION_ACK={}",candidate.generation);
        Ok(())
    }

    fn gpu_live_resize_probe(&self)->bool {
        self.direct_gpu_sender.is_some() && self.continuous_frame_target==21 &&
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_RESIZE_QEMU_VM")
    }
    fn gpu_resize_probe(&self)->bool {
        self.gpu_live_resize_probe() || (self.direct_gpu_sender.is_some() && self.continuous_frame_target==20 &&
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("RESIZE_QEMU_VM"))
    }
    fn persistent_gpu_resize(&self)->bool {
        self.persistent_kms_mode && self.direct_gpu_sender.is_some() &&
            (self.installed_renderer_transport ||
             std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_RESIZE").as_deref()==Ok("YES_QEMU_VM"))
    }

    fn gpu_resize_can_submit(&self)->bool {
        self.persistent_gpu_resize() || (self.gpu_resize_probe() && self.continuous_frame_count>=19 &&
            self.continuous_frame_count<self.continuous_frame_target)
    }

    // An older-sized commit can still repaint the current window while a
    // configure is outstanding, but cannot change geometry. Only the exact
    // acknowledged size can complete the configure transaction.
    fn persistent_gpu_resize_accepts(&self,surface:&WlSurface,width:i32,height:i32)->bool {
        if let Some((role,rect,_))=self.native_x11_resize.as_ref() {
            if role==surface {
                return (width,height)==(rect.width,rect.height) ||
                    self.known_window_surfaces.id_of(surface)
                        .and_then(|slot|self.direct_gpu_layout.geometry(slot))
                        .is_some_and(|old|(width,height)==(old.width,old.height));
            }
        }
        let Some((role,_,rect,acked))=self.gpu_resize_pending.as_ref() else{return true;};
        if role!=surface {return true;}
        if *acked && (width,height)==(rect.width,rect.height) {return true;}
        self.known_window_surfaces.id_of(surface)
            .and_then(|slot|self.direct_gpu_layout.geometry(slot))
            .is_some_and(|old|(width,height)==(old.width,old.height))
    }

    // Serialize XDG configure/ACK/buffer/KMS transactions. New physical
    // motions replace only the latest unsubmitted target, never an ACKed
    // configure or a buffer already owned by the display worker.
    fn gpu_resize_motion(&mut self,point:Point<f64,Logical>,finished:bool) {
        if !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() {
            self.gpu_resize_latest=None;
            return;
        }
        let Some(InteractionKind::Resize(direction))=self.window_interaction.active_kind() else{return;};
        let Some((slot,rect))=self.window_interaction.motion(point.x,point.y) else{return;};
        if let Some(target)=self.direct_gpu_layout.resize_target(slot,rect,direction) {
            self.gpu_resize_latest=Some((slot,target,finished));
        } else if let Some(target)=self.direct_gpu_layout.geometry(slot) {
            // Motion returning to the current extent supersedes queued motion.
            self.gpu_resize_latest=Some((slot,target,finished));
        }
        self.gpu_resize_flush();
    }

    fn gpu_resize_flush(&mut self) {
        if !self.gpu_resize_can_submit() || self.gpu_resize_pending.is_some() ||
            self.native_x11_resize.is_some() || self.continuous_inflight.is_some() || self.direct_gpu_pending.is_some() ||
            !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() {return;}
        let Some((slot,target,finished))=self.gpu_resize_latest.take() else{return;};
        // Reserve the final finite proof frame for the physical release.
        if self.gpu_live_resize_probe() && !finished && self.continuous_frame_count>=20 {
            self.gpu_resize_latest=Some((slot,target,finished));
            return;
        }
        if self.direct_gpu_layout.is_visible(slot)!=Some(true) {
            if self.native_x11_mode_pending.as_ref().is_some_and(|(id,_,_,_)|*id==slot) {
                self.native_x11_mode_pending=None;
            }
            return;
        }
        let Some(surface)=self.known_window_surfaces.get(slot).cloned() else{return;};
        if self.persistent_gpu_resize() && self.direct_gpu_clients.has_waiting_for(&surface) {
            self.gpu_resize_latest=Some((slot,target,finished));
            return;
        }
        if let Some((_,x11))=self.native_x11_roles.iter().find(|(role,_)|role==&surface) {
            let Some(old)=self.direct_gpu_layout.geometry(slot) else{return;};
            if old==target {return;}
            // X11 has no XDG configure serial. Only a matching actual
            // client buffer may commit a changed size. A same-size move
            // has its own KMS transaction and needs no new client pixels.
            if (old.width,old.height)==(target.width,target.height) {
                if self.direct_gpu_layout.move_to(slot,target.x,target.y)==Ok(true) {
                    self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Move{x:target.x,y:target.y}));
                    self.multi_scene.note_external_gpu_frame();
                    self.note_scene_change();
                    if let Err(error)=self.submit_continuous_frame() {
                        eprintln!("native X11 resize position submission: {error}");
                    }
                }
                return;
            }
            let geo=Rectangle::from_loc_and_size((target.x,target.y),(target.width,target.height));
            if let Err(error)=x11.configure(geo) {
                self.native_x11_mode_pending=None;
                eprintln!("native X11 resize configure failed: {error}");
                return;
            }
            self.native_x11_resize=Some((surface,target,Instant::now()));
            println!("MELANIA_NATIVE_X11_RESIZE_CONFIGURE={slot} {}x{}",target.width,target.height);
            return;
        }
        let Some(top)=self.xdg_shell.toplevel_surfaces().iter()
            .find(|top|top.wl_surface()==&surface).cloned() else{return;};
        let managed=self.gpu_managed_configure.filter(|(id,_)|*id==slot);
        if managed.is_some() {self.gpu_managed_configure=None;}
        let unchanged=self.direct_gpu_layout.geometry(slot)==Some(target);
        top.with_pending_state(|pending|{
            if let Some((_,maximized))=managed {
                if maximized {pending.states.set(xdg_toplevel::State::Maximized);}
                else {pending.states.unset(xdg_toplevel::State::Maximized);}
            }
            pending.size=Some((target.width,target.height).into());
            if finished {pending.states.unset(xdg_toplevel::State::Resizing);}
            else {pending.states.set(xdg_toplevel::State::Resizing);}
        });
        if unchanged {
            if finished {top.send_pending_configure();}
            return;
        }
        let serial=top.send_configure();
        self.gpu_resize_pending=Some((surface,serial,target,false));
        println!("MELANIA_NATIVE_GPU_XDG_RESIZE_CONFIGURE={slot} {}x{}",target.width,target.height);
    }
    fn request_gpu_managed_geometry(&mut self,slot:u64,mode:Option<EdgeDrop>) {
        if !self.persistent_gpu_resize() || !self.lifecycle.seat_active() ||
            self.native_presentation_guard.permanently_revoked() ||
            self.gpu_resize_pending.is_some() || self.native_x11_resize.is_some() ||
            self.gpu_resize_latest.is_some() ||
            self.window_interaction.active_key().is_some() ||
            self.direct_gpu_layout.is_visible(slot)!=Some(true) ||
            self.known_window_surfaces.get(slot).is_none() {return;}
        let x11=self.known_window_surfaces.get(slot).is_some_and(|surface|
            self.native_x11_roles.iter().any(|(role,_)|role==surface));
        let Some(current)=self.direct_gpu_layout.geometry(slot) else{return;};
        if x11 {
            if self.native_x11_mode_pending.is_some() || self.native_x11_mode_inflight.is_some() {return;}
            let (target,restore,maximized)=match mode {
                Some(mode)=>{
                    let zone=match mode {EdgeDrop::Maximize=>None,EdgeDrop::Snap(zone)=>Some(zone)};
                    let Some(target)=self.direct_gpu_layout.managed_target(zone) else{return;};
                    (target,Some(self.gpu_restore_rects.get(&slot).copied().unwrap_or(current)),matches!(mode,EdgeDrop::Maximize))
                },
                None=>{
                    let Some(target)=self.gpu_restore_rects.get(&slot).copied() else{return;};
                    (target,None,false)
                },
            };
            if target==current {return;}
            self.native_x11_mode_pending=Some((slot,target,restore,maximized));
            self.gpu_resize_latest=Some((slot,target,true));
            self.gpu_resize_flush();
            return;
        }
        let (target,maximized)=match mode {
            Some(mode)=>{
                let zone=match mode {EdgeDrop::Maximize=>None,EdgeDrop::Snap(zone)=>Some(zone)};
                let Some(target)=self.direct_gpu_layout.managed_target(zone) else{return;};
                if current==target {return;}
                self.gpu_restore_rects.entry(slot).or_insert(current);
                (target,matches!(mode,EdgeDrop::Maximize))
            },
            None=>{
                let Some(target)=self.gpu_restore_rects.remove(&slot) else{return;};
                (target,false)
            }
        };
        self.gpu_managed_configure=Some((slot,maximized));
        self.gpu_resize_latest=Some((slot,target,true));
        self.gpu_resize_flush();
    }

    fn request_gpu_visibility(&mut self,slot:u64,visible:bool) {
        if !self.persistent_gpu_resize() || !self.lifecycle.seat_active() ||
            self.native_presentation_guard.permanently_revoked() ||
            self.known_window_surfaces.get(slot).is_none() {return;}
        self.gpu_visibility_queue.insert(slot,visible);
        if let Err(error)=self.submit_continuous_frame() {
            eprintln!("persistent GPU visibility submission failed: {error}");
        }
    }

    fn persistent_gpu_shortcut(&mut self,code:Option<u32>,pressed:bool)->bool {
        let action=self.snap_keys.event(code,pressed);
        if matches!(action,SnapKeyAction::Forward) {return true;}
        let slot=self.focused.as_ref().and_then(|surface|self.known_window_surfaces.id_of(surface))
            .or(self.direct_gpu_selected);
        let Some(slot)=slot else{return false;};
        match action {
            SnapKeyAction::Snap(zone)=>self.request_gpu_managed_geometry(slot,Some(EdgeDrop::Snap(zone))),
            SnapKeyAction::Maximize=>{
                if self.direct_gpu_layout.is_visible(slot)==Some(false) {
                    self.request_gpu_visibility(slot,true);
                } else {self.request_gpu_managed_geometry(slot,Some(EdgeDrop::Maximize));}
            },
            SnapKeyAction::Restore=>self.request_gpu_managed_geometry(slot,None),
            SnapKeyAction::RestoreOrMinimize=>{
                if self.gpu_restore_rects.contains_key(&slot) {
                    self.request_gpu_managed_geometry(slot,None);
                } else {self.request_gpu_visibility(slot,false);}
            },
            _=>{},
        }
        false
    }

    fn gpu_stack_probe(&self)->bool {
        self.gpu_resize_probe() || (self.direct_gpu_sender.is_some() && self.continuous_frame_target==19 &&
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("STACK_QEMU_VM"))
    }

    fn gpu_visibility_probe(&self)->bool {
        self.gpu_stack_probe() ||
        (self.direct_gpu_sender.is_some() && self.continuous_frame_target==17 &&
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("VISIBILITY_QEMU_VM"))
    }

    fn gpu_raise_clicked(&mut self,point:Point<f64,Logical>,time:u32) {
        if !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() ||
            self.continuous_inflight.is_some() || self.direct_gpu_pending.is_some() ||
            self.window_interaction.active_key().is_some() {return;}
        let Some(slot)=self.direct_gpu_layout.hit_test(point.x,point.y) else{return;};

        let Some((surface,origin))=self.pointer_target(point) else{return;};
        let Ok(changed)=self.direct_gpu_layout.raise(slot) else{return;};
        // An already-topmost window still receives real focus. Focus is
        // independent of texture changes and must not mint a KMS ticket.
        let keyboard=self.seat.get_keyboard().expect("keyboard");
        let target=self.native_keyboard_target(Some(surface.clone()));
        keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
        self.focused=Some(surface.clone());
        self.direct_gpu_selected=Some(slot);
        let pointer=self.seat.get_pointer().expect("pointer");
        pointer.motion(self,Some((surface,origin)),&MotionEvent{
            location:point,serial:SERIAL_COUNTER.next_serial(),time,
        });
        pointer.frame(self);
        if !changed {return;}
        self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Raise));
        self.multi_scene.note_external_gpu_frame();
        self.note_scene_change();
        if let Err(error)=self.submit_continuous_frame() {
            eprintln!("GPU raise submission failed: {error}");
        }
    }

    fn gpu_live_drag_probe(&self)->bool {
        self.gpu_visibility_probe() ||
        (self.direct_gpu_sender.is_some() && self.continuous_frame_target==15 &&
         std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("LIVE_QEMU_VM"))
    }

    // Isolated keyboard policy: Super+Down hides the last genuinely grabbed
    // window; Super+Up restores that same retained slot, not a new client.
    fn gpu_visibility_key(&mut self,code:Option<u32>,pressed:bool)->bool {
        let action=self.snap_keys.event(code,pressed);
        let visible=match action {
            SnapKeyAction::Forward=>return true,
            SnapKeyAction::RestoreOrMinimize=>false,
            SnapKeyAction::Maximize=>true,
            _=>return false,
        };
        if !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() ||
           self.continuous_frame_count!=(if visible {16} else {15}) ||
           self.continuous_inflight.is_some() || self.direct_gpu_pending.is_some() ||
           self.window_interaction.active_key().is_some() || self.pointer_buttons_held.contains(&0x110) {
            return false;
        }
        let Some(slot)=self.direct_gpu_selected else{return false;};
        if self.known_window_surfaces.get(slot).is_none() ||
           self.direct_gpu_layout.set_visible(slot,visible)!=Ok(true) {return false;}
        self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Visibility{visible}));
        self.multi_scene.note_external_gpu_frame();
        self.note_scene_change();
        if let Err(error)=self.submit_continuous_frame() {
            eprintln!("GPU visibility submission failed: {error}");
        }
        false
    }

    fn gpu_drag_probe(&self)->bool {
        self.gpu_live_drag_probe() ||
        (self.direct_gpu_sender.is_some() && self.continuous_frame_target==14 &&
         std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref()==Ok("YES_QEMU_VM"))
    }

    // Real libinput events enter here only after registered input checks.
    // Live mode queues the latest position, never an extra client buffer.
    // Keep at most one in-flight and one coalesced compositor move.
    fn gpu_drag_motion(&mut self,point:Point<f64,Logical>) {
        if !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() {
            self.window_interaction.cancel();
            return;
        }
        if self.gpu_live_resize_probe() &&
            matches!(self.window_interaction.active_kind(),Some(InteractionKind::Resize(_))) {
            self.gpu_resize_motion(point,false);
            return;
        }
        let drag_limit=if self.gpu_stack_probe() && self.continuous_frame_count>=17 {18}
            else {self.continuous_frame_target.min(15)};
        if !self.persistent_gpu_resize() && (self.continuous_frame_count<13 ||
            self.continuous_frame_count + u64::from(self.continuous_inflight.is_some()) >= drag_limit) {
            return;
        }
        if self.persistent_gpu_resize() &&
            !matches!(self.window_interaction.active_kind(),Some(InteractionKind::Move)) {return;}
        let Some((slot,rect))=self.window_interaction.motion(point.x,point.y) else{return;};
        if self.persistent_gpu_resize() &&
            (self.known_window_surfaces.get(slot).is_none() ||
             self.direct_gpu_layout.is_visible(slot)!=Some(true)) {return;}
        // Never overwrite a pending client buffer or removal transaction.
        if let Some((pending,update))=self.direct_gpu_pending.as_ref() {
            if *pending!=slot || !matches!(update,DirectGpuUpdate::Move{..}) {return;}
        }
        if self.direct_gpu_layout.move_to(slot,rect.x,rect.y)!=Ok(true) {return;}
        let moved=self.direct_gpu_layout.geometry(slot).expect("moved GPU role");
        self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Move{x:moved.x,y:moved.y}));
        self.multi_scene.note_external_gpu_frame();
        self.note_scene_change();
        if let Err(error)=self.submit_continuous_frame() {
            eprintln!("GPU drag submission failed: {error}");
        }
    }

    // Keep real protocol button pairs distinct from compositor-only drags.
    fn gpu_client_left_press(&mut self,point:Point<f64,Logical>,time:u32) {
        if self.gpu_forwarded_left.is_some() || self.window_interaction.active_key().is_some() ||
            self.direct_gpu_pending.is_some() {return;}
        let repaint_pending=self.continuous_inflight.is_some();
        if repaint_pending {
            // A GTK redraw or fractional scale update can be in flight
            // while an already visible X11/XDG role receives focus.
            // Compare the exact queued and last KMS-confirmed hit, not the
            // speculative window model or simply the surface count.
            let stable=self.native_xwayland_shell.is_some() && self.persistent_gpu_resize() &&
                self.continuous_inflight.as_ref().and_then(|(_,_,details)|
                    details.as_ref()?.multihead_geometry.as_ref())
                    .is_some_and(|queued|self.confirmed_multihead_pointer_layout
                        .stable_target_while_pending(queued,point.x,point.y));
            if !stable {return;}
        }
        let Some((surface,origin))=self.pointer_target(point) else{return;};
        if !self.persistent_gpu_resize() && self.continuous_frame_count==18 {
            self.gpu_raise_clicked(point,time);
            if self.focused.as_ref()!=Some(&surface) {return;}
        } else {
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let target=self.native_keyboard_target(Some(surface.clone()));
            if target.is_none() {return;}
            keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
            self.focused=Some(surface.clone());
            let pointer=self.seat.get_pointer().expect("pointer");
            pointer.motion(self,Some((surface.clone(),origin)),&MotionEvent{
                location:point,serial:SERIAL_COUNTER.next_serial(),time,
            });
            pointer.frame(self);
        }
        if self.persistent_gpu_resize() {
            self.direct_gpu_selected=self.known_window_surfaces.id_of(&surface);
        }
        let serial=SERIAL_COUNTER.next_serial();
        let diagnostics=if self.native_xwayland_shell.is_some() &&
            std::env::var("MELANIA_NATIVE_XWAYLAND_WIRE_TEST").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
            self.known_window_surfaces.id_of(&surface)
        } else {None};
        self.last_xdg_press=Some((surface.clone(),serial));
        self.gpu_forwarded_left=Some(surface);
        let pointer=self.seat.get_pointer().expect("pointer");
        pointer.button(self,&ButtonEvent{button:0x110,state:ButtonState::Pressed,serial,time});
        pointer.frame(self);
        if let Some(slot)=diagnostics {
            println!("MELANIA_NATIVE_XWAYLAND_CLICK_FOCUS slot={slot} pending={repaint_pending}");
        }
    }

    fn gpu_drag_button(&mut self,code:u32,pressed:bool,time:u32) {
        if code!=0x110 {return;}
        if !self.lifecycle.seat_active() || self.native_presentation_guard.permanently_revoked() {
            self.window_interaction.cancel();
            return;
        }
        let point=self.pointer_position;
        if pressed {
            if self.gpu_stack_probe() && (matches!(self.continuous_frame_count,17|18) ||
                (self.gpu_resize_probe() && self.continuous_frame_count==19)) {
                self.gpu_client_left_press(point,time);
                return;
            }
            if self.continuous_frame_count!=13 &&
                !(self.gpu_stack_probe() && self.continuous_frame_count==17) {return;}
            let Some(slot)=self.direct_gpu_layout.hit_test(point.x,point.y) else{return;};
            let Some(rect)=self.direct_gpu_layout.geometry(slot) else{return;};
            if point.y>=f64::from(rect.y+26) {return;}
            if self.window_interaction.begin(slot,WindowRect{x:rect.x,y:rect.y,width:rect.width,height:rect.height},point.x,point.y,InteractionKind::Move) {
                self.direct_gpu_selected=Some(slot);
                println!("MELANIA_NATIVE_RETAINED_GPU_REAL_DRAG_BEGIN={slot}");
            }
            return;
        }
        let snap=if self.persistent_gpu_resize() &&
            matches!(self.window_interaction.active_kind(),Some(InteractionKind::Move)) {
            self.window_interaction.active_key().and_then(|slot|
                edge_drop_target(point.x,point.y,WindowRect{x:0,y:0,width:1280,height:800},
                    1280,800,24).map(|mode|(slot,mode)))
        } else {None};
        // Preserve the final position even when release follows a burst of
        // motion. An unchanged release cannot create another KMS frame.
        if self.gpu_resize_can_submit() &&
            matches!(self.window_interaction.active_kind(),Some(InteractionKind::Resize(_))) {
            self.gpu_resize_motion(point,true);
        } else if !self.persistent_gpu_resize() ||
            matches!(self.window_interaction.active_kind(),Some(InteractionKind::Move)) {
            self.gpu_drag_motion(point);
        }
        self.window_interaction.end();
        self.last_xdg_press=None;
        if let Some((slot,mode))=snap {self.request_gpu_managed_geometry(slot,Some(mode));}
        if self.gpu_forwarded_left.take().is_some() {
            let pointer=self.seat.get_pointer().expect("pointer");
            pointer.button(self,&ButtonEvent{
                button:0x110,state:ButtonState::Released,serial:SERIAL_COUNTER.next_serial(),time,
            });
            pointer.frame(self);
        }
    }

    /// Fixed-size fractional fixture: retain hit testing in physical KMS
    /// pixels but never send them as surface-local coordinates. Only
    /// toplevels with an actual KMS receipt are eligible for pointer focus.
    fn fractional_qemu_pointer_motion(&mut self,physical:Point<f64,Logical>,time:u32) {
        self.pointer_position=physical;
        let global:Point<f64,Logical>=(physical.x/1.5,physical.y/1.5).into();
        let target=self.direct_gpu_layout.target_at(physical.x,physical.y)
            .and_then(|(id,rect)|{
                let surface=self.known_window_surfaces.get(id)?;
                let connector=self.fractional_qemu.as_ref()?.0;
                let membership=self.presented_output_membership.assignment(surface)?;
                if !membership.entered.contains(&connector) ||
                    (rect.width,rect.height)!=(360,224) {return None;}
                let (x,y)=melania_native::output_scale::surface_pointer_local(
                    (physical.x,physical.y),(rect.x,rect.y,rect.width,rect.height),(240,149))?;
                // Smithay computes location minus focus origin before
                // marshalling wl_pointer coordinates. Keep the global
                // cursor in logical units and subtract exact local units.
                Some((surface.clone(),(global.x-x,global.y-y).into()))
            });
        let Some(pointer)=self.seat.get_pointer() else{return;};
        pointer.motion(self,target,&MotionEvent{location:global,serial:SERIAL_COUNTER.next_serial(),time});
        pointer.frame(self);
        self.delivered_motions=self.delivered_motions.saturating_add(1);
    }

    fn confirmed_shell_pointer(&self,kind:RetainedShellSurface,point:Point<f64,Logical>)
        ->Option<(WlSurface,Point<f64,Logical>)>
    {
        if !self.native_desktop_pointer_fixture || !self.native_desktop_bootstrap_painted ||
            self.lock_input.input_blocked() ||
            self.native_presentation_guard.ticket(self.lifecycle.seat_active()).is_none() {
            return None;
        }
        let role=self.retained_panel_probe[kind.index()].as_ref()?;
        let surface=role.surface.wl_surface();
        let live=&self.verified_shm_outputs.as_ref()?.layout;
        if role.role!=kind || !role.mapped || role.destroyed || !surface.is_alive() ||
            self.known_window_surfaces.get(role.slot)!=Some(surface) ||
            !role.binding.still_current(&self.presented_output_membership,live) ||
            self.presented_output_membership.assignment(surface)?.entered.as_slice()!=[role.binding.connector()] {
            return None;
        }
        Some((surface.clone(),role.pointer_area?.origin_at(point)?))
    }

    // First installed Start proof admits only the taskbar's launcher area.
    // The menu itself is not granted app-launching or keyboard input here.
    fn confirmed_start_button(&self,point:Point<f64,Logical>)
        ->Option<(WlSurface,Point<f64,Logical>)>
    {
        let (_,rect)=self.confirmed_start_panel()?;
        let local_x=point.x-f64::from(rect.x);
        let local_y=point.y-f64::from(rect.y);
        if !(0.0..58.0).contains(&local_x) || !(0.0..f64::from(rect.height)).contains(&local_y) {
            return None;
        }
        let role=self.retained_panel_probe[RetainedShellSurface::Panel.index()].as_ref()?;
        Some((role.surface.wl_surface().clone(),(f64::from(rect.x),f64::from(rect.y)).into()))
    }

    /// The installed mixed workspace is a bounding box, not a screen.
    /// Preserve valid points and do not deliver motion into the unlit
    /// strip below a shorter logical monitor.
    fn clamp_installed_pointer(&self,x:f64,y:f64)->Point<f64,Logical> {
        let p=self.direct_gpu_layout.viewport().clamp_pointer(x,y);
        if self.installed_renderer_transport {
            if let Some(outputs)=self.verified_shm_outputs.as_ref()
                .filter(|known|known.legacy_physical_scale.is_none()) {
                return outputs.layout.logical().nearest_drawable_point(p.0,p.1)
                    .unwrap_or(p).into();
            }
        }
        p.into()
    }

    /// Resolve QEMU physical output coordinates to a retained client surface.
    fn pointer_target(&self,point:Point<f64,Logical>)
        ->Option<(WlSurface,Point<f64,Logical>)>
    {
        if self.direct_gpu_sender.is_some() {
            let layout=if self.verified_shm_outputs.as_ref()
                .is_some_and(|known|known.legacy_physical_scale.is_none()) {
                // No invisible gap in a topology may acquire pointer focus.
                self.verified_shm_outputs.as_ref()?.layout.logical().route(point.x,point.y)?;
                self.confirmed_multihead_pointer_layout.current()?
            } else {&self.direct_gpu_layout};
            if self.native_start_fixture {return self.confirmed_start_button(point);}
            // The first interaction fixture admits only the desktop.
            // Do not click through the visible but still passive panel.
            if self.confirmed_shell_pointer(RetainedShellSurface::Panel,point).is_some(){return None;}
            if let Some((key,rect))=layout.target_at(point.x,point.y) {
                let surface=self.known_window_surfaces.get(key)?.clone();
                return Some((surface,(f64::from(rect.x),f64::from(rect.y)).into()));
            }
            return self.confirmed_shell_pointer(RetainedShellSurface::Desktop,point);
        }
        if !self.multi_window_mode {
            return self.focused.clone().map(|s|(s,(0.0,0.0).into()));
        }
        let key=if self.dynamic_window_mode {
            self.dynamic_scene.hit_test(point.x,point.y)?
        } else {
            self.multi_scene.hit_test(point.x,point.y)?
        };
        let surface=self.known_window_surfaces.get(key)?.clone();
        let (x,y)=if self.dynamic_window_mode {
            self.dynamic_scene.position(key)?
        } else {
            self.multi_scene.position(key)?
        };
        Some((surface,(f64::from(x),f64::from(y)).into()))
    }

    /// Optional COSMIC-style sloppy focus for the actual QEMU libinput seat.
    /// Hover never raises/reorders a window and never submits a KMS frame.
    /// Only a mapped, hit-tested XDG toplevel with owned visible client
    /// pixels can receive a real wl_keyboard focus transition.
    fn maybe_focus_hovered_toplevel(&mut self,point:Point<f64,Logical>) {
        if !self.focus_follows_pointer_mode ||
           !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.multi_window_mode {
            return;
        }
        let Some((surface,_))=self.pointer_target(point) else {return;};
        let is_toplevel=self.xdg_shell.toplevel_surfaces()
            .iter().any(|top|top.wl_surface()==&surface);
        let permitted=should_focus_on_motion(HoverFocusGate {
            enabled:self.focus_follows_pointer_mode,
            seat_active:self.lifecycle.seat_active(),
            revoked:self.native_presentation_guard.permanently_revoked(),
            button_held:!self.pointer_buttons_held.is_empty(),
            interactive_grab:self.window_interaction.active_key().is_some(),
            popup_grab:!self.grabbed_popup_roles.is_empty(),
            visible_toplevel:is_toplevel,
            already_focused:self.focused.as_ref()==Some(&surface),
        });
        if !permitted {return;}
        let Some(id)=self.known_window_surfaces.id_of(&surface) else {return;};
        self.keyboard_window_cycle.cancel_cycle();
        let keyboard=self.seat.get_keyboard().expect("keyboard");
        let target=self.native_keyboard_target(Some(surface.clone()));
        keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
        self.focused=Some(surface);
        println!("MELANIA_NATIVE_FOCUS_FOLLOWS_POINTER={id}");
        let _=std::io::stdout().flush();
    }

    /// Changes to model geometry are bounded and require an active real
    /// pointer grab. A compositor-only change is not proof of repaint; the
    /// current KMS stream still presents only on subsequent client commits.
    fn apply_window_motion(&mut self,point:Point<f64,Logical>) {
        if !self.multi_window_mode {return;}
        if self.window_interaction.active_key().is_some_and(|key|
            self.known_window_surfaces.get(key)
                .is_some_and(|surface|self.native_multi_tab_locked(surface))) {
            self.window_interaction.cancel();
            return;
        }
        let Some((key,rect))=self.window_interaction.motion(point.x,point.y) else {
            return;
        };
        match self.window_interaction.active_kind() {
            Some(InteractionKind::Move)=>{
                let moved=if self.dynamic_window_mode {
                    // Avoid issuing redundant GPU damage for a pointer event
                    // that didn't change the client's screen position.
                    self.dynamic_scene.position(key)!=Some((rect.x,rect.y)) &&
                        self.dynamic_scene.move_to(key,rect.x,rect.y).is_ok()
                } else {
                    self.multi_scene.move_to(key,rect.x,rect.y).is_ok()
                };
                if moved {
                    if self.managed_xdg_mode && self.dynamic_window_mode {
                        // Save the real pointer-drag placement for restore.
                        if let Some(surface)=self.known_window_surfaces.get(key) {
                            if let Some((_,model))=self.managed_windows.iter_mut()
                                .find(|(role,_)|role==surface) {
                                model.update_normal_geometry(rect);
                            }
                        }
                    }
                    if self.managed_xdg_mode && self.dynamic_window_mode {
                        self.reposition_native_popups_for_parent(key);
                    }
                    self.note_scene_change();
                    println!("MELANIA_NATIVE_WINDOW_DRAG_MODEL={} x={} y={}",
                             key,rect.x,rect.y);
                    if self.dynamic_window_mode {
                        // The dynamic scene is presented through the existing
                        // asynchronous real-ACK KMS path, never on mouse
                        // motion without a verified framebuffer result.
                        if (self.persistent_kms_mode || self.continuous_frame_count<self.continuous_frame_target) {
                            if let Err(error)=self.submit_continuous_frame() {
                                eprintln!("dynamic QEMU drag KMS rejected: {error}");
                            }
                        }
                    } else if let Err(error)=self.submit_drag_frame() {
                        eprintln!("QEMU drag KMS frame rejected: {error}");
                    }
                }
            },
            Some(InteractionKind::ResizeBottomRight | InteractionKind::Resize(_))=>{
                if !self.managed_xdg_mode || !self.dynamic_window_mode {
                    println!("MELANIA_NATIVE_WINDOW_RESIZE_PREVIEW={} w={} h={}",
                             key,rect.width,rect.height);
                    return;
                }
                let Some(surface)=self.known_window_surfaces.get(key).cloned() else{return;};
                let Some(top)=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==&surface).cloned() else{return;};
                if self.managed_pending_resize.iter().any(|(role,pending)|
                    role==&surface && *pending==rect) {return;}
                self.managed_pending_resize.retain(|(role,_)|role!=&surface);
                self.managed_pending_resize.push((surface.clone(),rect));
                self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.push((
                    surface.clone(),(rect.width as usize,rect.height as usize)
                ));
                top.with_pending_state(|pending|{
                    pending.states.set(xdg_toplevel::State::Resizing);
                    pending.size=Some((rect.width,rect.height).into());
                });
                top.send_pending_configure();
                println!("MELANIA_NATIVE_XDG_RESIZE_CONFIGURE={} x={} y={} w={} h={}",
                         key,rect.x,rect.y,rect.width,rect.height);
            },
            None=>{},
        }
    }

    /// A real libinput pointer movement can repaint the compositor's
    /// retained scene without requiring an extra wl_surface.commit.
    /// Stage38 is intentionally limited to ONE additional frame (ordinal 4).
    fn submit_drag_frame(&mut self) -> Result<(),Box<dyn Error>> {
        if !self.drag_redraw_mode || self.pixel_frame_count!=3 ||
           self.async_pending.is_some() ||
           self.multi_scene.layout_generation()==self.presented_layout_generation {
            return Ok(());
        }
        let frame=self.multi_scene.composite()
            .map_err(|_|"QEMU drag scene compose failed")?;
        if !self.render_scheduler.damage() {
            return Err("QEMU drag damage rejected by suspended session".into());
        }
        let ticket=self.render_scheduler.begin_frame()
            .ok_or("QEMU drag presentation already in progress")?;
        if let Err(error)=self.begin_generation_proof(self.multi_scene.layout_generation()) {
            self.render_scheduler.fail_present(ticket);
            return Err(error);
        }
        let worker=self.async_stream.as_ref()
            .ok_or("QEMU drag KMS worker unavailable")?;
        if worker.submit(FrameJob{ticket,ordinal:4,pixels:frame}).is_err() {
            self.reject_generation_proof();
            self.render_scheduler.fail_present(ticket);
            return Err("QEMU drag KMS queue rejected fourth frame".into());
        }
        self.async_pending=Some(PendingAsyncFrame{
            client:None,ticket,ordinal:4,
            layout_generation:self.multi_scene.layout_generation(),
        });
        println!("MELANIA_NATIVE_DRAG_FRAME_SUBMITTED=4");
        std::io::stdout().flush()?;
        Ok(())
    }

    /// QEMU-only fifth presentation: remove the destroyed client's old
    /// pixels from the *actual* KMS framebuffer while its peer stays alive.
    /// The fourth-frame ticket must have been acknowledged first.
    fn submit_close_frame(&mut self) -> Result<(),Box<dyn Error>> {
        if !self.close_redraw_mode || self.pixel_frame_count!=4 ||
           self.async_pending.is_some() ||
           self.multi_scene.window_count()!=1 ||
           !self.render_scheduler.needs_redraw() {
            return Err("QEMU close frame not ready: missing live survivor or damage".into());
        }
        let frame=self.multi_scene.composite()
            .map_err(|_|"QEMU close scene compose failed")?;
        let ticket=self.render_scheduler.begin_frame()
            .ok_or("QEMU close frame could not acquire next KMS ticket")?;
        if let Err(error)=self.begin_generation_proof(self.multi_scene.layout_generation()) {
            self.render_scheduler.fail_present(ticket);
            return Err(error);
        }
        let worker=self.async_stream.as_ref()
            .ok_or("QEMU close frame KMS worker unavailable")?;
        if worker.submit(FrameJob{ticket,ordinal:5,pixels:frame}).is_err() {
            self.reject_generation_proof();
            self.render_scheduler.fail_present(ticket);
            return Err("QEMU close frame was not accepted by KMS worker".into());
        }
        self.async_pending=Some(PendingAsyncFrame{
            client:None,ticket,ordinal:5,
            layout_generation:self.multi_scene.layout_generation(),
        });
        println!("MELANIA_NATIVE_CLOSE_FRAME_SUBMITTED=5");
        std::io::stdout().flush()?;
        Ok(())
    }

    /// Submit exactly one sixth-frame update from the NEW real wl_shm buffer.
    /// The old first wl_surface must already be destroyed and slot 1 freed.
    /// This is deliberately opt-in for the disposable QEMU guest only.
    fn submit_reopen_frame(&mut self,surface:&WlSurface,buffer:wl_buffer::WlBuffer)
        ->Result<(),Box<dyn Error>>
    {
        if !self.reopen_redraw_mode || self.pixel_frame_count!=5 ||
           !self.close_frame_presented || self.async_pending.is_some() ||
           self.known_window_surfaces.get(1).is_some() ||
           self.multi_scene.window_count()!=1 {
            return Err("QEMU sixth frame requires one closed and one live window".into());
        }
        let imported=with_buffer_contents(&buffer,|ptr,len,metadata|{
            native_client_frame::copy_client_shm(ptr,len,metadata)
        });
        let pixels=match imported {
            Ok(Ok(pixels))=>pixels,
            _=>return Err("QEMU reopened Wayland client did not provide valid wl_shm pixels".into()),
        };
        let key=self.known_window_surfaces.register(surface.clone())
            .map_err(|_|"QEMU reopening exceeds stable slot limit")?;
        if key!=1 { return Err("QEMU reopened surface failed to reuse the freed slot".into()); }
        self.multi_scene.upsert(key,pixels)
            .map_err(|_|"QEMU reopened window invalid scene image")?;
        self.note_scene_change();
        let frame=self.multi_scene.composite()
            .map_err(|_|"QEMU reopened window scene cannot be composed")?;
        if !self.render_scheduler.damage() {
            return Err("QEMU reopen damage rejected by seat scheduler".into());
        }
        let ticket=self.render_scheduler.begin_frame()
            .ok_or("QEMU reopen frame could not acquire KMS ticket")?;
        if let Err(error)=self.begin_generation_proof(self.multi_scene.layout_generation()) {
            self.render_scheduler.fail_present(ticket);
            return Err(error);
        }
        let worker=self.async_stream.as_ref()
            .ok_or("QEMU reopen frame KMS worker unavailable")?;
        if worker.submit(FrameJob{ticket,ordinal:6,pixels:frame}).is_err() {
            self.reject_generation_proof();
            self.render_scheduler.fail_present(ticket);
            return Err("QEMU reopening sixth frame rejected by KMS worker".into());
        }
        self.async_pending=Some(PendingAsyncFrame{
            client:Some((surface.clone(),buffer)),
            ticket,ordinal:6,
            layout_generation:self.multi_scene.layout_generation(),
        });
        println!("MELANIA_NATIVE_REOPEN_WINDOW_SLOT={key}");
        println!("MELANIA_NATIVE_CLIENT_REOPENED_XDG_COMMITTED=true");
        println!("MELANIA_NATIVE_REOPEN_FRAME_SUBMITTED=6");
        std::io::stdout().flush()?;
        Ok(())
    }

    /// Poll the worker without blocking the Smithay/calloop dispatcher.
    /// No callback, buffer.release(), or frame counter is issued before the
    /// worker has read the genuine KMS ACK from the VM Rust DRM process.
    fn poll_async_kms(&mut self) -> Result<(),Box<dyn Error>> {
        if !self.async_kms_mode {return Ok(());}
        let worker=self.async_stream.as_ref().ok_or("async KMS worker not connected")?;
        let reply=match worker.try_result() {
            Ok(Some(result))=>result,
            Ok(None)=>return Ok(()),
            Err(error)=>return Err(format!("async KMS worker disconnected: {error}").into()),
        };
        let pending=self.async_pending.take()
            .ok_or("KMS worker returned an ACK without a pending Wayland frame")?;
        if pending.ticket!=reply.ticket || pending.ordinal!=reply.ordinal {
            return Err("async KMS ticket or frame ordinal mismatch".into());
        }
        if let Err(error)=reply.status {
            self.reject_generation_proof();
            self.render_scheduler.fail_present(pending.ticket);
            return Err(format!("async Rust KMS presentation failed: {error}").into());
        }
        if !self.render_scheduler.complete_present(pending.ticket) {
            self.reject_generation_proof();
            return Err("async KMS ACK invalidated by seat pause or GPU change".into());
        }
        // The native scene generation is checked only after the verified
        // CRTC FB_ID ACK and before clients are notified of presentation.
        self.confirm_generation_proof(pending.layout_generation)?;
        self.pixel_frame_count=pending.ordinal;
        self.pixel_ready=self.pixel_frame_count==self.pixel_frame_target;
        self.presented_layout_generation=pending.layout_generation;
        if self.multi_window_mode && pending.ordinal==3 &&
           self.multi_scene.window_count()==2 {
            self.two_window_frame_presented=true;
        }
        if self.drag_redraw_mode && pending.ordinal==4 {
            self.drag_frame_presented=true;
        }
        if self.close_redraw_mode && pending.ordinal==5 {
            self.close_frame_presented=true;
        }
        if self.reopen_redraw_mode && pending.ordinal==6 &&
           self.multi_scene.window_count()==2 &&
           self.known_window_surfaces.get(1).is_some() &&
           self.known_window_surfaces.get(2).is_some() {
            // Capture the state at the actual KMS ACK. The test client is
            // allowed to destroy its window after receiving frame.done.
            self.reopen_frame_presented=true;
        }
        println!("MELANIA_NATIVE_LIVE_KMS_FRAME_ACK={}",pending.ordinal);
        println!("MELANIA_NATIVE_SCHEDULED_FRAME_ACK={}",pending.ordinal);
        println!("MELANIA_NATIVE_ASYNC_FRAME_COMPLETED={}",pending.ordinal);
        if let Some((surface,buffer))=pending.client {
            println!("MELANIA_NATIVE_CLIENT_SHM_IMPORTED=true");
            println!("MELANIA_NATIVE_CLIENT_FRAME_INDEX={}",pending.ordinal);
            println!("MELANIA_NATIVE_CLIENT_FRAME_COMPOSED=true");
            if self.frame_callbacks_probe {
                let delivered=complete_presented_frame(
                    &surface,pending.ordinal as u32*16
                );
                if self.reopen_redraw_mode && pending.ordinal==6 && delivered!=1 {
                    return Err("reopened client did not request a real sixth-frame Wayland callback".into());
                }
                self.frame_callback_count=self.frame_callback_count.saturating_add(delivered);
                if self.reopen_redraw_mode && pending.ordinal==6 {
                    println!("MELANIA_NATIVE_REOPEN_FRAME_CALLBACK_DONE=true");
                }
                println!("MELANIA_NATIVE_FRAME_CALLBACK_DONE={}",pending.ordinal);
                println!("MELANIA_NATIVE_FRAME_CALLBACK_COUNT={}",self.frame_callback_count);
            }
            buffer.release();
            if self.reopen_redraw_mode && pending.ordinal==6 {
                println!("MELANIA_NATIVE_REOPEN_FRAME_ACKED=6");
            }
        } else {
            match pending.ordinal {
                4 if self.drag_redraw_mode=>
                    println!("MELANIA_NATIVE_DRAG_FRAME_ACKED=4"),
                5 if self.close_redraw_mode=>{
                    // A surviving real wl_surface requested this callback
                    // before A was destroyed. Only the fifth DRM FB_ID ACK
                    // may complete it, not display.sync or an idle timer.
                    let survivor=self.known_window_surfaces.get(2).cloned()
                        .ok_or("QEMU surviving Wayland window unavailable after KMS ACK")?;
                    let delivered=complete_presented_frame(&survivor,5*16);
                    if delivered!=1 {
                        return Err("QEMU close KMS presentation did not complete survivor callback".into());
                    }
                    self.frame_callback_count=self.frame_callback_count.saturating_add(delivered);
                    println!("MELANIA_NATIVE_FRAME_CALLBACK_COUNT={}",self.frame_callback_count);
                    println!("MELANIA_NATIVE_CLOSE_FRAME_CALLBACK_DONE=true");
                    println!("MELANIA_NATIVE_CLOSE_FRAME_ACKED=5");
                },
                _=>return Err("unexpected compositor-only KMS frame".into()),
            }
        }
        if self.close_redraw_mode && pending.ordinal==4 {
            self.submit_close_frame()?;
        }
        std::io::stdout().flush()?;
        Ok(())
    }
}

// Smithay 0.7 exposes the ACKed-at-commit popup geometry through
// XdgPopupSurfaceData.current/current_serial, not with_committed_state()
// (which only exists on newer Smithay APIs). Never use server_pending:
// a sent configure is not proof of a client ACKed buffer.
fn acked_native_popup_geometry(surface:&WlSurface)->Option<Rectangle<i32,Logical>> {
    with_states(surface,|states|{
        let role=states.data_map.get::<XdgPopupSurfaceData>()?.lock().ok()?;
        role.current_serial.map(|_|role.current.geometry)
    })
}

impl BridgeState {
    /// The caller chooses whether the root itself is a popup to remove, or
    /// a still-live XDG toplevel whose descendants must be dismissed.
    /// Deferred GPU damage allows a parent minimize/close to publish the
    /// whole transaction in one KMS frame, never a half-removed menu.
    fn evict_native_popup_tree(
        &mut self,surface:&WlSurface,keep_root:bool,defer_redraw:bool
    )->bool {
        // Treat popup teardown as a single bounded transaction. In particular,
        // a malformed parent cycle must not cause recursive stack overflow,
        // and no intermediate frame/focus update may point at a descendant
        // which is also about to be removed.
        let edges=self.native_popup_roles.iter()
            .map(|(popup,parent)|(parent.clone(),popup.wl_surface().clone()))
            .collect::<Vec<_>>();
        let removal=if keep_root {
            melania_native::native_popup_layout::popup_descendant_teardown_order(
                surface,&edges)
        } else {
            melania_native::native_popup_layout::popup_teardown_order(
                surface,&edges)
        };
        let focused_removed=self.focused.as_ref().is_some_and(|focus|
            removal.contains(focus));
        let pressed_removed=self.last_xdg_press.as_ref().is_some_and(|(pressed,_)|
            removal.contains(pressed));
        let popup_pressed_removed=self.last_popup_press.as_ref().is_some_and(|(pressed,_)|
            removal.contains(pressed));
        // A dismissed popup must never retain ownership of a later click.
        self.grabbed_popup_roles.retain(|role|!removal.contains(role));

        let mut scene_changed=false;
        for candidate in &removal {
            // The caller has already sent popup_done to the root, or the
            // root role is already destroyed. Descendants receive it once.
            if candidate!=surface {
                if let Some((child,_))=self.native_popup_roles.iter()
                    .find(|(role,_)|role.wl_surface()==candidate) {
                    child.send_popup_done();
                }
            }
            self.native_popup_roles.retain(|(role,_)|
                role.wl_surface()!=candidate);
            if let Some(key)=self.known_window_surfaces.remove(candidate) {
                scene_changed|=self.dynamic_scene.remove(key);
                self.window_interaction.cancel_for_key(key);
            }
        }
        // Request only one compositor-only GPU redraw for the entire
        // subtree, after all old scene pixels have been evicted.
        if scene_changed && !defer_redraw {
            self.note_scene_change();
            if self.continuous_kms_mode &&
               (self.persistent_kms_mode ||
                self.continuous_frame_count<self.continuous_frame_target) {
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("native popup removal KMS damage rejected: {error}");
                }
            }
        }
        if pressed_removed {self.last_xdg_press=None;}
        if popup_pressed_removed {self.last_popup_press=None;}
        if focused_removed {
            self.focused=None;
            let target=self.pointer_target(self.pointer_position);
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let keyboard_target=self.native_keyboard_target(target.as_ref().map(|(next,_)|next.clone()));
            let replacement=keyboard_target.as_ref().map(|focus|focus.surface().clone());
            keyboard.set_focus(self,keyboard_target,SERIAL_COUNTER.next_serial());
            self.focused=replacement;
            let pointer=self.seat.get_pointer().expect("pointer");
            pointer.motion(self,target,&MotionEvent{
                location:self.pointer_position,
                serial:SERIAL_COUNTER.next_serial(),time:0,
            });
            pointer.frame(self);
        }
        scene_changed
    }
    fn evict_native_popup(&mut self,surface:&WlSurface) {
        let _=self.evict_native_popup_tree(surface,false,false);
    }

    /// Dismiss the actual grabbed popup subtree on a physical outside click.
    /// If the click is inside an earlier grabbed popup, only nested submenus
    /// are removed and the click may still reach that surviving parent.
    /// A click outside the entire stack is consumed (along with its release)
    /// to prevent accidental click-through to a different application.
    fn dismiss_grabbed_popups_on_press(&mut self,point:Point<f64,Logical>)->bool {
        if self.grabbed_popup_roles.is_empty() {return false;}
        let clicked=self.pointer_target(point).map(|(surface,_)|surface);
        let edges=self.native_popup_roles.iter()
            .map(|(role,parent)|(parent.clone(),role.wl_surface().clone()))
            .collect::<Vec<_>>();
        let removals=melania_native::native_popup_layout::popup_click_dismissals(
            &self.grabbed_popup_roles,clicked.as_ref(),&edges);
        if removals.is_empty() {return false;}
        // Evict the outermost affected role once, including all of its
        // descendants. This sends their popup_done events in bounded
        // descendant-before-parent order and requests only ONE KMS redraw.
        let outermost=removals.last().expect("nonempty dismissals").clone();
        if let Some(role)=self.native_popup_roles.iter()
            .find(|(role,_)|role.wl_surface()==&outermost)
            .map(|(role,_)|role.clone()) {
            role.send_popup_done();
        }
        self.evict_native_popup(&outermost);
        println!("MELANIA_NATIVE_XDG_POPUP_OUTSIDE_PRESS_DISMISSED=true");
        let _=std::io::stdout().flush();
        // If another grabbed popup still owns input, the click is within
        // that surviving parent and may be forwarded to it.
        self.grabbed_popup_roles.is_empty()
    }

    /// Esc from the real active libinput seat dismisses only a mapped XDG
    /// popup belonging to the focused parent chain, never another app's menu.
    /// The client receives the standard popup_done; visible pixels leave the
    /// DRM scene through the existing verified compositor-only KMS path.
    fn dismiss_focused_popup_on_escape(&mut self)->bool {
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() {return false;}
        let Some(focused)=self.focused.as_ref().and_then(|role|
            self.known_window_surfaces.id_of(role)) else {return false;};
        let roles=self.native_popup_roles.iter().filter_map(|(popup,parent)|{
            let parent_key=self.known_window_surfaces.id_of(parent)?;
            let popup_key=self.known_window_surfaces.id_of(popup.wl_surface())?;
            let mapped=self.dynamic_scene.geometry(popup_key).is_some();
            Some((parent_key,popup_key,mapped))
        }).collect::<Vec<_>>();
        let Some(target)=melania_native::native_popup_layout::escape_popup_target(
            focused,&roles
        ) else {return false;};
        let popup=self.native_popup_roles.iter().find(|(role,_)|
            self.known_window_surfaces.id_of(role.wl_surface())==Some(target)
        ).map(|(role,_)|role.clone());
        let Some(popup)=popup else {return false;};
        popup.send_popup_done();
        self.evict_native_popup(popup.wl_surface());
        println!("MELANIA_NATIVE_XDG_POPUP_ESCAPE_DISMISSED={target}");
        let _=std::io::stdout().flush();
        true
    }

    fn reposition_native_popups_for_parent(&mut self,parent_key:u64) {
        // Traverse the bounded parent/popup tree in depth-first order.
        // Moving only immediate children would strand nested submenus.
        let mut pending=vec![parent_key];
        let mut visited=0usize;
        while let Some(key)=pending.pop() {
            visited+=1;
            if visited>9 {
                eprintln!("native popup hierarchy exceeded bounded depth");
                break;
            }
            let Some((px,py,_,_))=self.dynamic_scene.geometry(key) else {continue;};
            let moves=self.native_popup_roles.iter().filter_map(|(popup,parent)|{
                if self.known_window_surfaces.id_of(parent)!=Some(key) {return None;}
                let child_key=self.known_window_surfaces.id_of(popup.wl_surface())?;
                let g=acked_native_popup_geometry(popup.wl_surface())?;
                let placement=PopupPlacement::new(key,g.loc.x,g.loc.y,g.size.w,g.size.h)?;
                let (x,y)=placement.absolute(px,py,1280,800)?;
                Some((child_key,x,y))
            }).collect::<Vec<_>>();
            for (child_key,x,y) in moves {
                if self.dynamic_scene.position(child_key)!=Some((x,y)) {
                    let _=self.dynamic_scene.move_to(child_key,x,y);
                }
                pending.push(child_key);
            }
        }
    }

    /// A state change must revoke the grab of its own surface, not one
    /// belonging to a different Wayland client.
    fn cancel_surface_grab(&mut self,surface:&WlSurface) {
        if let Some(key)=self.known_window_surfaces.id_of(surface) {
            self.window_interaction.cancel_for_key(key);
        }
    }

    /// Only imported, mapped layer-shell buffers may reserve normal window
    /// workspace. This is deliberately bounded to the QEMU output until real
    /// multi-output KMS owners and their local work areas are operational.
    fn mapped_normal_work_area(&self)->Option<WindowRect> {
        let mut reservations=layer_surface_layout::WorkAreaReservations::default();
        for (_,layer) in &self.layer_surfaces {
            let surface=layer.wl_surface();
            let Some(key)=self.known_window_surfaces.id_of(surface) else {continue;};
            if self.dynamic_scene.geometry(key).is_none() {continue;}
            let cached=with_states(surface,|states|{
                *states.cached_state.get::<LayerSurfaceCachedState>().current()
            });
            if i32::from(cached.exclusive_zone)<=0 {continue;}
            let shell_layer=match cached.layer {
                WlrLayer::Background=>ShellLayer::Background,
                WlrLayer::Bottom=>ShellLayer::Bottom,
                WlrLayer::Top=>ShellLayer::Top,
                WlrLayer::Overlay=>ShellLayer::Overlay,
            };
            let request=LayerRequest {
                layer:shell_layer,
                anchors:Anchors{
                    top:cached.anchor.contains(WlrAnchor::TOP),
                    bottom:cached.anchor.contains(WlrAnchor::BOTTOM),
                    left:cached.anchor.contains(WlrAnchor::LEFT),
                    right:cached.anchor.contains(WlrAnchor::RIGHT),
                },
                width:cached.size.w.max(0) as u32,
                height:cached.size.h.max(0) as u32,
                margins:Insets{
                    top:cached.margin.top,right:cached.margin.right,
                    bottom:cached.margin.bottom,left:cached.margin.left,
                },
                exclusive_zone:i32::from(cached.exclusive_zone),
            };
            let placement=layer_surface_layout::place(request,1280,800).ok()?;
            reservations.add(placement.reservation);
        }
        let area=reservations.normal_area(1280,800).ok()?;
        let rect=WindowRect{
            x:area.x,y:area.y,width:area.width as i32,height:area.height as i32
        };
        rect.valid_for(1280,800).then_some(rect)
    }

    /// Native XDG auto-tiling: a plan is purely geometry until every affected
    /// client ACKs XDG configure and commits a matching wl_shm image.
    /// One actual output, one workspace in the disposable QEMU bridge. No
    /// scene pixel mutation or speculative DRM frame ACK happens here.
    fn reflow_auto_tiling(&mut self) {
        if !self.auto_tiling.enabled() || !self.managed_xdg_mode ||
           !self.dynamic_window_mode || !self.multi_window_mode {return;}
        let work=if self.gtk_layer_mode {
            self.mapped_normal_work_area()
        } else {
            Some(WindowRect{x:0,y:0,width:1280,height:800})
        };
        let Some(work)=work else {return;};

        // Tiled windows with normal XDG state participate in the layout;
        // minimized and user-maximized/fullscreen/snapped roles do not.
        for (surface,model) in &self.managed_windows {
            let Some(id)=self.known_window_surfaces.id_of(surface) else {continue;};
            let state=model.state();
            let _=self.auto_tiling.set_minimized(id,
                state==WindowDisplayState::Minimized);
            let _=self.auto_tiling.set_role_excluded(id,
                state!=WindowDisplayState::Normal &&
                state!=WindowDisplayState::Minimized);
        }
        if self.combined_tab_tiling_mode && self.tab_stack_mode &&
           self.tab_groups.visible_ids().iter().any(|id|
               self.tab_groups.group_tabs(*id).is_ok_and(|tabs|tabs.len()>1)) {
            self.arm_native_tab_tiling(work);
            return;
        }
        let placements=match self.auto_tiling.plan(work,1280,800) {
            Ok(Some(placements))=>placements,
            Ok(None)=>return,
            Err(error)=>{
                eprintln!("MELANIA_NATIVE_AUTO_TILING_REFUSED={error:?}");
                return;
            },
        };

        // Commit geometry requests only after the complete layout is valid.
        // For changed sizes, wait for the client's matching wl_shm buffer.
        // For position-only changes, already-accepted owned pixels can be
        // moved by the compositor directly: xdg_toplevel has no (x,y)
        // configure and clients need not commit a new same-sized buffer.
        let mut changes=Vec::new();
        for placement in placements {
            let Some(surface)=self.known_window_surfaces.get(placement.window_id).cloned()
                else {continue;};
            let Some((_,window))=self.managed_windows.iter_mut()
                .find(|(role,_)|role==&surface) else {continue;};
            if window.set_tiled_geometry(placement.rect) {
                changes.push((surface,placement.rect));
            }
        }
        let mut retained_scene_moved=false;
        for (surface,rect) in changes {
            // NEVER relocate pixels with an outstanding XDG resize or an
            // uncommitted size. This path is valid only for an existing,
            // visible, already-owned shm image of the *same* dimensions.
            let pending=self.managed_pending_sizes.iter().any(|(role,_)|role==&surface)
                || self.managed_pending_resize.iter().any(|(role,_)|role==&surface);
            if !pending && self.lifecycle.seat_active() &&
               !self.native_presentation_guard.permanently_revoked() {
                if let Some(key)=self.known_window_surfaces.id_of(&surface) {
                    if let Some((x,y,width,height))=self.dynamic_scene.geometry(key) {
                        if width==rect.width as usize && height==rect.height as usize &&
                           self.dynamic_scene.is_visible(key)==Some(true) {
                            if (x,y)!=(rect.x,rect.y) {
                                if self.dynamic_scene.move_to(key,rect.x,rect.y).is_ok() {
                                    self.reposition_native_popups_for_parent(key);
                                    retained_scene_moved=true;
                                    println!("MELANIA_NATIVE_AUTO_TILE_RETAINED_MOVE={key} x={} y={}",
                                        rect.x,rect.y);
                                    continue;
                                }
                            } else {
                                // Current client pixels and geometry already
                                // match; no XDG configure or new KMS work.
                                continue;
                            }
                        }
                    }
                }
            }
            let top=self.xdg_shell.toplevel_surfaces().iter()
                .find(|top|top.wl_surface()==&surface).cloned();
            let Some(top)=top else {continue;};
            self.cancel_surface_grab(&surface);
            top.with_pending_state(|state|{
                state.states.unset(xdg_toplevel::State::Resizing);
                state.size=Some((rect.width,rect.height).into());
            });
            top.send_pending_configure();
            self.managed_pending_resize.retain(|(role,_)|role!=&surface);
            self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
            self.managed_pending_sizes.push((
                surface.clone(),(rect.width as usize,rect.height as usize)
            ));
            println!("MELANIA_NATIVE_AUTO_TILE_XDG_CONFIGURED={}x{} at {},{}",
                rect.width,rect.height,rect.x,rect.y);
        }
        if retained_scene_moved {
            self.note_scene_change();
            if self.continuous_kms_mode &&
               (self.persistent_kms_mode ||
                self.continuous_frame_count<self.continuous_frame_target) {
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("native tiled retained-frame swap rejected: {error}");
                }
            }
        }
    }

    /// Real XDG configure dispatch for an opt-in disposable QEMU VT.
    /// Validate every registered role and retained client image before
    /// sending any configure; no production login can enable this path.
    fn arm_native_tab_tiling(&mut self,work:WindowRect) {
        if !self.combined_tab_tiling_mode || !self.tab_stack_mode ||
           !self.auto_tiling.enabled() || self.tab_resize_transaction.has_pending() ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() ||
           self.window_interaction.active_key().is_some() ||
           !self.grabbed_popup_roles.is_empty() {return;}
        let slots=match plan_tab_stacks(
            &self.auto_tiling,&self.tab_groups,work,1280,800
        ) {
            Ok(Some(slots)) if !slots.is_empty()=>slots,
            Ok(_)=>return,
            Err(error)=>{
                eprintln!("MELANIA_NATIVE_COMBINED_TILING_PLAN_REFUSED={error:?}");
                return;
            }
        };
        let mut roles=Vec::new();
        for slot in &slots {
            for &id in &slot.members {
                // Don't arm for unmapped clients or incomplete earlier
                // single-client resizes: old scene must remain intact.
                if self.dynamic_scene.geometry(id).is_none(){return;}
                let Some(surface)=self.known_window_surfaces.get(id).cloned()
                    else{return;};
                if !self.managed_windows.iter().any(|(r,m)|
                    r==&surface && m.state()==WindowDisplayState::Normal) ||
                   self.managed_pending_sizes.iter().any(|(r,_)|r==&surface) {
                    return;
                }
                let Some(top)=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==&surface).cloned()
                    else{return;};
                roles.push((id,top,slot.rect));
            }
        }
        let epoch=match self.tab_resize_transaction.begin(&slots,1280,800) {
            Ok(epoch)=>epoch,
            Err(error)=>{
                eprintln!("MELANIA_NATIVE_COMBINED_TILING_BEGIN_REFUSED={error:?}");
                return;
            }
        };
        self.tab_resize_images.clear();
        self.tab_resize_started_at=Some(Instant::now());
        for (id,top,rect) in roles {
            self.cancel_surface_grab(top.wl_surface());
            top.with_pending_state(|pending|{
                pending.states.unset(xdg_toplevel::State::Resizing);
                pending.size=Some((rect.width,rect.height).into());
            });
            // Smithay 0.7 sends this serial to the real Wayland client.
            let serial:u32=top.send_configure().into();
            if let Err(error)=self.tab_resize_transaction.sent_configure(epoch,id,serial) {
                eprintln!("MELANIA_NATIVE_COMBINED_TILING_CONFIGURE_REFUSED={error:?}");
                self.tab_resize_transaction.abort(epoch);
                self.tab_resize_images.clear();
                self.tab_resize_started_at=None;
                return;
            }
            println!("MELANIA_NATIVE_COMBINED_TILING_XDG_SENT={id} serial={serial} size={}x{}",
                     rect.width,rect.height);
        }
        println!("MELANIA_NATIVE_COMBINED_TILING_ARMED={epoch} clients={}",
                 slots.iter().map(|slot|slot.members.len()).sum::<usize>());
        let _=std::io::stdout().flush();
    }

    /// Stage a bounded, independently owned Wayland wl_shm image without
    /// touching the visible scene. Only the final client commit may publish
    /// the complete output-wide transaction with ONE damage generation.
    /// The real Smithay ack_configure callback is the only ACK source.
    fn stage_native_tab_resize_image(&mut self,id:u64,pixels:WindowPixels)->bool {
        let Some(epoch)=self.tab_resize_transaction.epoch() else{return false;};
        let width=pixels.width();
        let height=pixels.height();
        let ready=match self.tab_resize_transaction.owned_buffer_committed(
            epoch,id,width,height
        ) {
            Ok(ready)=>ready,
            Err(error)=>{
                eprintln!("MELANIA_NATIVE_TAB_RESIZE_RECEIPT_REFUSED={error:?}");
                self.tab_resize_transaction.abort(epoch);
                self.tab_resize_images.clear();
                self.tab_resize_started_at=None;
                return false;
            }
        };
        self.tab_resize_images.retain(|image|image.key!=id);
        self.tab_resize_images.push(WindowBatchUpdate{
            key:id,x:0,y:0,layer:SceneLayer::Normal,
            visible:false,image:pixels
        });
        if !ready {
            println!("MELANIA_NATIVE_TAB_RESIZE_IMAGE_STAGED={id} epoch={epoch}");
            return false;
        }
        // All events are dispatched on the Smithay seat thread; no other
        // client can interleave with this final owned-buffer callback.
        let slots=match self.tab_resize_transaction.finish(epoch) {
            Ok(slots)=>slots,
            Err(error)=>{
                eprintln!("MELANIA_NATIVE_TAB_RESIZE_FINISH_REFUSED={error:?}");
                self.tab_resize_images.clear();
                return false;
            }
        };
        let mut updates=std::mem::take(&mut self.tab_resize_images);
        let count=slots.iter().map(|slot|slot.members.len()).sum::<usize>();
        if updates.len()!=count {
            eprintln!("MELANIA_NATIVE_TAB_RESIZE_BATCH_INCOMPLETE=true");
            return false;
        }
        for update in &mut updates {
            let Some(slot)=slots.iter().find(|slot|slot.members.contains(&update.key))
                else {
                    eprintln!("MELANIA_NATIVE_TAB_RESIZE_MISSING_SLOT=true");
                    return false;
                };
            if (update.image.width(),update.image.height())!=
               (slot.rect.width as usize,slot.rect.height as usize) {
                eprintln!("MELANIA_NATIVE_TAB_RESIZE_STALE_SIZE=true");
                return false;
            }
            update.x=slot.rect.x;
            update.y=slot.rect.y;
            let minimized=self.known_window_surfaces.get(update.key)
                .is_some_and(|role|self.managed_windows.iter().any(|(r,model)|
                    r==role && model.state()==WindowDisplayState::Minimized));
            update.visible=slot.active==update.key && !minimized;
        }
        // Fully validated atomic batch: neither a failed memory preflight
        // nor a missing client can partially mutate the retained scene.
        if let Err(error)=self.dynamic_scene.upsert_batch(updates) {
            eprintln!("MELANIA_NATIVE_TAB_RESIZE_ATOMIC_SCENE_REFUSED={error:?}");
            return false;
        }
        for slot in &slots {
            for &key in &slot.members {
                let Some(surface)=self.known_window_surfaces.get(key).cloned()
                    else{continue;};
                if let Some((_,window))=self.managed_windows.iter_mut()
                    .find(|(role,_)|role==&surface) {
                    let _=window.set_tiled_geometry(slot.rect);
                }
                self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                self.managed_pending_resize.retain(|(role,_)|role!=&surface);
            }
            self.reposition_native_popups_for_parent(slot.active);
        }
        self.tab_resize_started_at=None;
        println!("MELANIA_NATIVE_TAB_RESIZE_ATOMIC_SCENE_READY={epoch} clients={count}");
        let _=std::io::stdout().flush();
        true
    }

    /// Until multi-tab configure/ACK can resize all group members as a
    /// single transaction, reject individual move/snap/maximize/resize.
    /// This avoids leaving other visible tabs at stale client dimensions.
    fn native_multi_tab_locked(&self,surface:&WlSurface)->bool {
        self.tab_stack_mode &&
        self.known_window_surfaces.id_of(surface).is_some_and(|id|
            self.tab_groups.group_tabs(id).is_ok_and(|tabs|tabs.len()>1))
    }

    /// This action is confined to a dedicated VM-owned VT and existing KMS
    /// stream. The normal desktop session and labwc never read these keys.
    fn native_tab_actions_allowed(&self)->bool {
        self.tab_stack_mode && self.managed_xdg_mode && self.dynamic_window_mode &&
        self.multi_window_mode && self.continuous_kms_mode &&
        self.persistent_kms_mode &&
        (!self.auto_tiling.enabled() || self.combined_tab_tiling_mode) &&
        !self.tab_resize_transaction.has_pending() &&
        self.lifecycle.seat_active() &&
        !self.native_presentation_guard.permanently_revoked() &&
        self.window_interaction.active_key().is_none() &&
        self.grabbed_popup_roles.is_empty()
    }

    /// The retained image is authoritative: hidden tabs retain client-owned
    /// pixels, but must not paint, capture the pointer, or receive keyboard
    /// focus on a future wl_surface.commit. Minimized roles stay hidden.
    fn sync_native_tab_visibility(&mut self) {
        if !self.tab_stack_mode {return;}
        let desired=self.managed_windows.iter().filter_map(|(surface,window)|{
            let id=self.known_window_surfaces.id_of(surface)?;
            let visible=window.state()!=WindowDisplayState::Minimized &&
                self.tab_groups.visible(id).unwrap_or(true);
            Some((id,surface.clone(),visible))
        }).collect::<Vec<_>>();
        let mut damaged=false;
        for (id,surface,visible) in desired {
            if self.dynamic_scene.geometry(id).is_none(){continue;}
            if let Ok(changed)=self.dynamic_scene.set_visible(id,visible) {
                damaged|=changed;
            }
            if !visible {
                // A hidden tab must never leave an interactive popup or
                // stale captured popup frame on top of another active tab.
                damaged|=self.evict_native_popup_tree(&surface,true,true);
            }
        }
        if damaged {
            self.note_scene_change();
            if self.continuous_kms_mode &&
               (self.persistent_kms_mode ||
                self.continuous_frame_count<self.continuous_frame_target) {
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("native tab visibility KMS refused: {error}");
                }
            }
        }
    }

    fn activate_native_tab(&mut self,id:u64) {
        if !self.native_tab_actions_allowed(){return;}
        let Some(surface)=self.known_window_surfaces.get(id).cloned() else {return;};
        if !self.managed_windows.iter().any(|(role,model)|
            role==&surface && model.state()==WindowDisplayState::Normal) {return;}
        if self.tab_groups.activate(id).is_err(){return;}
        self.sync_native_tab_visibility();
        if self.dynamic_scene.is_visible(id)!=Some(true){return;}
        let previous=self.focused.clone();
        if previous.as_ref()!=Some(&surface){
            if let Some(old)=previous.as_ref().and_then(|role|
                self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==role).cloned()) {
                old.with_pending_state(|pending|{
                    pending.states.unset(xdg_toplevel::State::Activated);
                });
                old.send_pending_configure();
            }
            if let Some(new)=self.xdg_shell.toplevel_surfaces().iter()
                .find(|top|top.wl_surface()==&surface).cloned() {
                new.with_pending_state(|pending|{
                    pending.states.set(xdg_toplevel::State::Activated);
                });
                new.send_pending_configure();
            }
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let target=self.native_keyboard_target(Some(surface.clone()));
            keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
            self.focused=Some(surface);
        }
        let target=self.pointer_target(self.pointer_position);
        let pointer=self.seat.get_pointer().expect("pointer");
        pointer.motion(self,target,&MotionEvent{
            location:self.pointer_position,
            serial:SERIAL_COUNTER.next_serial(),time:0,
        });
        pointer.frame(self);
        println!("MELANIA_NATIVE_TAB_ACTIVE={id}");
    }

    /// Attach the focused, already-buffered client to the most recently
    /// stacked/visible sibling. For this first QEMU integration, only equal
    /// buffer sizes are accepted: no speculative resize/ACK or blank tab.
    /// The source's original floating geometry is preserved on its model.
    fn attach_focused_native_tab(&mut self) {
        if !self.native_tab_actions_allowed(){return;}
        let Some(surface)=self.focused.clone() else {return;};
        let Some(source)=self.known_window_surfaces.id_of(&surface) else {return;};
        if self.dynamic_scene.is_visible(source)!=Some(true) ||
           self.tab_groups.group_tabs(source).map_or(true,|tabs|tabs.len()!=1) ||
           !self.managed_windows.iter().any(|(role,model)|
               role==&surface && model.state()==WindowDisplayState::Normal &&
               (!model.is_tiled() || self.combined_tab_tiling_mode)) {return;}
        let Some((_,_,width,height))=self.dynamic_scene.geometry(source) else{return;};
        if self.managed_pending_sizes.iter().any(|(role,_)|role==&surface){return;}
        let target=self.dynamic_scene.focusable_normal_keys_top_first()
            .into_iter().filter(|&id|id!=source).find(|&id|{
                self.tab_groups.visible(id)==Ok(true) &&
                self.dynamic_scene.geometry(id).is_some_and(|(_,_,w,h)|
                    w==width && h==height) &&
                self.known_window_surfaces.get(id).is_some_and(|role|
                    self.managed_windows.iter().any(|(r,m)|
                        r==role && m.state()==WindowDisplayState::Normal) &&
                    !self.managed_pending_sizes.iter().any(|(r,_)|r==role)) &&
                self.tab_groups.group_tabs(id).is_ok_and(|tabs|tabs.len()<8)
            });
        let Some(target)=target else {return;};
        let Some((x,y,_,_))=self.dynamic_scene.geometry(target) else{return;};
        let rect=WindowRect{x,y,width:width as i32,height:height as i32};
        if !rect.valid_for(1280,800){return;}
        if self.tab_groups.is_stacking(target)!=Ok(true) {
            if self.tab_groups.toggle_stacking(target)!=Ok(true){return;}
        }
        if self.tab_groups.attach(source,target)!=Ok(true){return;}
        if let Some((_,model))=self.managed_windows.iter_mut()
            .find(|(role,_)|role==&surface){
            let _=model.set_tiled_geometry(rect);
        }
        if let Err(error)=self.dynamic_scene.move_to(source,x,y) {
            eprintln!("native tab retained move refused: {error:?}");
            return;
        }
        self.sync_native_tab_visibility();
        self.activate_native_tab(source);
        if self.combined_tab_tiling_mode {self.reflow_auto_tiling();}
        println!("MELANIA_NATIVE_TAB_ATTACHED={source}:{target}");
    }

    /// Super+S creates a stack or splits it. When splitting an existing
    /// multi-tab stack, restore compositor-owned windows to their original
    /// saved positions instead of accidentally leaving all tabs overlapped.
    fn toggle_native_tab_stack(&mut self) {
        if !self.native_tab_actions_allowed(){return;}
        let Some(id)=self.focused.as_ref().and_then(|role|
            self.known_window_surfaces.id_of(role)) else{return;};
        let Ok(tabs)=self.tab_groups.group_tabs(id) else{return;};
        let former=tabs.to_vec();
        let Ok(stacking)=self.tab_groups.toggle_stacking(id) else{return;};
        if !stacking {
            for key in former {
                let Some(surface)=self.known_window_surfaces.get(key) else{continue;};
                let rect=self.managed_windows.iter_mut()
                    .find(|(role,_)|role==surface).and_then(|(_,model)|{
                        model.clear_tiled_geometry().then(||model.geometry()).flatten()
                    });
                if let Some(rect)=rect {
                    let _=self.dynamic_scene.move_to(key,rect.x,rect.y);
                }
            }
            self.sync_native_tab_visibility();
        }
        println!("MELANIA_NATIVE_TAB_STACKING={stacking} id={id}");
    }

    /// A real Super+Shift+PageUp/Down moves the active stack tab by one
    /// adjacent slot. No client visibility/focus changes, and no fabricated
    /// KMS frame is necessary until tab-bar decorations are implemented.
    fn reorder_native_tab(&mut self,backwards:bool) {
        if !self.native_tab_actions_allowed(){return;}
        let Some(id)=self.focused.as_ref().and_then(|role|
            self.known_window_surfaces.id_of(role)) else{return;};
        if self.dynamic_scene.is_visible(id)!=Some(true){return;}
        if let Ok(Some(index))=self.tab_groups.reorder_active(id,backwards) {
            println!("MELANIA_NATIVE_TAB_REORDERED={id} index={index}");
            let _=std::io::stdout().flush();
        }
    }

    fn cycle_native_tab(&mut self,backwards:bool) {
        if !self.native_tab_actions_allowed(){return;}
        let Some(id)=self.focused.as_ref().and_then(|surface|
            self.known_window_surfaces.id_of(surface)) else{return;};
        if let Ok(Some(next))=self.tab_groups.cycle(id,backwards) {
            self.activate_native_tab(next);
        }
    }

    /// Guest-only Ctrl+Super+T changes the actual XDG tiled geometry.
    /// Disabling tiling restores each client's preserved floating rectangle
    /// via configure, not by teleporting old retained pixels into a new KMS
    /// framebuffer. The client must commit a size-matching buffer.
    fn toggle_auto_tiling(&mut self) {
        // An output-wide grouped XDG transaction owns the current geometry.
        // Never mutate the tiler or issue independent configure while any
        // member's real ACK/owned pixels are still missing.
        if self.tab_resize_transaction.has_pending() {
            eprintln!("MELANIA_NATIVE_TAB_TILING_MUTATION_DEFERRED=Tiling mode toggle");
            return;
        }
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.multi_window_mode || !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() ||
           self.window_interaction.active_key().is_some() ||
           !self.grabbed_popup_roles.is_empty() {return;}
        let enabled=!self.auto_tiling.enabled();
        self.auto_tiling.set_enabled(enabled);
        if enabled {
            self.reflow_auto_tiling();
        } else {
            let mut changes=Vec::new();
            for (surface,window) in &mut self.managed_windows {
                if window.clear_tiled_geometry() {
                    if let Some(rect)=window.geometry() {
                        changes.push((surface.clone(),rect));
                    }
                }
            }
            for (surface,rect) in changes {
                let top=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==&surface).cloned();
                let Some(top)=top else {continue;};
                self.cancel_surface_grab(&surface);
                top.with_pending_state(|pending|{
                    pending.states.unset(xdg_toplevel::State::Resizing);
                    pending.size=Some((rect.width,rect.height).into());
                });
                top.send_pending_configure();
                self.managed_pending_resize.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.push((
                    surface.clone(),(rect.width as usize,rect.height as usize)
                ));
                println!("MELANIA_NATIVE_AUTO_TILE_RESTORE_CONFIGURED={}x{} at {},{}",
                    rect.width,rect.height,rect.x,rect.y);
            }
        }
        println!("MELANIA_NATIVE_AUTO_TILING_ENABLED={enabled}");
    }

    /// COSMIC Super+X followed by a real arrow: swap adjacent active tiles
    /// in the validated work-area layout, then ask real XDG clients to
    /// draw their new sizes. Keyboard focus remains with the originating
    /// surface; only post-commit wl_shm pixel buffers enter KMS.
    fn swap_tiled_focused(&mut self,direction:TileDirection) {
        // An output-wide grouped XDG transaction owns the current geometry.
        // Never mutate the tiler or issue independent configure while any
        // member's real ACK/owned pixels are still missing.
        if self.tab_resize_transaction.has_pending() {
            eprintln!("MELANIA_NATIVE_TAB_TILING_MUTATION_DEFERRED=Tile swap");
            return;
        }
        if !self.auto_tiling.enabled() || !self.managed_xdg_mode ||
           !self.dynamic_window_mode || !self.multi_window_mode ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() ||
           self.window_interaction.active_key().is_some() ||
           !self.grabbed_popup_roles.is_empty() {return;}
        let Some(focused)=self.focused.as_ref() else {return;};
        let Some(id)=self.known_window_surfaces.id_of(focused) else{return;};
        let work=if self.gtk_layer_mode {
            self.mapped_normal_work_area()
        } else {
            Some(WindowRect{x:0,y:0,width:1280,height:800})
        };
        let Some(work)=work else{return;};
        match self.auto_tiling.swap_direction(id,direction,work,1280,800) {
            Ok(Some(target))=>{
                // reflow sends per-client configure; it neither fabricates
                // KMS page flips nor bypasses stale-buffer rejection.
                self.reflow_auto_tiling();
                println!("MELANIA_NATIVE_AUTO_TILE_SWAP={id}:{target} direction={direction:?}");
            },
            Ok(None)=>{},
            Err(error)=>eprintln!("MELANIA_NATIVE_AUTO_TILE_SWAP_REFUSED={error:?}"),
        }
    }

    /// COSMIC-style floating exception, gated to the disposable QEMU native
    /// XDG bridge. A floating restore must ACK a new client buffer; it is
    /// not an immediate retained-frame relocation.
    fn toggle_floating_focused(&mut self) {
        // An output-wide grouped XDG transaction owns the current geometry.
        // Never mutate the tiler or issue independent configure while any
        // member's real ACK/owned pixels are still missing.
        if self.tab_resize_transaction.has_pending() {
            eprintln!("MELANIA_NATIVE_TAB_TILING_MUTATION_DEFERRED=Floating exception");
            return;
        }
        if !self.auto_tiling.enabled() ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() ||
           self.window_interaction.active_key().is_some() ||
           !self.grabbed_popup_roles.is_empty() {return;}
        let Some(surface)=self.focused.as_ref().cloned() else {return;};
        let Some(id)=self.known_window_surfaces.id_of(&surface) else {return;};
        if !self.managed_windows.iter().any(|(role,window)|
            role==&surface && window.state()==WindowDisplayState::Normal) {
            return;
        }
        let Ok(was_floating)=self.auto_tiling.is_floating(id) else {return;};
        let floating=!was_floating;
        if self.auto_tiling.set_floating(id,floating).is_err() {return;}
        if floating {
            let rect=self.managed_windows.iter_mut()
                .find(|(role,_)|role==&surface)
                .and_then(|(_,window)|{
                    window.clear_tiled_geometry().then(||window.geometry()).flatten()
                });
            if let Some(rect)=rect {
                let top=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==&surface).cloned();
                if let Some(top)=top {
                    self.cancel_surface_grab(&surface);
                    top.with_pending_state(|state|{
                        state.states.unset(xdg_toplevel::State::Resizing);
                        state.size=Some((rect.width,rect.height).into());
                    });
                    top.send_pending_configure();
                    self.managed_pending_resize.retain(|(role,_)|role!=&surface);
                    self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                    self.managed_pending_sizes.push((
                        surface.clone(),(rect.width as usize,rect.height as usize)
                    ));
                }
            }
        }
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_AUTO_TILE_FLOATING={floating} id={id}");
    }

    fn rotate_auto_tiling(&mut self) {
        // An output-wide grouped XDG transaction owns the current geometry.
        // Never mutate the tiler or issue independent configure while any
        // member's real ACK/owned pixels are still missing.
        if self.tab_resize_transaction.has_pending() {
            eprintln!("MELANIA_NATIVE_TAB_TILING_MUTATION_DEFERRED=Tiling orientation");
            return;
        }
        if !self.auto_tiling.enabled() ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() ||
           self.window_interaction.active_key().is_some() {return;}
        let axis=match self.auto_tiling.axis() {
            TileAxis::Horizontal=>TileAxis::Vertical,
            TileAxis::Vertical=>TileAxis::Horizontal,
        };
        self.auto_tiling.set_axis(axis);
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_AUTO_TILE_AXIS={axis:?}");
    }

    /// Reflow existing snapped/maximized windows when a real GTK4 panel
    /// maps, changes its exclusive zone, or disappears. Never synthesize a
    /// wl_shm buffer: wait for each client's real XDG configure/commit.
    fn refresh_managed_work_areas(&mut self) {
        // An output-wide grouped XDG transaction owns the current geometry.
        // Never mutate the tiler or issue independent configure while any
        // member's real ACK/owned pixels are still missing.
        if self.tab_resize_transaction.has_pending() {
            eprintln!("MELANIA_NATIVE_TAB_TILING_MUTATION_DEFERRED=Layer reservation");
            return;
        }
        if !self.gtk_layer_mode || !self.managed_xdg_mode ||
           !self.dynamic_window_mode {return;}
        let Some(area)=self.mapped_normal_work_area() else {return;};
        let mut changes=Vec::new();
        for (surface,window) in &mut self.managed_windows {
            let previous=window.geometry();
            if !window.set_work_area(area) {continue;}
            let next=window.geometry();
            if previous!=next && !window.is_tiled() {
                if let Some(rect)=next {changes.push((surface.clone(),rect));}
            }
        }
        for (surface,rect) in changes {
            let top=self.xdg_shell.toplevel_surfaces().iter()
                .find(|top|top.wl_surface()==&surface).cloned();
            let Some(top)=top else {continue;};
            self.cancel_surface_grab(&surface);
            top.with_pending_state(|pending|{
                pending.states.unset(xdg_toplevel::State::Resizing);
                pending.size=Some((rect.width,rect.height).into());
            });
            top.send_pending_configure();
            self.managed_pending_resize.retain(|(role,_)|role!=&surface);
            self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
            self.managed_pending_sizes.push((
                surface.clone(),(rect.width as usize,rect.height as usize)
            ));
            println!("MELANIA_NATIVE_XDG_WORK_AREA_REFLOW={}x{} at {},{}",
                rect.width,rect.height,rect.x,rect.y);
        }
        self.reflow_auto_tiling();
    }

    /// Apply actual xdg_toplevel requests to the QEMU compositor state and
    /// configure the client. A new client commit is still required for the
    /// maximized-sized wl_shm content to become visible at its full size.
    fn request_managed_maximize(&mut self,top:ToplevelSurface,enabled:bool) {
        if !self.managed_xdg_mode {
            top.send_configure();
            return;
        }
        let surface=top.wl_surface().clone();
        if self.native_multi_tab_locked(&surface) {return;}
        let Some((_,window))=self.managed_windows.iter_mut()
            .find(|(role,_)|role==&surface) else {
            top.send_configure();
            return;
        };
        let changed=if enabled {window.maximize()} else {
            // Do not reset unrelated minimized/fullscreen states on an
            // unmaximize request. They need their own role transition.
            if window.state()==WindowDisplayState::Maximized {
                window.restore()
            } else {false}
        };
        let rectangle=window.geometry();
        if changed { self.cancel_surface_grab(&surface); }
        top.with_pending_state(|pending| {
            pending.states.unset(xdg_toplevel::State::Resizing);
            if enabled {
                pending.states.set(xdg_toplevel::State::Maximized);
                pending.states.unset(xdg_toplevel::State::Fullscreen);
            } else {pending.states.unset(xdg_toplevel::State::Maximized);}
            if let Some(rect)=rectangle {
                pending.size=Some((rect.width,rect.height).into());
            }
        });
        top.send_pending_configure();
        if changed {
            if let Some(rect)=rectangle {
                // The configure is only a request. A previous wl_shm image
                // must NOT be moved or submitted to KMS before the matching
                // client buffer has been committed and validated.
                self.managed_pending_resize.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.push((
                    surface.clone(),(rect.width as usize,rect.height as usize)
                ));
            }
        }
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_MANAGED_XDG_MAXIMIZED={enabled}");
    }

    /// Super+arrow from a real registered libinput keyboard, never IPC.
    /// A configure only changes the requested size. Actual window pixels
    /// move on the matching client wl_shm commit and subsequent real KMS ACK.
    fn request_managed_snap(&mut self,top:ToplevelSurface,zone:Option<SnapZone>) {
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.multi_window_mode || !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() {
            return;
        }
        let surface=top.wl_surface().clone();
        if self.native_multi_tab_locked(&surface) {return;}
        let Some((_,window))=self.managed_windows.iter_mut()
            .find(|(role,_)|role==&surface) else {return;};
        let changed=match zone {
            Some(zone)=>window.snap(zone),
            None=>{
                if matches!(window.state(),
                    WindowDisplayState::Snapped(_)|WindowDisplayState::Maximized) {
                    window.restore()
                } else {false}
            },
        };
        if !changed {return;}
        let Some(rect)=window.geometry() else {return;};
        self.cancel_surface_grab(&surface);
        top.with_pending_state(|pending|{
            pending.states.unset(xdg_toplevel::State::Resizing);
            pending.states.unset(xdg_toplevel::State::Maximized);
            pending.states.unset(xdg_toplevel::State::Fullscreen);
            pending.size=Some((rect.width,rect.height).into());
        });
        top.send_pending_configure();
        self.managed_pending_resize.retain(|(role,_)|role!=&surface);
        self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
        self.managed_pending_sizes.push((
            surface.clone(),(rect.width as usize,rect.height as usize)
        ));
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_SUPER_SNAP_CONFIGURED={:?} {}x{} at {},{}",
                 zone,rect.width,rect.height,rect.x,rect.y);
    }

    /// The disposable QEMU output is a single 1280x800 display. The optional
    /// xdg fullscreen output hint is therefore ignored, not mistaken for a
    /// real multi-output KMS policy. The client still owns its pixels.
    fn request_managed_fullscreen(&mut self,top:ToplevelSurface,enabled:bool) {
        if !self.managed_xdg_mode {
            top.send_configure();
            return;
        }
        let surface=top.wl_surface().clone();
        if self.native_multi_tab_locked(&surface) {return;}
        let Some((_,window))=self.managed_windows.iter_mut()
            .find(|(role,_)|role==&surface) else {
            top.send_configure();
            return;
        };
        let changed=if enabled {window.fullscreen()} else {
            if window.state()==WindowDisplayState::Fullscreen {
                window.restore()
            } else {false}
        };
        let rectangle=window.geometry();
        if changed { self.cancel_surface_grab(&surface); }
        top.with_pending_state(|pending| {
            pending.states.unset(xdg_toplevel::State::Resizing);
            if enabled {
                pending.states.set(xdg_toplevel::State::Fullscreen);
                pending.states.unset(xdg_toplevel::State::Maximized);
            } else {
                pending.states.unset(xdg_toplevel::State::Fullscreen);
            }
            if let Some(rect)=rectangle {
                pending.size=Some((rect.width,rect.height).into());
            }
        });
        top.send_pending_configure();
        if changed {
            if let Some(rect)=rectangle {
                // The configure is only a request. A previous wl_shm image
                // must NOT be moved or submitted to KMS before the matching
                // client buffer has been committed and validated.
                self.managed_pending_resize.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
                self.managed_pending_sizes.push((
                    surface.clone(),(rect.width as usize,rect.height as usize)
                ));
            }
        }
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_MANAGED_XDG_FULLSCREEN={enabled}");
    }
}

impl BridgeState {
    /// The current compositor uses the *same* bounded IPC protocol as
    /// Melania Panel, without adding a QEMU-specific command syntax.
    fn control_command(&mut self,command:ControlCommand)->String {
        if self.lock_input.input_blocked(){return respond_error("Input isolation active");}
        match command {
            ControlCommand::List=>{
                let mut windows=self.managed_windows.iter().filter_map(|(surface,model)|{
                    let id=self.known_window_surfaces.id_of(surface)?;
                    let (title,app_id)=with_states(surface,|states|{
                        states.data_map.get::<XdgToplevelSurfaceData>()
                            .map(|data|{
                                let data=data.lock().unwrap();
                                (data.title.clone(),data.app_id.clone())
                            }).unwrap_or((None,None))
                    });
                    Some(WindowInfo{
                        id,
                        title:title.filter(|text|!text.is_empty())
                            .unwrap_or_else(||format!("Finestra {id}"))
                            .chars().take(96).collect(),
                        app_id:app_id.filter(|text|!text.is_empty())
                            .unwrap_or_else(||"applicazione-wayland".into())
                            .chars().take(96).collect(),
                        active:self.focused.as_ref()==Some(surface),
                        minimized:model.state()==WindowDisplayState::Minimized,
                    })
                }).collect::<Vec<_>>();
                for (surface,x11) in &self.native_x11_roles {
                    let Some(id)=self.known_window_surfaces.id_of(surface) else{continue;};
                    let Some(visible)=self.direct_gpu_layout.is_visible(id) else{continue;};
                    if !self.native_x11_admitted(surface) || windows.iter().any(|w|w.id==id) {continue;}
                    windows.push(WindowInfo{id,title:x11.title().chars().take(96).collect(),
                        app_id:x11.class().chars().take(96).collect(),
                        active:visible && self.focused.as_ref()==Some(surface),minimized:!visible});
                }
                respond_list(&windows)
            },
            ControlCommand::Status=>respond_workspace(1),
            ControlCommand::Activate(id)=>{
                let Some(surface)=self.known_window_surfaces.get(id).cloned() else {
                    return respond_error("Finestra non trovata");
                };
                if self.native_x11_admitted(&surface) {
                    if self.direct_gpu_layout.is_visible(id)!=Some(true) {
                        self.direct_gpu_selected=Some(id);
                        self.request_gpu_visibility(id,true);
                        // Focus is assigned by the verified visibility ACK,
                        // not before the formerly hidden window is presented.
                        return ACK.into();
                    }
                    self.direct_gpu_selected=Some(id);
                    let keyboard=self.seat.get_keyboard().expect("keyboard");
                    let target=self.native_keyboard_target(Some(surface.clone()));
                    keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
                    self.focused=Some(surface);
                    return ACK.into();
                }
                let Some((_,model))=self.managed_windows.iter_mut()
                    .find(|(role,_)|role==&surface) else {
                    return respond_error("Ruolo finestra non trovato");
                };
                let minimized=model.state()==WindowDisplayState::Minimized;
                if minimized {model.restore();}
                let rect=model.geometry();
                if self.tab_stack_mode {
                    if self.dynamic_scene.geometry(id).is_none() {
                        return respond_error("Finestra senza buffer Wayland valido");
                    }
                    let _=self.tab_groups.activate(id);
                    self.sync_native_tab_visibility();
                }
                let mut changed=false;
                if self.dynamic_scene.geometry(id).is_some(){
                    if minimized {
                        changed|=self.dynamic_scene.set_visible(id,true).unwrap_or(false);
                    }
                    if let Some(rect)=rect {
                        if self.dynamic_scene.position(id)!=Some((rect.x,rect.y)){
                            changed|=self.dynamic_scene.move_to(id,rect.x,rect.y).is_ok();
                        }
                    }
                    changed|=self.dynamic_scene.raise(id).unwrap_or(false);
                }
                if changed {
                    self.note_scene_change();
                    if self.continuous_kms_mode &&
                       (self.persistent_kms_mode || self.continuous_frame_count<self.continuous_frame_target) {
                        if let Err(error)=self.submit_continuous_frame(){
                            eprintln!("native IPC restore KMS rejected: {error}");
                        }
                    }
                }
                if let Some(top)=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|top.wl_surface()==&surface){
                    top.with_pending_state(|pending|{
                        pending.states.set(xdg_toplevel::State::Activated);
                        if let Some(rect)=rect{
                            pending.size=Some((rect.width,rect.height).into());
                        }
                    });
                    top.send_pending_configure();
                }
                let keyboard=self.seat.get_keyboard().expect("keyboard");
                let target=self.native_keyboard_target(Some(surface.clone()));
                keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
                self.focused=Some(surface);
                if minimized {self.reflow_auto_tiling();}
                println!("MELANIA_NATIVE_CONTROL_ACTIVATED={id}");
                ACK.into()
            },
            ControlCommand::Minimize(id) | ControlCommand::Close(id)=>{
                if let Some(surface)=self.known_window_surfaces.get(id).cloned() {
                    if self.native_x11_admitted(&surface) {
                        if matches!(command,ControlCommand::Minimize(_)) {
                            self.direct_gpu_selected=Some(id);
                            self.request_gpu_visibility(id,false);
                        } else if let Some((_,x11))=self.native_x11_roles.iter().find(|(role,_)|role==&surface) {
                            if let Err(error)=x11.close() {return respond_error(&format!("X11 close: {error}"));}
                        }
                        return ACK.into();
                    }
                }
                let top=self.xdg_shell.toplevel_surfaces().iter()
                    .find(|top|self.known_window_surfaces.id_of(top.wl_surface())==Some(id))
                    .cloned();
                let Some(top)=top else {return respond_error("Finestra non trovata");};
                if matches!(command,ControlCommand::Minimize(_)){
                    <BridgeState as XdgShellHandler>::minimize_request(self,top);
                } else {top.send_close();}
                ACK.into()
            },
            _=>respond_error("Comando non supportato nel compositore nativo QEMU"),
        }
    }
}

/// Destroy all GPU client textures BEFORE libseat closes its owned DRM FD.
/// No old EGL import may outlive VT pause or GPU hotplug, even if a Wayland
/// client never explicitly destroys its protocol buffer.
fn revoke_client_dmabuf_gpu(state:&mut BridgeState) {
    if let Some(global)=state.client_dmabuf_global.take() {
        // Disable first so registries stop advertising the revoked importer.
        // Leave the disabled entry to the display's teardown: existing
        // dmabuf/params objects can still issue requests, but their old
        // global handle must never authorize imports into another renderer.
        state.dmabuf.disable_global::<BridgeState>(&state.display_handle,&global);
        println!("MELANIA_NATIVE_CLIENT_DMABUF_GPU_GLOBAL_REVOKED=true");
    }
    state.native_x11_resize=None;
    state.native_x11_mode_pending=None;
    state.native_x11_mode_inflight=None;
    state.gpu_resize_pending.take();
    state.gpu_resize_latest=None;
            state.gpu_restore_rects.clear();state.gpu_managed_configure=None;state.gpu_visibility_queue.clear();
    state.direct_gpu_pending.take();
    state.direct_gpu_clients.revoke();
    state.direct_gpu_shm_waiting.clear();
    state.confirmed_multihead_pointer_layout.revoke();
    state.absolute_output_names.take();
    state.absolute_output_devices=AbsoluteOutputDevices::default();
    state.direct_gpu_shm_inflight.take();
    state.direct_gpu_removal_queue.revoke();
    state.direct_gpu_sender.take();
    // Cancel transactions BEFORE timeline invalidation wakes eventfds.
    for (_,gate,_) in state.explicit_acquires.drain(..) {gate.cancel();}
    state.explicit_release.take();
    if let Some(syncobj)=state.explicit_syncobj.take() {
        let global=syncobj.into_global();
        state.display_handle.remove_global::<BridgeState>(global);
    }
    state.client_dmabuf_epochs.revoke();
    state.client_dmabuf_imports.clear();
    state.client_dmabuf_renderer.take();
}

impl BufferHandler for BridgeState {
    fn buffer_destroyed(&mut self,buffer:&wl_buffer::WlBuffer) {
        if let Some(scope)=self.qemu_s3_dma_protocol.as_mut() {
            if scope.pre_buffer.as_ref()==Some(buffer) {
                if !scope.pre_presented {scope.failed=true;}
                println!("MELANIA_NATIVE_S3_PRE_DMA_DESTROYED surface={} buffer={}",
                    scope.role.id().protocol_id(),buffer.id().protocol_id());
                scope.pre_buffer=None;
            }
            if scope.imported.as_ref().is_some_and(|(known,_,_)|known==buffer) {
                if !scope.presented {scope.failed=true;}
                println!("MELANIA_NATIVE_S3_PROTOCOL_FRESH_DESTROYED surface={} buffer={}",
                    scope.role.id().protocol_id(),buffer.id().protocol_id());
                scope.returned=true;
            }
        }
        self.client_dmabuf_epochs.forget(&buffer.id());
        self.native_x11_initial_buffers.retain(|(_,held,_,_)|held!=buffer);
        self.direct_gpu_clients.cancel_destroyed_resource(buffer);
        self.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=buffer);
        self.client_dmabuf_imports.retain(|(known,_)|known!=buffer);
    }
}
impl BridgeState {
    fn qemu_s3_receive_protocol_import(&mut self,global:&DmabufGlobal,dmabuf:Dmabuf,notifier:ImportNotifier) {
        let scope=self.qemu_s3_dma_protocol.as_mut().expect("scope checked before dispatch");
        if let Some(epoch)=scope.pre_epoch.filter(|epoch|
            self.native_presentation_guard.ticket(self.lifecycle.seat_active())==Some(*epoch))
        {
            if *global!=scope.old || scope.pre_buffer.is_some() || scope.pre_presented ||
                scope.failed || self.gpu_watch.revoked() ||
                !notifier.client().is_some_and(|peer|scope.peer.accepts_import(&peer)) ||
                !qemu_s3_scoped_peer::fixture_layout(&dmabuf) || !self.client_dmabuf_epochs.has_capacity() {
                notifier.failed();
                return;
            }
            let texture=scope.renderer.as_mut().and_then(|renderer|
                melania_native::native_client_dmabuf::import_client_dmabuf(renderer,&dmabuf).ok());
            if let Some(texture)=texture {
                if let Ok(buffer)=notifier.successful::<BridgeState>() {
                    if self.client_dmabuf_epochs.remember(buffer.id(),epoch) {
                        println!("MELANIA_NATIVE_S3_PRE_DMA_CREATED surface={} buffer={}",
                            scope.role.id().protocol_id(),buffer.id().protocol_id());
                        scope.pre_buffer=Some(buffer.clone());
                        self.client_dmabuf_imports.push((buffer,texture));
                        return;
                    }
                }
            } else {notifier.failed();}
            scope.failed=true;
            return;
        }
        if !self.native_presentation_guard.permanently_revoked() ||
            self.lifecycle.seat_active() || self.gpu_watch.revoked() ||
            scope.fresh.is_none() || scope.failed ||
            !notifier.client().is_some_and(|peer|scope.peer.accepts_import(&peer))
        {
            notifier.failed();
            return;
        }
        let surface=scope.role.id().protocol_id();
        if *global==scope.old && !scope.old_failed && scope.imported.is_none() {
            scope.old_failed=true;
            notifier.failed();
            println!("MELANIA_NATIVE_S3_PROTOCOL_OLD_PARAMS_REFUSED surface={surface}");
            return;
        }
        if scope.fresh.as_ref()!=Some(global) || !scope.old_failed ||
            scope.imported.is_some() || scope.returned || !qemu_s3_scoped_peer::fixture_layout(&dmabuf)
        {
            scope.failed=true;
            notifier.failed();
            return;
        }
        let texture=scope.renderer.as_mut().and_then(|renderer|
            melania_native::native_client_dmabuf::import_client_dmabuf(renderer,&dmabuf).ok());
        if let Some(texture)=texture {
            if let Ok(buffer)=notifier.successful::<BridgeState>() {
                println!("MELANIA_NATIVE_S3_PROTOCOL_FRESH_CREATED surface={surface} buffer={}",buffer.id().protocol_id());
                scope.imported=Some((buffer,texture,dmabuf));
                return;
            }
        } else {
            notifier.failed();
        }
        scope.failed=true;
    }
}

impl DmabufHandler for BridgeState {
    fn dmabuf_state(&mut self)->&mut DmabufState {&mut self.dmabuf}

    fn dmabuf_imported(
        &mut self,global:&DmabufGlobal,dmabuf:Dmabuf,notifier:ImportNotifier
    ) {
        if self.qemu_s3_dma_protocol.is_some() {
            self.qemu_s3_receive_protocol_import(global,dmabuf,notifier);
            return;
        }
        // A client requesting a wl_buffer is NOT permission to render or
        // release it. Only the real live EGL device of this libseat epoch
        // can import a texture. No source-buffer/KMS frame callback here.
        let Some(epoch)=self.native_presentation_guard.ticket(self.lifecycle.seat_active()) else {
            notifier.failed();
            return;
        };
        if self.client_dmabuf_global.as_ref()!=Some(global) ||
           !self.client_dmabuf_epochs.has_capacity() ||
           self.client_dmabuf_imports.len()>=melania_native::native_client_dmabuf::MAX_CLIENT_IMPORTS {
            notifier.failed();
            return;
        }
        let Some(renderer)=self.client_dmabuf_renderer.as_mut() else {
            notifier.failed();
            return;
        };
        match melania_native::native_client_dmabuf::import_client_dmabuf(renderer,&dmabuf) {
            Ok(texture)=>{
                // Only acknowledge buffer CREATION after an actual GLES
                // import. This does NOT imply scanout, frame or release.
                if let Ok(buffer)=notifier.successful::<BridgeState>() {
                    // This is synchronous Wayland dispatch: the capacity
                    // check above cannot race another create or revoke.
                    if !self.client_dmabuf_epochs.remember(buffer.id(),epoch) {
                        eprintln!("MELANIA_NATIVE_DMABUF_RESOURCE_EPOCH_REFUSED=true");
                        return;
                    }
                    self.client_dmabuf_imports.push((buffer,texture));
                    println!("MELANIA_NATIVE_CLIENT_DMABUF_GPU_TEXTURE_IMPORTED=true");
                }
            }
            Err(error)=>{
                use smithay::backend::allocator::Buffer;
                let extent=dmabuf.size();
                eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_IMPORT_CONTEXT=after_frame:{} registry:{} extent:{}x{} format:{:?}",
                    self.continuous_frame_count,self.client_dmabuf_imports.len(),extent.w,extent.h,dmabuf.format());
                eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_IMPORT_REFUSED={error}");
                notifier.failed();
            }
        }
    }
}
impl DrmSyncobjHandler for BridgeState {
    fn drm_syncobj_state(&mut self)->Option<&mut DrmSyncobjState> {
        self.explicit_syncobj.as_mut()
    }
}
impl BridgeState {
    fn explicit_pre_commit(&mut self,surface:&WlSurface) {
        if self.explicit_syncobj.is_none() {return;}
        let (acquire,has_release,dmabuf_id)=with_states(surface,|states|{
            let (acquire,has_release)={
                let mut cached=states.cached_state.get::<DrmSyncobjCachedState>();
                let pending=cached.pending();
                (pending.acquire_point.clone(),pending.release_point.is_some())
            };
            let mut attrs=states.cached_state.get::<SurfaceAttributes>();
            let dmabuf_id=match attrs.pending().buffer.as_ref() {
                Some(BufferAssignment::NewBuffer(buffer))
                    if smithay::wayland::dmabuf::get_dmabuf(buffer).is_ok()=>Some(buffer.id()),
                _=>None,
            };
            (acquire,has_release,dmabuf_id)
        });
        if acquire.is_none() && !has_release && dmabuf_id.is_none() {return;}
        let installed=(||->Result<(),String>{
            let point=acquire.ok_or("explicit GPU attach missing acquire point")?;
            let buffer_id=dmabuf_id.ok_or("explicit sync requires a real DMA-BUF")?;
            if !has_release {
                return Err("explicit sync requires both points and a real DMA-BUF".into());
            }
            // Isolated finite probe only: one pending GPU commit.
            if !self.explicit_acquires.is_empty() || self.explicit_release.is_some() ||
               self.continuous_inflight.is_some() {
                return Err("explicit GPU transaction already outstanding".into());
            }
            let token=self.native_presentation_guard.ticket(self.lifecycle.seat_active())
                .ok_or("explicit acquire on inactive seat")?;
            if !self.client_dmabuf_epochs.admits(&buffer_id,Some(token)) {
                return Err("explicit acquire references a revoked DMA-BUF resource".into());
            }
            let client=surface.client().ok_or("explicit acquire has no Wayland client")?;
            let gate=WaylandAcquireGate::install(surface,point,token)?;
            self.explicit_acquires.push((client,gate,Instant::now()));
            println!("MELANIA_NATIVE_WAYLAND_EXPLICIT_ACQUIRE_QUEUED=true");
            Ok(())
        })();
        if let Err(error)=installed {
            cancel_acquire_transaction(surface);
            self.explicit_sync_error=Some(error);
        }
    }

    fn poll_explicit_acquires(&mut self)->Result<(),Box<dyn Error>> {
        if let Some(error)=self.explicit_sync_error.take() {return Err(error.into());}
        // Existing event loop has a bounded 12ms dispatch timeout.
        // Observe zero-timeout FD polls, not blocking kernel waits.
        let mut index=0;
        while index<self.explicit_acquires.len() {
            let (client,gate,started)=&self.explicit_acquires[index];
            let status=gate.observe(&self.native_presentation_guard,self.lifecycle.seat_active());
            if matches!(status,Ok(BlockerState::Pending)) && started.elapsed()<Duration::from_secs(8) {
                index+=1;
                continue;
            }
            if !matches!(status,Ok(BlockerState::Released)) {
                gate.cancel();
                return Err(format!("explicit acquire failed or timed out: {status:?}").into());
            }
            let client=client.clone();
            self.explicit_acquires.remove(index);
            println!("MELANIA_NATIVE_WAYLAND_EXPLICIT_ACQUIRE_VERIFIED=true");
            let dh=self.display_handle.clone();
            self.client_compositor_state(&client).blocker_cleared(self,&dh);
        }
        if let Some(error)=self.explicit_sync_error.take() {return Err(error.into());}
        if self.explicit_release.is_some() && self.continuous_inflight.is_none() {
            return Err("explicit GPU commit did not submit its real KMS receipt".into());
        }
        Ok(())
    }
}
impl BridgeState {
    fn retire_native_window(&mut self,surface:WlSurface){
        if let Err(error)=self.presented_output_membership.retire_surface(&surface) {
            eprintln!("MELANIA_NATIVE_FRACTIONAL_LEAVE_REFUSED={error}");
        }
        self.drop_native_x11_initial_buffer(&surface);
        if self.native_x11_resize.as_ref().is_some_and(|(role,_,_)|role==&surface) {
            self.native_x11_resize=None;
        }
        if self.gpu_resize_pending.as_ref().is_some_and(|(role,_,_,_)|role==&surface) {self.gpu_resize_pending=None;}
        if self.gpu_resize_latest.as_ref().is_some_and(|(slot,_,_)|
            self.known_window_surfaces.get(*slot)==Some(&surface)) {self.gpu_resize_latest=None;}
        if self.gpu_forwarded_left.as_ref()==Some(&surface) {
            self.gpu_forwarded_left=None;
        }
        if let Some(id)=self.known_window_surfaces.id_of(&surface) {
            if self.tab_resize_transaction.abort_if_member_destroyed(id) {
                self.tab_resize_images.clear();
                self.tab_resize_started_at=None;
                eprintln!("MELANIA_NATIVE_TAB_RESIZE_ABORTED_CLIENT_GONE={id}");
            }
        }
        if self.last_xdg_press.as_ref().is_some_and(|(pressed,_)|pressed==&surface) {
            self.last_xdg_press=None;
        }
        self.managed_windows.retain(|(role,_)|role!=&surface);
        self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
        self.managed_pending_resize.retain(|(role,_)|role!=&surface);
        if self.dynamic_xdg_resize_mode {
            self.dynamic_toplevels.retain(|existing|existing.wl_surface()!=&surface);
        }
        // The parent and ALL attached child menus belong to one scene
        // transaction. A destroyed toplevel cannot leave a ghost popup
        // still mapped, and one child cannot trigger an intermediate KMS
        // present while siblings are still being removed.
        let popup_damage=self.evict_native_popup_tree(&surface,true,true);
        if let Some(unsubmitted)=self.direct_gpu_clients.cancel_waiting(&surface) {
            self.client_dmabuf_imports.retain(|(known,_)|known!=&unsubmitted);
            self.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=&unsubmitted);
            unsubmitted.release();
        }
        // Installed previews also retain a GPU texture after the client exits.
        // Reserve its slot before removing the role from lookup/focus, so
        // another surface cannot reuse the GPU ID before the removal ACK.
        let reserve_gpu_slot=self.known_window_surfaces.id_of(&surface)
            .is_some_and(|slot|self.direct_gpu_slots.contains(&slot)) &&
            (self.installed_renderer_transport ||
             std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").as_deref()==Ok("YES_QEMU_VM")) &&
            (self.persistent_kms_mode ||
             self.continuous_frame_count + u64::from(self.continuous_inflight.is_some()) < self.continuous_frame_target);
        let parent_key=if reserve_gpu_slot {
            self.known_window_surfaces.begin_retirement(&surface)
        } else {
            self.known_window_surfaces.remove(&surface)
        };
        // GPU-owned content does not live in the CPU multi_scene. A real
        // destroyed XDG role must explicitly retire its independent texture.
        let mut gpu_removed=false;
        if let Some(slot)=parent_key {
            self.gpu_restore_rects.remove(&slot);
            if self.native_x11_mode_pending.as_ref().is_some_and(|(id,_,_,_)|*id==slot) {
                self.native_x11_mode_pending=None;
            }
            if self.native_x11_mode_inflight.as_ref().is_some_and(|(id,_,_)|*id==slot) {
                self.native_x11_mode_inflight=None;
            }
            self.gpu_visibility_queue.remove(&slot);
            if self.gpu_managed_configure.is_some_and(|(id,_)|id==slot) {
                self.gpu_managed_configure=None;
            }
            if self.direct_gpu_slots.remove(&slot) && reserve_gpu_slot {
                println!("MELANIA_NATIVE_GPU_ROLE_SLOT_RESERVED={slot}");
                if !self.persistent_kms_mode && self.direct_gpu_pending.is_some() {
                    self.continuous_submission_failure.record("GPU removal collided with queued scene operation".into());
                    return;
                }
                if self.direct_gpu_selected==Some(slot) {self.direct_gpu_selected=None;}
                if !self.direct_gpu_layout.remove(slot) {
                    self.continuous_submission_failure.record("missing GPU layout during removal".into());
                    return;
                }
                if self.persistent_kms_mode {
                    // A previously submitted or queued update keeps its
                    // original order. The closing role is already invisible
                    // to input and cannot be reused until its removal ACK.
                    if self.direct_gpu_removal_queue.enqueue(slot).is_err() {
                        self.continuous_submission_failure.record("GPU removal queue exceeded capacity".into());
                        return;
                    }
                } else {
                    self.direct_gpu_pending=Some((slot,DirectGpuUpdate::Remove));
                    self.multi_scene.note_external_gpu_frame();
                }
                gpu_removed=true;
            }
        }
        let successor=if self.tab_stack_mode {
            parent_key.and_then(|id|self.tab_groups.group_tabs(id).ok())
                .and_then(|tabs|tabs.iter().copied().find(|id|Some(*id)!=parent_key))
        } else {None};
        if let Some(id)=parent_key {
            self.auto_tiling.forget(id);
            if self.tab_stack_mode {self.tab_groups.forget(id);}
            self.reflow_auto_tiling();
        }
        // A parent can be destroyed before it ever committed an accepted
        // wl_shm buffer. Its child roles may still have retained pixels: do
        // not skip the scene damage just because the parent's slot is absent.
        let removed=if let Some(key)=parent_key {
            if self.dynamic_window_mode {
                self.dynamic_scene.remove(key)
            } else {
                self.multi_scene.remove(key)
            }
        } else {false};
        if removed || popup_damage || gpu_removed {
            self.note_scene_change();
            if self.continuous_kms_mode &&
               (self.persistent_kms_mode ||
                self.continuous_frame_count<self.continuous_frame_target) {
                // One redraw after the entire parent/popup tree is removed.
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("continuous close KMS frame not scheduled: {error}");
                }
            }
        }
        if let Some(key)=parent_key {
            if removed && self.close_redraw_mode &&
               self.multi_scene.window_count()==1 && self.pixel_frame_count>=3 {
                // Defer the redraw until the outstanding fourth KMS frame
                // receives its ACK. The scheduler coalesces this damage.
                if !self.render_scheduler.damage() {
                    eprintln!("QEMU native close damage ignored on paused seat");
                } else {
                    println!("MELANIA_NATIVE_CLOSE_DAMAGE_QUEUED=true");
                }
            }
            if self.window_interaction.active_key()==Some(key) {
                self.window_interaction.cancel();
            }
            println!("MELANIA_NATIVE_WINDOW_REMOVED={key}");
            if self.close_redraw_mode && key==1 {
                println!("MELANIA_NATIVE_CLIENT_FIRST_WINDOW_DESTROYED=true");
            }
            let _=std::io::stdout().flush();
        }
        // All descendant popup roles were evicted before the parent redraw.
        if self.focused.as_ref()==Some(&surface) {
            // Do not forward keys or pointer events to a destroyed Wayland
            // role. Where possible retarget the remaining window beneath the
            // last pointer position; otherwise clear keyboard/pointer focus.
            self.focused=None;
            let target=self.pointer_target(self.pointer_position);
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let keyboard_target=self.native_keyboard_target(target.as_ref().map(|(next,_)|next.clone()));
            let replacement=keyboard_target.as_ref().map(|focus|focus.surface().clone());
            keyboard.set_focus(self,keyboard_target,SERIAL_COUNTER.next_serial());
            self.focused=replacement;
            let pointer=self.seat.get_pointer().expect("pointer");
            pointer.motion(self,target,&MotionEvent{
                location:self.pointer_position,
                serial:SERIAL_COUNTER.next_serial(),time:0,
            });
            pointer.frame(self);
        }
        if self.tab_stack_mode {
            // Only after removing the destroyed client's retained pixels,
            // restore the previously hidden surviving tab; never focus a
            // resource owned by the destroyed wl_surface.
            self.sync_native_tab_visibility();
            if self.focused.is_none() {
                if let Some(id)=successor {self.activate_native_tab(id);}
            }
        }
    }
}
impl CompositorHandler for BridgeState {
    fn compositor_state(&mut self)->&mut CompositorState {&mut self.compositor}
    fn client_compositor_state<'a>(&self,client:&'a Client)->&'a CompositorClientState {
        if let Some(data)=client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        &client.get_data::<BridgeClientState>().expect("registered client").compositor
    }
    fn new_surface(&mut self,surface:&WlSurface) {
        add_pre_commit_hook::<BridgeState,_>(surface,|state,_,surface|state.explicit_pre_commit(surface));
    }
    fn commit(&mut self,surface:&WlSurface) {
        if let Some(index)=self.retained_shell_index(surface) {
            if let Err(error)=self.commit_retained_panel(index,surface) {
                self.continuous_submission_failure.record(error.to_string());
            }
            return;
        }
        if let Some(scope)=self.qemu_s3_dma_protocol.as_mut().filter(|s|s.pre_epoch.is_some() && s.fresh.is_none()) {
            let assignment=with_states(surface,|states|{
                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                let attrs=attrs.current();
                (attrs.buffer.take(),attrs.frame_callbacks.len())
            });
            if assignment.0.is_none() && assignment.1==0 {return;}
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment.0 {
                if assignment.1==1 && !scope.failed && !scope.pre_presented &&
                    scope.pre_buffer.as_ref()==Some(&buffer) &&
                    surface.client().is_some_and(|peer|scope.peer.accepts_commit(&peer,surface)) &&
                    self.native_presentation_guard.ticket(self.lifecycle.seat_active())==scope.pre_epoch &&
                    self.direct_gpu_clients.is_idle() {
                    println!("MELANIA_NATIVE_S3_PRE_DMA_COMMIT surface={} buffer={}",
                        surface.id().protocol_id(),buffer.id().protocol_id());
                    if matches!(self.direct_gpu_clients.stage(surface.clone(),buffer),GpuQueueAdmission::Queued(None)) {
                        if let Err(error)=self.submit_continuous_frame() {
                            self.continuous_submission_failure.record(error.to_string());
                        }
                        return;
                    }
                }
            }
            scope.failed=true;
            return;
        }
        if let Some(scope)=self.qemu_s3_dma_protocol.as_mut().filter(|s|s.fresh.is_some()) {
            let (assignment,mut callbacks)=with_states(surface,|states|{
                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                let attrs=attrs.current();
                (attrs.buffer.take(),std::mem::take(&mut attrs.frame_callbacks))
            });
            if assignment.is_none() && callbacks.is_empty() {return;}
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                if !scope.failed && scope.old_failed && !scope.presented && !scope.returned &&
                    scope.pending.is_none() && callbacks.len()==1 &&
                    surface.client().is_some_and(|peer|scope.peer.accepts_commit(&peer,surface)) &&
                    scope.imported.as_ref().is_some_and(|(known,_,_)|*known==buffer && buffer.is_alive())
                {
                    scope.pending=callbacks.pop();
                    println!("MELANIA_NATIVE_S3_DMA_COMMIT surface={} buffer={}",
                        surface.id().protocol_id(),buffer.id().protocol_id());
                    return;
                }
            }
            // No release or callback for invalid, foreign or duplicate work.
            scope.failed=true;
            return;
        }
        if let Some(slot)=self.qemu_wake_frame.as_mut() {
            let (assignment,mut callbacks)=with_states(surface,|states|{
                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                let attrs=attrs.current();
                (attrs.buffer.take(),std::mem::take(&mut attrs.frame_callbacks))
            });
            if assignment.is_none() && callbacks.is_empty() {return;}
            if slot.x11 {
                let rejection=if slot.failed || slot.frame.is_some() {
                    "already_submitted"
                } else if &slot.role!=surface {
                    let same_proxy=surface.client().is_some_and(|candidate|
                        slot.role.client().is_some_and(|known|known.id()==candidate.id()));
                    let role=smithay::wayland::compositor::get_role(surface).unwrap_or("none");
                    let request=match assignment.as_ref() {
                        Some(BufferAssignment::NewBuffer(_))=>"attach",
                        Some(BufferAssignment::Removed)=>"detach",
                        None=>"callback_only",
                    };
                    println!("MELANIA_NATIVE_X11_WAKE_SHM_FOREIGN same_proxy={same_proxy} role={role} request={request} callbacks={}",callbacks.len());
                    "foreign_surface"
                } else if callbacks.len()+(slot.x11_callback.is_some() as usize)>1 {
                    "multiple_callbacks"
                } else {
                    if let Some(callback)=callbacks.pop() {
                        slot.x11_callback=Some(callback);
                    }
                    match assignment {
                        None=>{
                            // Xwayland may submit a frame request separately.
                            // Keep the real object, but do not complete it
                            // until a fresh matching KMS receipt and QMP.
                            println!("MELANIA_NATIVE_X11_WAKE_SHM_CALLBACK_PARKED=true");
                            return;
                        },
                        Some(BufferAssignment::Removed)=>"buffer_detached",
                        Some(BufferAssignment::NewBuffer(ref buffer))=>{
                            let image=with_buffer_contents(buffer,|ptr,len,meta|{
                                if (meta.width,meta.height)!=slot.size {return None;}
                                melania_native::owned_shm::copy_retained_gpu_client_shm(ptr,len,meta).ok()
                            }).ok().flatten();
                            match image {
                                Some(pixels) if qemu_x11_sleep_identity::original_gtk_wake_paint(&pixels)=>{
                                    slot.frame=Some(QemuWakeFrame{buffer:buffer.clone(),
                                        callback:slot.x11_callback.take(),pixels});
                                    return;
                                },
                                Some(ref pixels) if slot.x11_callback.is_none() &&
                                    !slot.x11_red_buffer_discarded &&
                                    qemu_x11_sleep_identity::original_gtk_paint(pixels)=>{
                                    // One unrequested repeat of the known red
                                    // fixture may precede the green draw. Drop
                                    // it without an ACK, callback, or flip.
                                    slot.x11_red_buffer_discarded=true;
                                    buffer.release();
                                    println!("MELANIA_NATIVE_X11_WAKE_SHM_RED_DISCARDED=true");
                                    return;
                                },
                                Some(pixels)=>{
                                    let center=(90*280+140)*4;
                                    let sample=pixels.bytes().get(center..center+4);
                                    println!("MELANIA_NATIVE_X11_WAKE_SHM_REJECTED_SAMPLE={sample:?}");
                                    "unexpected_pixels"
                                },
                                None=>"non_shm_or_wrong_geometry",
                            }
                        },
                    }
                };
                if let Some(BufferAssignment::NewBuffer(buffer))=assignment {buffer.release();}
                slot.failed=true;
                println!("MELANIA_NATIVE_X11_WAKE_SHM_REJECTED={rejection}");
                return;
            }
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                if !slot.failed && slot.frame.is_none() && &slot.role==surface && callbacks.len()==1 {
                    let image=with_buffer_contents(&buffer,|ptr,len,meta|{
                        if (meta.width,meta.height)!=slot.size {return None;}
                        melania_native::owned_shm::copy_retained_gpu_client_shm(ptr,len,meta).ok()
                    }).ok().flatten();
                    if let Some(pixels)=image {
                        slot.frame=Some(QemuWakeFrame{buffer,callback:callbacks.pop(),pixels});
                        return;
                    }
                }
                // Refuse the bounded attempt. No callback or scanout ACK
                // is emitted for rejected input or after a failed flip.
                buffer.release();
            }
            slot.failed=true;
            return;
        }
        if self.lock_wire_surface.as_ref().is_some_and(|role|role.wl_surface()==surface){
            // The role is configured by Smithay. Consume only the test SHM
            // buffer; do not treat it as scanout or forward it to a desktop.
            let assignment=with_states(surface,|states|{
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment{
                let valid=with_buffer_contents(&buffer,|_,_,metadata|{
                    metadata.width==1280&&metadata.height==800
                }).unwrap_or(false);
                buffer.release();
                if valid&&self.lock_wire_pending.is_some()&&!self.lock_wire_error{
                    println!("MELANIA_NATIVE_LOCK_WIRE_CONFIGURED_BUFFER=true");
                    // No protected KMS receipt: dropping SessionLocker
                    // sends finished, NEVER locked. This is a safe refusal.
                    self.lock_wire_pending.take();
                    self.lock_wire_finished_at=Some(Instant::now());
                }else{self.lock_wire_error=true;}
            }else{self.lock_wire_error=true;}
            return;
        }
        // Headless lock-input probe only: an ordinary surface cannot regain
        // focus by committing again or by creating a fresh surface.
        if self.lock_input.input_blocked(){
            let assignment=with_states(surface,|states|{
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                if !self.direct_gpu_clients.contains_resource(&buffer) {buffer.release();}
            }
            return;
        }
        // A shell root may attach before Smithay has paired its wl_surface
        // with the XWM window. Keep only a bounded, real attachment, never
        // admit it to the renderer or acknowledge it until paired.
        let xwayland=surface.client().is_some_and(|client|
            client.get_data::<smithay::xwayland::XWaylandClientData>().is_some());
        if xwayland {
            let assignment=with_states(surface,|states|
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take());
            match assignment {
                Some(BufferAssignment::NewBuffer(buffer))=>{
                    if self.native_x11_admitted(surface) {
                        if !self.native_x11_initial_buffers.iter().any(|(role,b,_,_)|
                            role==surface && b==&buffer) {
                            self.drop_native_x11_initial_buffer(surface);
                            self.queue_native_x11_direct_buffer(surface,buffer);
                        }
                    } else {
                        self.hold_native_x11_initial_buffer(surface,buffer);
                    }
                }
                Some(BufferAssignment::Removed)=>self.drop_native_x11_initial_buffer(surface),
                None=>{},
            }
            return;
        }
        if self.layer_pixels_mode {
            if let Some(role)=self.layer_surfaces.iter().find(|(_,r)|r.wl_surface()==surface)
                .map(|(_,r)|r.clone()) {
                // GTK may move a still-mapped Start layer off-screen by
                // committing only its margin/role state (no new wl_shm
                // buffer). Revoke focus on that real state transition too.
                let is_start_layer=self.layer_surfaces.iter().any(|(name,r)|
                    name=="melania-start" && r.wl_surface()==surface);
                if is_start_layer {
                    let left=with_states(surface,|states|{
                        states.cached_state.get::<LayerSurfaceCachedState>()
                            .current().margin.left
                    });
                    if left<=-510 {
                        self.refresh_qemu_gtk_start_focus(surface,false);
                    }
                }
                // A protocol configure is NOT pixel evidence. Only a client
                // wl_shm buffer copied out of Smithay's live mapping enters
                // the native retained scene and the Rust KMS worker.
                let assignment=with_states(surface,|states|{
                    states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
                });
                if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                    let imported=with_buffer_contents(&buffer,|ptr,len,metadata|{
                        melania_native::owned_shm::copy_bounded_client_shm(ptr,len,metadata)
                    });
                    let pixels=match imported {
                        Ok(Ok(image))=>match WindowPixels::from_owned_shm(image) {
                            Ok(image)=>image,
                            Err(_)=>{
                                eprintln!("MELANIA_NATIVE_LAYER_SHM_INVALID=true");
                                buffer.release();
                                return;
                            }
                        },
                        _=>{
                            eprintln!("MELANIA_NATIVE_LAYER_SHM_INVALID=true");
                            buffer.release();
                            return;
                        }
                    };
                    let attrs=with_states(surface,|states|{
                        *states.cached_state.get::<LayerSurfaceCachedState>().current()
                    });
                    let shell_layer=match attrs.layer {
                        WlrLayer::Background=>ShellLayer::Background,
                        WlrLayer::Bottom=>ShellLayer::Bottom,
                        WlrLayer::Top=>ShellLayer::Top,
                        WlrLayer::Overlay=>ShellLayer::Overlay,
                    };
                    let requested=LayerRequest {
                        layer:shell_layer,
                        anchors:Anchors{
                            top:attrs.anchor.contains(WlrAnchor::TOP),
                            bottom:attrs.anchor.contains(WlrAnchor::BOTTOM),
                            left:attrs.anchor.contains(WlrAnchor::LEFT),
                            right:attrs.anchor.contains(WlrAnchor::RIGHT),
                        },
                        width:attrs.size.w.max(0) as u32,
                        height:attrs.size.h.max(0) as u32,
                        margins:Insets{top:attrs.margin.top,right:attrs.margin.right,
                                       bottom:attrs.margin.bottom,left:attrs.margin.left},
                        exclusive_zone:i32::from(attrs.exclusive_zone),
                    };
                    let placement=match layer_surface_layout::place(requested,1280,800) {
                        Ok(v)=>v,
                        Err(error)=>{
                            eprintln!("MELANIA_NATIVE_LAYER_LAYOUT_REJECTED={error:?}");
                            buffer.release();
                            return;
                        }
                    };
                    if pixels.width()!=placement.rect.width as usize ||
                       pixels.height()!=placement.rect.height as usize {
                        eprintln!("MELANIA_NATIVE_LAYER_CONFIGURE_BUFFER_MISMATCH=true");
                        buffer.release();
                        return;
                    }
                    // Restrict allocation to the dynamic QEMU scene, and
                    // retain the layer's z-index for render and pointer hits.
                    let key=match self.known_window_surfaces.register(surface.clone()) {
                        Ok(key)=>key,
                        Err(_)=>{
                            buffer.release();
                            return;
                        }
                    };
                    // Start is on-screen only inside the actual bounded
                    // QEMU output. The hidden GTK role stays mapped offscreen.
                    let start_role=self.layer_surfaces.iter().any(|(name,role)|{
                        name=="melania-start" && role.wl_surface()==surface
                    });
                    let start_visible=placement.rect.x>=0 && placement.rect.y>=0 &&
                        placement.rect.x<1280 && placement.rect.y<800;
                    if start_role && !start_visible {
                        self.refresh_qemu_gtk_start_focus(surface,false);
                    }
                    let role_layer:SceneLayer=placement.layer.scene_layer();
                    if self.dynamic_scene.upsert_in_layer(
                        key,placement.rect.x,placement.rect.y,role_layer,pixels
                    ).is_err() {
                        eprintln!("MELANIA_NATIVE_LAYER_SCENE_REJECTED=true");
                        buffer.release();
                        return;
                    }
                    if start_role && start_visible {
                        // This wl_shm buffer passed both geometry and actual
                        // scene import: it is now eligible for keyboard focus.
                        self.refresh_qemu_gtk_start_focus(surface,true);
                    }
                    match self.continuous_client_ledger.stage(surface.clone(),buffer) {
                        Ok(Some(previous))=>previous.release(),
                        Ok(None)=>{},
                        Err((_,rejected))=>{
                            rejected.release();
                            eprintln!("MELANIA_NATIVE_LAYER_KMS_QUEUE_FULL=true");
                            return;
                        }
                    }
                    self.refresh_managed_work_areas();
                    self.note_scene_change();
                    if let Err(error)=self.submit_continuous_frame() {
                        eprintln!("MELANIA_NATIVE_LAYER_KMS_SUBMIT_FAILED={error}");
                    } else {
                        println!("MELANIA_NATIVE_LAYER_OWNED_SHM_QUEUED={}x{} layer={role_layer:?}",
                                 placement.rect.width,placement.rect.height);
                    }
                }
                // Never autofocus noninteractive taskbars on wl_surface.commit.
                return;
            }
        }
        // A role-only GTK handshake must never focus hidden/noninteractive
        // layers; it does not attach a wl_shm image or simulate a GTK frame.
        if self.gtk_layer_mode && !self.layer_pixels_mode &&
           self.layer_surfaces.iter().any(|(_,r)|r.wl_surface()==surface) {
            return;
        }
        if self.continuous_kms_mode {
            let assignment=with_states(surface,|states|{
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
            });
            // The test client answers its candidate callback with a
            // bufferless commit on the same live role. Do not treat this
            // as damage, a new frame, or an ordinary reply.
            if assignment.is_none() &&
                self.candidate_observed.as_ref().is_some_and(|(_,role,_)|role==surface) {
                let (epoch,_,observed)=self.candidate_observed.take().expect("checked observer");
                let callbacks_empty=with_states(surface,|states|{
                    states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks.is_empty()
                });
                if !callbacks_empty || self.continuous_frame_count!=1 ||
                    self.continuous_presentation_token!=Some(epoch) ||
                    self.native_presentation_guard.ticket(self.lifecycle.seat_active())!=Some(epoch) {
                    self.continuous_submission_failure.record("stale candidate callback echo".into());
                    return;
                }
                println!("MELANIA_NATIVE_CANDIDATE_CALLBACK_CLIENT_CONFIRMED=true");
                if observed.try_send(epoch).is_err() {
                    self.continuous_submission_failure.record("candidate callback echo channel closed".into());
                }
                return;
            }
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                // This QEMU path still composites wl_shm on the CPU. A
                // successful EGL DMA-BUF *creation* is not yet a kernel
                // presentation: refuse it without a fake frame receipt.
                let dma_buffer=smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok();
                if dma_buffer && !self.client_dmabuf_epochs.admits(&buffer.id(),
                    self.native_presentation_guard.ticket(self.lifecycle.seat_active())) {
                    // Decline stale Wayland resources even when a new EGL
                    // importer exists. Never send frame.done or signal a
                    // new-epoch explicit fence for this buffer.
                    self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                    if !self.direct_gpu_clients.contains_resource(&buffer) {buffer.release();}
                    eprintln!("MELANIA_NATIVE_DMABUF_STALE_RESOURCE_REFUSED=true");
                    return;
                }
                if self.explicit_syncobj.is_some() && dma_buffer {
                    // Take committed points; later cache merges or surface
                    // destruction must not signal a live renderer receipt.
                    let (acquire,release)=with_states(surface,|states|{
                        let mut sync=states.cached_state.get::<DrmSyncobjCachedState>();
                        let current=sync.current();
                        (current.acquire_point.take(),current.release_point.take())
                    });
                    match (acquire,release) {
                        (Some(acquire),Some(release)) if Fence::is_signaled(&acquire) &&
                            self.explicit_release.is_none() && self.continuous_inflight.is_none() => {
                            self.explicit_release=Some((buffer.clone(),release));
                        }
                        _=>{
                            self.explicit_sync_error=Some("unverified explicit GPU buffer commit".into());
                            return;
                        }
                    }
                }
                let gpu_client_kms=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_KMS")
                    .as_deref()==Ok("YES_QEMU_VM");
                // In the disposable mode transaction only, admit one new
                // real SHM commit from the same existing B surface after its
                // candidate output event has been queued. Copy, then release
                // the wl_buffer; the copy must never acknowledge a frame.
                if self.candidate_copy.is_some() && self.known_window_surfaces.get(2)==Some(surface) {
                    let (token,sender)=self.candidate_copy.take().expect("checked candidate sender");
                    let admitted=!dma_buffer && self.continuous_frame_count==1 &&
                        self.continuous_presentation_token==Some(token) &&
                        self.native_presentation_guard.ticket(self.lifecycle.seat_active())==Some(token) &&
                        !self.direct_gpu_clients.contains_resource(&buffer);
                    if !admitted {
                        if !self.direct_gpu_clients.contains_resource(&buffer) {buffer.release();}
                        self.continuous_submission_failure.record("candidate update used a stale epoch or buffer".into());
                        return;
                    }
                    let copied=with_buffer_contents(&buffer,|ptr,len,metadata|{
                        melania_native::owned_shm::copy_retained_gpu_client_shm(ptr,len,metadata)
                    });
                    buffer.release();
                    match copied {
                        Ok(Ok(source)) if source.is_opaque() && source.dimensions()==(360,224)=>{
                            let mut callbacks=with_states(surface,|states|{
                                std::mem::take(&mut states.cached_state.get::<SurfaceAttributes>()
                                    .current().frame_callbacks)
                            });
                            if callbacks.len()==1 && self.candidate_callback.is_none() {
                                self.candidate_callback=callbacks.pop().map(|callback|(token,surface.clone(),callback));
                                // The worker may wake before try_send returns.
                                println!("MELANIA_NATIVE_CANDIDATE_CLIENT_SHM_COPIED=true");
                                if sender.try_send((token,source)).is_ok() {return;}
                                self.candidate_callback.take();
                            }
                        }
                        _=>{},
                    }
                    self.continuous_submission_failure.record("candidate update missing validated SHM pixels".into());
                    return;
                }
                if self.persistent_kms_mode && self.direct_gpu_sender.is_some() && !dma_buffer {
                    // Authenticated installed previews use the typed renderer
                    // profile, not a VM variable. Keep the existing root-role
                    // filter; never route a layer, popup or transformed source
                    // through the normal application SHM queue.
                    let installed_root=self.installed_renderer_transport &&
                        self.native_desktop_bootstrap_painted &&
                        self.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface) &&
                        with_states(surface,|states|{
                            let mut cached=states.cached_state.get::<SurfaceAttributes>();
                            let attrs=cached.current();
                            (1..=4).contains(&attrs.buffer_scale) && attrs.buffer_transform==wl_output::Transform::Normal
                        });
                    let vm_root=!self.installed_renderer_transport &&
                        std::env::var("MELANIA_NATIVE_RETAINED_SHM_GPU").as_deref()==Ok("YES_QEMU_VM") &&
                        self.native_gpu_root(surface);
                    if !installed_root && !vm_root {
                        buffer.release();
                        return;
                    }
                    if self.direct_gpu_clients.contains_resource(&buffer) {return;}
                    let copied=with_buffer_contents(&buffer,|ptr,len,metadata|{
                        melania_native::owned_shm::copy_retained_gpu_client_shm(ptr,len,metadata)
                    });
                    let Ok(Ok(source))=copied else {
                        buffer.release();
                        return;
                    };
                    let (width,height)=source.dimensions();
                    if self.fractional_qemu.is_some() {
                        let valid=with_states(surface,|states|{
                            let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                            let (scale,transform)={
                                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                                let attrs=attrs.current();
                                (attrs.buffer_scale,attrs.buffer_transform)
                            };
                            // Full-source viewport only. The physical
                            // retained rect and the texture both stay
                            // 360x224, while the client's XDG surface is
                            // 240x149 logical at 150% (223.5 rounds up).
                            scale==1 && transform==wl_output::Transform::Normal &&
                                (width,height)==(360,224) && viewport.src.is_none() &&
                                viewport.dst.is_some_and(|dst|(dst.w,dst.h)==(240,149)) &&
                                ensure_viewport_valid(states,(width,height).into())
                        });
                        if !valid {
                            buffer.release();
                            self.continuous_submission_failure.record("fractional SHM viewport does not match the scanout scale".into());
                            return;
                        }
                    }
                    let logical=if self.multihead_fractional.is_some() {
                        let size=with_states(surface,|states|{
                            let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                            let (scale,transform)={
                                let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                                let attrs=attrs.current();
                                (attrs.buffer_scale,attrs.buffer_transform)
                            };
                            // Validate and capture the logical result from
                            // this commit; do not read newer state when its
                            // queued SHM pixels later reach the presenter.
                            if scale<1 || transform!=wl_output::Transform::Normal || viewport.src.is_some() ||
                                width%scale!=0 || height%scale!=0 {return None;}
                            let extent=(width/scale,height/scale);
                            let logical=viewport.dst.map_or(extent,|dst|(dst.w,dst.h));
                            (logical.0>0 && logical.1>0 && logical.0<=extent.0 && logical.1<=extent.1 &&
                                ensure_viewport_valid(states,(width,height).into())).then_some(logical)
                        });
                        let Some(size)=size else {
                            buffer.release();
                            self.continuous_submission_failure.record("unsupported multihead SHM viewport or transform".into());
                            return;
                        };
                        if installed_root && size!=(width,height) {
                            println!("MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL={}x{} raster={}x{}",size.0,size.1,width,height);
                        }
                        Some(size)
                    } else if installed_root {
                        // Ordinary installed clients may commit a full-source
                        // integer-scale SHM raster. Retain the logical extent
                        // from that same commit, never a later viewport or
                        // newer configure. Cropping/transform still refused.
                        let extent=with_states(surface,|states|{
                            let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                            let mut cached=states.cached_state.get::<SurfaceAttributes>();
                            let attrs=cached.current();
                            if viewport.src.is_some() || viewport.dst.is_some() ||
                                attrs.buffer_transform!=wl_output::Transform::Normal {return None;}
                            melania_native::output_scale::installed_integer_shm_logical_extent(
                                width,height,attrs.buffer_scale)
                        });
                        let Some(size)=extent else {buffer.release();return;};
                        if size==(width,height) {None} else {
                            println!("MELANIA_NATIVE_INSTALLED_SHM_INTEGER_LOGICAL={}x{} raster={}x{}",size.0,size.1,width,height);
                            Some(size)
                        }
                    } else {None};
                    let (role_w,role_h)=logical.unwrap_or((width,height));
                    if !self.persistent_gpu_resize_accepts(surface,role_w,role_h) {
                        buffer.release();
                        return;
                    }
                    // Reserve a role only for an accepted installed buffer.
                    // Exhaustion must not poison the KMS worker or reuse
                    // a slot whose prior frame is still being retired.
                    if installed_root && self.known_window_surfaces.register(surface.clone()).is_err() {
                        buffer.release();
                        return;
                    }
                    match self.direct_gpu_clients.stage(surface.clone(),buffer.clone()) {
                        GpuQueueAdmission::Queued(replaced)=>{
                            if let Some(old)=replaced {
                                self.client_dmabuf_imports.retain(|(known,_)|known!=&old);
                                self.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=&old);
                                old.release();
                            }
                            self.direct_gpu_shm_waiting.push((buffer,source,logical));
                            if let Err(error)=self.submit_continuous_frame() {
                                eprintln!("persistent SHM GPU submit failed: {error}");
                            }
                        }
                        GpuQueueAdmission::Busy=>{},
                        GpuQueueAdmission::Full(rejected)=>{rejected.release();}
                    }
                    return;
                }
                if dma_buffer && !gpu_client_kms {
                    self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                    eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_NOT_PRESENTED=true");
                    buffer.release();
                    return;
                }
                // A distinct direct path hands the actual DMA-BUF to the
                // render/scanout thread. No GPU client pixels enter a Vec.
                if dma_buffer && gpu_client_kms && self.direct_gpu_sender.is_some() {
                    if self.persistent_kms_mode {
                        // Do not release a duplicate attach while the same
                        // source is waiting or being sampled by GLES.
                        if self.direct_gpu_clients.contains_resource(&buffer) {return;}
                        let is_toplevel=self.native_gpu_root(surface);
                        let valid=smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok_and(|dma|{
                            let size=dma.size();
                            melania_native::window_placement::retained_gpu_geometry(1,size.w,size.h).is_some() &&
                                self.persistent_gpu_resize_accepts(surface,size.w,size.h)
                        });
                        if !is_toplevel || !valid {
                            self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                            buffer.release();
                            return;
                        }
                        // A previously released wl_buffer may be attached
                        // again: reacquire its live EGL import, never reuse
                        // a stale texture from an earlier producer write.
                        if !self.client_dmabuf_imports.iter().any(|(known,_)|known==&buffer) {
                            if self.client_dmabuf_imports.len()>=melania_native::native_client_dmabuf::MAX_CLIENT_IMPORTS {
                                buffer.release();
                                return;
                            }
                            let imported=self.client_dmabuf_renderer.as_mut().and_then(|renderer|
                                smithay::wayland::dmabuf::get_dmabuf(&buffer).ok().and_then(|dma|
                                    melania_native::native_client_dmabuf::import_client_dmabuf(renderer,dma).ok()));
                            let Some(texture)=imported else {buffer.release();return;};
                            self.client_dmabuf_imports.push((buffer.clone(),texture));
                        }
                        match self.direct_gpu_clients.stage(surface.clone(),buffer) {
                            GpuQueueAdmission::Queued(replaced)=>{
                                if let Some(old)=replaced {
                                    self.client_dmabuf_imports.retain(|(known,_)|known!=&old);
                                    self.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=&old);
                                    old.release();
                                }
                                if let Err(error)=self.submit_continuous_frame() {
                                    eprintln!("persistent GPU client queue submit failed: {error}");
                                }
                            }
                            GpuQueueAdmission::Busy=>{},
                            GpuQueueAdmission::Full(rejected)=>{
                                self.client_dmabuf_imports.retain(|(known,_)|known!=&rejected);
                                rejected.release();
                            }
                        }
                        return;
                    }
                    let multi_gpu=std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW")
                        .as_deref()==Ok("YES_QEMU_VM");
                    let allowed=if multi_gpu {self.continuous_frame_count<12 ||
                         (self.gpu_resize_can_submit() &&
                          self.gpu_resize_pending.as_ref().is_some_and(|(role,_,rect,acked)|
                              role==surface && *acked &&
                              smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok_and(|dma|
                                  dma.size().w==rect.width && dma.size().h==rect.height)))} else {
                        melania_native::native_client_dmabuf::qemu_gpu_frame_allowed(
                            self.continuous_frame_count,true)
                    };
                    let admitted=allowed &&
                        self.continuous_inflight.is_none() &&
                        self.direct_gpu_pending.is_none() &&
                        self.client_dmabuf_imports.len()==1 &&
                        self.client_dmabuf_imports.iter().any(|(known,_)|known==&buffer);
                    let dmabuf=smithay::wayland::dmabuf::get_dmabuf(&buffer).ok().cloned();
                    if !admitted || dmabuf.is_none() {
                        eprintln!("MELANIA_NATIVE_DIRECT_GPU_COMMIT_REFUSED=true");
                        self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                        buffer.release();
                        return;
                    }
                    // The registry, not frame number or pixel format,
                    // determines the independent compositor-local surface ID.
                    let slot=match self.known_window_surfaces.register(surface.clone()) {
                        Ok(slot) if multi_gpu || slot==1=>slot,
                        _=>{
                            self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                            buffer.release();
                            return;
                        }
                    };
                    match self.continuous_client_ledger.stage(surface.clone(),buffer) {
                        Ok(None)=>{},
                        Ok(Some(superseded))=>superseded.release(),
                        Err((_,rejected))=>{
                            rejected.release();
                            return;
                        }
                    }
                    let resize_target=if self.gpu_resize_can_submit() {
                        self.gpu_resize_pending.take().map(|(_,_,rect,_)|rect)
                    } else {None};
                    if multi_gpu {
                        let size=dmabuf.as_ref().expect("admitted DMA-BUF").size();
                        let result=if let Some(rect)=resize_target {
                            self.direct_gpu_layout.commit_resize(slot,rect,size.w,size.h)
                        } else {
                            self.direct_gpu_layout.update_buffer(slot,size.w,size.h).map(|_|())
                        };
                        if let Err(error)=result {
                            self.continuous_submission_failure.record(error.into());
                            return;
                        }
                    }
                    self.direct_gpu_slots.insert(slot);
                    self.direct_gpu_pending=dmabuf.map(|buffer|(slot,if let Some(rect)=resize_target {
                        DirectGpuUpdate::Resize{buffer,rect}
                    } else {DirectGpuUpdate::Buffer(buffer)}));
                    self.multi_scene.note_external_gpu_frame();
                    self.note_scene_change();
                    if let Err(error)=self.submit_continuous_frame() {
                        eprintln!("MELANIA_NATIVE_DIRECT_GPU_SUBMIT_FAILED={error}");
                    }
                    return;
                }
                // Opt-in QEMU transitional path: a real imported client GPU
                // texture is read back into *owned* pixels. The existing
                // scene and DRM worker will present it with a real FB_ID ACK,
                // not an invented Wayland presentation.
                let client_gpu_snapshot=if dma_buffer && gpu_client_kms {
                    let double_gpu=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU")
                        .as_deref()==Ok("YES_QEMU_VM");
                    // Frame 2 is allowed only after the first actual KMS
                    // callback released the previous EGL import; never
                    // accumulate two unpresented textures or accept frame 3.
                    if self.dynamic_window_mode || self.multi_window_mode ||
                       !melania_native::native_client_dmabuf::qemu_gpu_frame_allowed(
                           self.continuous_frame_count,double_gpu
                       ) || self.client_dmabuf_imports.len()!=1 {
                        eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_KMS_SCENE_REFUSED=true");
                        self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                        buffer.release();
                        return;
                    }
                    let Some(renderer)=self.client_dmabuf_renderer.as_mut() else {
                        eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_KMS_RENDERER_MISSING=true");
                        // A revoked/absent EGL renderer cannot retain a
                        // previously imported client BO after wl_buffer.release.
                        self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                        buffer.release();
                        return;
                    };
                    let Some((_,texture))=self.client_dmabuf_imports.iter()
                        .find(|(known,_)|known==&buffer) else {
                        eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_KMS_TEXTURE_MISSING=true");
                        buffer.release();
                        return;
                    };
                    // The wl_buffer's real DMA-BUF Fourcc determines whether
                    // alpha is meaningful. XRGB/XBGR alpha readback is undefined.
                    let source_format=match smithay::wayland::dmabuf::get_dmabuf(&buffer) {
                        Ok(dmabuf)=>match melania_native::native_client_dmabuf::
                            client_sampling_format(dmabuf) {
                            Ok(format)=>format,
                            Err(error)=>{
                                // A creation-time import check is stale by
                                // commit time. Do not sample, stage a frame,
                                // or acknowledge presentation on refusal.
                                eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_SAMPLING_REFUSED={error}");
                                self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                                buffer.release();
                                return;
                            }
                        },
                        Err(_)=>{
                            eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_KMS_FORMAT_MISSING=true");
                            self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                            buffer.release();
                            return;
                        }
                    };
                    println!("MELANIA_NATIVE_CLIENT_DMABUF_SAMPLING_FENCE_READY=true");
                    match melania_native::native_client_dmabuf::
                        readback_qemu_client_bgra(renderer,texture,source_format) {
                        Ok(pixels)=>{
                            println!("MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=360x224");
                            if self.continuous_frame_count==1 {
                                println!("MELANIA_NATIVE_CLIENT_DMABUF_GPU_FRAME2_PIXELS_READBACK=360x224");
                            }
                            Some(pixels)
                        },
                        Err(error)=>{
                            eprintln!("MELANIA_NATIVE_CLIENT_DMABUF_GPU_READBACK_FAILED={error}");
                            self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
                            buffer.release();
                            return;
                        }
                    }
                } else {None};
                let mut tab_resize_deferred=false;
                // The importer owns the snapshot before the Smithay pool
                // access callback returns. Fixed QEMU uses its original
                // 360x224 checks; the separate dynamic VM path uses Stage51.
                if self.dynamic_window_mode {
                    let imported=with_buffer_contents(&buffer,|ptr,len,metadata|{
                        melania_native::owned_shm::copy_bounded_client_shm(ptr,len,metadata)
                    });
                    let pixels=match imported {
                        Ok(Ok(image))=>match WindowPixels::from_owned_shm(image) {
                            Ok(pixels)=>pixels,
                            Err(_)=>{
                                eprintln!("dynamic QEMU client has invalid image");
                                buffer.release();
                                return;
                            }
                        },
                        _=>{
                            eprintln!("dynamic QEMU client submitted invalid wl_shm");
                            buffer.release();
                            return;
                        }
                    };
                    let popup_parent=self.native_popup_roles.iter()
                        .find(|(popup,_)|popup.wl_surface()==surface)
                        .map(|(popup,parent)|(popup.clone(),parent.clone()));
                    // Do not turn an unconfigured / rejected XDG popup into a
                    // free-floating normal window by registering its buffer.
                    if self.managed_xdg_mode &&
                       popup_parent.is_none() &&
                       self.xdg_shell.popup_surfaces().iter()
                           .any(|role|role.wl_surface()==surface) {
                        eprintln!("MELANIA_NATIVE_XDG_POPUP_PARENT_REJECTED=true");
                        buffer.release();
                        return;
                    }
                    // Refuse invalid tab resize buffers *before* upsert.
                    // Otherwise the current active tab could briefly paint
                    // client pixels from a rejected/un-ACKed size.
                    if self.managed_xdg_mode && popup_parent.is_none() {
                        if let Some(epoch)=self.tab_resize_transaction.epoch() {
                            let Some(id)=self.known_window_surfaces.id_of(surface) else {
                                buffer.release();
                                return;
                            };
                            if let Err(error)=self.tab_resize_transaction.can_accept_owned_buffer(
                                epoch,id,pixels.width(),pixels.height()
                            ) {
                                eprintln!("MELANIA_NATIVE_TAB_RESIZE_PREIMPORT_REJECTED={error:?}");
                                buffer.release();
                                return;
                            }
                        }
                    }
                    // Refuse stale-size buffers during a managed role switch.
                    // A successful client ACK alone did not provide pixels.
                    if self.managed_xdg_mode && popup_parent.is_none() {
                        let expected=self.managed_pending_sizes.iter()
                            .find(|(role,_)|role==surface).map(|(_,size)|*size);
                        if !accepts_managed_role_buffer(expected,(pixels.width(),pixels.height())) {
                            eprintln!("MELANIA_NATIVE_MANAGED_XDG_STALE_BUFFER_REJECTED=true");
                            buffer.release();
                            return;
                        }
                    }
                    // Popup geometry is XDG positioner state ACKed by the
                    // client, relative to its mapped parent, NEVER a guessed
                    // slot or a toplevel's default placement.
                    let placement=if let Some((popup,parent))=&popup_parent {
                        let Some(parent_key)=self.known_window_surfaces.id_of(parent) else {
                            buffer.release();
                            return;
                        };
                        let Some((px,py,_,_))=self.dynamic_scene.geometry(parent_key) else {
                            buffer.release();
                            return;
                        };
                        let Some(geometry)=acked_native_popup_geometry(popup.wl_surface()) else {
                            eprintln!("MELANIA_NATIVE_XDG_POPUP_UNACKED_BUFFER_REJECTED=true");
                            buffer.release();
                            return;
                        };
                        let Some(layout)=PopupPlacement::new(
                            parent_key,geometry.loc.x,geometry.loc.y,
                            geometry.size.w,geometry.size.h
                        ) else {
                            buffer.release();
                            return;
                        };
                        let Some(position)=layout.accepted_buffer(
                            pixels.width(),pixels.height(),px,py,1280,800
                        ) else {
                            eprintln!("MELANIA_NATIVE_XDG_POPUP_SIZE_MISMATCH=true");
                            buffer.release();
                            return;
                        };
                        Some(position)
                    } else {None};
                    // An invalid/rejected popup must never reserve a stable
                    // client slot and block unrelated mapped windows.
                    let key=match self.known_window_surfaces.register(surface.clone()) {
                        Ok(key)=>key,
                        Err(_)=>{
                            eprintln!("dynamic QEMU client has no scene slot");
                            buffer.release();
                            return;
                        }
                    };
                    let Some(default_pos)=melania_native::window_placement::default_position(key,1280,800) else {
                        eprintln!("dynamic QEMU client outside bounded placement policy");
                        buffer.release();
                        return;
                    };
                    // Keep the current position across later wl_shm commits.
                    let (x,y)=if let Some(position)=placement {
                        position
                    } else if self.managed_xdg_mode {
                        // The top/left edge moves with the exact matching
                        // resized wl_shm commit, not when XDG configure is sent.
                        self.managed_pending_resize.iter()
                            .find(|(role,_)|role==surface)
                            .map(|(_,rect)|(rect.x,rect.y))
                            .or_else(||self.managed_windows.iter()
                                .find(|(role,_)|role==surface)
                                .and_then(|(_,window)|window.geometry())
                                .map(|rect|(rect.x,rect.y)))
                            .unwrap_or(default_pos)
                    } else {
                        self.dynamic_scene.position(key).unwrap_or(default_pos)
                    };
                    let width=pixels.width() as i32;
                    let height=pixels.height() as i32;
                    let group_resize=self.managed_xdg_mode &&
                        popup_parent.is_none() &&
                        self.tab_resize_transaction.has_pending();
                    if group_resize {
                        // No per-client upsert or pixel publication.
                        tab_resize_deferred=!self.stage_native_tab_resize_image(key,pixels);
                    } else if (if popup_parent.is_some() {
                        self.dynamic_scene.upsert_in_layer(key,x,y,SceneLayer::Top,pixels)
                    } else {
                        self.dynamic_scene.upsert(key,x,y,pixels)
                    }).is_err() {
                        eprintln!("dynamic QEMU client image rejected");
                        buffer.release();
                        return;
                    }
                    if self.managed_xdg_mode && popup_parent.is_none() && !group_resize {
                        // A valid buffer committed AFTER minimize may replace
                        // the retained image, but must never unhide the XDG
                        // role. This also handles minimize-before-first-buffer
                        // (new scene slots normally default to visible).
                        let minimized=self.managed_windows.iter().any(|(role,window)|
                            role==surface && window.state()==WindowDisplayState::Minimized);
                        // Hidden tabs retain owned pixels, but must never
                        // regain keyboard/pointer targeting or CRTC scanout
                        // when they independently commit a newer buffer.
                        let tab_visible=!self.tab_stack_mode ||
                            self.tab_groups.visible(key).unwrap_or(true);
                        if minimized || !tab_visible {
                            let _=self.dynamic_scene.set_visible(key,false);
                        } else if self.tab_stack_mode {
                            let _=self.dynamic_scene.set_visible(key,true);
                        }
                        // Change the remembered normal geometry only after
                        // the owned client pixels actually entered the scene.
                        if let Some((_,window))=self.managed_windows.iter_mut()
                            .find(|(role,_)|role==surface) {
                            window.update_normal_geometry(WindowRect{x,y,width,height});
                        }
                        // Group batches instead stage each image and only
                        // update these models after atomic scene publication.
                        self.managed_pending_sizes.retain(|(role,_)|role!=surface);
                        self.managed_pending_resize.retain(|(role,_)|role!=surface);
                        println!("MELANIA_NATIVE_MANAGED_XDG_CLIENT_BUFFER_ACCEPTED={}x{}",width,height);
                    }
                    if popup_parent.is_some() {
                        println!("MELANIA_NATIVE_XDG_POPUP_CLIENT_BUFFER_ACCEPTED={}x{}",width,height);
                    }
                } else {
                    let pixels=if let Some(pixels)=client_gpu_snapshot {
                        pixels
                    } else {
                        let imported=with_buffer_contents(&buffer,|ptr,len,metadata|{
                            native_client_frame::copy_client_shm(ptr,len,metadata)
                        });
                        match imported {
                            Ok(Ok(pixels))=>pixels,
                            _=>{
                                eprintln!("continuous QEMU client submitted invalid wl_shm");
                                buffer.release();
                                return;
                            }
                        }
                    };
                    let key=match self.known_window_surfaces.register(surface.clone()) {
                        Ok(key)=>key,
                        Err(_)=>{
                            eprintln!("continuous QEMU client has no free scene slot");
                            return;
                        }
                    };
                    if self.multi_scene.upsert(key,pixels).is_err() {
                        eprintln!("continuous QEMU scene pixels rejected");
                        return;
                    }
                }
                // Retain at most one not-yet-submitted client buffer. Its
                // pixels were copied into the bounded retained scene.
                match self.continuous_client_ledger.stage(surface.clone(),buffer) {
                    Ok(Some(superseded))=>superseded.release(),
                    Ok(None)=>{},
                    Err((_,rejected))=>{
                        rejected.release();
                        eprintln!("continuous Wayland client receipt capacity exceeded");
                        return;
                    }
                }
                // Never submit an incomplete group to the KMS worker:
                // retain its client's owned image until all tabs are ready.
                if tab_resize_deferred {return;}
                // Real mapped XDG clients must receive keyboard focus
                // before libinput Super+arrows can target them. Stage120's
                // QEMU client submitted and KMS-presented frame 1, but the
                // continuous commit path returned before the legacy focus
                // fallback, leaving self.focused=None indefinitely.
                //
                // Grant initial focus ONLY after a validated client-owned
                // wl_shm buffer has entered the scene/ledger. Reject
                // unconfigured roles, layer shell and popups; never create
                // synthetic keyboard input or imply native login readiness.
                if self.managed_xdg_mode && self.dynamic_window_mode &&
                   self.focused.is_none() && self.lifecycle.seat_active() &&
                   // Never grant first keyboard focus to a minimized role
                   // merely because it committed an accepted new wl_shm buffer.
                   self.known_window_surfaces.id_of(surface).is_some_and(|key|
                       self.dynamic_scene.is_visible(key)==Some(true)) &&
                   self.xdg_shell.toplevel_surfaces().iter()
                       .any(|top|top.wl_surface()==surface) {
                    let keyboard=self.seat.get_keyboard().expect("keyboard");
                    let target=self.native_keyboard_target(Some(surface.clone()));
                    keyboard.set_focus(self,target,
                        SERIAL_COUNTER.next_serial());
                    self.focused=Some(surface.clone());
                    if let Some(key)=self.known_window_surfaces.id_of(surface) {
                        println!("MELANIA_NATIVE_FIRST_COMMITTED_XDG_FOCUSED={key}");
                    }
                    let _=std::io::stdout().flush();
                }
                self.note_scene_change();
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("continuous QEMU KMS scheduling failed: {error}");
                }
            }
            return;
        }
        if self.reopen_redraw_mode && self.pixel_frame_count==5 {
            let assignment=with_states(surface,|states|{
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                if let Err(error)=self.submit_reopen_frame(surface,buffer) {
                    eprintln!("QEMU real Wayland reopen buffer rejected: {error}");
                }
                return;
            }
        }
        if self.pixel_probe && self.pixel_frame_count<self.pixel_frame_target &&
           self.pixel_frame_count<3 && self.xdg_toplevel_count>0 {
            let assignment=with_states(surface,|states|{
                states.cached_state.get::<SurfaceAttributes>().current().buffer.take()
            });
            if let Some(BufferAssignment::NewBuffer(buffer))=assignment {
                // In the two-window VM test each COMMIT carries pixel data
                // from a distinct wl_surface. Keep the previous window's
                // last owned snapshot for the next full-scene composition.
                let imported=with_buffer_contents(&buffer,|ptr,len,metadata|{
                    if self.multi_window_mode {
                        native_client_frame::copy_client_shm(ptr,len,metadata)
                    } else {
                        native_client_frame::compose_from_shm(ptr,len,metadata)
                    }
                });
                match imported {
                    Ok(Ok(imported))=>{
                        let frame=if self.multi_window_mode {
                            let key=match self.known_window_surfaces.register(surface.clone()) {
                                Ok(key)=>key,
                                Err(_)=>{
                                    eprintln!("QEMU two-window scene exceeded bound");
                                    return;
                                },
                            };
                            if self.multi_scene.upsert(key,imported).is_err() {
                                eprintln!("QEMU retained window rejected invalid wl_shm image");
                                return;
                            }
                            self.note_scene_change();
                            match self.multi_scene.composite() {
                                Ok(frame)=>frame,
                                Err(error)=>{
                                    eprintln!("QEMU multi-window composition failed: {error:?}");
                                    return;
                                }
                            }
                        } else {imported};
                        let next=self.pixel_frame_count+1;
                        // This still uses a bounded, synchronous QEMU stream.
                        // Stage32 adds verified frame identity and coalesced
                        // damage semantics, NOT an asynchronous renderer yet.
                        let scheduled:Option<FrameTicket>=if self.live_stream {
                            if !self.render_scheduler.damage() {
                                eprintln!("native render scheduler rejected damage during seat pause");
                                return;
                            }
                            match self.render_scheduler.begin_frame() {
                                Some(ticket)=>Some(ticket),
                                None=>{
                                    eprintln!("native frame already outstanding or seat inactive");
                                    return;
                                }
                            }
                        } else {None};
                        if self.async_kms_mode {
                            let ticket=scheduled.ok_or("scheduled KMS ticket missing");
                            let ticket=match ticket {
                                Ok(ticket)=>ticket,
                                Err(error)=>{eprintln!("{error}");return;}
                            };
                            if self.async_pending.is_some() {
                                eprintln!("second frame while asynchronous KMS is presenting");
                                self.render_scheduler.fail_present(ticket);
                                return;
                            }
                            if let Err(error)=self.begin_generation_proof(self.multi_scene.layout_generation()) {
                                eprintln!("QEMU generation audit refused native frame: {error}");
                                self.render_scheduler.fail_present(ticket);
                                return;
                            }
                            let worker=match self.async_stream.as_ref() {
                                Some(worker)=>worker,
                                None=>{
                                    eprintln!("async KMS transport not connected");
                                    self.reject_generation_proof();
                                    self.render_scheduler.fail_present(ticket);
                                    return;
                                }
                            };
                            if worker.submit(FrameJob{ticket,ordinal:next,pixels:frame}).is_err() {
                                eprintln!("async KMS transport full or disconnected");
                                self.reject_generation_proof();
                                self.render_scheduler.fail_present(ticket);
                                return;
                            }
                            self.async_pending=Some(PendingAsyncFrame {
                                client:Some((surface.clone(),buffer)),ticket,ordinal:next,
                                layout_generation:self.multi_scene.layout_generation(),
                            });
                            println!("MELANIA_NATIVE_ASYNC_FRAME_SUBMITTED={next}");
                            let _=std::io::stdout().flush();
                            // Return to Smithay NOW. No KMS socket I/O or
                            // waiting for a page-flip acknowledgement here.
                            return;
                        }
                        let handoff:Result<(),Box<dyn Error>>=if self.live_stream {
                            (||->Result<(),Box<dyn Error>>{
                                let stream=self.stream.as_mut()
                                    .ok_or("native DRM stream not connected")?;
                                let length=u32::try_from(frame.len())?;
                                stream.write_all(&length.to_le_bytes())?;
                                stream.write_all(&frame)?;
                                stream.flush()?;
                                let mut ack=[0u8;1];
                                stream.read_exact(&mut ack)?;
                                if ack[0]!=next {
                                    return Err("Rust KMS did not acknowledge the displayed frame".into());
                                }
                                println!("MELANIA_NATIVE_LIVE_KMS_FRAME_ACK={next}");
                                Ok(())
                            })()
                        } else {
                            native_client_frame::write_frame_index(&frame,self.pixel_frame_count)
                        };
                        match handoff {
                            Ok(())=>{
                                if let Some(ticket)=scheduled {
                                    // Do not send a wl_surface.frame completion
                                    // for an invalidated or duplicated ticket.
                                    if !self.render_scheduler.complete_present(ticket) {
                                        eprintln!("native KMS ACK rejected: stale frame ticket");
                                        return;
                                    }
                                    println!("MELANIA_NATIVE_SCHEDULED_FRAME_ACK={next}");
                                }
                                self.pixel_frame_count=next;
                                self.pixel_ready=self.pixel_frame_count==self.pixel_frame_target;
                                println!("MELANIA_NATIVE_CLIENT_SHM_IMPORTED=true");
                                println!("MELANIA_NATIVE_CLIENT_FRAME_INDEX={}",self.pixel_frame_count);
                                println!("MELANIA_NATIVE_CLIENT_FRAME_COMPOSED=true");
                                if self.live_stream && self.frame_callbacks_probe {
                                    // ACK follows successful FB_ID check in drm-rs.
                                    // A frame callback before that point would
                                    // falsely tell the client rendering completed.
                                    let count=complete_presented_frame(
                                        surface,self.pixel_frame_count as u32*16
                                    );
                                    self.frame_callback_count+=count;
                                    println!("MELANIA_NATIVE_FRAME_CALLBACK_DONE={}",self.pixel_frame_count);
                                    println!("MELANIA_NATIVE_FRAME_CALLBACK_COUNT={}",self.frame_callback_count);
                                }
                                let _=std::io::stdout().flush();
                            },
                            Err(error)=>{
                                if let Some(ticket)=scheduled {
                                    self.render_scheduler.fail_present(ticket);
                                }
                                eprintln!("Melania Wayland frame transfer failed: {error}");
                                // Do not acknowledge/release an unpresented wl_buffer.
                                return;
                            },
                        }
                    },
                    Ok(Err(error))=>eprintln!("Melania invalid client pixels: {error}"),
                    Err(error)=>eprintln!("Melania wl_shm access error: {error:?}"),
                }
                buffer.release();
            }
        }
        if self.focused.is_some() {return;}
        self.focused=Some(surface.clone());
        let key=self.seat.get_keyboard().expect("keyboard");
        let target=self.native_keyboard_target(Some(surface.clone()));
        key.set_focus(self,target,SERIAL_COUNTER.next_serial());
        let pointer=self.seat.get_pointer().expect("pointer");
        pointer.motion(self,Some((surface.clone(),(0.0,0.0).into())),
            &MotionEvent{location:(0.0,0.0).into(),
                         serial:SERIAL_COUNTER.next_serial(),time:0});
        pointer.frame(self);
        println!("MELANIA_NATIVE_WAYLAND_SURFACE_FOCUSED=true");
        let _=std::io::stdout().flush();
    }
}
impl OutputHandler for BridgeState {}
impl FractionalScaleHandler for BridgeState {
    fn new_fractional_scale(&mut self,surface:WlSurface) {
        if self.fractional_qemu.is_some() && self.native_gpu_root(&surface) {
            // An unmapped root must receive the scale before allocating
            // its first buffer. Actual membership still waits for KMS.
            with_states(&surface,|states|with_fractional_scale(states,|data|
                data.set_preferred_scale(1.5)));
        }
    }
}
impl ShmHandler for BridgeState {
    fn shm_state(&self)->&ShmState {&self.shm}
}
// Explicitly headless, one-shot ext-session-lock-v1 handshake.
// Do not issue locked() without a verified live, protected output.
impl SessionLockHandler for BridgeState{
    fn lock_state(&mut self)->&mut SessionLockManagerState{
        self.lock_wire_manager.as_mut().expect("lock wire global is opt-in")
    }
    fn lock(&mut self,confirmation:SessionLocker){
        if self.lock_wire_manager.is_none()||self.lock_wire_requested_at.is_some()||
            !begin_lock_input_isolation(self){
            drop(confirmation);return;
        }
        self.lock_wire_requested_at=Some(Instant::now());
        self.lock_wire_pending=Some(confirmation);
        println!("MELANIA_NATIVE_LOCK_WIRE_REQUEST_PENDING=true");
    }
    fn new_surface(&mut self,surface:LockSurface,output:WlOutput){
        let Some(pending)=self.lock_wire_pending.as_ref()else{
            self.lock_wire_error=true;return;
        };
        let same_client=surface.wl_surface().client().is_some_and(|client|
            pending.ext_session_lock().client().is_some_and(|owner|owner.id()==client.id()));
        if !same_client||!self.output.owns(&output)||self.lock_wire_surface.is_some(){
            self.lock_wire_error=true;return;
        }
        // The probe exposes exactly one virtual output of this size.
        surface.with_pending_state(|state|state.size=Some((1280u32,800u32).into()));
        self.lock_wire_surface=Some(surface);
        println!("MELANIA_NATIVE_LOCK_WIRE_SURFACE_CONFIGURED=true");
    }
    fn unlock(&mut self){
        // Smithay reports invalid_unlock for a pending request, but still
        // calls the handler. Never change the lock/input state here.
        self.lock_wire_error=true;
    }
}
delegate_session_lock!(BridgeState);

/// Keep the same Wayland focus identity for selection and IME. For an
/// admitted X11 window use Smithay's X11 keyboard target, which additionally
/// updates the X server input focus before sending the single Wayland enter.
#[derive(Clone,Debug,PartialEq)]
enum NativeKeyboardTarget {
    Wayland(WlSurface),
    X11 { role:WlSurface, window:X11Surface },
}
impl NativeKeyboardTarget {
    fn surface(&self)->&WlSurface {
        match self {Self::Wayland(role)|Self::X11{role,..}=>role}
    }
}
impl IsAlive for NativeKeyboardTarget {
    fn alive(&self)->bool {
        self.surface().alive() && match self {
            Self::Wayland(_)=>true,
            Self::X11{role,window}=>window.alive() && window.is_mapped() &&
                window.wl_surface().as_ref()==Some(role),
        }
    }
}
impl WaylandFocus for NativeKeyboardTarget {
    fn wl_surface(&self)->Option<Cow<'_,WlSurface>> {
        Some(Cow::Borrowed(self.surface()))
    }
}
impl KeyboardTarget<BridgeState> for NativeKeyboardTarget {
    fn enter(&self,seat:&Seat<BridgeState>,state:&mut BridgeState,
        keys:Vec<KeysymHandle<'_>>,serial:Serial) {
        match self {
            Self::Wayland(role)=>KeyboardTarget::enter(role,seat,state,keys,serial),
            Self::X11{window,..}=>KeyboardTarget::enter(window,seat,state,keys,serial),
        }
    }
    fn leave(&self,seat:&Seat<BridgeState>,state:&mut BridgeState,serial:Serial) {
        match self {
            Self::Wayland(role)=>KeyboardTarget::leave(role,seat,state,serial),
            Self::X11{window,..}=>KeyboardTarget::leave(window,seat,state,serial),
        }
    }
    fn key(&self,seat:&Seat<BridgeState>,state:&mut BridgeState,
        key:KeysymHandle<'_>,key_state:KeyState,serial:Serial,time:u32) {
        match self {
            Self::Wayland(role)=>KeyboardTarget::key(role,seat,state,key,key_state,serial,time),
            Self::X11{window,..}=>KeyboardTarget::key(window,seat,state,key,key_state,serial,time),
        }
    }
    fn modifiers(&self,seat:&Seat<BridgeState>,state:&mut BridgeState,
        modifiers:ModifiersState,serial:Serial) {
        match self {
            Self::Wayland(role)=>KeyboardTarget::modifiers(role,seat,state,modifiers,serial),
            Self::X11{window,..}=>KeyboardTarget::modifiers(window,seat,state,modifiers,serial),
        }
    }
}
impl BridgeState {
    fn native_keyboard_target(&self,role:Option<WlSurface>)->Option<NativeKeyboardTarget> {
        let role=role?;
        if role.client()?.get_data::<smithay::xwayland::XWaylandClientData>().is_none() {
            return Some(NativeKeyboardTarget::Wayland(role));
        }
        // Never grant the proxy keyboard focus as an ordinary Wayland client.
        if self.native_clipboard_epoch().is_none() || !self.native_x11_admitted(&role) ||
            !self.known_window_surfaces.id_of(&role)
                .is_some_and(|id|self.direct_gpu_layout.is_visible(id)==Some(true)) {
            return None;
        }
        let (_,window)=self.native_x11_roles.iter().find(|(surface,_)|surface==&role)?;
        if window.wl_surface().as_ref()!=Some(&role) {return None;}
        Some(NativeKeyboardTarget::X11{role,window:window.clone()})
    }
}

impl SeatHandler for BridgeState {
    type KeyboardFocus=NativeKeyboardTarget;
    type PointerFocus=WlSurface;
    type TouchFocus=WlSurface;
    fn seat_state(&mut self)->&mut SeatState<Self> {&mut self.seats}
    fn focus_changed(&mut self,seat:&Seat<Self>,focused:Option<&NativeKeyboardTarget>){
        let focused=focused.map(NativeKeyboardTarget::surface);
        // A focus transition transfers clipboard and primary-selection offers
        // only to a real focused client while this libseat epoch still owns
        // input. A delayed Wayland focus notification after a VT pause, GPU
        // removal or fatal DRM loss must NOT resurrect an old client's
        // clipboard/primary offer on a new surface.
        let active_seat=self.lifecycle.seat_active() && !self.lock_input.input_blocked() &&
            !self.native_presentation_guard.permanently_revoked();
        if active_seat {
            let mut active_x11=None;
            for (surface,x11) in &self.native_x11_roles {
                let active=focused==Some(surface) && self.known_window_surfaces.id_of(surface)
                    .is_some_and(|id|self.direct_gpu_layout.is_visible(id)==Some(true));
                let _=x11.set_activated(active);
                if active {active_x11=Some(x11.clone());}
            }
            if let (Some(wm),Some(x11))=(self.native_xwm.as_mut(),active_x11) {
                let _=wm.raise_window(&x11);
            }
        }
        let client=if active_seat {
            focused.and_then(|surface|surface.client())
        } else {None};
        set_data_device_focus(&self.display_handle,seat,client.clone());
        set_primary_focus(&self.display_handle,seat,client);
    }
    fn cursor_image(&mut self,_:&Seat<Self>,_:CursorImageStatus){}
}
// Match the protocol implementations of the nested compositor, but keep
// this guest-specific backend headless: configuring a role is NOT rendering.
impl XdgShellHandler for BridgeState {
    fn xdg_shell_state(&mut self)->&mut XdgShellState {&mut self.xdg_shell}
    fn new_toplevel(&mut self,top:ToplevelSurface) {
        // The exact GTK service may register its ordinary Wayland client
        // before any desktop frame, not publish a pre-desktop surface.
        if self.installed_renderer_transport && !self.native_desktop_bootstrap_painted {
            top.send_close();
            return;
        }
        self.xdg_toplevel_count=self.xdg_toplevel_count.saturating_add(1);
        // A window created after GTK4's taskbar has already mapped must
        // inherit the active work area before any Super+arrow operation.
        let inherited_work_area=if self.gtk_layer_mode && self.dynamic_window_mode {
            self.mapped_normal_work_area()
        } else {None};
        if self.managed_xdg_mode {
            // XDG configure requests may precede the first buffer commit.
            // Reserve its stable role slot without pretending pixels exist.
            if let Ok(key)=self.known_window_surfaces.register(top.wl_surface().clone()) {
                if let Some((x,y))=melania_native::window_placement::default_position(key,1280,800) {
                    let rect=WindowRect{x,y,width:360,height:224};
                    if let Some(mut window)=ManagedWindow::new(rect,1280,800) {
                        if let Some(work)=inherited_work_area {
                            window.set_work_area(work);
                        }
                        self.managed_windows.push((top.wl_surface().clone(),window));
                        let _=self.auto_tiling.register(key);
                        if self.tab_stack_mode {
                            let _=self.tab_groups.register(key);
                        }
                    }
                }
            }
        }
        if self.dynamic_xdg_resize_mode {
            // Preserve original role order for A/B even before either has
            // attached pixels. The Stage54 QEMU client labels them explicitly.
            self.dynamic_toplevels.push(top.clone());
        }
        if self.fractional_qemu.is_some() {
            with_states(top.wl_surface(),|states|with_fractional_scale(states,|data|
                data.set_preferred_scale(1.5)));
        }
        top.send_configure();
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_XDG_TOPLEVEL_CONFIGURE_SENT=true");
    }
    fn new_popup(&mut self,popup:PopupSurface,positioner:PositionerState) {
        if self.fractional_qemu.is_some() {
            popup.send_popup_done();
            return;
        }
        if !self.managed_xdg_mode || !self.dynamic_window_mode {
            let _=popup.send_configure();
            return;
        }
        let Some(parent)=popup.get_parent_surface() else {
            popup.send_popup_done();
            return;
        };
        let Some(parent_id)=self.known_window_surfaces.id_of(&parent) else {
            popup.send_popup_done();
            return;
        };
        let Some((parent_x,parent_y,_,_))=self.dynamic_scene.geometry(parent_id) else {
            popup.send_popup_done();
            return;
        };
        if self.native_popup_roles.len()>=8 {
            popup.send_popup_done();
            return;
        }
        let output=Rectangle::from_loc_and_size(
            (-parent_x,-parent_y),(1280,800));
        let geometry=positioner.get_unconstrained_geometry(output);
        let Some(placement)=PopupPlacement::new(
            parent_id,geometry.loc.x,geometry.loc.y,
            geometry.size.w,geometry.size.h
        ) else {
            popup.send_popup_done();
            return;
        };
        if placement.absolute(parent_x,parent_y,1280,800).is_none() {
            popup.send_popup_done();
            return;
        }
        popup.with_pending_state(|pending|{
            pending.positioner=positioner;
            pending.geometry=geometry;
        });
        self.native_popup_roles.push((popup.clone(),parent));
        let _=popup.send_configure();
        println!("MELANIA_NATIVE_XDG_POPUP_CONFIGURED={}x{}",
                 placement.width,placement.height);
    }
    fn move_request(&mut self,top:ToplevelSurface,seat:wl_seat::WlSeat,serial:Serial){
        if self.gpu_stack_probe() || self.persistent_gpu_resize() {
            // Only a real held, forwarded client press can start a GPU move.
            // The same one-shot token used by the CPU XDG path is consumed.
            let surface=top.wl_surface();
            if !self.seat.owns(&seat) || !self.lifecycle.seat_active() ||
                self.native_presentation_guard.permanently_revoked() ||
                (!self.persistent_gpu_resize() && self.continuous_frame_count!=17) ||
                (self.persistent_gpu_resize() && (self.gpu_resize_pending.is_some() ||
                    self.direct_gpu_pending.is_some() || self.continuous_inflight.is_some())) ||
                !self.pointer_buttons_held.contains(&0x110) ||
                self.focused.as_ref()!=Some(surface) ||
                self.gpu_forwarded_left.as_ref()!=Some(surface) ||
                !take_xdg_pointer_press(&mut self.last_xdg_press,surface,serial) ||
                self.window_interaction.active_key().is_some() {return;}
            let Some(key)=self.known_window_surfaces.id_of(surface) else{return;};
            if self.direct_gpu_layout.is_visible(key)!=Some(true) ||
                (self.persistent_gpu_resize() && self.gpu_restore_rects.contains_key(&key)) {return;}
            let Some(rect)=self.direct_gpu_layout.geometry(key) else{return;};
            if self.window_interaction.begin(key,WindowRect{x:rect.x,y:rect.y,width:rect.width,height:rect.height},
                self.pointer_position.x,self.pointer_position.y,InteractionKind::Move) {
                self.direct_gpu_selected=Some(key);
                println!("MELANIA_NATIVE_GPU_XDG_CLIENT_MOVE_GRANTED={key}");
                let _=std::io::stdout().flush();
            }
            return;
        }
        // Stage113: accept only a real left-button serial issued to this
        // exact focused xdg_toplevel while the libseat KMS epoch is active.
        // This shares the actual pointer-motion -> scene -> KMS ACK path;
        // it does not create a synthetic move or change window decorations.
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.seat.owns(&seat) || !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() {
            return;
        }
        let surface=top.wl_surface();
        if self.focused.as_ref()!=Some(surface) ||
           !take_xdg_pointer_press(&mut self.last_xdg_press,surface,serial) {
            return;
        }
        // A valid click does not authorize dragging a maximized, fullscreen,
        // minimized or destroyed role. The click serial was already consumed.
        // Requiring a normal managed role also prevents moving a stale scene
        // slot whose XDG role is no longer eligible for interactive movement.
        if !self.managed_windows.iter().any(|(role,window)|
            role==surface && window.state()==WindowDisplayState::Normal &&
            !window.is_tiled()) {
            return;
        }
        if self.native_multi_tab_locked(surface){return;}
        let Some(key)=self.known_window_surfaces.id_of(surface) else{return;};
        let Some((x,y,width,height))=self.dynamic_scene.geometry(key) else{return;};
        let rect=WindowRect{x,y,width:width as i32,height:height as i32};
        if self.window_interaction.begin(
            key,rect,self.pointer_position.x,self.pointer_position.y,
            InteractionKind::Move,
        ) {
            println!("MELANIA_NATIVE_XDG_CLIENT_MOVE_GRANTED={key}");
        }
    }
    fn resize_request(&mut self,top:ToplevelSurface,seat:wl_seat::WlSeat,
                      serial:Serial,edge:xdg_toplevel::ResizeEdge){
        let Some(direction)=xdg_resize_direction(edge) else{return;};
        if self.gpu_resize_probe() || self.persistent_gpu_resize() {
            let surface=top.wl_surface();
            if (!self.persistent_gpu_resize() && self.continuous_frame_count!=19) ||
                !self.seat.owns(&seat) || !self.lifecycle.seat_active() ||
                self.native_presentation_guard.permanently_revoked() ||
                !self.pointer_buttons_held.contains(&0x110) ||
                self.focused.as_ref()!=Some(surface) ||
                self.gpu_forwarded_left.as_ref()!=Some(surface) ||
                !take_xdg_pointer_press(&mut self.last_xdg_press,surface,serial) ||
                self.gpu_resize_pending.is_some() || self.continuous_inflight.is_some() ||
                self.direct_gpu_pending.is_some() || self.window_interaction.active_key().is_some() {return;}
            let Some(key)=self.known_window_surfaces.id_of(surface) else{return;};
            if self.direct_gpu_layout.is_visible(key)!=Some(true) ||
                (self.persistent_gpu_resize() && self.gpu_restore_rects.contains_key(&key)) {return;}
            let Some(rect)=self.direct_gpu_layout.geometry(key) else{return;};
            if self.window_interaction.begin(key,WindowRect{x:rect.x,y:rect.y,width:rect.width,height:rect.height},
                self.pointer_position.x,self.pointer_position.y,InteractionKind::Resize(direction)) {
                println!("MELANIA_NATIVE_GPU_XDG_RESIZE_GRANTED={key}");
                let _=std::io::stdout().flush();
            }
            return;
        }
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.multi_window_mode || !self.seat.owns(&seat) ||
           !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() {
            return;
        }
        let surface=top.wl_surface();
        if self.focused.as_ref()!=Some(surface) ||
           !take_xdg_pointer_press(&mut self.last_xdg_press,surface,serial) {
            return;
        }
        if !self.managed_windows.iter().any(|(role,window)|
            role==surface && window.state()==WindowDisplayState::Normal &&
            !window.is_tiled()) {
            return;
        }
        if self.native_multi_tab_locked(surface){return;}
        let Some(key)=self.known_window_surfaces.id_of(surface) else{return;};
        let Some((x,y,width,height))=self.dynamic_scene.geometry(key) else{return;};
        let rect=WindowRect{x,y,width:width as i32,height:height as i32};
        if self.window_interaction.begin(
            key,rect,self.pointer_position.x,self.pointer_position.y,
            InteractionKind::Resize(direction),
        ) {
            println!("MELANIA_NATIVE_XDG_CLIENT_RESIZE_GRANTED={key} edge={direction:?}");
        }
    }
    fn maximize_request(&mut self,top:ToplevelSurface) {
        if self.persistent_gpu_resize() {
            if let Some(slot)=self.known_window_surfaces.id_of(top.wl_surface()) {
                self.request_gpu_managed_geometry(slot,Some(EdgeDrop::Maximize));
            }
            return;
        }
        self.request_managed_maximize(top,true);
    }
    fn unmaximize_request(&mut self,top:ToplevelSurface) {
        if self.persistent_gpu_resize() {
            if let Some(slot)=self.known_window_surfaces.id_of(top.wl_surface()) {
                self.request_gpu_managed_geometry(slot,None);
            }
            return;
        }
        self.request_managed_maximize(top,false);
    }
    fn fullscreen_request(&mut self,top:ToplevelSurface,_:Option<WlOutput>) {
        self.request_managed_fullscreen(top,true);
    }
    fn unfullscreen_request(&mut self,top:ToplevelSurface) {
        self.request_managed_fullscreen(top,false);
    }
    fn minimize_request(&mut self,top:ToplevelSurface){
        if self.persistent_gpu_resize() {
            if let Some(slot)=self.known_window_surfaces.id_of(top.wl_surface()) {
                self.direct_gpu_selected=Some(slot);
                self.request_gpu_visibility(slot,false);
            }
            return;
        }
        if !self.managed_xdg_mode {return;}
        let surface=top.wl_surface().clone();
        let Some((_,model))=self.managed_windows.iter_mut()
            .find(|(role,_)|role==&surface) else {return;};
        if !model.minimize(){return;}
        self.managed_pending_resize.retain(|(role,_)|role!=&surface);
        self.managed_pending_sizes.retain(|(role,_)|role!=&surface);
        // Minimize only revokes this toplevel's pointer grab. A different
        // application's live drag must not be cancelled by this request.
        self.cancel_surface_grab(&surface);
        // A press serial cannot authorize an XDG move/resize after minimize.
        if self.last_xdg_press.as_ref().is_some_and(|(pressed,_)|pressed==&surface) {
            self.last_xdg_press=None;
        }
        // Hide the toplevel before removing its menus. Otherwise pointer
        // focus could be transferred straight back onto a now-hidden parent.
        // Both the parent and every nested popup leave the retained scene
        // before queuing the *single* compositor-only KMS redraw.
        let mut scene_changed=false;
        if let Some(key)=self.known_window_surfaces.id_of(&surface) {
            scene_changed=self.dynamic_scene.geometry(key).is_some() &&
                self.dynamic_scene.set_visible(key,false)==Ok(true);
        }
        scene_changed|=self.evict_native_popup_tree(&surface,true,true);
        if self.tab_stack_mode {
            if let Some(key)=self.known_window_surfaces.id_of(&surface) {
                // Minimized tabs leave their stack without closing; the
                // remaining active tab is again eligible for scene input.
                let _=self.tab_groups.detach(key);
            }
            self.sync_native_tab_visibility();
        }
        if scene_changed {
            self.note_scene_change();
            if self.continuous_kms_mode &&
               (self.persistent_kms_mode ||
                self.continuous_frame_count<self.continuous_frame_target) {
                if let Err(error)=self.submit_continuous_frame() {
                    eprintln!("managed xdg minimize repaint refused: {error}");
                }
            }
        }
        // A hidden surface must lose keyboard and pointer focus.
        if self.focused.as_ref()==Some(&surface){
            self.focused=None;
            let target=self.pointer_target(self.pointer_position);
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            let keyboard_target=self.native_keyboard_target(target.as_ref().map(|(next,_)|next.clone()));
            let replacement=keyboard_target.as_ref().map(|focus|focus.surface().clone());
            keyboard.set_focus(self,keyboard_target,SERIAL_COUNTER.next_serial());
            self.focused=replacement;
            let pointer=self.seat.get_pointer().expect("pointer");
            pointer.motion(self,target,&MotionEvent {
                location:self.pointer_position,
                serial:SERIAL_COUNTER.next_serial(),time:0,
            });
            pointer.frame(self);
        }
        self.reflow_auto_tiling();
        println!("MELANIA_NATIVE_MANAGED_XDG_MINIMIZED=true");
    }
    /// Smithay 0.7 reports the *real* XDG ack serial. The resize ledger
    /// does not synthesize acknowledgements or treat a geometry request as
    /// pixel evidence. Until the transactional layout arming path is added,
    /// this callback is a no-op for ordinary native Wayland sessions.
    fn ack_configure(&mut self,surface:WlSurface,configure:Configure) {
        if self.gpu_resize_probe() || self.persistent_gpu_resize() {
            if let Configure::Toplevel(ref ack)=configure {
                if let Some((role,serial,_,accepted))=self.gpu_resize_pending.as_mut() {
                    if role==&surface && *serial==ack.serial && !*accepted {
                        *accepted=true;
                        println!("MELANIA_NATIVE_GPU_XDG_RESIZE_CONFIGURE_ACK=true");
                    }
                }
            }
        }
        let Some(epoch)=self.tab_resize_transaction.epoch() else{return;};
        let Configure::Toplevel(configure)=configure else{return;};
        let Some(id)=self.known_window_surfaces.id_of(&surface) else{return;};
        let serial:u32=configure.serial.into();
        if let Err(error)=self.tab_resize_transaction.ack_configure(epoch,id,serial) {
            eprintln!("MELANIA_NATIVE_TAB_RESIZE_XDG_ACK_REFUSED={error:?}");
        }
    }
    fn toplevel_destroyed(&mut self,top:ToplevelSurface){
        self.retire_native_window(top.wl_surface().clone());
    }
    fn grab(&mut self,popup:PopupSurface,seat:wl_seat::WlSeat,serial:Serial){
        // A request alone is never an input grab. Require exactly the
        // libinput button serial forwarded to the live parent Wayland role.
        if !self.managed_xdg_mode || !self.dynamic_window_mode ||
           !self.seat.owns(&seat) || !self.lifecycle.seat_active() ||
           self.native_presentation_guard.permanently_revoked() {
            popup.send_popup_done();
            return;
        }
        let parent=self.native_popup_roles.iter()
            .find(|(role,_)|role.wl_surface()==popup.wl_surface())
            .map(|(_,parent)|parent.clone());
        let Some(parent)=parent else {popup.send_popup_done();return;};
        let serial_matches=self.last_popup_press.as_ref().is_some_and(|(pressed,issued)|
            pressed==&parent && *issued==serial);
        let nested_ok=self.grabbed_popup_roles.last().is_none_or(|previous|
            previous==&parent);
        if !serial_matches || !nested_ok || self.grabbed_popup_roles.len()>=8 {
            popup.send_popup_done();
            return;
        }
        self.last_popup_press=None;
        // The same physical button cannot be reused to start a toplevel
        // move/resize after it authorized an XDG popup grab.
        if self.last_xdg_press.as_ref().is_some_and(|(_,issued)|*issued==serial) {
            self.last_xdg_press=None;
        }
        self.grabbed_popup_roles.push(popup.wl_surface().clone());
        println!("MELANIA_NATIVE_XDG_POPUP_GRAB_GRANTED=true");
        let _=std::io::stdout().flush();
    }
    fn reposition_request(&mut self,popup:PopupSurface,positioner:PositionerState,token:u32){
        if !self.managed_xdg_mode || !self.dynamic_window_mode {
            popup.send_repositioned(token);
            return;
        }
        let Some((_,parent))=self.native_popup_roles.iter()
            .find(|(role,_)|role.wl_surface()==popup.wl_surface()) else {
            popup.send_popup_done();
            return;
        };
        let Some(parent_id)=self.known_window_surfaces.id_of(parent) else {
            popup.send_popup_done();
            return;
        };
        let Some((px,py,_,_))=self.dynamic_scene.geometry(parent_id) else {
            popup.send_popup_done();
            return;
        };
        let target=Rectangle::from_loc_and_size((-px,-py),(1280,800));
        let geometry=positioner.get_unconstrained_geometry(target);
        let Some(placement)=PopupPlacement::new(parent_id,geometry.loc.x,geometry.loc.y,
                                               geometry.size.w,geometry.size.h) else {
            popup.send_popup_done();
            return;
        };
        if placement.absolute(px,py,1280,800).is_none() {
            popup.send_popup_done();
            return;
        }
        popup.with_pending_state(|pending|{
            pending.positioner=positioner;
            pending.geometry=geometry;
        });
        popup.send_repositioned(token);
    }
    fn popup_destroyed(&mut self,popup:PopupSurface) {
        self.evict_native_popup(popup.wl_surface());
    }
}
fn retained_panel_request(attrs:LayerSurfaceCachedState)->LayerRequest {
    let layer=match attrs.layer {
        WlrLayer::Background=>ShellLayer::Background,
        WlrLayer::Bottom=>ShellLayer::Bottom,
        WlrLayer::Top=>ShellLayer::Top,
        WlrLayer::Overlay=>ShellLayer::Overlay,
    };
    LayerRequest{layer,anchors:Anchors{top:attrs.anchor.contains(WlrAnchor::TOP),
        bottom:attrs.anchor.contains(WlrAnchor::BOTTOM),left:attrs.anchor.contains(WlrAnchor::LEFT),
        right:attrs.anchor.contains(WlrAnchor::RIGHT)},
        width:attrs.size.w.max(0) as u32,height:attrs.size.h.max(0) as u32,
        margins:Insets{top:attrs.margin.top,right:attrs.margin.right,
                       bottom:attrs.margin.bottom,left:attrs.margin.left},
        exclusive_zone:i32::from(attrs.exclusive_zone)}
}

impl RetainedPanelProbe {
    fn place(&self,request:LayerRequest)->Result<(GpuRect,Option<GpuRect>),layer_surface_layout::LayoutError> {
        match self.above_panel {
            Some((_,rect))=>self.binding.place_above_panel(request,rect),
            None=>self.binding.place(request),
        }
    }

    fn owns_inflight_buffer(&self,buffer:&wl_buffer::WlBuffer)->bool {
        matches!(&self.inflight,Some(RetainedPanelFlight::Pixels(source,_,_)) if source==buffer)
    }

    fn discard_deferred(&mut self,replacement:Option<&wl_buffer::WlBuffer>) {
        if let Some(old)=self.deferred.take() {
            let in_pending=self.pending.as_ref().is_some_and(|(_,job)|
                matches!(job,RetainedPanelFlight::Pixels(source,_,_) if source==&old.source));
            if replacement!=Some(&old.source) && !in_pending && !self.owns_inflight_buffer(&old.source) {
                old.source.release();
            }
        }
    }

    fn queue_removal(&mut self) {
        self.discard_deferred(None);
        if let Some((_,RetainedPanelFlight::Pixels(buffer,_,_)))=self.pending.take() {
            if !self.owns_inflight_buffer(&buffer) {buffer.release();}
        }
        if self.mapped || matches!(self.inflight,Some(RetainedPanelFlight::Pixels(..))) {
            if !matches!(self.inflight,Some(RetainedPanelFlight::Remove)) {
                let output=self.binding.connector();
                self.pending=Some((self.role.remove_from(output),RetainedPanelFlight::Remove));
            }
        }
    }
}

impl BridgeState {
    fn retained_shell_index(&self,surface:&WlSurface)->Option<usize> {
        self.retained_panel_probe.iter().position(|entry|
            entry.as_ref().is_some_and(|role|role.surface.wl_surface()==surface))
    }

    fn confirmed_start_panel(&self)->Option<(u32,GpuRect)> {
        if self.lock_input.input_blocked() {return None;}
        self.current_start_panel_geometry()
    }

    // Geometry validation for the lock cohort is not input authorization.
    fn current_start_panel_geometry(&self)->Option<(u32,GpuRect)> {
        if !self.native_start_fixture || !self.native_desktop_bootstrap_painted ||
            self.native_presentation_guard.ticket(self.lifecycle.seat_active()).is_none() {
            return None;
        }
        let panel=self.retained_panel_probe[RetainedShellSurface::Panel.index()].as_ref()?;
        let role=panel.surface.wl_surface();
        let live=&self.verified_shm_outputs.as_ref()?.layout;
        let connector=panel.binding.connector();
        if panel.role!=RetainedShellSurface::Panel || !panel.mapped || panel.destroyed ||
            !role.is_alive() || self.known_window_surfaces.get(panel.slot)!=Some(role) ||
            !panel.binding.still_current(&self.presented_output_membership,live) ||
            self.presented_output_membership.assignment(role)?.entered.as_slice()!=[connector] {
            return None;
        }
        let area=panel.pointer_area?;
        (area.rect==area.clipped).then_some((connector,area.rect))
    }

    fn confirmed_start_search_surface(&self)->Option<WlSurface> {
        if !self.native_start_search_fixture {return None;}
        let panel=self.confirmed_start_panel()?;
        let menu=self.retained_panel_probe[RetainedShellSurface::Start.index()].as_ref()?;
        let role=menu.surface.wl_surface();
        let live=&self.verified_shm_outputs.as_ref()?.layout;
        if !menu.mapped || menu.destroyed || !role.is_alive() || menu.above_panel!=Some(panel) ||
            self.known_window_surfaces.get(menu.slot)!=Some(role) ||
            !menu.binding.still_current(&self.presented_output_membership,live) ||
            menu.pending.as_ref().is_some_and(|(_,job)|matches!(job,RetainedPanelFlight::Remove)) ||
            matches!(&menu.inflight,Some(RetainedPanelFlight::Remove)) ||
            self.presented_output_membership.assignment(role)?.entered.as_slice()!=[panel.0] {
            return None;
        }
        Some(role.clone())
    }

    fn set_retained_start_search_focus(&mut self,visible:bool) {
        if !self.native_start_search_fixture{return;}
        let owned=self.retained_panel_probe[RetainedShellSurface::Start.index()].as_ref()
            .map(|menu|menu.surface.wl_surface().clone());
        let next=if visible {self.confirmed_start_search_surface()} else {None};
        if next==self.focused || (next.is_none() && self.focused!=owned) {return;}
        let keyboard=self.seat.get_keyboard().expect("keyboard");
        let target=self.native_keyboard_target(next.clone());
        if next.is_some() && target.is_none() {return;}
        keyboard.set_focus(self,target,SERIAL_COUNTER.next_serial());
        self.focused=next;
        println!("MELANIA_NATIVE_RETAINED_START_SEARCH_FOCUS={}",self.focused.is_some());
    }

    fn commit_retained_panel(&mut self,index:usize,surface:&WlSurface)->Result<(),Box<dyn Error>> {
        use melania_native::native_surface_output_wire::CommittedLayerBuffer;
        let (attrs,buffer,scale,transform,viewport)=with_states(surface,|states|{
            let attrs=*states.cached_state.get::<LayerSurfaceCachedState>().current();
            let viewport=*states.cached_state.get::<ViewportCachedState>().current();
            let mut cached=states.cached_state.get::<SurfaceAttributes>();
            let cached=cached.current();
            (attrs,cached.buffer.take(),cached.buffer_scale,cached.buffer_transform,viewport)
        });
        let start_panel=(index==RetainedShellSurface::Start.index()).then(||self.confirmed_start_panel()).flatten();
        let panel=self.retained_panel_probe[index].as_mut().expect("matched shell role");
        let live=&self.verified_shm_outputs.as_ref().ok_or("lost retained panel layout")?.layout;
        if !panel.binding.still_current(&self.presented_output_membership,live) {
            if let Some(BufferAssignment::NewBuffer(buffer))=buffer {buffer.release();}
            return Err("retained panel lost its output projection".into());
        }
        let request=retained_panel_request(attrs);
        if request.layer!=panel.role.band() {
            if let Some(BufferAssignment::NewBuffer(buffer))=buffer {buffer.release();}
            return Err("retained shell changed its admitted band".into());
        }
        if panel.above_panel.is_some() && start_panel!=panel.above_panel {
            if let Some(BufferAssignment::NewBuffer(source))=buffer {source.release();}
            panel.queue_removal();
            if index==RetainedShellSurface::Start.index() {self.set_retained_start_search_focus(false);}
            return self.submit_continuous_frame();
        }
        let (rect,visible)=match panel.place(request) {
            Ok(placement)=>placement,
            Err(_)=>{
                if let Some(BufferAssignment::NewBuffer(source))=buffer {source.release();}
                return Err("invalid panel anchors".into());
            }
        };
        let extent=(rect.width,rect.height);
        let source_ref=match &buffer {
            Some(BufferAssignment::NewBuffer(source))=>Some(source),
            _=>None,
        };
        if visible.is_none() {
            if let Some(source)=source_ref {
                if !panel.owns_inflight_buffer(source){source.release();}
            }
            panel.queue_removal();
            if index==RetainedShellSurface::Start.index() {self.set_retained_start_search_focus(false);}
            return self.submit_continuous_frame();
        }
        if panel.configure.is_none_or(|(_,old)|old!=extent) {
            let initial=panel.configure.is_none();
            if initial && source_ref.is_some() {
                source_ref.expect("checked initial source").release();
                return Err("retained panel attached a buffer before configure".into());
            }
            // GTK can change set_size and submit the new pixels in the
            // very same commit. Holding that commit until the new ACK
            // avoids waiting on a second frame GTK cannot yet produce.
            panel.discard_deferred(source_ref);
            if panel.pending.as_ref().is_some_and(|(_,flight)|matches!(flight,RetainedPanelFlight::Pixels(..))) {
                if let Some((_,RetainedPanelFlight::Pixels(source,_,_)))=panel.pending.take() {
                    if Some(&source)!=source_ref && !panel.owns_inflight_buffer(&source){source.release();}
                }
            }
            panel.surface.with_pending_state(|state|state.size=Some(extent.into()));
            let serial=panel.surface.send_configure();
            panel.configure=Some((serial,extent));
            panel.acknowledged=None;
            let number:u32=serial.into();
            println!("MELANIA_NATIVE_RETAINED_PANEL_CONFIGURE serial={number} width={} height={} initial={initial}",
                extent.0,extent.1);
        }
        match buffer {
            None=>return Ok(()),
            Some(BufferAssignment::Removed)=>panel.queue_removal(),
            Some(BufferAssignment::NewBuffer(source))=>{
                let (serial,extent)=panel.configure.expect("retained panel has an offered size");
                if !panel.surface.ensure_configured() ||
                    (self.lock_input.input_blocked() && !self.qemu_lock_shortcut) ||
                    self.native_presentation_guard.ticket(self.lifecycle.seat_active()).is_none() {
                    if !panel.owns_inflight_buffer(&source){source.release();}
                    return Err("retained panel has no live presentation scope".into());
                }
                let imported=with_buffer_contents(&source,|ptr,len,meta|
                    melania_native::owned_shm::copy_bounded_client_shm(ptr,len,meta));
                let Ok(Ok(pixels))=imported else {
                    if !panel.owns_inflight_buffer(&source){source.release();}
                    return Err("retained panel has no valid bounded SHM source".into());
                };
                let geometry=CommittedLayerBuffer{acknowledged:extent,buffer_scale:scale,transform,
                    cropped:viewport.src.is_some(),viewport_destination:viewport.dst.map(|dst|(dst.w,dst.h))};
                let callbacks=with_states(surface,|states|std::mem::take(
                    &mut states.cached_state.get::<SurfaceAttributes>().current().frame_callbacks));
                panel.discard_deferred(Some(&source));
                panel.deferred=Some(DeferredPanelBuffer{serial,request,geometry,pixels,source,callbacks});
                if panel.acknowledged==Some(extent) {
                    return self.admit_acknowledged_panel_buffer(index);
                }
                let number:u32=serial.into();
                println!("MELANIA_NATIVE_RETAINED_PANEL_BUFFER_HELD serial={number}");
                return Ok(());
            }
        }
        self.submit_continuous_frame()
    }

    fn admit_acknowledged_panel_buffer(&mut self,index:usize)->Result<(),Box<dyn Error>> {
        let start_panel=(index==RetainedShellSurface::Start.index()).then(||self.confirmed_start_panel()).flatten();
        let panel=self.retained_panel_probe[index].as_mut().ok_or("lost retained shell role")?;
        let Some(parked)=panel.deferred.as_ref() else {return Ok(());};
        let extent=parked.geometry.acknowledged;
        if panel.configure!=Some((parked.serial,extent)) || panel.acknowledged!=Some(extent) {
            return Ok(());
        }
        if panel.destroyed || self.native_presentation_guard.ticket(self.lifecycle.seat_active()).is_none() ||
            self.known_window_surfaces.get(panel.slot)!=Some(panel.surface.wl_surface()) {
            panel.discard_deferred(None);
            return Err("retained panel changed before configure ACK".into());
        }
        // Preserve the last confirmed desktop while the protected renderer
        // owns the outputs. A newer client repaint stays unacknowledged
        // and cannot enter the renderer until authorized input restoration.
        if self.lock_input.input_blocked() {return Ok(());}
        if panel.above_panel.is_some() && start_panel!=panel.above_panel {
            panel.queue_removal();
            return self.submit_continuous_frame();
        }
        let live=&self.verified_shm_outputs.as_ref().ok_or("lost retained panel layout")?.layout;
        let DeferredPanelBuffer{request,geometry,pixels,source,callbacks,..}=
            panel.deferred.take().expect("same configured serial");
        let source_size=(pixels.width,pixels.height);
        let prepared=if let Some((_,panel_rect))=panel.above_panel {
            panel.binding.prepare_shm_with_panel(&self.presented_output_membership,live,request,geometry,pixels,Some(panel_rect))
        } else {
            panel.binding.prepare_shm(&self.presented_output_membership,live,request,geometry,pixels)
        };
        match prepared {
            Ok(Some(update))=>{
                if let Some((_,RetainedPanelFlight::Pixels(old,_,_)))=panel.pending.take() {
                    if old!=source && !panel.owns_inflight_buffer(&old) {old.release();}
                }
                let pointer_area=match panel.place(request) {
                    Ok((rect,Some(clipped)))=>ConfirmedShellPointerArea{rect,clipped},
                    _=>{
                        if !panel.owns_inflight_buffer(&source){source.release();}
                        return Err("retained shell prepared pixels without visible geometry".into());
                    }
                };
                panel.pending=Some((update,RetainedPanelFlight::Pixels(source,callbacks,pointer_area)));
            }
            Ok(None)=>{
                if !panel.owns_inflight_buffer(&source){source.release();}
                panel.queue_removal();
            }
            Err(error)=>{
                if !panel.owns_inflight_buffer(&source){source.release();}
                eprintln!("MELANIA_NATIVE_RETAINED_PANEL_GEOMETRY_REJECTED acknowledged={extent:?} source={source_size:?} scale={} viewport={:?} cropped={} transform={:?}",
                    geometry.buffer_scale,geometry.viewport_destination,geometry.cropped,geometry.transform);
                return Err(error.into());
            }
        }
        self.submit_continuous_frame()
    }

    fn confirm_retained_panel(&mut self,frame:melania_native::continuous_redraw::PlannedSceneFrame)
        ->Result<(),Box<dyn Error>> {
        let Some((index,slot,expected))=self.retained_ticket.take() else {return Ok(());};
        if expected!=frame {return Err("retained shell receipt ticket mismatch".into());}
        let panel=self.retained_panel_probe[index].as_mut().filter(|layer|layer.slot==slot)
            .ok_or("retained shell receipt slot mismatch")?;
        let flight=panel.inflight.take().ok_or("retained shell receipt has no source")?;
        let live=&self.verified_shm_outputs.as_ref().ok_or("lost retained panel ACK layout")?.layout;
        if !panel.binding.still_current(&self.presented_output_membership,live) {
            return Err("retained panel ACK no longer targets its bound output".into());
        }
        let role=panel.surface.wl_surface();
        if let Some(drain)=self.installed_withdrawal_shell_drain.as_mut() {
            if drain.index!=index || drain.slot!=slot || drain.planned!=frame ||
                drain.surface!=*role || drain.rendered.is_some() ||
                self.gpu_watch.connector_reprobe_pending().is_none() ||
                !self.installed_scale_frame_fence || panel.binding.connector()!=drain.connector ||
                !panel.mapped || panel.destroyed || panel.reflow_pending.is_some() {
                return Err("unrelated shell receipt during connector quarantine".into());
            }
            let RetainedPanelFlight::Pixels(buffer,callbacks,area)=flight else {
                return Err("connector quarantine cannot retire shell removal".into());
            };
            if !buffer.is_alive() || !role.is_alive() || area.rect!=drain.area.rect ||
                area.clipped!=drain.area.clipped {
                return Err("connector quarantine shell redraw changed geometry or identity".into());
            }
            // The original worker ACK has already been checked. Retain the
            // callback/buffer without completing either on the old topology.
            drain.rendered=Some((buffer,callbacks));
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SHELL_DRAIN_RETAINED sequence={} slot={}",frame.ticket.sequence,slot);
            return Ok(());
        }
        let visible=matches!(&flight,RetainedPanelFlight::Pixels(..));
        panel.mapped=visible;
        panel.pointer_area=match &flight {
            RetainedPanelFlight::Pixels(_,_,area)=>Some(*area),
            RetainedPanelFlight::Remove=>None,
        };
        if !panel.destroyed && role.is_alive() && self.known_window_surfaces.get(panel.slot)==Some(role) {
            let connector=panel.binding.connector();
            let scale=live.outputs().iter().find(|head|head.id==connector)
                .ok_or("retained panel ACK output disappeared")?.scale;
            let assignment=if visible {SurfaceOutputAssignment{entered:vec![connector],preferred:Some((connector,scale))}}
                else {SurfaceOutputAssignment::default()};
            self.presented_output_membership.publish_confirmed(role,assignment)?;
        }
        if let RetainedPanelFlight::Pixels(buffer,callbacks,_)=flight {
            let reflow=panel.reflow_pending;
            if let Some((_,serial,extent))=reflow {
                if panel.configure!=Some((serial,extent)) || panel.acknowledged!=Some(extent) ||
                    panel.pointer_area.is_none_or(|area|(area.rect.width,area.rect.height)!=extent) {
                    return Err("layer reflow receipt does not match acknowledged configure".into());
                }
            }
            // Ordinary callbacks are those of this exact buffer, not later commits.
            if !panel.destroyed && role.is_alive() {
                for callback in callbacks {
                    if callback.is_alive(){callback.done((self.continuous_frame_count as u32).saturating_mul(16));}
                }
            }
            let same_pending=panel.pending.as_ref().is_some_and(|(_,job)|
                matches!(job,RetainedPanelFlight::Pixels(next,_,_) if *next==buffer));
            let same_deferred=panel.deferred.as_ref().is_some_and(|candidate|candidate.source==buffer);
            if buffer.is_alive() && !same_pending && !same_deferred {buffer.release();}
            println!("MELANIA_NATIVE_RETAINED_{}_KMS_ACK={} connector={} slot={}",
                panel.role.label(),frame.ticket.sequence,panel.binding.connector(),panel.slot);
            if let Some((generation,serial,extent))=reflow {
                panel.reflow_pending=None;
                println!("MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation={generation} slot={} serial={} width={} height={} sequence={}",
                    panel.slot,u32::from(serial),extent.0,extent.1,frame.ticket.sequence);
            }
            if panel.role==RetainedShellSurface::Panel && self.native_shell_child_pid.is_some() &&
                !self.native_shell_bootstrap_painted {
                if frame.ticket.sequence!=1 || panel.slot!=1 ||
                    self.known_window_surfaces.live_count()!=1 || !self.direct_gpu_slots.is_empty() {
                    return Err("native shell bootstrap has no exclusive first panel receipt".into());
                }
                let (_,(_,height))=panel.configure.ok_or("native shell first frame lost its configure")?;
                if !(40..=80).contains(&height) || !visible {
                    return Err("native shell initial panel geometry is invalid".into());
                }
                self.native_shell_bootstrap_painted=true;
                println!("MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true height={height}");
            }
            if panel.role==RetainedShellSurface::Desktop && !self.native_desktop_bootstrap_painted {
                let (_, (width,height))=panel.configure.ok_or("native desktop first frame lost its configure")?;
                if !self.native_shell_bootstrap_painted || self.native_desktop_child_pid.is_none() ||
                    panel.slot!=2 || self.known_window_surfaces.live_count()!=2 ||
                    !self.direct_gpu_slots.is_empty() || !visible {
                    return Err("native desktop first receipt has the wrong shell cohort".into());
                }
                self.native_desktop_bootstrap_painted=true;
                println!("MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true width={width} height={height}");
                if self.native_desktop_pointer_fixture || self.native_start_fixture {
                    // This is the viewport used by the registered tablet's
                    // position_transformed call, not the tallest screenshot.
                    let (w,h)=self.direct_gpu_layout.viewport().size();
                    println!("MELANIA_NATIVE_DESKTOP_POINTER_VIEWPORT={w}x{h}");
                }
            }
        } else {
            println!("MELANIA_NATIVE_RETAINED_{}_REMOVED_KMS_ACK={} connector={} slot={}",
                panel.role.label(),frame.ticket.sequence,panel.binding.connector(),panel.slot);
            if panel.destroyed {
                if !self.known_window_surfaces.finish_retirement(panel.slot) {
                    return Err("retained panel removal lost its retiring slot".into());
                }
                self.retained_panel_probe[index]=None;
            }
        }
        if index==RetainedShellSurface::Start.index() || index==RetainedShellSurface::Panel.index() {
            self.set_retained_start_search_focus(true);
        }
        Ok(())
    }
}

impl WlrLayerShellHandler for BridgeState {
    fn shell_state(&mut self)->&mut WlrLayerShellState {&mut self.layer_shell}
    fn new_layer_surface(&mut self,surface:WlrLayerSurface,
                         requested_output:Option<WlOutput>,layer:WlrLayer,namespace:String) {
        if self.retained_panel_probe_enabled {
            // Installed portal bootstrap admits ordinary peers before Panel
            // exists. Never apply the old disposable fallback layer policy
            // to those peers, even if a future renderer emitted a frame.
            if self.installed_renderer_transport && self.native_shell_child_pid.is_none() {
                surface.send_close();
                return;
            }
            let peer=surface.wl_surface().client().and_then(|client|
                client.get_data::<BridgeClientState>().and_then(|data|data.kernel_peer_pid));
            let (role,open)=if let Some(pid)=self.native_shell_child_pid {
                let Some(role) = RetainedShellSurface::from_namespace(&namespace) else {
                    surface.send_close();
                    return;
                };
                let open = match role {
                    RetainedShellSurface::Panel => peer==Some(pid) &&
                        self.continuous_frame_count==0 && self.known_window_surfaces.live_count()==0,
                    RetainedShellSurface::Desktop => self.native_shell_bootstrap_painted &&
                        self.native_desktop_child_pid.is_some_and(|desktop|peer==Some(desktop)) &&
                        self.known_window_surfaces.live_count()==1 && self.direct_gpu_slots.is_empty(),
                    RetainedShellSurface::Start => peer==Some(pid) &&
                        self.confirmed_start_panel().is_some() &&
                        self.known_window_surfaces.live_count()==2 && self.direct_gpu_slots.is_empty(),
                };
                (role,open)
            } else {(RetainedShellSurface::Panel,self.continuous_frame_count>=12)};
            let index=role.index();
            if self.retained_panel_probe[index].is_some() || !open || layer!=role.wire_layer() {
                surface.send_close();
                return;
            }
            let Some(live)=self.verified_shm_outputs.as_ref() else {surface.send_close();return;};
            let primary=live.layout.outputs().iter().find(|head|
                self.presented_output_membership.registered_output(head.id).as_ref()==Some(&self.output))
                .map(|head|head.id);
            let Ok(binding)=self.presented_output_membership.bind_layer_output(
                surface.wl_surface(),requested_output.as_ref(),primary,&live.layout) else {
                surface.send_close();return;
            };
            if self.native_shell_child_pid.is_some() && Some(binding.connector())!=primary {
                surface.send_close();
                return;
            }
            let above_panel=if role==RetainedShellSurface::Start {
                let Some(confirmed)=self.confirmed_start_panel().filter(|(id,_)|*id==binding.connector()) else {
                    surface.send_close();
                    return;
                };
                Some(confirmed)
            } else {None};
            let Ok(slot)=self.known_window_surfaces.register(surface.wl_surface().clone()) else {
                surface.send_close();return;
            };
            if self.installed_renderer_transport && !binding.automatic_output() {
                println!("MELANIA_NATIVE_INSTALLED_SHELL_OUTPUT_PINNED slot={slot} connector={}",binding.connector());
            }
            self.retained_panel_probe[index]=Some(RetainedPanelProbe{role,surface,binding,slot,
                configure:None,acknowledged:None,deferred:None,pending:None,inflight:None,mapped:false,
                destroyed:false,pointer_area:None,reflow_pending:None,above_panel});
            return;
        }
        if self.layer_pixels_mode || self.gtk_layer_mode {
            // The currently enabled copied-scene fixture has one output.
            // A foreign, dead or different output must not silently land
            // there. Keep the standard null-output default for GTK.
            if requested_output.as_ref().is_some_and(|resource|
                !melania_native::native_surface_output_wire::live_layer_output_resource(
                    surface.wl_surface(),resource) || !self.output.owns(resource))
            {
                surface.send_close();
                return;
            }
            // Keep Stage82/83A's original 2-surface QEMU behavior unless
            // explicitly exercising the real five-namespace GTK shell.
            let configured=if self.gtk_layer_mode {
                let requested=match layer {
                    WlrLayer::Background=>ShellLayer::Background,
                    WlrLayer::Bottom=>ShellLayer::Bottom,
                    WlrLayer::Top=>ShellLayer::Top,
                    WlrLayer::Overlay=>ShellLayer::Overlay,
                };
                let Some(spec)=gtk_layer_geometry::permit(
                    &namespace,requested,
                    self.layer_surfaces.iter().map(|(name,_)|name.as_str())
                ) else {
                    eprintln!("MELANIA_NATIVE_GTK_LAYER_ROLE_REJECTED={namespace}");
                    surface.send_close();
                    return;
                };
                (spec.configured_width as i32,spec.configured_height as i32)
            } else {
                if self.layer_surfaces.len()>=2 {
                    surface.send_close();
                    return;
                }
                (1280,52)
            };
            // Configure based on the real GTK namespace, not one uniform
            // 1280x52 buffer. Each accepted role retains its own identity.
            surface.with_pending_state(|pending|{
                pending.size=Some(configured.into());
            });
            self.layer_surfaces.push((namespace.clone(),surface.clone()));
            if self.gtk_layer_mode {
                println!("MELANIA_NATIVE_GTK_LAYER_CONFIGURED={namespace} size={}x{}",
                         configured.0,configured.1);
            }
        }
        self.layer_surface_count=self.layer_surface_count.saturating_add(1);
        surface.send_configure();
        println!("MELANIA_NATIVE_LAYER_SURFACE_CONFIGURE_SENT=true");
    }
    fn ack_configure(&mut self,surface:WlSurface,configure:smithay::wayland::shell::wlr_layer::LayerSurfaceConfigure) {
        if let Some(index)=self.retained_shell_index(&surface) {
            let panel=self.retained_panel_probe[index].as_mut().expect("matched shell role");
            if let Some((serial,extent))=panel.configure {
                if configure.serial==serial && configure.state.size.is_some_and(|s|(s.w,s.h)==extent) {
                    panel.acknowledged=Some(extent);
                    let number:u32=serial.into();
                    println!("MELANIA_NATIVE_RETAINED_PANEL_CONFIGURE_ACK serial={number} width={} height={}",
                        extent.0,extent.1);
                    if panel.deferred.is_some() {
                        if let Err(error)=self.admit_acknowledged_panel_buffer(index){
                            self.continuous_submission_failure.record(error.to_string());
                        }
                    }
                }
            }
        }
    }
    fn layer_destroyed(&mut self,role:WlrLayerSurface){
        if let Some(index)=self.retained_shell_index(role.wl_surface()) {
            if index==RetainedShellSurface::Start.index() || index==RetainedShellSurface::Panel.index() {
                self.set_retained_start_search_focus(false);
            }
            let panel=self.retained_panel_probe[index].as_mut().expect("matched shell role");
            panel.destroyed=true;
            panel.queue_removal();
            if panel.inflight.is_some() || panel.mapped {
                if self.known_window_surfaces.begin_retirement(role.wl_surface())!=Some(panel.slot) {
                    self.continuous_submission_failure.record("retained panel lost its reserved slot".into());
                    return;
                }
                let _=self.submit_continuous_frame();
            } else {
                self.known_window_surfaces.remove(role.wl_surface());
                self.retained_panel_probe[index]=None;
            }
            return;
        }
        if !self.layer_pixels_mode && !self.gtk_layer_mode {return;}
        let surface=role.wl_surface().clone();
        if self.layer_surfaces.iter().any(|(name,existing)|
            name=="melania-start" && existing.wl_surface()==&surface) {
            self.refresh_qemu_gtk_start_focus(&surface,false);
        }
        self.layer_surfaces.retain(|(_,existing)|existing.wl_surface()!=&surface);
        if let Some(key)=self.known_window_surfaces.remove(&surface) {
            if self.dynamic_scene.remove(key) {
                self.refresh_managed_work_areas();
                self.note_scene_change();
                // The layer's old pixels must be invalidated and replaced
                // by a subsequently ACKed native KMS frame.
                if (self.persistent_kms_mode || self.continuous_frame_count<self.continuous_frame_target) {
                    let _=self.submit_continuous_frame();
                }
            }
        }
    }
}
// Advertise the actual wl_data_device_manager protocol to GTK4 clients.
// This routes plain text for the opt-in XWayland bridge, not X11
// PRIMARY, drag and drop, files, or a production session clipboard.
impl SelectionHandler for BridgeState {
    type SelectionUserData=X11ClipboardOffer;
    fn new_selection(&mut self,ty:SelectionTarget,source:Option<SelectionSource>,_:Seat<Self>) {
        if ty!=SelectionTarget::Clipboard || self.native_xwayland_shell.is_none() {return;}
        self.native_x11_clipboard_offer=None;
        self.native_wayland_clipboard=self.native_clipboard_epoch().and_then(|epoch|{
            let mimes=x11_clipboard_mimes(source?.mime_types());
            (!mimes.is_empty()).then_some((epoch,mimes))
        });
        self.sync_native_wayland_clipboard();
    }
    fn send_selection(&mut self,ty:SelectionTarget,mime:String,fd:OwnedFd,
        _:Seat<Self>,offer:&X11ClipboardOffer) {
        if ty!=SelectionTarget::Clipboard || self.native_clipboard_epoch()!=Some(offer.epoch) ||
            !self.native_x11_clipboard_offer.as_ref().is_some_and(|(active,mimes)|
                active==offer && mimes.contains(&mime)) {return;}
        // Smithay checks the requesting device against the real Wayland
        // focus. Do not fetch clipboard contents for the proxy X server itself.
        if !self.seat.get_keyboard().and_then(|key|key.current_focus())
            .and_then(|focus|focus.surface().client()).is_some_and(|client|
                client.get_data::<smithay::xwayland::XWaylandClientData>().is_none()) {return;}
        if let (Some(wm),Some(handle))=(self.native_xwm.as_mut(),self.native_x11_clipboard_loop.clone()) {
            if let Err(error)=wm.send_selection(ty,mime,fd,handle) {
                eprintln!("native XWayland clipboard transfer failed: {error}");
            }
        }
    }
}
impl ClientDndGrabHandler for BridgeState {}
impl ServerDndGrabHandler for BridgeState {}
impl DataDeviceHandler for BridgeState {
    fn data_device_state(&self)->&DataDeviceState {&self.data_device}
}
impl PrimarySelectionHandler for BridgeState {
    fn primary_selection_state(&self)->&PrimarySelectionState {&self.primary_selection}
}
// Both IME and text input managers are wired to the real Wayland seat.
 // Globals remain disabled unless the isolated QEMU-only switch is explicit.
 // A PID-filtered IME cannot be claimed by an arbitrary connected client.
impl InputMethodHandler for BridgeState {
    fn new_popup(&mut self,_surface:InputMethodPopupSurface) {
        // Popup rendering is NOT yet implemented. Never claim a native
        // input-method candidate panel has been KMS-presented.
        eprintln!("MELANIA_NATIVE_IME_POPUP_NOT_RENDERED=true");
    }
    fn dismiss_popup(&mut self,_surface:InputMethodPopupSurface) {}
    fn popup_repositioned(&mut self,_surface:InputMethodPopupSurface) {}
    fn parent_geometry(&self,_parent:&WlSurface)->Rectangle<i32,Logical> {
        // The current guest supports one 360x224 editor window; do not
        // advertise arbitrary physical monitor positions before real KMS
        // popup composition/output geometry are supported.
        Rectangle::from_size((360,224).into())
    }
}
delegate_text_input_manager!(BridgeState);
delegate_input_method_manager!(BridgeState);
delegate_data_device!(BridgeState);
delegate_primary_selection!(BridgeState);
delegate_compositor!(BridgeState);
delegate_seat!(BridgeState);
delegate_xdg_shell!(BridgeState);
delegate_layer_shell!(BridgeState);
delegate_shm!(BridgeState);
delegate_dmabuf!(BridgeState);
delegate_drm_syncobj!(BridgeState);
delegate_output!(BridgeState);
smithay::delegate_fractional_scale!(BridgeState);
smithay::delegate_viewporter!(BridgeState);

fn register(state:&mut BridgeState,device:libinput::Device) {
    let caps=melania_native::input_registry::InputCapabilities{
        keyboard:device.has_capability(DeviceCapability::Keyboard),
        pointer:device.has_capability(DeviceCapability::Pointer),
        touch:device.has_capability(DeviceCapability::Touch),
    };
    if caps.any() {
        let id=InputDevice::id(&device);
        // Platform power keys and the emulated PS/2 keyboard also report
        // Keyboard. The protected prompt and the separate installed search
        // proof both need the explicitly registered QEMU USB keyboard.
        let fixture_keyboard=(state.live_lock_hold.is_some() || state.native_start_search_fixture) &&
            caps.keyboard &&
            device.id_vendor()==0x0627 && device.id_product()==0x0001 && {
                // SAFETY: this Device came from the live udev-backed context
                // of this event loop; its udev object is only read here.
                let udev=unsafe {device.udev_device()};
                udev.as_ref().is_some_and(|dev|
                    dev.property_value("ID_BUS")==Some(std::ffi::OsStr::new("usb")) &&
                    dev.property_value("ID_INPUT_KEYBOARD")==Some(std::ffi::OsStr::new("1")))
            };
        let registered=state.lifecycle.input_registry_mut()
            .device_added_with_qemu_prompt_keyboard(id.clone(),caps,fixture_keyboard).is_ok();
        if state.native_start_search_fixture && fixture_keyboard && registered {
            println!("MELANIA_NATIVE_RETAINED_START_SEARCH_USB_REGISTERED=true");
        }
        if state.live_lock_hold.is_some() && (caps.keyboard || caps.pointer) {
            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_DEVICE keyboard={} pointer={} fixture_usb={fixture_keyboard} registered={registered}",
                caps.keyboard,caps.pointer);
        }
        if registered && caps.pointer && state.absolute_output_names.is_some() {
            // The device was issued by the live udev-backed libinput
            // context registered with this event loop; no foreign context
            // or caller-supplied path is dereferenced.
            let udev=unsafe {device.udev_device()};
            let config=udev.as_ref().and_then(|device|device.property_value(ABSOLUTE_OUTPUT_PROPERTY));
            if !state.absolute_output_devices.register(id.clone(),config) {
                state.lifecycle.input_registry_mut().device_removed(&id);
            }
            if let Some(Some(name))=state.absolute_output_devices.configured_output(&id) {
                println!("MELANIA_NATIVE_BOUND_ABSOLUTE_DEVICE={name}");
            }
        }
    }
}

/// Relays only actual libinput events belonging to currently registered
/// devices on the ACTIVE libseat generation. No host-wide synthetic key feed.
// libinput wheel deltas are expressed as fractional v120 units. Constrain
// untrusted device values before converting them to Wayland wl_pointer events.
fn bounded_v120(value:Option<f64>)->Option<i32> {
    value.filter(|v|v.is_finite() && v.abs()<=14400.0)
        .map(|v|v.round() as i32)
}

fn start_installed_lock_from_key(state:&mut BridgeState,
    gesture:melania_native::native_lock_gesture::InstalledLockIntent,device:&str,
)->Result<(),Box<dyn Error>>{
    state.installed_lock_focus=state.focused.clone();
    if state.installed_display_lock_experiment && state.installed_display_transaction_busy &&
        melania_native::native_gbm_scanout::installed_display_active_lock_vm_opt_in() {
        if state.installed_display_lock_pending.is_some() || state.lock_input.input_blocked() ||
            !gesture.is_current(state.lifecycle.input_registry()) || state.installed_lock.is_none() ||
            state.gpu_watch.connector_reprobe_pending().is_some() ||
            state.verified_shm_outputs.as_ref().is_none_or(|current|current.layout.projections().len()!=2) {
            return Err("display rollback protection lost the original two-head input scope".into());
        }
        // Physical input, grabs and selection are revoked immediately.
        // Leave the internal renderer's ordinary scene channel open only
        // while it drains and restores the tentative display geometry.
        revoke_wayland_client_input(state);
        state.installed_display_lock_pending=Some(PendingDisplayProtection{
            gesture,device:device.to_owned(),deadline:Instant::now()+Duration::from_secs(12)});
        println!("MELANIA_NATIVE_INSTALLED_LOCK_INPUT_FENCED_FOR_DISPLAY_ROLLBACK=true");
        return Ok(());
    }
    if state.installed_display_lock_experiment && state.installed_display_transaction_busy {
        if !begin_lock_input_isolation(state) {return Err("installed lock did not isolate the session".into());}
        return Err("combined VM lock requested during unsettled display transaction".into());
    }
    finish_installed_lock_from_key(state,gesture,device)
}

fn finish_installed_lock_from_key(state:&mut BridgeState,
    gesture:melania_native::native_lock_gesture::InstalledLockIntent,device:&str,
)->Result<(),Box<dyn Error>>{
    let primary=state.installed_lock_primary.ok_or("installed lock lacks a verified primary")?;
    let layout=state.installed_lock_layout.clone().ok_or("installed lock lacks an admitted keymap")?;
    if !begin_lock_input_isolation(state) {return Err("installed lock did not isolate the session".into());}
    state.installed_lock.as_mut().ok_or("installed lock controller is absent")?.begin(
        gesture,&state.lock_input,&state.native_presentation_guard,
        state.lifecycle.input_registry(),device,&layout,primary,Instant::now())?;
    Ok(())
}

fn installed_lock_clock_us()->Result<u64,Box<dyn Error>>{
    let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
    // Same CLOCK_MONOTONIC timebase as physical libinput keyboard events.
    if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
        return Err("cannot read installed lock clock".into());
    }
    u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
        .and_then(|secs|secs.checked_add(u64::try_from(stamp.tv_nsec).ok()?/1_000))
        .ok_or_else(||"invalid installed lock clock".into())
}

fn handle_input(state:&mut BridgeState,event:InputEvent<LibinputInputBackend>) {
    // Continue dispatching seat/udev events during shutdown, not user input.
    // No new WM action or pixel request may race the final KMS receipt.
    if state.persistent_stop_pending() || state.installed_withdrawal_parked || state.gpu_watch.connector_reprobe_pending().is_some() {return;}
    if state.prepared_vt.blocks_input() {return;}
    if state.installed_display_lock_pending.is_some() &&
        !matches!(&event,InputEvent::DeviceAdded{..}|InputEvent::DeviceRemoved{..}) {
        // A tentative display is not a locked desktop, but it no longer
        // has authority to deliver physical input. Only the internal
        // scene/rollback pipeline may run until protected coverage.
        return;
    }
    // No physical input reaches a Wayland client after a VT/seat pause.
    let seat_ticket=state.native_presentation_guard.ticket(state.lifecycle.seat_active());
    if state.live_lock_hold.is_some() && !state.lock_input.input_blocked() {
        // Only fixture F7/F9 edges and pointer kinds; never record text
        // or any keyboard input while protection is active.
        match &event {
            InputEvent::Keyboard{event} if matches!(u32::from(event.key_code()),73|75)=>{
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_ORDINARY_FUNCTION_KEY state={:?} current_seat={}",
                    event.state(),seat_ticket.is_some());
            },
            InputEvent::PointerMotionAbsolute{..}=>{
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_ABSOLUTE_EVENT current_seat={}",seat_ticket.is_some());
            },
            InputEvent::PointerButton{event} if event.button_code()==0x110=>{
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_LEFT_BUTTON current_seat={}",seat_ticket.is_some());
            },
            _=>{},
        }
    }
    if seat_ticket.is_none() {return;}
    if state.fractional_qemu.is_some() && !state.lock_input.input_blocked() {
        match &event {
            InputEvent::DeviceAdded{..}|InputEvent::DeviceRemoved{..}=>{},
            InputEvent::PointerMotionAbsolute{event}=>{
                if state.frame_callback_count>=12 && state.presented_output_membership.mapped_count()==2 &&
                    state.lifecycle.input_registry_mut().event(&InputDevice::id(&event.device())).is_ok() {
                    let viewport=state.direct_gpu_layout.viewport();
                    let point=event.position_transformed(viewport.size().into());
                    state.fractional_qemu_pointer_motion(viewport.clamp_pointer(point.x,point.y).into(),event.time_msec());
                }
                return;
            },
            InputEvent::PointerMotion{event}=>{
                if state.frame_callback_count>=12 && state.presented_output_membership.mapped_count()==2 &&
                    state.lifecycle.input_registry_mut().event(&InputDevice::id(&event.device())).is_ok() {
                    let viewport=state.direct_gpu_layout.viewport();
                    let (x,y)=(state.pointer_position.x+event.delta_x(),state.pointer_position.y+event.delta_y());
                    state.fractional_qemu_pointer_motion(viewport.clamp_pointer(x,y).into(),event.time_msec());
                }
                return;
            },
            // No click, keyboard, scrolling or shortcut path is enabled for
            // this fixed-size test. Do not mix it with the unscaled WM.
            _=>return,
        }
    }
    if seat_ticket.is_none() ||
        matches!(&event,InputEvent::DeviceAdded{..}|InputEvent::DeviceRemoved{..}) {
        state.qemu_lock_gesture.reset();
        state.installed_lock_gesture.reset();
    }
    // A remove/re-add can reuse an input ID between loop iterations.
    // Tear down the protected editor on the actual device edge.
    if !state.lock_input.input_blocked() ||
        matches!(&event,InputEvent::DeviceAdded{..}|InputEvent::DeviceRemoved{..}) {
        state.qemu_prompt_keyboard=None;
        state.qemu_prompt_submission=None;
    }
    // Do not process any application input or compositor shortcut while
    // isolated. Keep device registration events flowing for seat cleanup.
    if state.lock_input.input_blocked(){
        match &event{
            InputEvent::Keyboard{event}=>{
                let device=event.device();
                let id=InputDevice::id(&device);
                if state.lifecycle.input_registry_mut().event(&id).is_ok(){
                    state.blocked_keys=state.blocked_keys.saturating_add(1);
                    if device.has_capability(DeviceCapability::Keyboard) {
                        if let Some(controller)=state.installed_lock.as_mut() {
                            if let Err(error)=controller.key(&mut state.session_reauth,&state.lock_input,
                                &state.native_presentation_guard,state.lifecycle.input_registry(),&id,event.time(),
                                event.count(),u32::from(event.key_code()),event.state()==KeyState::Pressed) {
                                state.continuous_submission_failure.record(error.to_string());
                            }
                        } else if let Some(keyboard)=state.qemu_prompt_keyboard.as_mut() {
                            let key=melania_native::session_lock::QemuPromptPhysicalKey{
                                device:&id,time_us:event.time(),seat_key_count:event.count(),
                                code:u32::from(event.key_code()),pressed:event.state()==KeyState::Pressed,
                            };
                            if state.qemu_prompt_auth {
                                if state.qemu_prompt_submission.is_none() {
                                    state.qemu_prompt_submission=keyboard.take_protected_submission(
                                        &state.lock_input,&state.native_presentation_guard,
                                        state.lifecycle.input_registry(),key);
                                }
                            } else if keyboard.discard_hold_submission(&state.lock_input,&state.native_presentation_guard,
                                state.lifecycle.input_registry(),key) {
                                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_KEY_SUBMISSION_DISCARDED=true");
                            }
                        }
                    }
                }
                return;
            }
            InputEvent::PointerButton{event}=>{
                if state.lifecycle.input_registry_mut().event(&InputDevice::id(&event.device())).is_ok(){
                    state.blocked_buttons=state.blocked_buttons.saturating_add(1);
                }
                return;
            }
            InputEvent::DeviceAdded{..}|InputEvent::DeviceRemoved{..}=>{},
            _=>return,
        }
    }
    match event {
        InputEvent::DeviceAdded {device} =>register(state,device),
        InputEvent::DeviceRemoved {device} => {
            if state.native_desktop_right_device.as_deref()==Some(InputDevice::id(&device).as_str()) {
                state.native_desktop_right_device=None;
                state.continuous_submission_failure.record("desktop fixture lost the device holding its right button".into());
            }
            if state.native_start_left_device.as_deref()==Some(InputDevice::id(&device).as_str()) {
                state.native_start_left_device=None;
                state.continuous_submission_failure.record("Start fixture lost the device holding its left button".into());
            }
            if state.native_start_search_fixture {
                state.native_start_search_held=None;
                state.set_retained_start_search_focus(false);
            }
            state.pointer_buttons_held.clear();
            state.gpu_resize_pending=None;
            state.gpu_resize_latest=None;
            state.gpu_restore_rects.clear();state.gpu_managed_configure=None;state.gpu_visibility_queue.clear();
            state.gpu_forwarded_left=None;
            state.gpu_forwarded_keys.clear();
            state.last_xdg_press=None;
            state.last_popup_press=None;
            state.suppressed_popup_button=None;
            // A removed physical input device cannot retain a popup grab.
            state.grabbed_popup_roles.clear();
            state.window_interaction.cancel();
            state.keyboard_window_cycle.reset();
            state.popup_escape_held=false;
            state.snap_keys.reset();
            state.auto_tile_keys.reset();
            state.tile_swap_keys.reset();
            state.tab_keys.reset();
            let id=InputDevice::id(&device);
            state.absolute_output_devices.remove(&id);
            state.lifecycle.input_registry_mut().device_removed(&id);
        },
        InputEvent::Keyboard {event} => {
            let device_registered=state.lifecycle.input_registry_mut()
                .event(&InputDevice::id(&event.device())).is_ok();
            if state.native_start_search_fixture {
                let device=InputDevice::id(&event.device());
                if !device_registered ||
                    state.lifecycle.input_registry().unique_qemu_prompt_keyboard()!=Some(device.as_str()) {
                    return;
                }
                // First search proof only: the four actual keys for "file"
                // and Escape. No activation key or global shortcut forwarding.
                let code=u32::from(event.key_code());
                let pressed=event.state()==KeyState::Pressed;
                let visible=state.confirmed_start_search_surface()
                    .is_some_and(|menu|state.focused.as_ref()==Some(&menu));
                let eligible=if pressed {
                    visible && state.native_start_search_held.is_none() &&
                        if state.native_start_settings_fixture {
                            matches!(code.checked_sub(8),Some(20|23|24|25|28|30|31|44|49|50))
                        } else {matches!(code.checked_sub(8),Some(18|23|33|38|1))}
                } else {state.native_start_search_held==Some(code)};
                if !eligible {return;}
                state.native_start_search_held=pressed.then_some(code);
                if !visible {state.set_retained_start_search_focus(false);}
                let keyboard=state.seat.get_keyboard().expect("keyboard");
                keyboard.input::<(),_>(state,event.key_code(),event.state(),
                    SERIAL_COUNTER.next_serial(),event.time_msec(),|_,_,_|FilterResult::Forward);
                if visible {state.delivered_keys+=1;}
                println!("MELANIA_NATIVE_RETAINED_START_SEARCH_EDGE code={} pressed={} visible={}",
                    code-8,pressed,visible);
                return;
            }
            // QEMU-only diagnostics: input-send-event succeeding does NOT
            // prove that the guest kernel or libinput delivered a key.
            // Emit the raw evdev code before applying our Start shortcut,
            // including whether libseat accepted the keyboard event.
            if state.real_gtk_pixel_kms_mode &&
               std::env::var("MELANIA_NATIVE_REAL_GTK_START_INPUT")
                   .as_deref()==Ok("YES_QEMU_VM") {
                let raw:u32=event.key_code().into();
                println!("MELANIA_NATIVE_GTK_QEMU_KEY_RAW={} state={:?} registered={} panel_owned={}",
                         raw,event.state(),device_registered,
                         state.known_window_surfaces.get(1).is_some());
                let _=std::io::stdout().flush();
            }
            if state.qemu_lock_shortcut && state.live_lock_hold.is_some() && seat_ticket.is_some() {
                let id=InputDevice::id(&event.device());
                let code=u32::from(event.key_code()).checked_sub(8);
                let pressed=event.state()==KeyState::Pressed;
                let registry=state.lifecycle.input_registry();
                let action=state.qemu_lock_gesture.qemu_key(registry,&id,code,pressed,
                    event.count(),event.time());
                // Hard-coded fixture edges only, and only before lock input
                // isolation: never log text or keys typed into the editor.
                let fixture=registry.unique_qemu_prompt_keyboard()==Some(id.as_str());
                let named_edge=match (code,pressed) {
                    (Some(125|126),true)=>Some("META_DOWN"),
                    (Some(38),true)=>Some("LETTER_DOWN"),
                    (Some(38),false)=>Some("LETTER_UP"),
                    (Some(125|126),false)=>Some("META_UP"),
                    _=>None,
                };
                if let Some(edge)=named_edge {
                    println!("MELANIA_NATIVE_QEMU_SHORTCUT_EDGE={edge} registered={device_registered} fixture={fixture} count={} action={action:?}",event.count());
                    let _=std::io::stdout().flush();
                }
                if action==melania_native::native_lock_gesture::LockGestureAction::Consume {return;}
                // On Request, still dispatch the Meta release normally. The
                // renderer loop processes the pending gesture afterwards.
            }
            if !device_registered {return;}
            if state.persistent_gpu_resize() {
                let pressed=event.state()==KeyState::Pressed;
                let code=u32::from(event.key_code());
                let id=InputDevice::id(&event.device());
                let mut installed_request=None;
                if state.installed_lock.is_some() && state.installed_lock_primary.is_some() &&
                    state.continuous_frame_count>0 {
                    use melania_native::native_lock_gesture::LockGestureAction;
                    let registry=state.lifecycle.input_registry();
                    match state.installed_lock_gesture.key(registry,&id,code.checked_sub(8),
                        pressed,event.count(),event.time()) {
                        LockGestureAction::Consume=>return,
                        LockGestureAction::Request=>{
                            installed_request=state.installed_lock_gesture.take_request(registry);
                        },
                        LockGestureAction::Forward=>{},
                    }
                }
                let forward=state.persistent_gpu_shortcut(code.checked_sub(8),pressed);
                let visible=state.focused.as_ref().and_then(|surface|
                    state.known_window_surfaces.id_of(surface)).is_some_and(|slot|
                    state.direct_gpu_layout.is_visible(slot)==Some(true));
                let deliver=if pressed {forward && visible && state.gpu_forwarded_keys.insert(code)}
                    else {state.gpu_forwarded_keys.remove(&code)};
                if deliver {
                    let keyboard=state.seat.get_keyboard().expect("keyboard");
                    keyboard.input::<(),_>(state,event.key_code(),event.state(),
                        SERIAL_COUNTER.next_serial(),event.time_msec(),|_,_,_|FilterResult::Forward);
                    state.delivered_keys+=1;
                }
                if let Some(request)=installed_request {
                    // Forward the final Meta release before isolating the
                    // client; protection begins in this very input turn.
                    if let Err(error)=start_installed_lock_from_key(state,request,&id) {
                        state.continuous_submission_failure.record(error.to_string());
                    }
                }
                return;
            }
            if state.gpu_visibility_probe() {
                let pressed=event.state()==KeyState::Pressed;
                let code=u32::from(event.key_code());
                let forward=state.gpu_visibility_key(u32::from(event.key_code()).checked_sub(8),pressed);
                if state.gpu_stack_probe() && state.continuous_frame_count>=18 {
                    // Never deliver releases for shortcuts intercepted earlier.
                    let visible=state.focused.as_ref().and_then(|surface|
                        state.known_window_surfaces.id_of(surface)).is_some_and(|slot|
                        state.direct_gpu_layout.is_visible(slot)==Some(true));
                    let deliver=if pressed {
                        forward && visible && state.gpu_forwarded_keys.insert(code)
                    } else {state.gpu_forwarded_keys.remove(&code)};
                    if deliver {
                        let keyboard=state.seat.get_keyboard().expect("keyboard");
                        keyboard.input::<(),_>(state,event.key_code(),event.state(),
                            SERIAL_COUNTER.next_serial(),event.time_msec(),|_,_,_|FilterResult::Forward);
                        state.delivered_keys+=1;
                    }
                }
                return;
            }
            // Consume both physical Escape edges for a popup that was really
            // dismissed; never forward a dangling release to its parent.
            // EV_KEY 1 is Escape, normalized from Smithay XKB's +8.
            if state.managed_xdg_mode && state.dynamic_window_mode &&
               u32::from(event.key_code()).checked_sub(8)==Some(1) {
                if event.state()==KeyState::Released && state.popup_escape_held {
                    state.popup_escape_held=false;
                    return;
                }
                if event.state()==KeyState::Pressed {
                    if state.popup_escape_held {return;}
                    if state.dismiss_focused_popup_on_escape() {
                        state.popup_escape_held=true;
                        return;
                    }
                }
            }
            // The model sees real libinput codes (XKB = evdev + 8) even
            // when the experimental GTK Super handler consumes Meta first.
            let code:u32=event.key_code().into();
            // Only a dedicated QEMU VT with owned client pixels may
            // intercept these combinations. Super+S is stack/unstack;
            // Super+Shift+S joins the focused window to a visible sibling;
            // Super+PageUp/Down selects a previously accepted tab buffer;
            // adding Shift reorders the current tab, preserving its focus.
            // COSMIC Super+Left/Right cycles a multi-tab group, but a
            // singleton or unstacked window keeps the regular Snap binding.
            let evdev=code.checked_sub(8);
            let is_arrow=matches!(evdev,Some(105 | 106));
            let focused_multitab=state.focused.as_ref().and_then(|role|
                state.known_window_surfaces.id_of(role)).is_some_and(|id|
                state.tab_groups.group_tabs(id).is_ok_and(|tabs|tabs.len()>1));
            if state.tab_stack_mode && (!is_arrow || focused_multitab) {
                match state.tab_keys.event(
                    evdev,event.state()==KeyState::Pressed
                ) {
                    TabKeyAction::Forward=>{},
                    TabKeyAction::Consume=>return,
                    TabKeyAction::ToggleStack=>{
                        state.toggle_native_tab_stack();
                        return;
                    },
                    TabKeyAction::Attach=>{
                        state.attach_focused_native_tab();
                        return;
                    },
                    TabKeyAction::Next=>{
                        state.cycle_native_tab(false);
                        return;
                    },
                    TabKeyAction::Previous=>{
                        state.cycle_native_tab(true);
                        return;
                    },
                    TabKeyAction::MoveNext=>{
                        state.reorder_native_tab(false);
                        return;
                    },
                    TabKeyAction::MovePrevious=>{
                        state.reorder_native_tab(true);
                        return;
                    },
                }
            }
            if state.auto_tiling.enabled() && state.managed_xdg_mode &&
               state.dynamic_window_mode && state.multi_window_mode &&
               std::env::var("MELANIA_NATIVE_AUTO_TILING")
                   .as_deref()==Ok("YES_QEMU_VM") {
                match state.tile_swap_keys.event(
                    code.checked_sub(8),event.state()==KeyState::Pressed
                ) {
                    SwapKeyAction::Forward=>{},
                    SwapKeyAction::Consume=>return,
                    SwapKeyAction::Arm=>{
                        println!("MELANIA_NATIVE_AUTO_TILE_SWAP_ARMED=true");
                        return;
                    },
                    SwapKeyAction::Swap(direction)=>{
                        state.swap_tiled_focused(direction);
                        return;
                    },
                }
            }
            let snap_action=if state.managed_xdg_mode &&
               state.dynamic_window_mode && state.multi_window_mode {
                state.snap_keys.event(code.checked_sub(8),
                    event.state()==KeyState::Pressed)
            } else {SnapKeyAction::Forward};
            // A physical Ctrl+Super+T toggles tiling in the disposable QEMU
            // guest. Do not intercept ordinary Ctrl+T or Super+T or
            // synthesize input in a normal user session.
            if state.managed_xdg_mode && state.dynamic_window_mode &&
               state.multi_window_mode &&
               std::env::var("MELANIA_NATIVE_AUTO_TILING")
                   .as_deref()==Ok("YES_QEMU_VM") {
                match state.auto_tile_keys.event(
                    code.checked_sub(8),event.state()==KeyState::Pressed
                ) {
                    AutoTileKeyAction::Forward=>{},
                    AutoTileKeyAction::Consume=>return,
                    AutoTileKeyAction::Toggle=>{
                        state.toggle_auto_tiling();
                        state.tile_swap_keys.reset();
                        return;
                    },
                    AutoTileKeyAction::ToggleFloating=>{
                        state.toggle_floating_focused();
                        return;
                    },
                    AutoTileKeyAction::RotateLayout=>{
                        state.rotate_auto_tiling();
                        return;
                    },
                }
            }
            // Stage87: ACTUAL USB-keyboard -> libinput -> private GTK Start IPC.
            // The isolated QEMU shell has no initial keyboard-focused xdg
            // client, so the legacy focused-only filter would drop Super.
            // This path is opt-in, VM-gated and never enabled in a login or
            // nested user session. Other keyboard shortcuts still use the
            // existing focused-client Wayland event path.
            let real_gtk_super=state.real_gtk_pixel_kms_mode &&
                std::env::var("MELANIA_NATIVE_REAL_GTK_START_INPUT")
                    .as_deref()==Ok("YES_QEMU_VM");
            if real_gtk_super {
                let code:u32=event.key_code().into();
                // Smithay's Keycode is an XKB keycode: the Linux evdev
                // value plus 8. Real QEMU USB LEFTMETA=125 arrived as
                // 133 in the Stage87 guest log, so normalize before
                // testing the physical Super keys.
                let evdev_code=code.checked_sub(8);
                if matches!(evdev_code,Some(125 | 126)) { // KEY_LEFTMETA / KEY_RIGHTMETA
                    if event.state()==KeyState::Pressed {
                        state.qemu_start_super_down=Some(code);
                    } else if state.qemu_start_super_down.take()==Some(code) {
                        // Only after a genuine release and an already owned
                        // GTK taskbar may the UI be asked to reveal Start.
                        if state.known_window_surfaces.get(1).is_some() {
                            let control=std::env::var_os(SOCKET_ENV)
                                .ok_or("Stage87 missing private panel control socket");
                            if let Ok(control)=control {
                                let destination=start_toggle_socket_path(Path::new(&control));
                                match UnixDatagram::unbound().and_then(|socket|
                                    socket.send_to(b"TOGGLE_START",&destination)) {
                                    Ok(_)=>{
                                        println!("MELANIA_NATIVE_GTK_SUPER_KEY_RELEASED=true");
                                        let _=std::io::stdout().flush();
                                    },
                                    Err(error)=>eprintln!("MELANIA_NATIVE_GTK_SUPER_IPC_FAILED={error}"),
                                }
                            }
                        }
                    }
                    return;
                }
                if event.state()==KeyState::Pressed {
                    state.qemu_start_super_down=None;
                }
            }
            // Super+arrows have priority over forwarded client keyboard
            // events. Do not deliver unmatched release events to a client.
            // This path is still QEMU-only behind managed_xdg_mode.
            match snap_action {
                SnapKeyAction::Forward=>{},
                SnapKeyAction::Consume=>return,
                SnapKeyAction::Snap(zone)=>{
                    let top=state.focused.as_ref().and_then(|focused|
                        state.xdg_shell.toplevel_surfaces().iter()
                            .find(|role|role.wl_surface()==focused).cloned());
                    if state.window_interaction.active_key().is_none() {
                        if let Some(top)=top {state.request_managed_snap(top,Some(zone));}
                    }
                    return;
                },
                SnapKeyAction::Restore=>{
                    let top=state.focused.as_ref().and_then(|focused|
                        state.xdg_shell.toplevel_surfaces().iter()
                            .find(|role|role.wl_surface()==focused).cloned());
                    if state.window_interaction.active_key().is_none() {
                        if let Some(top)=top {state.request_managed_snap(top,None);}
                    }
                    return;
                },
                SnapKeyAction::RestoreOrMinimize=>{
                    // Windows-style Super+Down restores an already tiled or
                    // maximized window, then minimizes it on the next press.
                    // Super+Shift+Down retains the explicit thirds restore.
                    // Never minimize a fullscreen or already hidden role.
                    let top=state.focused.as_ref().and_then(|focused|
                        state.xdg_shell.toplevel_surfaces().iter()
                            .find(|role|role.wl_surface()==focused).cloned());
                    if state.window_interaction.active_key().is_none() &&
                       state.lifecycle.seat_active() &&
                       !state.native_presentation_guard.permanently_revoked() {
                        if let Some(top)=top {
                            let action=state.managed_windows.iter()
                                .find(|(role,_)|role==top.wl_surface())
                                .map(|(_,window)|window.down_shortcut_action());
                            match action {
                                Some(DownShortcutAction::Restore)=>
                                    state.request_managed_snap(top,None),
                                Some(DownShortcutAction::Minimize)=>
                                    <BridgeState as XdgShellHandler>::minimize_request(state,top),
                                _=>{},
                            }
                        }
                    }
                    return;
                },
                SnapKeyAction::Maximize=>{
                    let top=state.focused.as_ref().and_then(|focused|
                        state.xdg_shell.toplevel_surfaces().iter()
                            .find(|role|role.wl_surface()==focused).cloned());
                    if state.window_interaction.active_key().is_none() &&
                       state.lifecycle.seat_active() &&
                       !state.native_presentation_guard.permanently_revoked() {
                        if let Some(top)=top {state.request_managed_maximize(top,true);}
                    }
                    return;
                },
            }
            // The actual physical XKB keycode (evdev +8) is the sole
            // source of Alt/Tab. Never switch on an IPC command or a client
            // forged wl_keyboard event. Keep the existing GTK Super behavior.
            if state.managed_xdg_mode && state.dynamic_window_mode &&
               state.multi_window_mode && state.window_interaction.active_key().is_none() {
                let code:u32=event.key_code().into();
                let stack=state.dynamic_scene.focusable_normal_keys_top_first();
                let focused=state.focused.as_ref()
                    .and_then(|role|state.known_window_surfaces.id_of(role));
                match state.keyboard_window_cycle.event(
                    code.checked_sub(8),event.state()==KeyState::Pressed,&stack,focused
                ) {
                    ShortcutResult::Forward=>{},
                    ShortcutResult::Consume=>return,
                    ShortcutResult::Close(key)=>{
                        // Standard XDG close request. The client owns shutdown
                        // and its retained wl_shm pixels remain until unmap.
                        let top=state.known_window_surfaces.get(key).and_then(|surface|
                            state.xdg_shell.toplevel_surfaces().iter()
                                .find(|role|role.wl_surface()==surface).cloned());
                        if let Some(top)=top {
                            top.send_close();
                            println!("MELANIA_NATIVE_KEYBOARD_ALT_F4_CLOSE_REQUESTED={key}");
                            let _=std::io::stdout().flush();
                        }
                        return;
                    },
                    ShortcutResult::Focus(key)=>{
                        let Some(surface)=state.known_window_surfaces.get(key).cloned() else {
                            state.keyboard_window_cycle.cancel_cycle();
                            return;
                        };
                        // Raising alone is scene damage, never fabricated
                        // GPU success. The KMS worker/receipt remains the
                        // only path to wl_surface.frame completion.
                        match state.dynamic_scene.raise(key) {
                            Ok(changed)=>{
                                let keyboard=state.seat.get_keyboard().expect("keyboard");
                                let target=state.native_keyboard_target(Some(surface.clone()));
                                keyboard.set_focus(state,target,
                                    SERIAL_COUNTER.next_serial());
                                state.focused=Some(surface);
                                if changed {
                                    state.note_scene_change();
                                    if state.persistent_kms_mode ||
                                       state.continuous_frame_count<state.continuous_frame_target {
                                        if let Err(error)=state.submit_continuous_frame() {
                                            eprintln!("native Alt-Tab KMS submission failed: {error}");
                                        }
                                    }
                                }
                                println!("MELANIA_NATIVE_KEYBOARD_ALT_TAB_FOCUS={key}");
                                let _=std::io::stdout().flush();
                            },
                            Err(_)=>state.keyboard_window_cycle.cancel_cycle(),
                        }
                        return;
                    },
                }
            }
            if state.focused.is_none() {return;}
            let keyboard=state.seat.get_keyboard().expect("keyboard");
            keyboard.input::<(),_>(state,event.key_code(),event.state(),
                SERIAL_COUNTER.next_serial(),event.time_msec(),
                |_,_,_|FilterResult::Forward);
            state.delivered_keys+=1;
        }
        InputEvent::PointerMotion {event} => {
            if (state.focused.is_none() && state.confirmed_multihead_pointer_layout.current().is_none() && !state.multi_window_mode && !state.gpu_drag_probe() && !state.persistent_gpu_resize()) ||
               state.lifecycle.input_registry_mut().event(&InputDevice::id(&event.device())).is_err() {
                return;
            }
            let device=InputDevice::id(&event.device());
            if state.absolute_output_devices.configured_output(&device).is_some() {return;}
            state.absolute_output_devices.accepted_motion(None);
            let x=state.pointer_position.x+event.delta_x();
            let y=state.pointer_position.y+event.delta_y();
            let point:Point<f64,Logical>=if state.direct_gpu_sender.is_some() {
                state.clamp_installed_pointer(x,y)
            } else {
                let (max_x,max_y)=if state.multi_window_mode {(1279.0,799.0)}else{(639.0,479.0)};
                (x.clamp(0.0,max_x),y.clamp(0.0,max_y)).into()
            };
            state.pointer_position=point;
            if state.persistent_gpu_resize() {
                match state.window_interaction.active_kind() {
                    Some(InteractionKind::Resize(_))=>{
                        state.gpu_resize_motion(point,false);
                        return;
                    },
                    Some(InteractionKind::Move)=>{
                        state.gpu_drag_motion(point);
                        return;
                    },
                    _=>{},
                }
            }
            if state.gpu_drag_probe() {
                if state.gpu_live_drag_probe() {state.gpu_drag_motion(point);}
                if state.gpu_stack_probe() && state.continuous_frame_count>=18 &&
                    state.window_interaction.active_key().is_none() {
                    let target=state.pointer_target(point);
                    let pointer=state.seat.get_pointer().expect("pointer");
                    pointer.motion(state,target,&MotionEvent{location:point,
                        serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                    pointer.frame(state);
                    state.delivered_motions+=1;
                }
                return;
            }
            state.apply_window_motion(point);
            if state.multi_window_mode {
                println!("MELANIA_NATIVE_WINDOW_POINTER_REL=({:.1},{:.1}) target={:?}",
                    point.x,point.y,state.multi_scene.hit_test(point.x,point.y));
                let _=std::io::stdout().flush();
            }
            let pointer=state.seat.get_pointer().expect("pointer");
            let target=state.pointer_target(point);
            pointer.motion(state,target,
                &MotionEvent{location:point,serial:SERIAL_COUNTER.next_serial(),
                             time:event.time_msec()});
            pointer.frame(state);
            // Real libinput hover focus never submits an artificial KMS frame.
            state.maybe_focus_hovered_toplevel(point);
            state.delivered_motions+=1;
        }
        InputEvent::PointerMotionAbsolute {event} => {
            if (state.focused.is_none() && state.confirmed_multihead_pointer_layout.current().is_none() && !state.multi_window_mode && !state.gpu_drag_probe() && !state.persistent_gpu_resize()) ||
               state.lifecycle.input_registry_mut().event(&InputDevice::id(&event.device())).is_err() {
                return;
            }
            let device=InputDevice::id(&event.device());
            let configured=state.absolute_output_devices.configured_output(&device);
            let point=if let Some(configured)=configured {
                let projected=configured.and_then(|name|state.absolute_output_names.as_ref()?
                    .projection(name,&state.verified_shm_outputs.as_ref()?.layout));
                let mapped=projected.and_then(|projection|{
                    let head=projection.native_head();
                    let raw=event.position_transformed(
                        (head.physical_width as i32,head.physical_height as i32).into());
                    output_local_absolute(projection,(raw.x,raw.y))
                });
                let Some(point)=mapped else {
                    if state.absolute_output_devices.last_bound_motion(&device) {
                        state.absolute_output_devices.accepted_motion(None);
                    }
                    return;
                };
                state.absolute_output_devices.accepted_motion(Some(&device));
                point.into()
            } else if state.direct_gpu_sender.is_some() {
                state.absolute_output_devices.accepted_motion(None);
                let viewport=state.direct_gpu_layout.viewport();
                let point=event.position_transformed(viewport.size().into());
                state.clamp_installed_pointer(point.x,point.y)
            } else if state.multi_window_mode || state.gpu_drag_probe() || state.persistent_gpu_resize() {
                let size=state.output.current_mode().map(|mode|(mode.size.w,mode.size.h))
                    .unwrap_or((1280,800));
                event.position_transformed(size.into())
            } else {
                event.position_transformed((640,480).into())
            };
            state.pointer_position=point;
            if state.persistent_gpu_resize() {
                match state.window_interaction.active_kind() {
                    Some(InteractionKind::Resize(_))=>{
                        state.gpu_resize_motion(point,false);
                        return;
                    },
                    Some(InteractionKind::Move)=>{
                        state.gpu_drag_motion(point);
                        return;
                    },
                    _=>{},
                }
            }
            if state.gpu_drag_probe() {
                if state.gpu_live_drag_probe() {state.gpu_drag_motion(point);}
                if state.gpu_stack_probe() && state.continuous_frame_count>=18 &&
                    state.window_interaction.active_key().is_none() {
                    let target=state.pointer_target(point);
                    let pointer=state.seat.get_pointer().expect("pointer");
                    pointer.motion(state,target,&MotionEvent{location:point,
                        serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                    pointer.frame(state);
                    state.delivered_motions+=1;
                }
                return;
            }
            state.apply_window_motion(point);
            if state.multi_window_mode {
                println!("MELANIA_NATIVE_WINDOW_POINTER_ABS=({:.1},{:.1}) target={:?}",
                    point.x,point.y,state.multi_scene.hit_test(point.x,point.y));
                let _=std::io::stdout().flush();
            }
            let pointer=state.seat.get_pointer().expect("pointer");
            let target=state.pointer_target(point);
            pointer.motion(state,target,
                &MotionEvent{location:point,serial:SERIAL_COUNTER.next_serial(),
                             time:event.time_msec()});
            pointer.frame(state);
            // Real libinput hover focus never submits an artificial KMS frame.
            state.maybe_focus_hovered_toplevel(point);
            state.delivered_motions+=1;
        }
        InputEvent::PointerAxis {event} => {
            // Forward actual libinput wheel/touchpad scroll to the Wayland
            // wl_pointer, never to the host X11/Wayland session. The Stage89
            // seat epoch check at the top of this handler remains mandatory.
            if state.lifecycle.input_registry_mut()
                .event(&InputDevice::id(&event.device())).is_err() {
                return;
            }
            let point=state.pointer_position;
            let Some(target)=state.pointer_target(point) else {return;};
            let source=event.source();
            let mut frame=AxisFrame::new(event.time_msec()).source(source);
            let mut present=false;
            for axis in [Axis::Horizontal,Axis::Vertical] {
                let amount=event.amount(axis).filter(|v|v.is_finite() && v.abs()<=20000.0);
                let v120=bounded_v120(event.amount_v120(axis));
                // Older USB wheels may provide only discrete units; touchpad
                // gestures normally provide a continuous pixel delta.
                let value=amount.or_else(||v120.map(|steps|f64::from(steps)*15.0/120.0));
                if let Some(value)=value {
                    frame=frame.value(axis,value)
                        .relative_direction(axis,event.relative_direction(axis));
                    if source==AxisSource::Finger && value==0.0 {
                        frame=frame.stop(axis);
                    }
                    present=true;
                }
                if let Some(steps)=v120 {
                    frame=frame.v120(axis,steps);
                }
            }
            if !present {return;}
            let pointer=state.seat.get_pointer().expect("pointer");
            pointer.motion(state,Some(target),
                &MotionEvent{location:point,serial:SERIAL_COUNTER.next_serial(),
                             time:event.time_msec()});
            pointer.axis(state,frame);
            pointer.frame(state);
            state.delivered_scroll_frames=state.delivered_scroll_frames.saturating_add(1);
        }
        InputEvent::PointerButton {event} => {
            let device=InputDevice::id(&event.device());
            let named=state.absolute_output_devices.configured_output(&device).is_some();
            let confirmed_bound=named && state.confirmed_multihead_pointer_layout.current().is_some();
            let pressed=event.state()==ButtonState::Pressed;
            // Direct multihead does not use the legacy copied scene. Only a
            // real left press on a live XDG toplevel in the confirmed KMS
            // scene may establish fresh focus, including after unlocking.
            let direct_focus=if pressed && event.button_code()==0x110 &&
                !state.multi_window_mode && state.verified_shm_outputs.as_ref()
                    .is_some_and(|known|known.legacy_physical_scale.is_none()) &&
                state.confirmed_multihead_pointer_layout.current().is_some() {
                state.pointer_target(state.pointer_position).filter(|(surface,_)|
                    surface.is_alive() && state.presented_output_membership.assignment(surface)
                        .is_some_and(|membership|!membership.entered.is_empty()) &&
                    state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface))
            } else {None};
            // Keep the seat/device check and existing pointer branch checks.
            let desktop_right=event.button_code()==0x111 && !named && state.native_desktop_pointer_fixture &&
                if pressed {
                    state.native_desktop_right_device.is_none() &&
                        state.pointer_target(state.pointer_position).is_some_and(|target|
                            state.confirmed_shell_pointer(RetainedShellSurface::Desktop,state.pointer_position)
                                .is_some_and(|desktop|desktop.0==target.0))
                } else {state.native_desktop_right_device.as_deref()==Some(device.as_str())};
            let start_left=event.button_code()==0x110 && !named && state.native_start_fixture &&
                if pressed {
                    state.native_start_left_device.is_none() &&
                        state.confirmed_start_button(state.pointer_position).is_some()
                } else {state.native_start_left_device.as_deref()==Some(device.as_str())};
            // No other buttons or window activation in the first Start lane.
            if state.native_start_fixture && !start_left {return;}
            let eligible=!(state.focused.is_none() && !state.multi_window_mode &&
                direct_focus.is_none() && !desktop_right && !start_left && !confirmed_bound && !state.gpu_drag_probe() &&
                !state.persistent_gpu_resize()) &&
                state.lifecycle.input_registry_mut().event(&device).is_ok();
            let accepted=eligible && state.absolute_output_devices.accept_button(
                &device,event.button_code(),pressed);
            if state.live_lock_hold.is_some() && event.button_code()==0x110 {
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_CLICK pressed={pressed} eligible={eligible} accepted={accepted} retained_target={} position=({:.0},{:.0})",
                    direct_focus.is_some(),state.pointer_position.x,state.pointer_position.y);
            }
            if state.absolute_output_names.is_some() {
                println!("MELANIA_NATIVE_BOUND_ABSOLUTE_BUTTON code={} pressed={pressed} named={named} eligible={eligible} accepted={accepted} at=({:.2},{:.2})",
                    event.button_code(),state.pointer_position.x,state.pointer_position.y);
                let _=std::io::stdout().flush();
            }
            if !accepted {return;}
            match event.state() {
                ButtonState::Pressed => {state.pointer_buttons_held.insert(event.button_code());},
                ButtonState::Released => {state.pointer_buttons_held.remove(&event.button_code());},
            }
            if state.persistent_gpu_resize() && event.button_code()==0x110 {
                if event.state()==ButtonState::Pressed {
                    state.gpu_client_left_press(state.pointer_position,event.time_msec());
                } else {
                    state.gpu_drag_button(event.button_code(),false,event.time_msec());
                }
                return;
            }
            if state.gpu_drag_probe() {
                state.gpu_drag_button(event.button_code(),event.state()==ButtonState::Pressed,event.time_msec());
                return;
            }
            // The outside click which dismisses a grabbed popup may not
            // activate the application beneath it. Suppress its paired
            // release too; unrelated buttons remain independently routed.
            if state.suppressed_popup_button==Some(event.button_code()) {
                if event.state()==ButtonState::Released {
                    state.suppressed_popup_button=None;
                }
                return;
            }
            let point=state.pointer_position;
            if event.state()==ButtonState::Pressed &&
               state.managed_xdg_mode && state.dynamic_window_mode &&
               state.dismiss_grabbed_popups_on_press(point) {
                state.last_xdg_press=None;
                state.last_popup_press=None;
                state.suppressed_popup_button=Some(event.button_code());
                return;
            }
            if state.multi_window_mode {
                let target_key=if state.dynamic_window_mode {
                    state.dynamic_scene.hit_test(point.x,point.y)
                } else {
                    state.multi_scene.hit_test(point.x,point.y)
                };
                println!("MELANIA_NATIVE_WINDOW_BUTTON=({:.1},{:.1}) target={:?} state={:?}",
                    point.x,point.y,target_key,event.state());
                let _=std::io::stdout().flush();
            }
            let pointer=state.seat.get_pointer().expect("pointer");
            if let Some((surface,origin))=direct_focus {
                if let Some(target)=state.native_keyboard_target(Some(surface.clone())) {
                    pointer.motion(state,Some((surface.clone(),origin)),&MotionEvent{
                        location:point,serial:SERIAL_COUNTER.next_serial(),time:event.time_msec(),
                    });
                    state.keyboard_window_cycle.cancel_cycle();
                    let keyboard=state.seat.get_keyboard().expect("keyboard");
                    keyboard.set_focus(state,Some(target),SERIAL_COUNTER.next_serial());
                    state.focused=Some(surface);
                    if state.live_lock_hold.is_some() {
                        println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_DIRECT_FOCUS=true");
                    }
                }
            }
            if state.multi_window_mode {
                let target=state.pointer_target(point);
                pointer.motion(state,target.clone(),
                    &MotionEvent{location:point,
                        serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                // A click, unlike motion, raises a client and grants
                // keyboard focus to its actual wl_surface.
                if event.state()==ButtonState::Pressed {
                    if let Some((surface,_))=target {
                        let id=if state.dynamic_window_mode {
                            state.dynamic_scene.hit_test(point.x,point.y)
                        } else {
                            state.multi_scene.hit_test(point.x,point.y)
                        };
                        if let Some(id)=id {
                            if state.dynamic_window_mode {
                                if state.dynamic_scene.raise(id).unwrap_or(false) {
                                    state.note_scene_change();
                                    if (state.persistent_kms_mode || state.continuous_frame_count<state.continuous_frame_target) {
                                        if let Err(error)=state.submit_continuous_frame() {
                                            eprintln!("dynamic QEMU raise KMS rejected: {error}");
                                        }
                                    }
                                }
                            } else {
                                state.multi_scene.raise(id);
                            }
                            if event.button_code()==0x110 {
                                let geometry=if state.dynamic_window_mode {
                                    state.dynamic_scene.geometry(id)
                                        .map(|(x,y,w,h)|(x,y,w as i32,h as i32))
                                } else {
                                    state.multi_scene.position(id)
                                        .map(|(x,y)|(x,y,360,224))
                                };
                                if let Some((x,y,width,height))=geometry {
                                    let right=f64::from(x)+f64::from(width);
                                    let bottom=f64::from(y)+f64::from(height);
                                    let kind=if point.x>=right-16.0 &&
                                                point.y>=bottom-16.0 &&
                                                !(state.managed_xdg_mode && state.dynamic_window_mode) {
                                        Some(InteractionKind::ResizeBottomRight)
                                    } else if point.y>=f64::from(y) &&
                                              point.y<f64::from(y+26) &&
                                              !(state.managed_xdg_mode && state.dynamic_window_mode) {
                                        // For managed xdg clients, respect the
                                        // actual xdg_toplevel.move request
                                        // rather than imposing a fixed 26px
                                        // server-side titlebar grab.
                                        Some(InteractionKind::Move)
                                    } else {None};
                                    if let Some(kind)=kind {
                                        let original=WindowRect {x,y,width,height};
                                        if state.window_interaction.begin(
                                            id,original,point.x,point.y,kind
                                        ) {
                                            println!("MELANIA_NATIVE_WINDOW_INTERACTION_BEGIN={id} kind={kind:?}");
                                        }
                                    }
                                }
                            }
                            state.keyboard_window_cycle.cancel_cycle();
                            let keyboard=state.seat.get_keyboard().expect("keyboard");
                            let target=state.native_keyboard_target(Some(surface.clone()));
                            keyboard.set_focus(state,target,
                                SERIAL_COUNTER.next_serial());
                            state.focused=Some(surface);
                            println!("MELANIA_NATIVE_WINDOW_POINTER_FOCUS={id}");
                            // The QEMU injector observes this event via
                            // the redirected guest serial log. Flush NOW,
                            // not after the next multi-second DRM ACK.
                            let _=std::io::stdout().flush();
                        }
                    }
                }
            }
            // Mint AFTER pointer.motion and keyboard focus changes: serials
            // must follow their actual Wayland event emission order.
            // The authorization token is the precise forwarded button serial.
            if start_left {
                if pressed {
                    state.native_start_left_device=Some(device.clone());
                    let target=state.confirmed_start_button(point);
                    pointer.motion(state,target,&MotionEvent{location:point,
                        serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                } else {
                    state.native_start_left_device=None;
                }
                println!("MELANIA_NATIVE_START_PANEL_LEFT_BUTTON={} x={:.0} y={:.0}",
                    pressed,point.x,point.y);
            }
            if desktop_right {
                if pressed {
                    state.native_desktop_right_device=Some(device.clone());
                    let target=state.pointer_target(point);
                    pointer.motion(state,target,&MotionEvent{location:point,
                        serial:SERIAL_COUNTER.next_serial(),time:event.time_msec()});
                } else {
                    state.native_desktop_right_device=None;
                }
                println!("MELANIA_NATIVE_DESKTOP_RIGHT_BUTTON={} x={:.0} y={:.0}",
                    pressed,point.x,point.y);
            }
            let button_serial=SERIAL_COUNTER.next_serial();
            if state.managed_xdg_mode && state.dynamic_window_mode {
                if event.state()==ButtonState::Pressed {
                    state.last_popup_press=state.pointer_target(point)
                        .map(|(surface,_)|(surface,button_serial));
                } else if event.state()==ButtonState::Released {
                    state.last_popup_press=None;
                }
            }
            if event.button_code()==0x110 {
                if event.state()==ButtonState::Pressed &&
                   state.managed_xdg_mode && state.dynamic_window_mode {
                    state.last_xdg_press=state.pointer_target(point)
                        .map(|(surface,_)|(surface,button_serial));
                } else {
                    state.last_xdg_press=None;
                }
            }
            pointer.button(state,&ButtonEvent{
                button:event.button_code(),state:event.state(),
                serial:button_serial,time:event.time_msec(),
            });
            pointer.frame(state);
            if state.multi_window_mode && event.button_code()==0x110 &&
               event.state()==ButtonState::Released {
                let was_resize=matches!(state.window_interaction.active_kind(),
                    Some(InteractionKind::ResizeBottomRight | InteractionKind::Resize(_)));
                // Only a physically moved, compositor-authenticated XDG
                // toplevel.move grab can invoke edge Snap at button release.
                // Never snap from click-only, resize, an inactive seat or IPC.
                let edge=if state.managed_xdg_mode && state.dynamic_window_mode &&
                    state.lifecycle.seat_active() &&
                    !state.native_presentation_guard.permanently_revoked() &&
                    state.window_interaction.dragged_far_enough(point.x,point.y) {
                    edge_drop_target(point.x,point.y,
                        WindowRect{x:0,y:0,width:1280,height:800},1280,800,24)
                } else {None};
                if let Some(id)=state.window_interaction.end() {
                    if let Some(target)=edge {
                        let top=state.known_window_surfaces.get(id).and_then(|surface|
                            state.xdg_shell.toplevel_surfaces().iter()
                                .find(|top|top.wl_surface()==surface).cloned());
                        if let Some(top)=top {
                            match target {
                                EdgeDrop::Snap(zone)=>state.request_managed_snap(top,Some(zone)),
                                EdgeDrop::Maximize=>state.request_managed_maximize(top,true),
                            }
                            println!("MELANIA_NATIVE_EDGE_DROP_REQUEST={id} {target:?}");
                        }
                    }
                    if was_resize && state.managed_xdg_mode {
                        if let Some(surface)=state.known_window_surfaces.get(id) {
                            if let Some(top)=state.xdg_shell.toplevel_surfaces().iter()
                                .find(|top|top.wl_surface()==surface) {
                                // XDG requires a final configure with the
                                // Resizing state cleared after button release.
                                top.with_pending_state(|pending|{
                                    pending.states.unset(xdg_toplevel::State::Resizing);
                                });
                                top.send_pending_configure();
                            }
                        }
                    }
                    println!("MELANIA_NATIVE_WINDOW_INTERACTION_END={id}");
                }
            }
            state.delivered_buttons+=1;
        }
        _=>{}
    }
}

/// A VT pause or a GPU removal must revoke BOTH the compositor's logical
/// focus and Smithay's actual wl_keyboard/wl_pointer focus. Clearing only
/// clipboard offers or private pressed-key bookkeeping leaves the old client
/// as the protocol focus owner after its libseat/DRM epoch has been revoked.
/// This emits normal Wayland leave/focus-change messages, not synthetic input.
fn revoke_wayland_focus_for_lost_seat(state:&mut BridgeState) {
    state.native_start_search_held=None;
    let keyboard=state.seat.get_keyboard().expect("keyboard");
    keyboard.set_focus(state,None,SERIAL_COUNTER.next_serial());
    state.focused=None;
    let location=state.pointer_position;
    let pointer=state.seat.get_pointer().expect("pointer");
    pointer.motion(state,None,&MotionEvent{
        location,serial:SERIAL_COUNTER.next_serial(),time:0,
    });
    pointer.frame(state);
}

/// Invalidate all real Wayland seat input capabilities when the current
/// libseat/DRM generation is lost. The bridge cannot re-acquire DRM/GBM
/// safely yet: focus/selection, pointer serials and interactive grabs must
/// never survive a hotplug, VT pause, or libinput resume error.
fn revoke_wayland_input_for_lost_seat(state:&mut BridgeState) {
    state.session_reauth.invalidate_for_seat_loss(&mut state.lock_input);
    state.qemu_prompt_keyboard=None;
    state.qemu_prompt_submission=None;
    state.installed_lock_gesture.reset();
    state.installed_lock_focus=None;
    if state.lock_input.input_blocked() {state.installed_lock=None;}
    revoke_wayland_client_input(state);
}

/// Start input isolation without simulating a seat loss. Preserve the
/// pending lock revision so a later renderer can pin it. This does not
/// prove display coverage, route credentials, or acknowledge a lock.
fn begin_lock_input_isolation(state:&mut BridgeState)->bool {
    if !state.session_reauth.begin_lock(&mut state.lock_input){return false;}
    revoke_wayland_client_input(state);
    true
}

fn revoke_wayland_client_input(state:&mut BridgeState) {
    revoke_wayland_focus_for_lost_seat(state);
    state.tab_resize_transaction.revoke();
    state.tab_resize_images.clear();
    state.tab_resize_started_at=None;
    // Dropping focus alone is NOT revoking a selection: Smithay retains
    // the existing clipboard source until a new owner replaces it. On an
    // unrecoverable libseat epoch do both operations explicitly, so a later
    // unrelated client cannot receive offers from the old VT's provider.
    // clear_data_device_selection cancels the original wl_data_source;
    // clear_primary_selection does the equivalent for middle-click paste.
    state.native_x11_clipboard_offer=None;
    state.native_wayland_clipboard=None;
    state.drain_native_x11_initial_buffers();
    state.sync_native_wayland_clipboard();
    set_data_device_focus(&state.display_handle,&state.seat,None);
    clear_data_device_selection(&state.display_handle,&state.seat);
    set_primary_focus(&state.display_handle,&state.seat,None);
    clear_primary_selection(&state.display_handle,&state.seat);
    state.pointer_buttons_held.clear();
    state.gpu_resize_pending=None;
            state.gpu_resize_latest=None;
            state.gpu_restore_rects.clear();state.gpu_managed_configure=None;state.gpu_visibility_queue.clear();
            state.gpu_forwarded_left=None;
    state.gpu_forwarded_keys.clear();
    state.last_xdg_press=None;
    state.last_popup_press=None;
    state.suppressed_popup_button=None;
    state.grabbed_popup_roles.clear();
    state.window_interaction.cancel();
    state.keyboard_window_cycle.reset();
    state.popup_escape_held=false;
    state.snap_keys.reset();
    state.auto_tile_keys.reset();
    state.tile_swap_keys.reset();
    state.tab_keys.reset();
    state.qemu_start_super_down=None;
    state.dynamic_confirmed_frame=None;
}

// The disposable rolling-import experiment needs an independently opened
// DRM file (and therefore a separate GEM-handle namespace). Merely duping
// the libseat FD does not isolate two GBM devices. Verify the non-master
// importer without acquiring or dropping master, before creating EGL.
fn qemu_is_drm_master(fd:&OwnedFd)->bool {
    use std::os::fd::AsRawFd;
    #[link(name="drm")]
    unsafe extern "C" {fn drmIsMaster(fd:libc::c_int)->libc::c_int;}
    // SAFETY: fd is owned and live for the duration of the libdrm call.
    unsafe {drmIsMaster(fd.as_raw_fd())!=0}
}

/// Build an unpublished importer against one verified active device.
/// This function never publishes a Wayland global. Recovery must first
/// prove the fresh presenter on the kernel route, then choose its own
/// protocol policy. The local probe allocates a NEW buffer and keeps
/// neither the buffer nor its EGL texture across the next epoch.
fn stage_wayland_dmabuf_importer(
    owner:&OwnedSeatCard,card_path:&Path,independent:bool,verify_new_import:bool,
)->Result<(GlesRenderer,Vec<smithay::backend::allocator::Format>),Box<dyn Error>> {
    use smithay::backend::{
        allocator::{Allocator,Fourcc,Modifier,
            dmabuf::DmabufAllocator,gbm::{GbmAllocator,GbmBufferFlags}},
        renderer::Texture,
    };
    use std::os::fd::AsFd;
    if verify_new_import && !independent {
        return Err("fresh import proof requires an independent non-master DRM file".into());
    }
    let master=owner.live_fd()?;
    melania_native::native_drm_master::verify_drm_master(master.as_fd())?;
    let (display,probe_allocator)=if independent {
        let gpu_fd=smithay::reexports::rustix::fs::open(card_path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK | OFlags::NOFOLLOW,
            smithay::reexports::rustix::fs::Mode::empty())?;
        melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
            card_path,&gpu_fd,Some(owner.identity()))?;
        if qemu_is_drm_master(&gpu_fd) {
            return Err("independent GPU importer must not own DRM master".into());
        }
        // Plain DeviceFd: DrmDeviceFd::new could attempt SET_MASTER.
        let gbm=GbmDevice::new(DeviceFd::from(gpu_fd))?;
        let allocator=verify_new_import.then(||DmabufAllocator(
            GbmAllocator::new(gbm.clone(),GbmBufferFlags::RENDERING)));
        let display=unsafe {EGLDisplay::new(gbm)}?;
        println!("MELANIA_NATIVE_GPU_INDEPENDENT_NON_MASTER_IMPORTER=true");
        (display,allocator)
    } else {
        let gpu_fd=owner.duplicate_live_fd()?;
        let card=DrmDeviceFd::new(DeviceFd::from(gpu_fd));
        let gbm=GbmDevice::new(card)?;
        (unsafe {EGLDisplay::new(gbm)}?,None)
    };
    let context=EGLContext::new(&display)?;
    let mut renderer=unsafe {GlesRenderer::new(context)}?;
    let formats=melania_native::native_client_dmabuf::client_import_formats(&renderer);
    if formats.is_empty() {
        return Err("real libseat GPU advertises no supported packed-RGB DMA-BUF import formats".into());
    }
    if let Some(mut allocator)=probe_allocator {
        let fresh=allocator.create_buffer(64,64,Fourcc::Xrgb8888,&[Modifier::Linear])?;
        let texture=melania_native::native_client_dmabuf::import_client_dmabuf(&mut renderer,&fresh)?;
        if texture.width()!=64 || texture.height()!=64 {
            return Err("fresh DMA-BUF EGL import returned different dimensions".into());
        }
    }
    melania_native::native_drm_master::verify_drm_master(owner.live_fd()?.as_fd())?;
    Ok((renderer,formats))
}

/// Revalidate the live lease after calloop dispatch and before consuming a
/// kernel presentation receipt, including during signal-triggered teardown.
fn verify_live_presentation(
    state: &mut BridgeState,
    owner: Option<&OwnedSeatCard>,
) -> Result<(), Box<dyn Error>> {
    if state.native_presentation_guard.permanently_revoked() {
        return Err("native QEMU bridge stopped: libseat paused or DRM hotplug; safe revalidation unavailable".into());
    }
    // udev may lag node replacement. Check both the actual FD and its path.
    if let Some(owner) = owner {
        if let Err(error) = owner.live_fd() {
            state.native_presentation_guard.revoke();
            revoke_wayland_input_for_lost_seat(state);
            revoke_client_dmabuf_gpu(state);
            return Err(format!("native KMS DRM identity revoked: {error}").into());
        }
    }
    Ok(())
}

type VtRoute = (
    melania_native::native_output_topology::NativeOutputTopology,
    Vec<melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
);

/// Borrow the registered FD without constructing a DrmDeviceFd wrapper,
/// which can take/drop master. This route check never changes KMS state.
fn read_vt_route(owner:&OwnedSeatCard)->Result<VtRoute,Box<dyn Error>> {
    let route=read_seat_route(owner)?;
    route.0.single_active()?;
    Ok(route)
}

fn read_seat_route(owner:&OwnedSeatCard)->Result<VtRoute,Box<dyn Error>> {
    use std::os::fd::{AsFd,BorrowedFd};
    struct Readback<'a>(&'a OwnedFd);
    impl AsFd for Readback<'_> {
        fn as_fd(&self)->BorrowedFd<'_> {self.0.as_fd()}
    }
    impl drm::Device for Readback<'_> {}
    impl drm::control::Device for Readback<'_> {}
    let fd=owner.live_fd()?;
    melania_native::native_drm_master::verify_drm_master(fd.as_fd())?;
    let route=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&Readback(fd))?;
    melania_native::native_drm_master::verify_drm_master(fd.as_fd())?;
    Ok(route)
}

/// Resources that belong to one rendering transport generation. Build them
/// completely before installing any of them in the Wayland bridge.
#[derive(Debug)]
enum EmbeddedKmsFailure { DrmMasterRevoked, Other(String) }

impl EmbeddedKmsFailure {
    fn from_error(error:Box<dyn Error>)->Self {
        if melania_native::native_drm_master::drm_master_revoked(error.as_ref()) {
            Self::DrmMasterRevoked
        } else {
            Self::Other(error.to_string())
        }
    }
}

impl std::fmt::Display for EmbeddedKmsFailure {
    fn fmt(&self,f:&mut std::fmt::Formatter<'_>)->std::fmt::Result {
        match self {
            Self::DrmMasterRevoked=>f.write_str("native KMS DRM master revoked"),
            Self::Other(error)=>f.write_str(error),
        }
    }
}

type LiveLockSender=std::sync::mpsc::SyncSender<melania_native::session_lock::QemuLockReviewRequest>;
type EmbeddedKmsJoin = std::thread::JoinHandle<Result<(),EmbeddedKmsFailure>>;
struct StagedEmbeddedKms {
    worker: ContinuousKmsWorker,
    presenter: EmbeddedKmsJoin,
    gpu_sender: Option<std::sync::mpsc::SyncSender<
        melania_native::continuous_kms_stream::DirectGpuFrame>>,
    live_lock:Option<LiveLockSender>,
}

/// The same startup primitive can be used after acquiring a new lease.
/// On a failed thread launch, drop the transport locally; the caller
/// still owns the original lease and is responsible for closing it.
fn stage_embedded_kms(
    owner:&OwnedSeatCard,
    direct_gpu:bool,
    recovery:&melania_native::retained_gpu_layout::SharedShmRecovery,
    hold_second_vt_ack:bool,
    expect_shm_replay:bool,
    mode_receipts:Option<melania_native::native_mode_preview::QemuModeReceiptSender>,
    sleep_restore:Option<QemuSleepRestoreProof>,
)->Result<StagedEmbeddedKms,Box<dyn Error>> {
    let presenter_fd=owner.duplicate_live_fd()?;
    let (sender,receiver)=UnixStream::pair()?;
    sender.set_read_timeout(Some(Duration::from_secs(if hold_second_vt_ack {16} else {8})))?;
    sender.set_write_timeout(Some(Duration::from_secs(7)))?;
    let thread=std::thread::Builder::new().name("melania-kms-presenter".into());
    let card=std::fs::File::from(presenter_fd);
    if direct_gpu {
        let (gpu_tx,gpu_rx)=std::sync::mpsc::sync_channel(1);
        let worker=ContinuousKmsWorker::spawn_direct(sender)?;
        let worker_recovery=recovery.clone();
        let presenter=thread.spawn(move || {
            qemu_continuous_receiver::run_embedded_direct(receiver,card,gpu_rx,worker_recovery,expect_shm_replay,mode_receipts,sleep_restore)
                .map_err(EmbeddedKmsFailure::from_error)
        })?;
        Ok(StagedEmbeddedKms{worker,presenter,gpu_sender:Some(gpu_tx),live_lock:None})
    } else {
        let worker=ContinuousKmsWorker::spawn(sender)?;
        let presenter=thread.spawn(move || {
            let result=if hold_second_vt_ack {
                qemu_continuous_receiver::run_embedded_vt_ack_barrier(receiver,card)
            } else {
                qemu_continuous_receiver::run_embedded(receiver,card)
            };
            result.map_err(EmbeddedKmsFailure::from_error)
        })?;
        Ok(StagedEmbeddedKms{worker,presenter,gpu_sender:None,live_lock:None})
    }
}

type LiveMultiModeNotice=melania_native::native_gbm_scanout::QemuLiveModeNotice;
type LiveMultiModeEvent=melania_native::native_gbm_scanout::QemuLiveModeEvent;
type LiveMultiModeReceiver=std::sync::mpsc::Receiver<LiveMultiModeEvent>;

// Exact translated no-detach opt-ins. This can only extend the mailbox
// wait; worker admission and both real scanout receipts still gate readiness.
const TRANSLATED_STARTUP_REQUIRED:[&str;7]=[
    "MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
    "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN",
];
const TRANSLATED_STARTUP_FORBIDDEN:[&str;10]=[
    "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH",
    "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
    "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED",
    "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT",
    "MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP",
    "MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT",
    "MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE",
    "MELANIA_NATIVE_XWAYLAND",
];

// A launcher label changes only the private QEMU mailbox budget, and
// only when it matches the already admitted worker lane.
fn exact_qemu_startup_diagnostic(
    label:Option<&str>,protected_dual:bool,translated_exclusive:bool,
    enabled:impl Fn(&str)->bool,
)->bool {
    let detach=enabled("MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH");
    let mixed=enabled("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE");
    let preview=enabled("MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW");
    match label {
        Some("translated-preview-revert")=>!protected_dual && translated_exclusive &&
            TRANSLATED_STARTUP_REQUIRED.into_iter().all(enabled),
        Some("preview-hot-unplug")=>!protected_dual && detach && !preview && !mixed &&
            !enabled("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR"),
        Some("gtk-half-turn-mixed-keep")=>!protected_dual && !detach && mixed && preview &&
            enabled("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN"),
        Some("retained-dual-redraw")=>protected_dual &&
            !enabled("MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT") &&
            ["MELANIA_NATIVE_QEMU_DUAL_RETAINED_PAM","MELANIA_NATIVE_QEMU_DUAL_REPLAY",
             "MELANIA_NATIVE_QEMU_DUAL_REPLAY_INPUT","MELANIA_NATIVE_QEMU_DUAL_REPLAY_REDRAW"]
                .into_iter().all(enabled),
        _=>false,
    }
}

// The plain GTK 180-degree revert/rearm launcher is not the mixed-density
// Keep fixture. Its witness flags are consumed only for this boot mailbox.
const GTK_PLAIN_HALF_TURN_REVERT_STARTUP_REQUIRED: [&str; 7] = [
    "MELANIA_NATIVE_QEMU_GTK_HALF_TURN_REVERT_STARTUP",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
    "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
    "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN",
];
const GTK_PLAIN_HALF_TURN_REVERT_STARTUP_EXTRA_FORBIDDEN: [&str; 4] = [
    "MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH",
    "MELANIA_NATIVE_QEMU_GTK_KEEP_FOLLOWUP_STARTUP",
    "MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP",
    "MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT",
];

fn exact_gtk_plain_half_turn_revert_startup(
    label: Option<&str>,
    unprotected: bool,
    enabled: impl Fn(&str) -> bool,
    absent: impl Fn(&str) -> bool,
) -> bool {
    label == Some("gtk-half-turn-revert")
        && unprotected
        && GTK_PLAIN_HALF_TURN_REVERT_STARTUP_REQUIRED.into_iter().all(enabled)
        && TRANSLATED_STARTUP_FORBIDDEN.into_iter()
            .chain(GTK_PLAIN_HALF_TURN_REVERT_STARTUP_EXTRA_FORBIDDEN)
            .all(absent)
}

fn qemu_startup_budget(extended:bool,fresh:bool)->Duration {
    Duration::from_secs(if fresh {32} else if extended {16} else {8})
}

fn finish_failed_qemu_startup<E:std::fmt::Display>(
    wait_error:std::sync::mpsc::RecvTimeoutError,cleanup:std::thread::Result<Result<(),E>>,
)->String {
    let reason=match wait_error {
        std::sync::mpsc::RecvTimeoutError::Timeout=>"timed out",
        std::sync::mpsc::RecvTimeoutError::Disconnected=>"startup mailbox disconnected",
    };
    let startup=format!("multihead compositor did not receive the verified startup receipt: {reason}");
    match cleanup {
        Ok(Err(failure))=>format!("{startup}; worker result during shutdown: {failure}"),
        Ok(Ok(()))=>startup,
        Err(_)=>format!("{startup}; worker panicked during shutdown"),
    }
}

#[cfg(test)]
mod qemu_startup_mailbox_tests {
    use super::*;
    #[test]
    fn exact_opt_in_and_fixed_bounds() {
        let detach=|f:&str|f=="MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH";
        assert!(!exact_qemu_startup_diagnostic(None,false,false,detach));
        assert!(!exact_qemu_startup_diagnostic(Some("unknown"),false,false,detach));
        assert!(!exact_qemu_startup_diagnostic(Some("preview-hot-unplug"),false,false,|_|false));
        assert!(!exact_qemu_startup_diagnostic(Some("preview-hot-unplug"),true,false,detach));
        let diagnostic=exact_qemu_startup_diagnostic(Some("preview-hot-unplug"),false,false,detach);
        assert!(diagnostic);
        assert!(!exact_qemu_startup_diagnostic(Some("preview-hot-unplug"),false,false,
            |f|detach(f)||f=="MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR"));
        let gtk=|f:&str|matches!(f,"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE"|
            "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW"|"MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN");
        assert!(exact_qemu_startup_diagnostic(Some("gtk-half-turn-mixed-keep"),false,false,gtk));
        assert!(!exact_qemu_startup_diagnostic(Some("gtk-half-turn-mixed-keep"),false,false,
            |f|gtk(f)&&f!="MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE"));
        let redraw=|f:&str|matches!(f,"MELANIA_NATIVE_QEMU_DUAL_RETAINED_PAM"|
            "MELANIA_NATIVE_QEMU_DUAL_REPLAY"|"MELANIA_NATIVE_QEMU_DUAL_REPLAY_INPUT"|
            "MELANIA_NATIVE_QEMU_DUAL_REPLAY_REDRAW");
        assert!(exact_qemu_startup_diagnostic(Some("retained-dual-redraw"),true,false,redraw));
        assert!(!exact_qemu_startup_diagnostic(Some("retained-dual-redraw"),false,false,redraw));
        assert!(!exact_qemu_startup_diagnostic(Some("retained-dual-redraw"),true,false,
            |f|redraw(f)||f=="MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT"));
        assert_eq!(qemu_startup_budget(false,false),Duration::from_secs(8));
        assert_eq!(qemu_startup_budget(diagnostic,false),Duration::from_secs(16));
        assert_eq!(qemu_startup_budget(false,true),Duration::from_secs(32));
    }
    #[test]
    fn translated_label_requires_exclusive_fixture_and_every_exact_flag() {
        let label=Some("translated-preview-revert");
        let all=|flag:&str|TRANSLATED_STARTUP_REQUIRED.contains(&flag);
        let hit=exact_qemu_startup_diagnostic(label,false,true,all);
        assert!(hit);
        assert_eq!(qemu_startup_budget(hit,false),Duration::from_secs(16));
        assert!(!exact_qemu_startup_diagnostic(None,false,true,all));
        assert!(!exact_qemu_startup_diagnostic(Some("translated-preview-revert-extra"),false,true,all));
        assert!(!exact_qemu_startup_diagnostic(label,true,true,all));
        assert!(!exact_qemu_startup_diagnostic(label,false,false,all));
        for removed in TRANSLATED_STARTUP_REQUIRED {
            assert!(!exact_qemu_startup_diagnostic(label,false,true,|flag|all(flag)&&flag!=removed));
        }
    }
    #[test]
    fn plain_gtk_half_turn_revert_matches_only_exact_unscaled_launcher() {
        let label = Some("gtk-half-turn-revert");
        let all = |flag: &str| GTK_PLAIN_HALF_TURN_REVERT_STARTUP_REQUIRED.contains(&flag);
        let hit = exact_gtk_plain_half_turn_revert_startup(label, true, all, |_| true);
        assert!(hit);
        assert_eq!(qemu_startup_budget(hit, false), Duration::from_secs(16));
        for unrelated in [None, Some("gtk-half-turn-revert-extra"), Some("gtk-half-turn-mixed-keep")] {
            let denied = exact_gtk_plain_half_turn_revert_startup(unrelated, true, all, |_| true);
            assert!(!denied);
            assert_eq!(qemu_startup_budget(denied, false), Duration::from_secs(8));
        }
        assert!(!exact_gtk_plain_half_turn_revert_startup(label, false, all, |_| true));
        for missing in GTK_PLAIN_HALF_TURN_REVERT_STARTUP_REQUIRED {
            assert!(!exact_gtk_plain_half_turn_revert_startup(label, true, |flag| all(flag) && flag != missing, |_| true));
        }
        for incompatible in TRANSLATED_STARTUP_FORBIDDEN.into_iter()
            .chain(GTK_PLAIN_HALF_TURN_REVERT_STARTUP_EXTRA_FORBIDDEN) {
            assert!(!exact_gtk_plain_half_turn_revert_startup(label, true, all, |flag| flag != incompatible));
        }
    }

    #[test]
    fn late_ready_stays_terminal_and_cleanup_error_is_reported() {
        let (sender,receiver)=std::sync::mpsc::sync_channel(1);
        let expired=receiver.recv_timeout(Duration::ZERO).unwrap_err();
        sender.send(()).unwrap();
        assert!(finish_failed_qemu_startup(expired,Ok(Ok::<_,&str>(()))).contains("timed out"));
        let combined=finish_failed_qemu_startup(expired,Ok(Err("rollback failed")));
        assert!(combined.contains("timed out") && combined.contains("rollback failed"));
        let disconnected=finish_failed_qemu_startup(std::sync::mpsc::RecvTimeoutError::Disconnected,
            Ok(Err("worker never reached readiness")));
        assert!(disconnected.contains("disconnected") && disconnected.contains("never reached readiness"));
    }
}

fn stage_embedded_multi_shm(
    owner:&OwnedSeatCard,card_path:&Path,epoch:PresentationToken,disposable_input_startup:bool,
    retirement:Option<QemuSleepRestoreProof>,
    retained_sleep:Option<melania_native::retained_gpu_layout::SharedShmRecovery>,
)->Result<(StagedEmbeddedKms,melania_native::native_gbm_scanout::QemuMultiShmReady,LiveMultiModeReceiver),Box<dyn Error>> {
    // Only the disposable protected fresh-import lane gets more TCG
    // startup time. The presenter still owes both real DRM receipts.
    let slower_qemu_fresh_import=retirement.is_some() && retained_sleep.is_some() &&
        std::env::var("MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    // Only the explicitly opted-in rotated departing-head fixture needs
    // extra TCG startup scheduling time. Its real scanout proof is unchanged.
    let rotated_withdrawal_startup=retirement.is_none() && retained_sleep.is_none() && [
        "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH",
        "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
        "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED",
        "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN",
    ].into_iter().all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"));
    // The Settings keep-then-restore fixture also starts under TCG. Its
    // extra mailbox budget is private and does not authorize either preview.
    let gtk_keep_followup_startup=retirement.is_none() && retained_sleep.is_none() && [
        "MELANIA_NATIVE_QEMU_GTK_KEEP_FOLLOWUP_STARTUP",
        "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
        "MELANIA_NATIVE_QEMU_REARM_AFTER_KEEP",
    ].into_iter().all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"));
    // Existing Settings secondary-only VM uses the same boot mailbox.
    // Grant no additional time to either the active preview or the seat.
    let gtk_secondary_startup=retirement.is_none() && retained_sleep.is_none() && [
        "MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP",
        "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW",
        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
    ].into_iter().all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"));
    // Right 150% disappears; neither the rotated nor the left-150%
    // diagnostic can select this separately opted-in startup allowance.
    let mixed_survivor_startup=retirement.is_none() && retained_sleep.is_none() && [
        "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_MIXED_STARTUP",
        "MELANIA_NATIVE_QEMU_PREVIEW_LOSS_REAL_DETACH",
        "MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE",
        "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
    ].into_iter().all(|flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU")) &&
        std::env::var_os("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED").is_none() &&
        std::env::var_os("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").is_none();
    let presenter_fd=owner.duplicate_live_fd()?;
    let identity_fd=owner.duplicate_live_fd()?;
    let identity=owner.identity();
    let path=card_path.to_owned();
    let (sender,receiver)=UnixStream::pair()?;
    sender.set_read_timeout(Some(Duration::from_secs(8)))?;
    sender.set_write_timeout(Some(Duration::from_secs(7)))?;
    let (gpu_tx,gpu_rx)=std::sync::mpsc::sync_channel(1);
    let (ready_tx,ready_rx)=std::sync::mpsc::sync_channel(1);
    let (mode_tx,mode_rx)=std::sync::mpsc::sync_channel(1);
    let (lock_tx,lock_rx)=match std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref() {
        Err(std::env::VarError::NotPresent)=>(None,None),
        Ok("YES_DISPOSABLE_QEMU")=>{
            let (tx,rx)=std::sync::mpsc::sync_channel(1);
            (Some(tx),Some(rx))
        },
        _=>return Err("invalid isolated live lock hold opt-in".into()),
    };
    let gtk_plain_revert_startup=exact_gtk_plain_half_turn_revert_startup(
        std::env::var("MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC").ok().as_deref(),
        retirement.is_none() && retained_sleep.is_none(),
        |flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"),
        |flag|std::env::var_os(flag).is_none(),
    );
    let diagnostic=exact_qemu_startup_diagnostic(
        std::env::var("MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_DIAGNOSTIC").ok().as_deref(),
        retirement.is_some() && retained_sleep.is_some(),
        retirement.is_none() && retained_sleep.is_none() &&
            TRANSLATED_STARTUP_FORBIDDEN.into_iter().all(|flag|std::env::var_os(flag).is_none()),
        |flag|std::env::var(flag).as_deref()==Ok("YES_DISPOSABLE_QEMU"),
    ) || gtk_plain_revert_startup;
    // Keep timing evidence in every invocation of this QEMU-only worker,
    // including the ordinary eight-second lane. Do not change any budget.
    let startup_clock=Some(Instant::now());
    let worker=ContinuousKmsWorker::spawn_direct(sender)?;
    let presenter=std::thread::Builder::new().name("melania-kms-multi-shm".into()).spawn(move || {
        let card=DrmDeviceFd::new(DeviceFd::from(presenter_fd));
        melania_native::native_gbm_scanout::run_qemu_multi_shm_worker(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),retirement,retained_sleep,startup_clock,lock_rx,||
            melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                &path,&identity_fd,Some(identity)).map(|_|()))
            .map_err(EmbeddedKmsFailure::from_error)
    })?;
    // TCG can spend more than eight seconds rendering the live portrait
    // startup spares. Only dedicated input/rotation diagnostics get extra time;
    // no outputs or input are exposed until both real DRM receipts arrive.
    let startup_budget=qemu_startup_budget(
        diagnostic || disposable_input_startup || rotated_withdrawal_startup || gtk_keep_followup_startup ||
        gtk_secondary_startup || mixed_survivor_startup,slower_qemu_fresh_import,
    );
    if slower_qemu_fresh_import {
        println!("MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT_STARTUP_BUDGET_SECONDS={}",startup_budget.as_secs());
    }
    let mailbox_started=Instant::now();
    if rotated_withdrawal_startup {
        println!("MELANIA_NATIVE_QEMU_ROTATED_WITHDRAWAL_STARTUP_BOUND_SECONDS={}",startup_budget.as_secs());
    }
    if mixed_survivor_startup {
        println!("MELANIA_NATIVE_QEMU_MIXED_SURVIVOR_STARTUP_BOUND_SECONDS={}",startup_budget.as_secs());
    }
    match ready_rx.recv_timeout(startup_budget) {
        Ok(ready)=>{
            if let Some(clock)=startup_clock {
                println!("MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_RECEIVED_MS={} budget_ms={}",clock.elapsed().as_millis(),startup_budget.as_millis());
            }
            if mixed_survivor_startup {
                println!("MELANIA_NATIVE_QEMU_MIXED_SURVIVOR_STARTUP_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            if gtk_secondary_startup {
                println!("MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            if gtk_keep_followup_startup {
                println!("MELANIA_NATIVE_QEMU_GTK_KEEP_FOLLOWUP_STARTUP_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            if rotated_withdrawal_startup {
                println!("MELANIA_NATIVE_QEMU_ROTATED_WITHDRAWAL_STARTUP_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            Ok((StagedEmbeddedKms{worker,presenter,gpu_sender:Some(gpu_tx),live_lock:lock_tx},ready,mode_rx))
        },
        Err(error)=>{
            if let Some(clock)=startup_clock {
                println!("MELANIA_NATIVE_QEMU_STARTUP_MAILBOX_TERMINAL_MS={} budget_ms={} reason={error:?}",clock.elapsed().as_millis(),startup_budget.as_millis());
            }
            if mixed_survivor_startup {
                println!("MELANIA_NATIVE_QEMU_MIXED_SURVIVOR_STARTUP_NO_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            if rotated_withdrawal_startup {
                println!("MELANIA_NATIVE_QEMU_ROTATED_WITHDRAWAL_STARTUP_NO_READY_MS={}",mailbox_started.elapsed().as_millis());
            }
            drop(gpu_tx);
            drop(worker);
            // A racing send can finish normally while console restore executes.
            // There is no second receive and this branch cannot publish.
            let cleanup=presenter.join();
            drop(ready_rx);
            Err(finish_failed_qemu_startup(error,cleanup).into())
        }
    }
}

/// Private packaged startup stage. Failures close both transport channels,
/// retire the worker, and leave the original libseat card with its owner.
/// The shell source becomes available only with the verified GPU receipt
/// and a second check of the same packaged login. This is not a DM entry.
#[allow(dead_code)]
// Use only the admitted ordinary keymap. Never derive the protected
// editor's layout from Wayland client state or a fixture environment flag.
fn installed_lock_supported_layout()->Option<String>{
    let layout=match std::env::var("XKB_DEFAULT_LAYOUT") {
        Ok(layout)=>layout,
        Err(std::env::VarError::NotPresent)=>"us".to_owned(),
        Err(std::env::VarError::NotUnicode(_))=>return None,
    };
    if !matches!(layout.as_str(),"us"|"it") || ["XKB_DEFAULT_VARIANT","XKB_DEFAULT_OPTIONS",
        "XKB_DEFAULT_RULES","XKB_DEFAULT_MODEL","XKB_CONFIG_ROOT","XKB_CONFIG_EXTRA_PATH",
        "XKB_CONFIG_VERSIONED_EXTENSIONS_PATH"].into_iter().any(|name|
            std::env::var_os(name).is_some_and(|value|!value.is_empty())) ||
        !melania_native::session_lock::InstalledSessionLockController::policy_ready() {
        return None;
    }
    Some(layout)
}

fn stage_installed_shm_backend<'a>(
    owner:&OwnedSeatCard, card_path:&Path, seat_name:&str, epoch:PresentationToken,
    package:&'a native_shell_child::PackagedShell,
    display_preview:bool,mixed_scale_fixture:bool,
    connector_reprobe:std::sync::Arc<std::sync::atomic::AtomicU64>,
)->Result<(StagedEmbeddedKms,melania_native::native_gbm_scanout::QemuMultiShmReady,
    native_shell_child::ShellSource<'a>,Option<(melania_native::session_lock::InstalledSessionLockController,String)>,
    Option<std::sync::mpsc::Receiver<LiveMultiModeEvent>>,
    Option<std::sync::mpsc::SyncSender<melania_native::native_gbm_scanout::InstalledScaleRequest>>),Box<dyn Error>> {
    package.check_renderer_seat(seat_name)?;
    let presenter_fd=owner.duplicate_live_fd()?;
    let identity_fd=owner.duplicate_live_fd()?;
    let identity=owner.identity();
    let path=card_path.to_owned();
    let (sender,receiver)=UnixStream::pair()?;
    sender.set_read_timeout(Some(Duration::from_secs(8)))?;
    sender.set_write_timeout(Some(Duration::from_secs(7)))?;
    let (gpu_tx,gpu_rx)=std::sync::mpsc::sync_channel(1);
    let (ready_tx,ready_rx)=std::sync::mpsc::sync_channel(1);
    let (mode_tx,mode_rx)=std::sync::mpsc::sync_channel(1);
    let (scale_tx,scale_rx)=std::sync::mpsc::sync_channel(1);
    let lock_layout=installed_lock_supported_layout();
    let combined=display_preview && !mixed_scale_fixture &&
        melania_native::native_gbm_scanout::installed_display_lock_vm_opt_in();
    if combined && lock_layout.is_none() {
        return Err("combined VM proof requires real installed PAM protection".into());
    }
    if display_preview && lock_layout.is_some() && !combined {
        return Err("isolated mixed-scale proof does not admit the untested protected wake path".into());
    }
    let (controller,endpoint)=if let Some(layout)=lock_layout {
        let (controller,endpoint)=melania_native::session_lock::InstalledSessionLockController::pair();
        (Some((controller,layout)),Some(endpoint))
    } else {(None,None)};
    let worker=ContinuousKmsWorker::spawn_direct(sender)?;
    let presenter=std::thread::Builder::new().name("melania-installed-kms".into()).spawn(move || {
        use melania_native::native_gbm_scanout::{
            run_verified_installed_shm_worker,run_verified_installed_shm_with_lock_endpoint,
            run_verified_installed_mixed_scale_worker,run_verified_installed_generic_display_worker,
            run_verified_installed_generic_display_worker_with_lock,
        };
        let card=DrmDeviceFd::new(DeviceFd::from(presenter_fd));
        let guard=||melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
            &path,&identity_fd,Some(identity)).map(|_|());
        let result=if mixed_scale_fixture {
            run_verified_installed_mixed_scale_worker(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),scale_rx,guard)
        } else if display_preview {
            if let Some(endpoint)=endpoint {
                run_verified_installed_generic_display_worker_with_lock(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),
                    scale_rx,connector_reprobe,endpoint,guard)
            } else {
                run_verified_installed_generic_display_worker(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),scale_rx,connector_reprobe,guard)
            }
        } else if let Some(endpoint)=endpoint {
            run_verified_installed_shm_with_lock_endpoint(
                receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),endpoint,guard)
        } else {
            run_verified_installed_shm_worker(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),guard)
        };
        result.map_err(EmbeddedKmsFailure::from_error)
    })?;
    let ready=(||->Result<_,Box<dyn Error>>{
        // The isolated mixed VM first performs two complete real
        // four-CRTC-event repaint cohorts in addition to normal startup.
        // On concurrent TCG runners the original eight-second aggregate
        // mailbox expired after those verified flips but before Ready.
        // Keep ordinary login at 8s and all individual flip deadlines,
        // seat checks and independent readback unchanged.
        let startup_budget=Duration::from_secs(if mixed_scale_fixture {16}else{8});
        let started=Instant::now();
        let ready=ready_rx.recv_timeout(startup_budget)?;
        if mixed_scale_fixture {
            println!("MELANIA_NATIVE_INSTALLED_MIXED_SCALE_STARTUP_READY elapsed_ms={} budget_ms={}",
                started.elapsed().as_millis(),startup_budget.as_millis());
        }
        package.check_renderer_seat(seat_name)?;
        // No fixture preview, even if a future worker erroneously reports
        // one. No shell is admitted against invalid or empty geometry.
        if ready.projections.is_empty() || ready.isolated_refresh_routing.is_some() ||
            ready.live_half_turn_connector.is_some() || ready.live_portrait_connector.is_some() {
            return Err("installed renderer reported an inadmissible startup receipt".into());
        }
        let mut heads=ready.projections.iter().map(|p|p.desktop_head()).collect::<Vec<_>>();
        heads.sort_unstable_by_key(|head|head.logical_x);
        if mixed_scale_fixture {
            let [left,right]=heads.as_slice() else {return Err("mixed-scale receipt lacks two acquired outputs".into());};
            // Recompute the workspace from the worker-reported real
            // projections, independently of its claimed viewport. The
            // full-height primary remains drawable at mixed densities.
            let logical=heads.iter().map(|head|head.logical_rect().ok_or("invalid mixed-scale boot rectangle"))
                .collect::<Result<Vec<_>,_>>()?;
            let expected_viewport=GpuViewport::for_installed_horizontal_heads(&logical)?;
            if (left.logical_x,left.logical_y,left.physical_width,left.physical_height,left.scale.numerator())
                !=(0,0,1280,800,120) ||
                (right.logical_x,right.logical_y,right.physical_width,right.physical_height,right.scale.numerator())
                !=(1280,0,1024,768,180) || expected_viewport.size()!=(1963,800) ||
                ready.viewport!=expected_viewport ||
                ready.projections.iter().any(|p|p.orientation()!=
                    melania_native::native_mode_preview::OutputOrientation::Normal) {
                return Err("mixed-scale receipt did not match the typed boot cohort".into());
            }
            use std::os::fd::AsFd;
            let proof=ready.installed_scale_roundtrip.as_ref()
                .ok_or("installed scale startup omitted the real repaint proof")?;
            let fd=owner.live_fd()?;
            proof.verify_live_scanout(fd.as_fd(),epoch,&ready.projections)?;
            package.check_renderer_seat(seat_name)?;
            println!("MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_BRIDGE_VERIFIED=true");
            println!("MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_CONFIRMED=120,180");
            println!("MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_VIEWPORT={}x{}",expected_viewport.size().0,expected_viewport.size().1);
        } else if display_preview {
            let [left,right]=heads.as_slice() else {return Err("generic installed display has no original two-head cohort".into());};
            let logical=heads.iter().map(|head|head.logical_rect().ok_or("invalid ordinary display rectangle"))
                .collect::<Result<Vec<_>,_>>()?;
            let viewport=GpuViewport::for_installed_horizontal_heads(&logical)?;
            if left.logical_x!=0 || left.logical_y!=0 || right.logical_y!=0 ||
                i64::from(right.logical_x)!=i64::from(left.logical_rect().ok_or("invalid primary extent")?.width) ||
                heads.iter().any(|head|head.scale.numerator()!=120) || viewport!=ready.viewport ||
                ready.projections.iter().any(|p|p.orientation()!=melania_native::native_mode_preview::OutputOrientation::Normal) {
                return Err("generic installed display lost its actual ordinary startup geometry".into());
            }
            use std::os::fd::AsFd;
            let proof=ready.installed_scale_roundtrip.as_ref().ok_or("missing actual ordinary boot scanout proof")?;
            if proof.verified_receipts().len()!=2 {return Err("ordinary display control omitted original KMS receipts".into());}
            let fd=owner.live_fd()?;
            proof.verify_live_scanout(fd.as_fd(),epoch,&ready.projections)?;
            package.check_renderer_seat(seat_name)?;
            println!("MELANIA_NATIVE_INSTALLED_GENERIC_DISPLAY_BRIDGE_VERIFIED=true");
        } else if ready.installed_scale_roundtrip.is_some() ||
            heads.iter().any(|head|head.scale.numerator()!=120) {
            return Err("ordinary packaged startup cannot silently adopt a test scale".into());
        }
        Ok(ready)
    })();
    match ready {
        Ok(ready)=>Ok((StagedEmbeddedKms{worker,presenter,gpu_sender:Some(gpu_tx),live_lock:None},
            ready,native_shell_child::ShellSource::VerifiedPackage(package),controller,display_preview.then_some(mode_rx),
            display_preview.then_some(scale_tx))),
        Err(error)=>{
            drop(gpu_tx);
            drop(worker);
            let cleanup=presenter.join();
            drop(ready_rx);
            match cleanup {
                Ok(Ok(()))=>Err(error),
                Ok(Err(cleanup))=>Err(format!("{error}; installed renderer rollback: {cleanup}").into()),
                Err(_)=>Err(format!("{error}; installed renderer rollback thread panicked").into()),
            }
        },
    }
}

/// A separate Linux PM witness for short suspend intervals. Absence of
/// the kernel attribute is not treated as either zero or a successful wake.
fn installed_kernel_suspend_count()->Option<u64> {
    let count=fs::read_to_string("/sys/power/suspend_stats/success").ok()?;
    count.trim().parse().ok()
}

fn installed_completed_one_suspend(before:Option<u64>,after:Option<u64>)->bool {
    before.zip(after).is_some_and(|(before,after)|before.checked_add(1)==Some(after))
}

#[cfg(test)]
#[test]
fn installed_suspend_counter_refuses_missing_unchanged_or_reset_values() {
    assert!(installed_completed_one_suspend(Some(3),Some(4)));
    for (before,after) in [(None,Some(1)),(Some(0),None),(Some(3),Some(3)),
        (Some(3),Some(5)),(Some(3),Some(0)),(Some(u64::MAX),Some(0))] {
        assert!(!installed_completed_one_suspend(before,after));
    }
}

type InstalledWakeReview=std::sync::mpsc::SyncSender<
    melania_native::session_lock::InstalledWakePromptCommand>;

type InstalledWakeController=melania_native::session_lock::InstalledSessionLockController;
type InstalledWakePromotion=(
    melania_native::session_lock::StagedInstalledWakePromotion,
    melania_native::session_lock::InstalledWakeNormalReady,
);

struct InstalledWakeDisplayChannels {
    modes:std::sync::mpsc::Receiver<LiveMultiModeEvent>,
    requests:std::sync::mpsc::SyncSender<melania_native::native_gbm_scanout::InstalledScaleRequest>,
    publication:std::sync::mpsc::Receiver<melania_native::native_gbm_scanout::InstalledDisplayWakePublication>,
}

fn installed_same_console_modes(before:&VtRoute,after:&VtRoute)->bool {
    use melania_native::native_output_topology::verify_restored_output_timings;
    before.0.active.len()==2 && after.0.active.len()==2 &&
        verify_restored_output_timings(&before.1,&after.1).is_ok() &&
        before.0.active.iter().all(|route|after.0.active.iter().filter(|live|
            (live.connector,live.crtc,live.original_encoder,live.width,live.height)==
            (route.connector,route.crtc,route.original_encoder,route.width,route.height)).count()==1)
}

/// The worker initially accepts only protected wake commands. Its frame and
/// ordinary lock/display endpoints are kept private until publication succeeds.
fn stage_installed_protected_wake(
    owner:&OwnedSeatCard,path:&Path,epoch:PresentationToken,baseline:VtRoute,primary:u32,
    display:Option<(melania_native::output_scale::InstalledDisplayResumeSeed,
        std::sync::Arc<std::sync::atomic::AtomicU64>)>,
)->Result<(StagedEmbeddedKms,usize,InstalledWakeReview,InstalledWakeController,
    Option<InstalledWakeDisplayChannels>),Box<dyn Error>> {
    let presenter_fd=owner.duplicate_live_fd()?;
    let identity_fd=owner.duplicate_live_fd()?;
    let identity=owner.identity();
    let path=path.to_owned();
    let (sender,receiver)=UnixStream::pair()?;
    sender.set_read_timeout(Some(Duration::from_secs(8)))?;
    sender.set_write_timeout(Some(Duration::from_secs(7)))?;
    let (gpu_tx,gpu_rx)=std::sync::mpsc::sync_channel(1);
    let (controller,endpoint)=InstalledWakeController::pair();
    let (ready_tx,ready_rx)=std::sync::mpsc::sync_channel(1);
    let (mode_tx,mode_rx)=std::sync::mpsc::sync_channel(1);
    let (request_tx,request_rx)=std::sync::mpsc::sync_channel(1);
    let (publication_tx,publication_rx)=std::sync::mpsc::sync_channel(1);
    let display_enabled=display.is_some();
    let worker=ContinuousKmsWorker::spawn_direct(sender)?;
    let (wake_tx,wake_rx)=std::sync::mpsc::sync_channel(1);
    let (review_tx,review_rx)=std::sync::mpsc::sync_channel(1);
    let presenter=std::thread::Builder::new().name("melania-installed-black-wake".into())
        .spawn(move || {
            let card=DrmDeviceFd::new(DeviceFd::from(presenter_fd));
            let guard=||melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                &path,&identity_fd,Some(identity)).map(|_|());
            use melania_native::native_gbm_scanout::{
                run_installed_protected_wake,run_installed_protected_wake_with_display,InstalledDisplayWakeLane,
            };
            let expected=(baseline.0,baseline.1,primary,wake_tx,review_rx);
            let result=if let Some((seed,reprobe))=display {
                run_installed_protected_wake_with_display(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),
                    expected,endpoint,request_rx,reprobe,InstalledDisplayWakeLane{seed,published:publication_tx},guard)
            } else {
                run_installed_protected_wake(receiver,card,gpu_rx,ready_tx,(epoch,mode_tx),expected,endpoint,guard)
            };
            result.map_err(EmbeddedKmsFailure::from_error)
        })?;
    match ready_rx.recv_timeout(Duration::from_secs(8)) {
        Ok(ready) if !ready.projections.is_empty()=>{
            let outputs=ready.projections.len();
            if wake_rx.try_recv().is_ok_and(|coverage|coverage.matches(epoch,primary,outputs)) {
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_COVERAGE_RECEIVED=true");
                Ok((StagedEmbeddedKms{worker,presenter,gpu_sender:Some(gpu_tx),live_lock:None},
                    outputs,review_tx,controller,display_enabled.then_some(InstalledWakeDisplayChannels{
                        modes:mode_rx,requests:request_tx,publication:publication_rx})))
            } else {
                drop(worker);
                let _=presenter.join();
                Err("installed wake readiness had no matching coverage".into())
            }
        },
        failed=>{
            drop(worker);
            drop(ready_rx);
            let detail=match presenter.join() {
                Ok(Err(error))=>error.to_string(),
                Ok(Ok(())) if failed.is_err()=>"protected wake readiness expired".to_owned(),
                Ok(Ok(()))=>"protected wake had no output".to_owned(),
                Err(_)=>"protected wake renderer panicked".to_owned(),
            };
            Err(detail.into())
        },
    }
}

/// Monotonic preview identity over the compositor's same-seat lane.
#[derive(Default)]
struct LivePreviewRevision {
    settled:u64,
    active:Option<u64>,
    kept:bool,
}

impl LivePreviewRevision {
    fn accepts(&self,revision:u64,restored:bool,kept:bool)->bool {
        !self.kept && revision>self.settled && !(restored && kept) &&
            (if restored || kept {self.active==Some(revision)} else {self.active.is_none()})
    }

    fn record_verified(&mut self,revision:u64,restored:bool,kept:bool) {
        if restored || kept {
            self.settled=revision;
            self.active=None;
            self.kept=kept;
        } else {
            self.active=Some(revision);
        }
    }
    fn record_kept(&mut self,revision:u64,rearm:bool) {
        self.record_verified(revision,false,true);
        self.kept=!rearm;
    }

}

#[cfg(test)]
#[test]
fn live_display_rearm_require_new_revision_after_verified_restore() {
    let mut revision=LivePreviewRevision::default();
    assert!(!revision.accepts(0,false,false));
    assert!(revision.accepts(8,false,false));
    revision.record_verified(8,false,false);
    assert!(!revision.accepts(9,false,false));
    assert!(!revision.accepts(9,true,false));
    assert!(revision.accepts(8,true,false));
    revision.record_verified(8,true,false);
    assert!(!revision.accepts(8,false,false));
    assert!(!revision.accepts(8,false,true));
    assert!(revision.accepts(9,false,false));
    revision.record_verified(9,false,false);
    assert!(revision.accepts(9,false,true));
    revision.record_verified(9,false,true);
    assert!(!revision.accepts(10,false,false));
}

#[cfg(test)]
#[test]
fn live_display_keep_rearm_rejects_replayed_revision() {
    let mut revision=LivePreviewRevision::default();
    assert!(revision.accepts(1,false,false));
    revision.record_verified(1,false,false);
    assert!(revision.accepts(1,false,true));
    revision.record_kept(1,true);
    assert!(!revision.accepts(1,false,false));
    assert!(!revision.accepts(1,false,true));
    assert!(!revision.accepts(2,true,false));
    assert!(revision.accepts(2,false,false));
}

type LiveWaylandOutput=melania_native::native_gbm_scanout::QemuVerifiedOutput;
use melania_native::native_mode_preview::OutputOrientation as DisplayOrientation;

/// Our scanout projection rotates upright desktop pixels into the raw
/// framebuffer. Smithay output state uses surface rotation, the inverse
/// of the render/output transform (see OutputDamageTracker::render_output).
fn projection_output_transform(orientation:DisplayOrientation)->Transform {
    let toward_raw=match orientation {
        DisplayOrientation::Normal=>Transform::Normal,
        DisplayOrientation::Degrees90=>Transform::_90,
        DisplayOrientation::Degrees180=>Transform::_180,
        DisplayOrientation::Degrees270=>Transform::_270,
    };
    toward_raw.invert()
}

fn live_transform(orientation:DisplayOrientation,portrait:bool)->Option<Transform> {
    match (orientation,portrait) {
        (DisplayOrientation::Normal,_)|(DisplayOrientation::Degrees180,false)|
        (DisplayOrientation::Degrees90|DisplayOrientation::Degrees270,true)=>
            Some(projection_output_transform(orientation)),
        _=>None,
    }
}

#[test]
fn portrait_wire_transform_matches_smithays_inverse_render_convention() {
    use DisplayOrientation::*;
    use melania_native::output_scale::{OutputScale120,ScanoutProjection,ScaledOutput};
    use smithay::utils::{Physical,Size};
    let raw=ScaledOutput{id:43,logical_x:1280,logical_y:0,
        physical_width:1024,physical_height:768,scale:OutputScale120::new(180).unwrap()};
    for (angle,wire) in [(Degrees90,Transform::_270),(Degrees270,Transform::_90)] {
        assert_eq!(projection_output_transform(angle),wire);
        let mapping=ScanoutProjection::new(raw,angle).unwrap();
        let upright=mapping.desktop_head();
        let area:Size<f64,Physical>=(f64::from(upright.physical_width),f64::from(upright.physical_height)).into();
        for (x,y) in [(1320.25,37.5),(1699.0,562.75)] {
            let (ux,uy)=upright.physical_pointer(x,y).unwrap();
            let expected=wire.invert().transform_point_in((ux,uy).into(),&area);
            let actual=mapping.desktop_to_scanout(x,y).unwrap();
            assert!((actual.0-expected.x).abs()<1e-10 && (actual.1-expected.y).abs()<1e-10);
        }
    }
}

/// Compare complete connector-owned state by identity, not vector order.
fn equal_live_wayland_outputs(expected:&[LiveWaylandOutput],actual:&[LiveWaylandOutput])->bool {
    expected.len()==actual.len() &&
    expected.iter().all(|head|actual.iter().filter(|candidate|
        candidate.0.id==head.0.id).eq(std::iter::once(head))) &&
    actual.iter().all(|head|expected.iter().filter(|candidate|
        candidate.0.id==head.0.id).eq(std::iter::once(head)))
}

fn validate_live_display_delta(
    settled:&[LiveWaylandOutput],requested:&[LiveWaylandOutput],restored:bool,
    half_turn_connector:Option<u32>,portrait_connector:Option<u32>,
)->bool {
    if portrait_connector.is_some() && portrait_connector!=half_turn_connector {return false;}
    if restored {return equal_live_wayland_outputs(settled,requested);}
    let mut modes=0;
    let mut rotations=0;
    for &(head,key,orientation) in requested {
        let Some((_,old_key,old_orientation))=settled.iter().find(|old|old.0.id==head.id) else {
            return false;
        };
        if key!=*old_key {
            if settled.iter().any(|(out,_,_)|out.scale.numerator()!=120) {return false;}
            modes+=1;
        }
        if orientation!=*old_orientation {
            let portrait=portrait_connector==Some(head.id);
            if half_turn_connector!=Some(head.id) || live_transform(*old_orientation,portrait).is_none() ||
                live_transform(orientation,portrait).is_none() {
                return false;
            }
            rotations+=1;
        }
    }
    match (modes,rotations) {
        (1,0)=>true,
        (0,1)=>requested.iter().all(|(head,_,_)|settled.iter().any(|(old,_,_)|head==old)),
        _=>false,
    }
}

/// Exact disposable mixed-density withdrawal fixture. Do not extend
/// general mixed-DPI timing authorization: the second head keeps its
/// physical timing and scale, only its logical origin follows the seam.
fn qemu_preview_left_dense() -> bool {
    std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").as_deref()==Ok("YES_DISPOSABLE_QEMU")
}

fn validate_mixed_withdrawal_timing(
    settled:&[LiveWaylandOutput],requested:&[LiveWaylandOutput],viewport:GpuViewport,restored:bool,
    dense_left:bool,
)->bool {
    use DisplayOrientation::Normal;
    use melania_native::outputs::ExactModeKey;
    let left_key=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
    let right_key=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
    let (left_scale,right_scale,restored_seam,preview_seam,restored_viewport)=if dense_left {
        (180,120,854,683,(1878,534))
    } else {(120,180,1280,1024,(1963,512))};
    let Some(&(left,_,_))=settled.iter().find(|(head,key,orientation)|
        (head.logical_x,head.logical_y,head.physical_width,head.physical_height,head.scale.numerator())==
            (0,0,1280,800,left_scale) && *key==left_key && *orientation==Normal) else {return false;};
    let Some(&(right,_,_))=settled.iter().find(|(head,key,orientation)|
        head.id!=left.id && (head.logical_x,head.logical_y,head.physical_width,head.physical_height,head.scale.numerator())==
            (restored_seam,0,1024,768,right_scale) && *key==right_key && *orientation==Normal) else {return false;};
    if settled.len()!=2 {return false;}
    let expected=if restored {
        [(left,left_key,Normal),(right,right_key,Normal)]
    } else {
        [(ScaledOutput{physical_width:1024,physical_height:768,..left},right_key,Normal),
         (ScaledOutput{logical_x:preview_seam,..right},right_key,Normal)]
    };
    viewport.size()==(if restored {restored_viewport}else{(1707,512)}) &&
        equal_live_wayland_outputs(&expected,requested)
}

#[test]
fn exact_mixed_withdrawal_never_authorizes_new_density_rotation_or_connector() {
    use DisplayOrientation::{Normal,Degrees180};
    use melania_native::outputs::ExactModeKey;
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let right=ScaledOutput{id:43,logical_x:1280,physical_width:1024,physical_height:768,
        scale:OutputScale120::new(180).unwrap(),..left};
    let a=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
    let b=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
    let base=[(left,a,Normal),(right,b,Normal)];
    let trial=[(ScaledOutput{physical_width:1024,physical_height:768,..left},b,Normal),
               (ScaledOutput{logical_x:1024,..right},b,Normal)];
    let resized=GpuViewport::new(1707,512).unwrap();
    let original=GpuViewport::new(1963,512).unwrap();
    assert!(validate_mixed_withdrawal_timing(&base,&trial,resized,false,false));
    assert!(validate_mixed_withdrawal_timing(&base,&base,original,true,false));
    assert!(!validate_mixed_withdrawal_timing(&base,&trial,original,false,false));
    assert!(!validate_mixed_withdrawal_timing(&base,&trial,resized,true,false));
    assert!(!validate_mixed_withdrawal_timing(&base,&[trial[0],trial[0]],resized,false,false));
    for bad in [
        (ScaledOutput{id:51,..trial[1].0},b,Normal),
        (ScaledOutput{scale:left.scale,..trial[1].0},b,Normal),
        (ScaledOutput{logical_x:1025,..trial[1].0},b,Normal),
        (trial[1].0,ExactModeKey{refresh_millihz:60000,..b},Normal),
        (trial[1].0,b,Degrees180),
    ] {
        assert!(!validate_mixed_withdrawal_timing(&base,&[trial[0],bad],resized,false,false));
    }
    let dense=ScaledOutput{scale:OutputScale120::new(180).unwrap(),..left};
    let plain=ScaledOutput{logical_x:854,scale:left.scale,..right};
    let dense_base=[(dense,a,Normal),(plain,b,Normal)];
    let dense_trial=[(ScaledOutput{physical_width:1024,physical_height:768,..dense},b,Normal),
                   (ScaledOutput{logical_x:683,..plain},b,Normal)];
    let dense_original=GpuViewport::new(1878,534).unwrap();
    assert!(validate_mixed_withdrawal_timing(&dense_base,&dense_trial,resized,false,true));
    assert!(validate_mixed_withdrawal_timing(&dense_base,&dense_base,dense_original,true,true));
    assert!(!validate_mixed_withdrawal_timing(&dense_base,&dense_trial,resized,false,false));
    assert!(!validate_mixed_withdrawal_timing(&dense_base,&dense_trial,original,false,true));
    assert!(!validate_mixed_withdrawal_timing(&dense_base,
        &[dense_trial[0],(ScaledOutput{logical_x:684,..dense_trial[1].0},b,Normal)],resized,false,true));
}

#[test]
fn live_wayland_settlement_includes_connector_timing_geometry_and_orientation() {
    use DisplayOrientation::*;
    use melania_native::outputs::ExactModeKey;
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let right=ScaledOutput{id:43,logical_x:1280,logical_y:0,physical_width:800,physical_height:600,..left};
    let left_key=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
    let right_key=ExactModeKey{width:800,height:600,refresh_millihz:60317};
    let changed_key=ExactModeKey{refresh_millihz:60000,..right_key};
    let base=[(left,left_key,Normal),(right,right_key,Normal)];
    let flipped=[base[0],(right,right_key,Degrees180)];
    assert!(equal_live_wayland_outputs(&base,&[base[1],base[0]]));
    assert!(!equal_live_wayland_outputs(&base,&[base[0],base[0]]));
    assert!(!equal_live_wayland_outputs(&base,&flipped));
    assert!(!equal_live_wayland_outputs(&base,&[base[0],(right,changed_key,Normal)]));
    assert!(validate_live_display_delta(&base,&flipped,false,Some(43),None));
    assert!(validate_live_display_delta(&flipped,&base,false,Some(43),None));
    assert!(!validate_live_display_delta(&base,&flipped,false,Some(36),None));
    assert!(!validate_live_display_delta(&base,&flipped,false,None,None));
    assert!(!validate_live_display_delta(&base,&flipped,true,Some(43),None));
    assert!(validate_live_display_delta(&base,&base,true,Some(43),None));
    assert!(!validate_live_display_delta(&base,&[base[0],(right,changed_key,Degrees180)],false,Some(43),None));
    assert!(!validate_live_display_delta(&base,&[base[0],(right,right_key,Degrees90)],false,Some(43),None));
    assert!(!validate_live_display_delta(&base,
        &[base[0],(ScaledOutput{logical_x:0,..right},right_key,Degrees180)],false,Some(43),None));
    let hi=ScaledOutput{scale:OutputScale120::new(180).unwrap(),..right};
    let mixed=[base[0],(hi,right_key,Normal)];
    let mixed_rotated=[base[0],(hi,right_key,Degrees180)];
    assert!(validate_live_display_delta(&mixed,&mixed_rotated,false,Some(43),None));
    assert!(validate_live_display_delta(&mixed,&mixed,true,Some(43),None));
    assert!(!validate_live_display_delta(&mixed,&flipped,false,Some(43),None));
    assert!(!validate_live_display_delta(&mixed,&[base[0],(hi,changed_key,Normal)],false,Some(43),None));
    let portrait=[base[0],(hi,right_key,Degrees90)];
    let reverse=[base[0],(hi,right_key,Degrees270)];
    assert!(validate_live_display_delta(&mixed,&portrait,false,Some(43),Some(43)));
    assert!(validate_live_display_delta(&portrait,&reverse,false,Some(43),Some(43)));
    assert!(validate_live_display_delta(&portrait,&mixed,false,Some(43),Some(43)));
    assert!(!validate_live_display_delta(&mixed,&portrait,false,Some(43),None));
    assert!(!validate_live_display_delta(&mixed,&portrait,false,Some(43),Some(36)));
    assert!(!validate_live_display_delta(&mixed,&mixed_rotated,false,Some(43),Some(43)));
    assert!(!validate_live_display_delta(&mixed,&[base[0],(hi,changed_key,Degrees90)],false,Some(43),Some(43)));

}

/// Preserve both the last settled layout and the verified candidate
/// through a preview. The Wayland baseline carries advertised geometry
/// and mode labels, not the kernel's separately pinned console state.
struct SavedLiveWaylandMode {
    outputs:DirectOutputLayout,
    scene:RetainedGpuLayout,
    roles:Vec<WlSurface>,
    candidate:Vec<LiveWaylandOutput>,
}

#[derive(Default)]
struct LiveMultiModeBridge {
    base:Vec<LiveWaylandOutput>,
    globals:std::collections::BTreeMap<u32,GlobalId>,
    half_turn_connector:Option<u32>,
    portrait_connector:Option<u32>,
    saved:Option<SavedLiveWaylandMode>,
    revision:LivePreviewRevision,
    isolated_refresh_routing:Option<u64>,
}

fn exact_removed_half_turn(
    settled:&[LiveWaylandOutput],candidate:&[LiveWaylandOutput],survivor:u32,removed:u32,
)->bool {
    use DisplayOrientation::{Normal,Degrees180};
    if settled.len()!=2 || candidate.len()!=2 || survivor==removed {return false;}
    let Some(left)=settled.iter().find(|(head,_,_)|head.id==survivor) else {return false;};
    let Some(right)=settled.iter().find(|(head,_,_)|head.id==removed) else {return false;};
    left.2==Normal && right.2==Normal && left.0.scale.numerator()==120 && right.0.scale.numerator()==120 &&
        equal_live_wayland_outputs(candidate,&[*left,(right.0,right.1,Degrees180)])
}

#[test]
fn software_withdrawal_requires_only_the_departed_head_to_turn() {
    use melania_native::outputs::ExactModeKey;
    use DisplayOrientation::{Normal,Degrees180};
    let left=ScaledOutput{id:36,logical_x:0,logical_y:0,physical_width:1280,physical_height:800,
        scale:OutputScale120::new(120).unwrap()};
    let right=ScaledOutput{id:43,logical_x:1280,physical_width:1024,physical_height:768,..left};
    let a=ExactModeKey{width:1280,height:800,refresh_millihz:74994};
    let b=ExactModeKey{width:1024,height:768,refresh_millihz:60004};
    let base=[(left,a,Normal),(right,b,Normal)];
    let trial=[base[0],(right,b,Degrees180)];
    assert!(exact_removed_half_turn(&base,&trial,36,43));
    assert!(!exact_removed_half_turn(&base,&trial,43,36));
    assert!(!exact_removed_half_turn(&base,&base,36,43));
    assert!(!exact_removed_half_turn(&base,&[base[0],(right,ExactModeKey{refresh_millihz:60000,..b},Degrees180)],36,43));
    let shifted=ScaledOutput{logical_x:1281,..right};
    assert!(!exact_removed_half_turn(&base,&[base[0],(shifted,b,Degrees180)],36,43));
}

impl LiveMultiModeBridge {
    fn apply_withdrawal(&mut self,state:&mut BridgeState,
        notice:&melania_native::native_gbm_scanout::QemuLiveWithdrawalNotice,
        owner:&OwnedSeatCard,
    )->Result<(),Box<dyn Error>> {
        use melania_native::native_mode_preview::OutputOrientation;
        use melania_native::output_scale::ScanoutProjection;
        use std::os::fd::AsFd;
        let key=notice.key;
        let seat_active=state.lifecycle.seat_active();
        let rotate_removed=std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_ROTATE_REMOVED").as_deref()==Ok("YES_DISPOSABLE_QEMU");
        let permitted_orientation=self.portrait_connector.is_none() &&
            if rotate_removed {self.half_turn_connector==Some(key.removed)} else {self.half_turn_connector.is_none()};
        if std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
            !self.revision.accepts(key.catalog_revision,true,false) || self.base.len()!=2 ||
            self.globals.len()!=2 || !permitted_orientation ||
            state.native_presentation_guard.ticket(seat_active)!=Some(notice.before) ||
            state.continuous_inflight.is_some() || state.continuous_presentation_token.is_some() ||
            state.direct_gpu_pending.is_some() || state.window_interaction.active_key().is_some() ||
            !state.pointer_buttons_held.is_empty() || state.known_window_surfaces.live_count()!=2 ||
            state.known_window_surfaces.retiring_count()!=0 ||
            state.presented_output_membership.mapped_count()!=2 {
            return Err("one-head receipt is stale or the original desktop is not quiescent".into());
        }
        let saved=self.saved.as_ref().ok_or("missing pre-preview state for withdrawal")?;
        if rotate_removed && !exact_removed_half_turn(&self.base,&saved.candidate,key.survivor,key.removed) {
            return Err("only a proved software half turn of the departing head can be displaced".into());
        }
        let current=state.verified_shm_outputs.as_ref().ok_or("missing original active preview")?;
        let (head,timing,orientation)=notice.output;
        if current.legacy_physical_scale.is_some() || current.layout.outputs().len()!=2 ||
            key.survivor==key.removed || !self.globals.contains_key(&key.removed) ||
            !self.globals.contains_key(&key.survivor) ||
            !self.base.iter().any(|(old,_,_)|old.id==key.removed) ||
            !equal_live_wayland_outputs(&[notice.output],&self.base.iter().copied()
                .filter(|(old,_,_)|old.id==key.survivor).collect::<Vec<_>>()) ||
            orientation!=OutputOrientation::Normal || head.scale.numerator()!=if qemu_preview_left_dense() {180}else{120} ||
            (head.physical_width,head.physical_height)!=(u32::from(timing.width),u32::from(timing.height)) {
            return Err("survivor receipt disagrees with the settled original output".into());
        }
        let survivor=state.presented_output_membership.registered_output(key.survivor)
            .ok_or("missing original survivor global")?;
        let mut layout=ScaledDesktopLayout::default();
        let projection=ScanoutProjection::new(head,orientation)
            .ok_or("invalid sole surviving scanout projection")?;
        let viewport=GpuViewport::for_single_origin_projection(projection,key.survivor)?;
        if notice.viewport!=viewport {return Err("survivor receipt disagrees with logical desktop bounds".into());}
        layout.reconfigure_projected(vec![projection])
            .map_err(|e|format!("invalid sole surviving Wayland layout: {e:?}"))?;
        let staged=saved.scene.stage_qemu_single_output(notice.viewport,&notice.rects)?;
        let next=DirectOutputLayout{layout,legacy_physical_scale:None};
        let mut assignments=Vec::new();
        for ((slot,rect),original) in staged.bottom_to_top().zip(&saved.roles) {
            let surface=state.known_window_surfaces.get(slot)
                .filter(|s|s.is_alive() && *s==original)
                .ok_or("survivor recovery replaced an original Wayland role")?;
            let membership=next.assignment(rect,None)?;
            if membership.entered.as_slice()!=[key.survivor] {
                return Err("original window did not relocate onto the surviving monitor".into());
            }
            assignments.push((surface.clone(),membership));
        }
        if assignments.len()!=2 {return Err("withdrawal omitted an original live Wayland role".into());}
        let timing=Mode{size:(i32::from(timing.width),i32::from(timing.height)).into(),
            refresh:i32::try_from(timing.refresh_millihz)?};
        // Freeze old ACK tokens on the same seat; the new token is
        // conditional on exact borrowed-FD readback, not a purported VT
        // reacquisition or blindly trusting an asynchronous udev event.
        let now=Instant::now();
        let fence=state.native_presentation_guard.begin_qemu_preview_withdrawal(notice.before,seat_active,key,now)
            .map_err(|e|format!("preview topology fence: {e:?}"))?;
        let verified=owner.live_fd().and_then(|fd|notice.verify_live_scanout(fd.as_fd()).map_err(|e|e.to_string()));
        state.native_presentation_guard.finish_qemu_preview_withdrawal(
            fence,notice.proof,state.lifecycle.seat_active(),Instant::now(),|_|verified.is_ok())
            .map_err(|e|format!("preview topology verification: {e:?}; {verified:?}"))?;
        let (width,height)=notice.viewport.size();
        if !state.window_interaction.resize_output(width,height) {
            return Err("cannot update input viewport for sole survivor".into());
        }
        state.confirmed_multihead_pointer_layout.confirm_mode(staged.clone())?;
        state.absolute_output_devices.accepted_motion(None);
        state.verified_shm_outputs=Some(next);
        state.direct_gpu_layout=staged;
        state.pointer_position=notice.viewport.clamp_pointer(state.pointer_position.x,state.pointer_position.y).into();
        let retiring=self.globals.remove(&key.removed).ok_or("lost retiring global")?;
        let _retired=state.presented_output_membership.withdraw_confirmed(key.removed,
            assignments.iter().map(|(surface,membership)|(surface,membership.clone())).collect())?;
        state.display_handle.remove_global::<BridgeState>(retiring);
        survivor.change_current_state(Some(timing),None,None,Some((0,0).into()));
        self.saved.take();
        self.revision.record_verified(key.catalog_revision,true,false);
        self.base=vec![notice.output];
        if rotate_removed {self.half_turn_connector=None;}
        println!("MELANIA_NATIVE_XDG_SHM_PREVIEW_SURVIVOR_WAYLAND survivor={} removed={} original_roles=2",
            key.survivor,key.removed);
        Ok(())
    }

    fn apply(&mut self,state:&mut BridgeState,notice:&LiveMultiModeNotice)->Result<(),Box<dyn Error>> {
        if !self.revision.accepts(notice.catalog_revision,notice.restored,notice.kept) ||
            (notice.rearm_after_keep && !notice.kept) ||
            (notice.restored || notice.kept)!=self.saved.is_some() ||
            state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(notice.epoch) ||
            state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
            notice.outputs.len()!=2 || self.base.len()!=2 || notice.rects.len()!=2 ||
            state.known_window_surfaces.live_count()!=2 || state.known_window_surfaces.retiring_count()!=0 {
            return Err("live Wayland mode notice is stale or no longer a two-SHM-role preview".into());
        }
        let current=state.verified_shm_outputs.as_ref().ok_or("missing current Wayland heads")?;
        if current.legacy_physical_scale.is_some() || current.layout.outputs().len()!=2 {
            return Err("cannot apply live geometry to a legacy or changed output set".into());
        }
        let mixed_withdrawal=self.half_turn_connector.is_none() && self.portrait_connector.is_none() &&
            std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref()==Ok("YES_DISPOSABLE_QEMU");
        let valid_delta=if mixed_withdrawal {
            !notice.kept && validate_mixed_withdrawal_timing(
                &self.base,&notice.outputs,notice.viewport,notice.restored,qemu_preview_left_dense())
        } else {
            validate_live_display_delta(&self.base,&notice.outputs,notice.restored,
                self.half_turn_connector,self.portrait_connector)
        };
        if !valid_delta {
            return Err("live Wayland preview has an invalid timing or orientation delta".into());
        }
        let advertised=self.saved.as_ref().map_or(self.base.as_slice(),|saved|saved.candidate.as_slice());
        // Validate every member and the complete Wayland metadata batch
        // before issuing any protocol event. Do not assign new globals.
        let projected=notice.outputs.iter().map(|(head,_,orientation)|
            melania_native::output_scale::ScanoutProjection::new(*head,*orientation)
                .ok_or("invalid raw scanout in live Wayland notice")).collect::<Result<Vec<_>,_>>()?;
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure_projected(projected)
            .map_err(|error|format!("invalid live Wayland output layout: {error:?}"))?;
        if self.portrait_connector.is_some() {
            let width=layout.logical().outputs().iter().map(|head|i64::from(head.x)+i64::from(head.width)).max();
            let height=layout.logical().outputs().iter().map(|head|i64::from(head.height)).min();
            let (w,h)=notice.viewport.size();
            if width!=Some(i64::from(w)) || height!=Some(i64::from(h)) ||
                layout.logical().outputs().iter().any(|head|head.x<0 || head.y!=0) {
                return Err("live portrait interaction viewport disagrees with the verified logical heads".into());
            }
        }
        let mut updates=Vec::new();
        for (head,key,orientation) in &notice.outputs {
            let portrait=self.portrait_connector==Some(head.id);
            let (before,_,_)=self.base.iter().find(|(old,_,_)|old.id==head.id)
                .ok_or("live Wayland mode notice replaced a connector")?;
            if head.scale!=before.scale ||
                (head.scale.numerator()!=120 && (head.scale.numerator()!=180 ||
                    (!mixed_withdrawal && self.half_turn_connector!=Some(head.id)))) ||
                (head.physical_width,head.physical_height)!=(u32::from(key.width),u32::from(key.height)) {
                return Err("invalid scale or timing in live Wayland notice".into());
            }
            let output=state.presented_output_membership.registered_output(head.id)
                .ok_or("live Wayland mode has no registered global")?;
            let advertised_orientation=advertised.iter().find(|(old,_,_)|old.id==head.id)
                .and_then(|(_,_,rotation)|live_transform(*rotation,portrait))
                .ok_or("live Wayland member lacks a pinned transform")?;
            if output.current_transform()!=advertised_orientation {
                return Err("live Wayland transform is no longer the verified state".into());
            }
            let transform=live_transform(*orientation,portrait).ok_or("unsupported live Wayland orientation")?;
            updates.push((output,Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
                refresh:i32::try_from(key.refresh_millihz)?},(head.logical_x,head.logical_y),transform));
        }
        let next=DirectOutputLayout{layout,legacy_physical_scale:None};
        let staged=if notice.kept {
            if !self.saved.as_ref().is_some_and(|saved|
                equal_live_wayland_outputs(&saved.candidate,&notice.outputs)) ||
                current.layout.projections()!=next.layout.projections() ||
                state.direct_gpu_layout.viewport()!=notice.viewport ||
                updates.iter().any(|(output,mode,_,transform)|output.current_mode()!=Some(*mode)
                    || output.current_transform()!=*transform) {
                return Err("cannot keep a different Wayland output or viewport".into());
            }
            state.direct_gpu_layout.clone()
        } else if let Some(saved)=self.saved.as_ref() {
            if saved.scene.viewport()!=notice.viewport {
                return Err("live Wayland rollback viewport differs from the original".into());
            }
            saved.scene.clone()
        } else {
            state.direct_gpu_layout.stage_mode_viewport(&current.layout,&next.layout,notice.viewport)?
        };
        let old_rects=state.direct_gpu_layout.bottom_to_top().collect::<Vec<_>>();
        let rects=staged.bottom_to_top().collect::<Vec<_>>();
        if old_rects.len()!=2 || rects!=notice.rects {
            return Err("Wayland and GPU preview scene geometry disagree".into());
        }
        let mut roles=Vec::new();
        for ((slot,old),(new_slot,new)) in old_rects.into_iter().zip(&rects) {
            let role=state.known_window_surfaces.get(slot)
                .filter(|surface|surface.is_alive()).ok_or("live Wayland mode lost its SHM role")?;
            if slot!=*new_slot || state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
                current.assignment(old,None)?!=next.assignment(*new,None)? {
                return Err("live Wayland mode displaced a fixed surface from its verified output".into());
            }
            roles.push(role.clone());
        }
        if self.saved.as_ref().is_some_and(|saved|
            saved.roles.as_slice()!=roles.as_slice() ||
            (notice.restored && saved.outputs.layout.projections()!=next.layout.projections())) {
            return Err("live Wayland settlement no longer has the pinned roles or layout".into());
        }
        if notice.kept {
            self.base=self.saved.take().expect("verified saved candidate").candidate;
            // Advancing the settled revision rejects replay even when an
            // isolated worker may re-open with a freshly acquired catalog.
            self.revision.record_kept(notice.catalog_revision,notice.rearm_after_keep);
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_KEEP=true");
            return Ok(());
        }
        let (width,height)=notice.viewport.size();
        if !state.window_interaction.resize_output(width,height) {
            return Err("live Wayland mode has an invalid input viewport".into());
        }
        // A proven mode/restore updates input before wl_output metadata.
        // Old in-flight frame ACKs keep their callbacks, not their geometry.
        state.confirmed_multihead_pointer_layout.confirm_mode(staged.clone())?;
        state.absolute_output_devices.accepted_motion(None);
        let before=state.verified_shm_outputs.replace(next).expect("current layout validated");
        let before_scene=std::mem::replace(&mut state.direct_gpu_layout,staged);
        state.pointer_position=notice.viewport.clamp_pointer(state.pointer_position.x,state.pointer_position.y).into();
        if notice.restored {self.saved.take();}
        else {self.saved=Some(SavedLiveWaylandMode{outputs:before,scene:before_scene,roles,
            candidate:notice.outputs.clone()});}
        self.revision.record_verified(notice.catalog_revision,notice.restored,false);
        for (output,mode,location,transform) in updates {
            let changed_transform=(output.current_transform()!=transform).then_some(transform);
            output.change_current_state(Some(mode),changed_transform,None,Some(location.into()));
        }
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_WAYLAND_MODE={} viewport={}x{}",
            if notice.restored {"restored"} else {"candidate"},width,height);
        Ok(())
    }
}

/// Pinned original role identity for display transactions. A managed X11
/// window is not interchangeable with another XID sharing a Wayland
/// connection, nor with an ordinary XDG surface.
#[derive(Clone,PartialEq)]
struct InstalledDisplayAppX11 {
    window:X11Surface,
    xwm:XwmId,
    xid:u32,
}
#[derive(Clone,PartialEq)]
struct InstalledDisplayRole {
    slot:u64,
    surface:WlSurface,
    x11:Option<InstalledDisplayAppX11>,
}
fn installed_display_app_role(state:&BridgeState,slot:u64,surface:&WlSurface)
    ->Result<InstalledDisplayRole,Box<dyn Error>> {
    if slot<=2 || !surface.is_alive() || state.known_window_surfaces.get(slot)!=Some(surface) ||
        state.retained_shell_index(surface).is_some() || state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
        state.gpu_resize_pending.is_some() || state.native_x11_resize.is_some() ||
        state.native_x11_mode_pending.is_some() || state.native_x11_mode_inflight.is_some() {
        return Err("display transaction lost a visible settled app role".into());
    }
    let xdg=state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface);
    let mut matching=state.native_x11_roles.iter().filter(|(role,_)|role==surface);
    let x11=if let Some((_,window))=matching.next() {
        let xwm=state.native_xwm.as_ref().map(|wm|wm.id()).ok_or("display transaction lost active XWM")?;
        let geometry=state.direct_gpu_layout.geometry(slot).ok_or("display transaction lost settled X11 geometry")?;
        let current=window.geometry();
        if xdg || matching.next().is_some() || !state.native_x11_admitted(surface) ||
            window.xwm_id()!=Some(xwm) || window.wl_surface().as_ref()!=Some(surface) ||
            state.native_x11_slot(xwm,window)!=Some(slot) ||
            (current.size.w,current.size.h)!=(geometry.width,geometry.height) {
            return Err("display transaction requires the original settled X11 root and buffer extent".into());
        }
        Some(InstalledDisplayAppX11{window:window.clone(),xwm,xid:window.window_id()})
    } else {
        if !xdg {return Err("display transaction found no original managed app family".into());}
        None
    };
    Ok(InstalledDisplayRole{slot,surface:surface.clone(),x11})
}

struct PublishedInstalledScaleScene {
    original:DirectOutputLayout,
    original_scene:RetainedGpuLayout,
    candidate_scene:RetainedGpuLayout,
    roles:Vec<InstalledDisplayRole>,
    policy:melania_native::output_scale::InstalledScalePreview<(drm::control::Mode,(u32,u32))>,
    epoch:melania_native::native_mode_preview::ModePreviewEpoch,
    published_at:Instant,
    explicit_revert:bool,
}
struct InstalledRefreshBridgeScene {
    prepared:melania_native::PreparedInstalledRefresh,
    layout:RetainedGpuLayout,
    roles:Vec<InstalledDisplayRole>,
}
fn installed_refresh_roles(state:&BridgeState)->Result<Vec<InstalledDisplayRole>,Box<dyn Error>> {
    let current=state.verified_shm_outputs.as_ref().ok_or("missing installed refresh layout")?;
    let primary=current.layout.outputs().iter().min_by_key(|head|head.logical_x)
        .ok_or("missing refresh shell output")?.id;
    let layers=installed_scale_layer_roles(state,primary,ScaleLayerCheck::Catalog)?;
    let mut roles=Vec::new();
    for layer in layers {
        let surface=state.known_window_surfaces.get(layer.slot).filter(|surface|surface.is_alive())
            .ok_or("installed refresh lost original visible shell surface")?;
        roles.push(InstalledDisplayRole{slot:layer.slot,surface:surface.clone(),x11:None});
    }
    for (slot,rect) in state.direct_gpu_layout.bottom_to_top().filter(|(slot,_)|*slot>2) {
        let surface=state.known_window_surfaces.get(slot).filter(|surface|surface.is_alive())
            .ok_or("installed refresh lost original application")?;
        if state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
            state.presented_output_membership.assignment(surface)!=Some(&current.assignment(rect,None)?) {
            return Err("installed refresh lost original app membership".into());
        }
        roles.push(installed_display_app_role(state,slot,surface)?);
    }
    roles.sort_unstable_by_key(|role|role.slot);
    if roles.len()!=state.known_window_surfaces.live_count() ||
        roles.len()<3 || state.known_window_surfaces.retiring_count()!=0 ||
        roles.len()!=state.presented_output_membership.mapped_count() {
        return Err("installed refresh scene role inventory changed".into());
    }
    Ok(roles)
}

fn installed_layer_reflow_pending(state:&BridgeState)->bool {
    state.retained_panel_probe.iter().flatten().any(|role|role.reflow_pending.is_some())
}
#[derive(Clone,Copy,Debug,PartialEq,Eq)]
enum ScaleLayerCheck { Catalog, Boundary, Publication }
/// Collect only the already mapped, compositor-admitted primary top and
/// background roles. A changed anchor or stale configure is not a valid
/// candidate. Publication may encounter a *new*, unsampled old-size
/// same-role redraw after the worker boundary. It is not a KMS receipt.
fn installed_scale_layer_roles(state:&BridgeState,connector:u32,check:ScaleLayerCheck)
    ->Result<Vec<melania_native::layer_surface_layout::LayerReflowRole>,Box<dyn Error>> {
    use melania_native::layer_surface_layout::LayerReflowRole;
    let live=&state.verified_shm_outputs.as_ref().ok_or("missing reflow output layout")?.layout;
    if check==ScaleLayerCheck::Publication &&
        (!state.installed_scale_frame_fence || state.retained_ticket.is_some() ||
            state.continuous_inflight.is_some() || state.continuous_pending.is_some()) {
        return Err("scale publication has active shell sampling".into());
    }
    let mut roles=Vec::new();
    for role in state.retained_panel_probe.iter().flatten() {
        if role.slot>2 || !role.mapped || role.destroyed || role.binding.connector()!=connector ||
            role.above_panel.is_some() || !role.binding.still_current(&state.presented_output_membership,live) ||
            role.deferred.is_some() || role.reflow_pending.is_some() ||
            state.known_window_surfaces.get(role.slot)!=Some(role.surface.wl_surface()) {
            return Err("scale reflow requires the unchanged settled shell cohort".into());
        }
        let area=role.pointer_area.ok_or("scale reflow lacks confirmed shell rectangle")?;
        let rect=area.rect;
        // A catalog read may coexist with a pixel-only redraw of this
        // exact confirmed layer. The worker boundary requires complete
        // quiescence. Publication may supersede only an unsampled pending
        // repaint of the exact old geometry, never an in-flight buffer,
        // removal, unacknowledged configure, or different geometry.
        let same_pixels=|flight:&RetainedPanelFlight| matches!(flight,
            RetainedPanelFlight::Pixels(source,_,next) if source.is_alive() &&
                next.rect==area.rect && next.clipped==area.clipped);
        if role.pending.as_ref().is_some_and(|(_,flight)|check==ScaleLayerCheck::Boundary || !same_pixels(flight)) ||
            role.inflight.as_ref().is_some_and(|flight|check!=ScaleLayerCheck::Catalog || !same_pixels(flight)) {
            return Err("scale catalog has a changed or unsettled shell geometry".into());
        }
        if role.configure.is_none_or(|(_,extent)|extent!=(rect.width,rect.height)) ||
            role.acknowledged!=Some((rect.width,rect.height)) {
            return Err("scale reflow requires an acknowledged original layer extent".into());
        }
        let request=with_states(role.surface.wl_surface(),|states|
            retained_panel_request(*states.cached_state.get::<LayerSurfaceCachedState>().current()));
        if request.layer!=role.role.band() {return Err("scale reflow layer band changed".into());}
        roles.push(LayerReflowRole{slot:role.slot,connector,request,original:rect});
    }
    roles.sort_unstable_by_key(|r|r.slot);
    if roles.len()!=2 || roles[0].slot!=1 || roles[1].slot!=2 {
        return Err("scale reflow lost the exact primary panel and desktop".into());
    }
    Ok(roles)
}

/// A query advertises only options the current retained scene can stage
/// without changing a layer output or moving a mapped app to another
/// connector. Selection is rechecked at the fenced frame boundary.
use melania_native::native_gbm_scanout::InstalledGeometrySelection;
use melania_control::display_catalog::Orientation;
fn installed_scale_candidate_supported(
    state:&BridgeState,choice:melania_control::display_catalog::ScaleChoice,
)->bool {
    use melania_native::output_scale::{PreparedInstalledScaleLayout,installed_horizontal_scale_placements};
    let Some(current)=state.verified_shm_outputs.as_ref() else {return false;};
    if choice.revision!=current.layout.logical().revision() ||
        current.layout.projections().iter().any(|head|head.orientation()!=DisplayOrientation::Normal) {return false;}
    let Ok(requests)=installed_horizontal_scale_placements(&current.layout,choice.connector,choice.scale120) else {return false;};
    let Ok(plan)=PreparedInstalledScaleLayout::prepare(&current.layout,choice.revision,&requests) else {return false;};
    installed_display_candidate_supported(state,choice.connector,&plan)
}

fn installed_display_orientation(orientation:Orientation)->DisplayOrientation {
    match orientation {
        Orientation::Normal=>DisplayOrientation::Normal,
        Orientation::Degrees90=>DisplayOrientation::Degrees90,
        Orientation::Degrees180=>DisplayOrientation::Degrees180,
        Orientation::Degrees270=>DisplayOrientation::Degrees270,
    }
}

fn installed_orientation_candidate_supported(state:&BridgeState,connector:u32,orientation:Orientation)->bool {
    use melania_native::output_scale::PreparedInstalledScaleLayout;
    let Some(current)=state.verified_shm_outputs.as_ref() else {return false;};
    let Ok(plan)=PreparedInstalledScaleLayout::prepare_orientation(&current.layout,current.layout.logical().revision(),
        connector,installed_display_orientation(orientation)) else {return false;};
    installed_display_candidate_supported(state,connector,&plan)
}

fn installed_resolution_candidate_supported(
    state:&BridgeState,connector:u32,plan:&melania_native::output_scale::PreparedInstalledScaleLayout,
)->bool {
    let Some(current)=state.verified_shm_outputs.as_ref() else {return false;};
    let Ok(candidate)=plan.candidate_if_current(&current.layout) else {return false;};
    let Some(head)=candidate.iter().find(|p|p.native_head().id==connector) else {return false;};
    let bytes=|p:&melania_native::output_scale::ScanoutProjection| {
        let raw=p.native_head();
        u64::from(raw.physical_width).checked_mul(u64::from(raw.physical_height))?.checked_mul(8)
    };
    let Some(retained)=current.layout.projections().iter().try_fold(0u64,|sum,p|sum.checked_add(bytes(p)?)) else {return false;};
    if bytes(head).and_then(|extra|retained.checked_add(extra)).is_none_or(|total|
        total>melania_native::native_output_probe_plan::MAX_TOTAL_PROBE_BYTES as u64) {
        return false;
    }
    installed_display_candidate_supported(state,connector,plan)
}

fn installed_display_candidate_supported(
    state:&BridgeState,connector:u32,plan:&melania_native::output_scale::PreparedInstalledScaleLayout,
)->bool {
    let check=||->Result<(),Box<dyn Error>> {
        let current=state.verified_shm_outputs.as_ref().ok_or("missing display catalog outputs")?;
        if current.legacy_physical_scale.is_some() || state.known_window_surfaces.retiring_count()!=0 {
            return Err("stale display catalog".into());
        }
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure_projected(plan.candidate_if_current(&current.layout)
            .map_err(|e|format!("scale catalog revision: {e:?}"))?.to_vec())
            .map_err(|e|format!("scale catalog geometry: {e:?}"))?;
        if current.layout.outputs().iter().min_by_key(|head|head.logical_x).is_some_and(|head|head.id==connector) {
            let roles=installed_scale_layer_roles(state,connector,ScaleLayerCheck::Catalog)?;
            melania_native::layer_surface_layout::PreparedLayerReflow::prepare(&current.layout,&layout,&roles)
                .map_err(|e|format!("scale catalog layer reflow: {e:?}"))?;
        }
        let viewport=GpuViewport::for_installed_horizontal_heads(layout.logical().outputs())?;
        let staged=state.direct_gpu_layout.stage_mode_viewport(&current.layout,&layout,viewport)?;
        let next=DirectOutputLayout{layout,legacy_physical_scale:None};
        let mut apps=0;
        for (slot,old) in state.direct_gpu_layout.bottom_to_top().filter(|(slot,_)|*slot>2) {
            let surface=state.known_window_surfaces.get(slot).filter(|s|s.is_alive())
                .ok_or("scale catalog lost application")?;
            let role=installed_display_app_role(state,slot,surface)?;
            if staged.is_visible(slot)!=Some(true) {
                return Err("scale catalog cannot stage hidden role".into());
            }
            let new=staged.geometry(slot).ok_or("scale catalog missing staged app")?;
            if role.x11.is_some() && (old.width,old.height)!=(new.width,new.height) {
                return Err("display catalog must not resize an X11 client from a retained buffer".into());
            }
            let before=current.assignment(old,None)?;
            let after=next.assignment(new,before.preferred.map(|(id,_)|id))?;
            if before.entered!=after.entered || state.presented_output_membership.assignment(surface)!=Some(&before) {
                return Err("scale catalog changes application connector membership".into());
            }
            apps+=1;
        }
        if apps+2!=state.known_window_surfaces.live_count() {
            return Err("scale catalog role inventory changed".into());
        }
        Ok(())
    };
    check().is_ok()
}
/// Publish geometry and fractional preferences only after independently
/// staging the full desktop and reading the original DRM master FD.
/// A separate repaint is never permission to complete a client frame.
fn verify_installed_scale_scene(
    state:&mut BridgeState,notice:&melania_native::native_gbm_scanout::InstalledScaleSceneNotice,
    owner:&OwnedSeatCard,pinned:&mut Option<PublishedInstalledScaleScene>,
    generations:melania_native::output_scale::InstalledScaleGenerations,choice:&InstalledGeometrySelection,
    prepared_orientation:&mut Option<melania_native::PreparedInstalledOrientation>,
)->Result<(),Box<dyn Error>> {
    use melania_native::{output_scale::{PreparedInstalledScaleLayout,InstalledScalePreview},
        native_mode_preview::PreviewState,retained_gpu_layout::NativeSceneBand};
    use std::os::fd::AsFd;
    if notice.rejected || notice.kept || !state.installed_scale_frame_fence || notice.restored!=pinned.is_some() ||
        notice.generation()!=(if notice.restored {generations.restoration()} else {generations.candidate()}) ||
        !state.installed_renderer_transport || notice.rects.len()<3 ||
        state.known_window_surfaces.live_count()!=notice.rects.len() ||
        notice.rects.windows(2).any(|pair|pair[0].0>=pair[1].0) ||
        notice.rects[0].0!=1 || notice.rects[1].0!=2 ||
        !state.installed_scale_deferred_shm_is_safe() || state.known_window_surfaces.retiring_count()!=0 ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() {
        return Err("stale installed scale scene notice or changed role inventory".into());
    }
    let epoch=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .ok_or("installed scale scene lacks original seat presentation")?;
    let current=state.verified_shm_outputs.as_ref().ok_or("missing original installed outputs")?;
    let baseline=pinned.as_ref().map_or(current,|saved|&saved.original);
    if pinned.as_ref().is_some_and(|saved|saved.candidate_scene!=state.direct_gpu_layout) ||
        current.legacy_physical_scale.is_some() || current.layout.projections().len()!=2 {
        return Err("installed scale scene lost its original two-output desktop".into());
    }
    let primary=current.layout.outputs().iter().min_by_key(|head|head.logical_x)
        .ok_or("missing original primary output")?;
    let mut scale_requests=None;
    // Retain the current publication serial even when restoring identical
    // old pixels. A cached pre-preview catalog must never become valid again.
    let mut layout=current.layout.clone();
    if notice.restored {
        if prepared_orientation.is_some() {return Err("restore unexpectedly has a new orientation plan".into());}
        layout.reconfigure_projected(baseline.layout.projections().to_vec())
            .map_err(|e|format!("restored display staging: {e:?}"))?;
    } else {
        let candidate=match choice {
            InstalledGeometrySelection::Scale(choice)=>{
                if prepared_orientation.is_some() || choice.revision!=baseline.layout.logical().revision() {
                    return Err("stale installed scale catalog revision".into());
                }
                let requests=melania_native::output_scale::installed_horizontal_scale_placements(
                    &baseline.layout,choice.connector,choice.scale120)
                    .map_err(|e|format!("unexpected installed scale selection: {e:?}"))?;
                let plan=PreparedInstalledScaleLayout::prepare(&current.layout,current.layout.logical().revision(),&requests)
                    .map_err(|e|format!("bridge scale staging: {e:?}"))?;
                scale_requests=Some(requests);
                plan.candidate_if_current(&current.layout).map_err(|e|format!("bridge scale plan: {e:?}"))?.to_vec()
            },
            InstalledGeometrySelection::Orientation{..}|InstalledGeometrySelection::Resolution{..}=>{
                let prepared=prepared_orientation.as_ref().ok_or("orientation notice lacks authenticated original plan")?;
                prepared.layout.candidate_if_current(&current.layout)
                    .map_err(|e|format!("bridge orientation plan: {e:?}"))?.to_vec()
            },
            InstalledGeometrySelection::Refresh{..}=>return Err("refresh reached geometry publication".into()),
        };
        layout.reconfigure_projected(candidate).map_err(|e|format!("bridge display geometry: {e:?}"))?;
    }
    let heads=layout.logical().outputs();
    let viewport=GpuViewport::for_installed_horizontal_heads(heads)?;
    if notice.viewport!=viewport {return Err("renderer and bridge scale viewport disagree".into());}
    let next=DirectOutputLayout{layout,legacy_physical_scale:None};
    let reflow=if primary.id==choice.connector() {
        let roles=installed_scale_layer_roles(state,primary.id,ScaleLayerCheck::Publication)?;
        Some(melania_native::layer_surface_layout::PreparedLayerReflow::prepare(&current.layout,&next.layout,&roles)
            .map_err(|e|format!("independent scale layer reflow: {e:?}"))?)
    } else {None};
    let staged=if let Some(saved)=pinned.as_ref() {saved.original_scene.clone()} else {
        state.direct_gpu_layout.stage_mode_viewport(&current.layout,&next.layout,viewport)?
    };
    let mut assignments=Vec::new();
    let mut layer_bindings=Vec::new();
    let mut expected=Vec::new();
    let mut roles=Vec::new();
    let mut x11_moves=Vec::new();
    for (slot,_) in &notice.rects {
        let slot=*slot;
        let surface=state.known_window_surfaces.get(slot)
            .filter(|surface|surface.is_alive()).ok_or("scale scene lost original surface")?;
        let rect=if slot<=2 {
            roles.push(InstalledDisplayRole{slot,surface:surface.clone(),x11:None});
            let index=state.retained_shell_index(surface).ok_or("scale scene lost original layer")?;
            let role=state.retained_panel_probe[index].as_ref().ok_or("scale scene lost layer binding")?;
            let band=if slot==1 {NativeSceneBand::Top} else {NativeSceneBand::Background};
            if role.slot!=slot || !role.mapped || role.destroyed ||
                NativeSceneBand::from(role.role.band())!=band || role.binding.connector()!=primary.id ||
                !role.binding.still_current(&state.presented_output_membership,&current.layout) {
                return Err("scale scene changed its pinned shell output or band".into());
            }
            if let Some(plan)=reflow.as_ref() {
                let prior=SurfaceOutputAssignment{entered:vec![primary.id],preferred:Some((primary.id,primary.scale))};
                if state.presented_output_membership.assignment(surface)!=Some(&prior) {
                    return Err("scale reflow lost the original shell output membership".into());
                }
                let entry=plan.geometry_if_current(&current.layout,&next.layout)
                    .map_err(|_|"stale independent layer geometry")?.iter().find(|entry|entry.role.slot==slot)
                    .ok_or("missing reflow layer slot")?;
                let binding=role.binding.stage_reflow_revision(&state.presented_output_membership,&current.layout,&next.layout,plan,slot)?;
                layer_bindings.push((index,binding,Some(entry.target)));
                let scale=next.layout.outputs().iter().find(|head|head.id==primary.id).ok_or("missing reflow output")?.scale;
                assignments.push((surface.clone(),SurfaceOutputAssignment{entered:vec![primary.id],preferred:Some((primary.id,scale))}));
                entry.target
            } else {
                layer_bindings.push((index,role.binding.stage_unchanged_output_revision(
                    &state.presented_output_membership,&current.layout,&next.layout)?,None));
                role.pointer_area.ok_or("scale scene lacks confirmed layer rectangle")?.rect
            }
        } else {
            let role=installed_display_app_role(state,slot,surface)?;
            if staged.is_visible(slot)!=Some(true) {
                return Err("scale scene lost its original visible app role".into());
            }
            let old=state.direct_gpu_layout.geometry(slot).ok_or("missing original app geometry")?;
            let new=staged.geometry(slot).ok_or("missing staged app geometry")?;
            if let Some(x11)=role.x11.as_ref() {
                if (old.width,old.height)!=(new.width,new.height) {
                    return Err("display scene cannot resize an original X11 retained buffer".into());
                }
                let geo=x11.window.geometry();
                if (geo.loc.x,geo.loc.y)!=(new.x,new.y) {
                    x11_moves.push((slot,x11.clone(),new));
                }
            }
            roles.push(role);
            let before=current.assignment(old,None)?;
            let after=next.assignment(new,before.preferred.map(|(id,_)|id))?;
            if before.entered!=after.entered || state.presented_output_membership.assignment(surface)!=Some(&before) {
                return Err("scale scene changed XDG connector membership".into());
            }
            assignments.push((surface.clone(),after));
            new
        };
        expected.push((slot,rect));
    }
    if expected!=notice.rects || pinned.as_ref().is_some_and(|old|old.roles!=roles) {
        return Err("renderer scale scene differs from independently staged Wayland roles".into());
    }
    let fd=owner.live_fd()?;
    notice.proof.verify_live_scanout(fd.as_fd(),epoch,next.layout.projections())?;
    if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(epoch) {
        return Err("installed scale scene lost its presentation epoch".into());
    }
    // Tie the confirmation policy to actual complete kernel timings,
    // the same raw route epoch and the real verified flip receipts.
    let preview_epoch=notice.proof.preview_epoch();
    if preview_epoch.presentation!=epoch ||
        pinned.as_ref().is_some_and(|saved|saved.epoch!=preview_epoch) {
        return Err("installed scale policy lost its original acquisition epoch".into());
    }
    let now=Instant::now();
    let raw_modes=notice.proof.readback_modes()?;
    let mut rendered=ScaledDesktopLayout::default();
    rendered.reconfigure_projected(notice.proof.projections().to_vec())
        .map_err(|e|format!("verified renderer scale projection: {e:?}"))?;
    let mut new_policy=if notice.restored {None} else {
        match choice {
            InstalledGeometrySelection::Scale(_)=>Some(InstalledScalePreview::prepare(&baseline.layout,
                baseline.layout.logical().revision(),&scale_requests.ok_or("scale notice lost its plan")?,
                raw_modes.clone(),preview_epoch,notice.generation(),now)
                .map_err(|e|format!("installed scale confirmation plan: {e:?}"))?),
            InstalledGeometrySelection::Orientation{..}|InstalledGeometrySelection::Resolution{..}=>Some(prepared_orientation.take()
                .ok_or("orientation notice lost its original confirmation policy")?.preview),
            InstalledGeometrySelection::Refresh{..}=>return Err("refresh reached geometry confirmation".into()),
        }
    };
    let policy=if let Some(saved)=pinned.as_mut() {&mut saved.policy}
        else {new_policy.as_mut().expect("new scale policy")};
    for receipt in notice.proof.verified_receipts() {
        if !policy.observe(receipt,Some(preview_epoch),now) {
            return Err("installed scale policy refused a genuine but stale receipt".into());
        }
    }
    // Prepare the complete output/event batch before mutating anything.
    // The renderer and bridge share only the pure geometry verifier;
    // each independently stages its scene and verifies real KMS ownership.
    policy.check_readback_before_publication(&rendered,raw_modes.clone(),Some(preview_epoch),now)
        .map_err(|e|format!("installed display prepublication raw mode check: {e:?}"))?;
    use melania_native::output_scale::{installed_same_mode_updates,installed_resolution_updates,InstalledSameModeChange};
    let mut updates=Vec::new();
    if matches!(choice,InstalledGeometrySelection::Resolution{..}) {
        // Only the original selected wl_output may receive a new raw
        // Mode; its spectator can change origin but not mode or scale.
        for change in installed_resolution_updates(current.layout.projections(),next.layout.projections(),choice.connector())
            .map_err(|e|format!("resolution publication invalid selected change: {e:?}"))? {
            let output=state.presented_output_membership.registered_output(change.connector)
                .ok_or("resolution publication lost original wl_output")?;
            let old=current.layout.projections().iter().find(|p|p.native_head().id==change.connector)
                .ok_or("resolution publication lost original projection")?.native_head();
            let live=output.current_mode().ok_or("resolution publication lost original Wayland mode")?;
            if (live.size.w,live.size.h)!=(i32::try_from(old.physical_width)?,i32::try_from(old.physical_height)?) {
                return Err("resolution publication original Wayland raw extent differs".into());
            }
            let mode=raw_modes.iter().find(|mode|mode.connector==change.connector)
                .ok_or("resolution publication lacks selected kernel timing")?;
            let key=melania_native::outputs::exact_mode_key(&mode.timing.0)
                .ok_or("invalid verified resolution mode key")?;
            let mode=Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
                refresh:i32::try_from(key.refresh_millihz)?};
            if change.raw_extent.is_some_and(|extent|extent!=(u32::from(key.width),u32::from(key.height))) ||
                (change.raw_extent.is_none() && live!=mode) {
                return Err("resolution publication differs from actual complete raw timing cohort".into());
            }
            updates.push((output,change.raw_extent.map(|_|mode),None,None,change.origin));
        }
        for mode in raw_modes.iter().filter(|mode|mode.connector!=choice.connector()) {
            let key=melania_native::outputs::exact_mode_key(&mode.timing.0).ok_or("invalid verified spectator mode")?;
            let live=state.presented_output_membership.registered_output(mode.connector)
                .and_then(|output|output.current_mode());
            if live!=Some(Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
                refresh:i32::try_from(key.refresh_millihz)?}) {
                return Err("resolution publication spectator Wayland timing changed".into());
            }
        }
        if updates.iter().filter(|(_,mode,_,_,_)|mode.is_some()).count()!=1 {
            return Err("resolution publication lacks exactly one verified raw mode".into());
        }
    } else {
        let kind=match choice {
            InstalledGeometrySelection::Scale(_)=>InstalledSameModeChange::Scale,
            InstalledGeometrySelection::Orientation{..}=>InstalledSameModeChange::Orientation,
            _=>return Err("raw timing reached same-mode geometry output batch".into()),
        };
        for change in installed_same_mode_updates(current.layout.projections(),next.layout.projections(),
            choice.connector(),kind)
            .map_err(|e|format!("scale publication invalid selected change: {e:?}"))? {
            let output=state.presented_output_membership.registered_output(change.connector)
                .ok_or("scale publication lost its original wl_output")?;
            let scale=change.scale.map(|scale|Scale::Fractional(f64::from(scale.numerator())/120.0));
            updates.push((output,None,scale,change.orientation.map(projection_output_transform),change.origin));
        }
        if kind==InstalledSameModeChange::Orientation &&
            updates.iter().filter(|(_,_,_,transform,_)|transform.is_some()).count()!=1 {
            return Err("orientation publication lacks the exact selected transform".into());
        }
    }
    let expected_updates=1+usize::from(next.layout.outputs().iter().any(|head|
        head.id!=choice.connector() && current.layout.outputs().iter().any(|old|old.id==head.id &&
            (old.logical_x,old.logical_y)!=(head.logical_x,head.logical_y))));
    let expected_assignments=notice.rects.len()-(if reflow.is_some(){0}else{2});
    if updates.len()!=expected_updates || assignments.len()!=expected_assignments {
        return Err("scale publication did not modify exactly the intended head".into());
    }
    let (width,height)=viewport.size();
    if !state.window_interaction.resize_output(width,height) {
        return Err("scale publication cannot update input viewport".into());
    }
    state.confirmed_multihead_pointer_layout.confirm_mode(staged.clone())?;
    state.absolute_output_devices.accepted_motion(None);
    let (x,y)=viewport.clamp_pointer(state.pointer_position.x,state.pointer_position.y);
    state.pointer_position=next.layout.logical().nearest_drawable_point(x,y)
        .ok_or("scale publication has no drawable pointer position")?.into();
    let before=state.verified_shm_outputs.replace(next).expect("validated old scale layout");
    let mut configures=Vec::new();
    let mut superseded_redraws=Vec::new();
    for (index,binding,target) in layer_bindings {
        let layer=state.retained_panel_probe[index].as_mut().expect("verified original layer");
        layer.binding=binding;
        if let Some(target)=target {
            // The independently verified publication check above permits
            // exactly one unsampled, old-extent redraw of this same role.
            // Its old-sized source was never sampled and is not credited
            // with a presentation receipt. A wl_surface.frame callback
            // is a redraw/throttling hint, not presentation feedback.
            // Hold it locally until the real reflow image and the new
            // configure are independently verified, so a toolkit waiting
            // on that pacing hint can now submit the fresh-size pixels.
            if let Some((_,flight))=layer.pending.take() {
                let RetainedPanelFlight::Pixels(source,callbacks,_)=flight else {
                    return Err("scale reflow attempted to supersede shell removal".into());
                };
                if source.is_alive(){source.release();}
                superseded_redraws.push((index,layer.slot,layer.surface.wl_surface().clone(),callbacks));
                println!("MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_SUPERSEDED_PENDING slot={}",layer.slot);
            }
            layer.pointer_area=Some(ConfirmedShellPointerArea{rect:target,clipped:target});
            configures.push((index,(target.width,target.height)));
        }
    }
    let before_scene=std::mem::replace(&mut state.direct_gpu_layout,staged.clone());
    // KMS already presented exactly this staged scene. Synchronize managed
    // X11 root positions without a client resize, before admitting fresh
    // ordinary commits or sending any frame callback.
    for (slot,x11,rect) in x11_moves {
        if x11.window.xwm_id()!=Some(x11.xwm) || x11.window.window_id()!=x11.xid ||
            state.native_x11_slot(x11.xwm,&x11.window)!=Some(slot) {
            return Err("display publication lost original X11 identity".into());
        }
        x11.window.configure(Rectangle::from_loc_and_size((rect.x,rect.y),(rect.width,rect.height)))?;
        println!("MELANIA_NATIVE_INSTALLED_DISPLAY_X11_MOVE_VERIFIED slot={slot} x={} y={} width={} height={}",
            rect.x,rect.y,rect.width,rect.height);
    }
    for (output,mode,scale,transform,origin) in updates {
        output.change_current_state(mode,transform,scale,origin.map(Into::into));
        if mode.is_some() && output.current_mode()!=mode {
            return Err("original wl_output did not adopt verified raw resolution".into());
        }
    }
    for (surface,assignment) in assignments {
        state.presented_output_membership.publish_confirmed(&surface,assignment)?;
    }
    // Deliver updated output geometry/preferences before the new layer
    // configure in the same event batch. Only a fresh ordinary receipt
    // for the acknowledged size completes each reflow.
    for (index,extent) in configures {
        let layer=state.retained_panel_probe[index].as_mut().expect("verified original layer");
        layer.surface.with_pending_state(|state|state.size=Some(extent.into()));
        let serial=layer.surface.send_configure();
        layer.configure=Some((serial,extent));
        layer.acknowledged=None;
        layer.reflow_pending=Some((notice.generation(),serial,extent));
        println!("MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation={} slot={} serial={} width={} height={}",
            notice.generation(),layer.slot,u32::from(serial),extent.0,extent.1);
    }
    let published_at=Instant::now();
    let published=&state.verified_shm_outputs.as_ref().expect("published scale geometry").layout;
    let verified=policy.verify_publication(&rendered,published,raw_modes,Some(preview_epoch),published_at)
        .map_err(|e|format!("installed scale publication policy: {e:?}"))?;
    if notice.restored {
        if verified!=PreviewState::Restored {return Err("scale restoration was not settled by policy".into());}
        let saved=pinned.take().ok_or("scale restore lost its original policy")?;
        println!("MELANIA_NATIVE_INSTALLED_SCALE_{} elapsed_ms={}",
            if saved.explicit_revert {"REVERTED"} else {"EXPIRED_RESTORED"},saved.published_at.elapsed().as_millis());
    } else {
        if !matches!(verified,PreviewState::AwaitingConfirmation(_)) {
            return Err("scale trial did not begin its confirmation interval".into());
        }
        *pinned=Some(PublishedInstalledScaleScene{original:before,original_scene:before_scene,
            candidate_scene:staged,roles,policy:new_policy.take().expect("verified scale policy"),
            epoch:preview_epoch,published_at,explicit_revert:false});
        println!("MELANIA_NATIVE_INSTALLED_SCALE_CONFIRMATION_STARTED seconds=50");
    }
    // The full retained scene has now actually reached both acquired
    // CRTCs, the original visible layer has its new configure, and the
    // publication policy accepted the exact generation. Send only the
    // superseded commit's pacing notification, not any old frame ACK.
    // Fresh ordinary shell pixels still require exact configure ACK and
    // their own KMS receipt; the timer and recovery gates stay unchanged.
    let callback_time=(state.continuous_frame_count as u32).saturating_mul(16);
    for (index,slot,surface,callbacks) in superseded_redraws {
        let layer=state.retained_panel_probe[index].as_ref().ok_or("reflow redraw lost original layer")?;
        if layer.slot!=slot || !layer.mapped || layer.destroyed ||
            layer.surface.wl_surface()!=&surface || !surface.is_alive() ||
            state.known_window_surfaces.get(slot)!=Some(&surface) ||
            !layer.reflow_pending.is_some_and(|(generation,serial,extent)|
                generation==notice.generation() && layer.configure==Some((serial,extent))) ||
            layer.pending.is_some() || layer.inflight.is_some() {
            return Err("reflow redraw hint lost verified original visible layer".into());
        }
        let mut count=0usize;
        for callback in callbacks {
            if callback.is_alive(){callback.done(callback_time);count+=1;}
        }
        println!("MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_REDRAW_HINT slot={slot} callbacks={count}");
    }
    println!("MELANIA_NATIVE_INSTALLED_SCALE_SCENE_BRIDGE_VERIFIED={} roles={}",
        if notice.restored {"restored"} else {"candidate"},notice.rects.len());
    println!("MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED={} viewport={}x{}",
        if notice.restored {"restored"} else {"candidate"},width,height);
    Ok(())
}

/// A renderer may reject an allocation or TEST_ONLY before any write.
/// Check the untouched original cohort independently, including every
/// live role and raw kernel timing, before releasing the ordinary fence.
fn verify_installed_resolution_rejection(
    state:&BridgeState,notice:&melania_native::native_gbm_scanout::InstalledScaleSceneNotice,
    owner:&OwnedSeatCard,epoch:melania_native::native_mode_preview::ModePreviewEpoch,
    baseline:&[melania_native::native_mode_preview::OutputMode<melania_native::InstalledRawMode>],
)->Result<(),Box<dyn Error>> {
    use std::os::fd::AsFd;
    if !notice.rejected || notice.kept || notice.restored ||
        !notice.proof.verified_receipts().is_empty() || !state.installed_scale_frame_fence ||
        !state.installed_scale_deferred_shm_is_safe() ||
        notice.proof.preview_epoch()!=epoch ||
        state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(epoch.presentation) ||
        notice.viewport!=state.direct_gpu_layout.viewport() ||
        state.known_window_surfaces.live_count()!=notice.rects.len() ||
        state.known_window_surfaces.retiring_count()!=0 || notice.rects.len()<3 ||
        notice.rects.windows(2).any(|pair|pair[0].0>=pair[1].0) ||
        notice.rects[0].0!=1 || notice.rects[1].0!=2 ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() {
        return Err("unproved resolution rejection cannot release the original frame fence".into());
    }
    let current=&state.verified_shm_outputs.as_ref().ok_or("rejected resolution lost original layout")?.layout;
    let fd=owner.live_fd()?;
    notice.proof.verify_live_scanout(fd.as_fd(),epoch.presentation,current.projections())?;
    let mut actual=notice.proof.readback_modes()?;
    let mut expected=baseline.to_vec();
    actual.sort_unstable_by_key(|mode|mode.connector);
    expected.sort_unstable_by_key(|mode|mode.connector);
    if actual!=expected {
        return Err("rejected resolution changed original raw timing cohort".into());
    }
    for (slot,rect) in &notice.rects {
        let surface=state.known_window_surfaces.get(*slot).filter(|surface|surface.is_alive())
            .ok_or("rejected resolution lost an original Wayland role")?;
        let verified=if *slot<=2 {
            let index=state.retained_shell_index(surface).ok_or("rejected resolution lost shell role")?;
            let role=state.retained_panel_probe[index].as_ref().ok_or("rejected resolution lost shell binding")?;
            if !role.mapped || role.destroyed || role.slot!=*slot ||
                !role.binding.still_current(&state.presented_output_membership,current) {
                return Err("rejected resolution changed the original layer scope".into());
            }
            role.pointer_area.ok_or("rejected resolution lost shell geometry")?.rect
        } else {
            installed_display_app_role(state,*slot,surface)?;
            state.direct_gpu_layout.geometry(*slot).ok_or("rejected resolution lost XDG geometry")?
        };
        if &verified!=rect {return Err("rejected resolution changed original scene geometry".into());}
    }
    Ok(())
}

/// Pinned original live role inventory and layer anchor plan. The seat
/// remains acquired, but ordinary presentation tokens are quarantined
/// until the actual survivor repaint is independently verified.
/// Retire an unresolved geometry preview only when the changed connector
/// is itself the one actually removed and the originally verified
/// surviving projection is byte-for-byte unchanged. Never confirm the
/// vanished preview or restore its old route.
fn installed_withdrawal_scope_matches(
    state:&BridgeState,choice:Option<&InstalledGeometrySelection>,
    saved:Option<&PublishedInstalledScaleScene>,requested:bool,
    decision_pending:bool, generations:melania_native::output_scale::InstalledScaleGenerations,
    key:melania_native::native_presentation_guard::InstalledTopologyKey,discarded:Option<u64>,
)->bool {
    if decision_pending || state.installed_x11_topology_experiment && discarded.is_some() {return false;}
    match (discarded,choice,saved,requested) {
        (None,None,None,false)=>key.generation==generations.candidate(),
        (Some(discarded),Some(choice),Some(saved),true)=>{
            use melania_native::output_scale::{ScanoutProjection,ScaledOutput,installed_withdrawal_survivor_projection_matches};
            if !matches!(choice,InstalledGeometrySelection::Scale(_)|InstalledGeometrySelection::Orientation{..}|InstalledGeometrySelection::Resolution{..}) ||
                discarded!=generations.candidate() ||
                key.generation!=generations.restoration() || saved.epoch.routing_revision!=key.previous_routing {
                return false;
            }
            let Some(current)=state.verified_shm_outputs.as_ref() else {return false;};
            let Some(before)=saved.original.layout.projections().iter().find(|projection|projection.native_head().id==key.survivor).copied()
                else {return false;};
            let Some(live)=current.layout.projections().iter().find(|projection|projection.native_head().id==key.survivor).copied()
                else {return false;};
            let valid=if choice.connector()==key.removed {before==live}
                else if choice.connector()==key.survivor {
                    ScanoutProjection::new(ScaledOutput{logical_x:0,logical_y:0,..before.native_head()},before.orientation())
                        .is_some_and(|desired|{
                            if matches!(choice,InstalledGeometrySelection::Resolution{..}) {
                                melania_native::output_scale::installed_withdrawal_survivor_raw_restore_matches(live,desired,before)
                            } else if matches!(choice,InstalledGeometrySelection::Scale(_)|InstalledGeometrySelection::Orientation{..}) {
                                installed_withdrawal_survivor_projection_matches(live,desired,Some(before))
                            } else {false}
                        })
                } else {false};
            valid && saved.roles.iter().all(|role|role.x11.is_none() &&
                role.surface.is_alive() && state.known_window_surfaces.get(role.slot)==Some(&role.surface))
        },
        _=>false,
    }
}

#[allow(dead_code)]
struct InstalledWithdrawalBridgePlan {
    key:melania_native::native_presentation_guard::InstalledTopologyKey,
    udev:melania_native::native_gpu_watch::ConnectorReprobe,
    fence:melania_native::native_presentation_guard::InstalledTopologyFence,
    original:DirectOutputLayout,
    original_scene:RetainedGpuLayout,
    roles:Vec<(u64,WlSurface)>,
    apps:Vec<InstalledDisplayRole>,
    layers:melania_native::layer_surface_layout::PreparedLayerWithdrawal,
    next:DirectOutputLayout,
    candidate_scene:RetainedGpuLayout,
    restore_raw:Option<melania_native::InstalledRawMode>,
}
// A fixture can hold only an already settled actual bridge frame. Its
// root witness is never presentation or a connector-state substitute.
fn fixture_topology_boundary_settled(state:&BridgeState)->bool {
    state.installed_scale_last_frame.is_some() &&
    state.continuous_inflight.is_none() && state.continuous_pending.is_none() &&
    state.continuous_client_ledger.waiting_len()==0 &&
    state.direct_gpu_pending.is_none() && state.direct_gpu_clients.is_idle() &&
    state.direct_gpu_shm_waiting.is_empty() && state.direct_gpu_shm_inflight.is_none() &&
    state.direct_gpu_removal_queue.is_empty() && state.direct_gpu_removal_inflight.is_none() &&
    state.direct_gpu_move_inflight.is_none() && state.direct_gpu_raise_inflight.is_none() &&
    state.direct_gpu_visibility_inflight.is_none() && state.known_window_surfaces.retiring_count()==0 &&
    state.presented_output_membership.mapped_count()==state.known_window_surfaces.live_count() &&
    state.window_interaction.active_key().is_none() && state.pointer_buttons_held.is_empty() &&
    !state.lock_input.input_blocked() &&
    state.native_presentation_guard.ticket(state.lifecycle.seat_active()).is_some()
}
// This deliberately does not cover an in-flight app resize, foreign
// buffer, removal, move, protected frame, or a changing shell extent.
// The only admitted old frame is an exact already mapped primary shell
// pixel update. Its callback is quarantined separately until publication.
fn installed_withdrawal_shell_candidate(state:&BridgeState)->Option<InstalledWithdrawalShellDrain> {
    let (planned,clients,output)=state.continuous_inflight.as_ref()?;
    let (index,slot,ticket)=state.retained_ticket?;
    if *planned!=ticket || !clients.is_empty() ||
        output.as_ref().is_some_and(|flight|flight.membership.is_some()) ||
        state.continuous_client_ledger.waiting_len()!=0 ||
        !state.direct_gpu_clients.is_idle() || !state.direct_gpu_shm_waiting.is_empty() ||
        !state.direct_gpu_removal_queue.is_empty() || state.known_window_surfaces.retiring_count()!=0 ||
        state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() {
        return None;
    }
    let layer=state.retained_panel_probe.get(index)?.as_ref()?;
    let live=&state.verified_shm_outputs.as_ref()?.layout;
    let primary=live.outputs().iter().min_by_key(|head|head.logical_x)?.id;
    let old=layer.pointer_area?;
    let RetainedPanelFlight::Pixels(source,_,area)=layer.inflight.as_ref()? else {return None;};
    if slot>2 || layer.slot!=slot || !layer.mapped || layer.destroyed ||
        !source.is_alive() || old.rect!=area.rect || old.clipped!=area.clipped ||
        layer.pending.is_some() || layer.deferred.is_some() || layer.reflow_pending.is_some() ||
        layer.binding.connector()!=primary ||
        !layer.binding.still_current(&state.presented_output_membership,live) ||
        layer.configure.is_none_or(|(_,extent)|extent!=(old.rect.width,old.rect.height)) ||
        layer.acknowledged!=Some((old.rect.width,old.rect.height)) ||
        state.known_window_surfaces.get(slot)!=Some(layer.surface.wl_surface()) {
        return None;
    }
    Some(InstalledWithdrawalShellDrain{index,slot,planned:*planned,connector:primary,
        surface:layer.surface.wl_surface().clone(),area:old,rendered:None})
}

fn installed_withdrawal_app_candidate(state:&BridgeState)->Option<InstalledWithdrawalAppDrain> {
    let (planned,clients,output)=state.continuous_inflight.as_ref()?;
    let [(surface,buffer)]=clients.as_slice() else {return None;};
    let slot=state.known_window_surfaces.id_of(surface)?;
    let rect=state.direct_gpu_layout.geometry(slot)?;
    let live=state.verified_shm_outputs.as_ref()?;
    if state.retained_ticket.is_some() || slot<=2 || !surface.is_alive() || !buffer.is_alive() ||
        state.direct_gpu_shm_inflight.as_ref()!=Some(buffer) ||
        smithay::wayland::dmabuf::get_dmabuf(buffer).is_ok() ||
        output.as_ref().is_some_and(|flight|flight.membership.is_some()) ||
        state.continuous_client_ledger.waiting_len()!=0 ||
        state.direct_gpu_clients.waiting_len()!=0 || !state.direct_gpu_shm_waiting.is_empty() ||
        state.gpu_resize_pending.is_some() || state.native_x11_resize.is_some() ||
        state.native_x11_mode_pending.is_some() || state.native_x11_mode_inflight.is_some() ||
        !state.direct_gpu_slots.contains(&slot) ||
        state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
        !state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface) ||
        state.presented_output_membership.assignment(surface)!=Some(&live.assignment(rect,None).ok()?) ||
        state.explicit_release.is_some() || state.known_window_surfaces.retiring_count()!=0 ||
        state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() {
        return None;
    }
    Some(InstalledWithdrawalAppDrain{slot,planned:*planned,surface:surface.clone(),
        buffer:buffer.clone(),extent:(rect.width,rect.height),rendered:None})
}

#[allow(dead_code)]
fn prepare_installed_withdrawal_bridge(
    state:&mut BridgeState,before:PresentationToken,
    key:melania_native::native_presentation_guard::InstalledTopologyKey,
    udev:melania_native::native_gpu_watch::ConnectorReprobe,
    restore_survivor:Option<melania_native::output_scale::ScanoutProjection>,
    restore_raw:Option<melania_native::InstalledRawMode>,
)->Result<(InstalledWithdrawalBridgePlan,Vec<melania_native::layer_surface_layout::LayerReflowRole>),Box<dyn Error>> {
    use melania_native::{output_scale::ScanoutProjection,layer_surface_layout::PreparedLayerWithdrawal};
    if state.gpu_watch.connector_reprobe_pending()!=Some(udev) ||
        state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(before) ||
        state.continuous_inflight.is_some() || state.continuous_pending.is_some() ||
        state.direct_gpu_pending.is_some() ||
        (!state.direct_gpu_clients.is_idle() && !state.installed_scale_deferred_shm_is_safe()) ||
        state.direct_gpu_shm_inflight.is_some() || state.direct_gpu_removal_inflight.is_some() ||
        !state.direct_gpu_removal_queue.is_empty() || state.continuous_client_ledger.waiting_len()!=0 ||
        state.known_window_surfaces.retiring_count()!=0 ||
        state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
        state.lock_input.input_blocked() {
        return Err("withdrawal cannot fence an unsettled original desktop".into());
    }
    let current=state.verified_shm_outputs.as_ref().ok_or("withdrawal lost original layout")?;
    if current.layout.projections().len()!=2 || current.legacy_physical_scale.is_some() ||
        current.layout.logical().get(key.removed).is_none() {
        return Err("withdrawal lost the original two-head output inventory".into());
    }
    let old=current.layout.projections().iter().find(|projection|projection.native_head().id==key.survivor)
        .copied().ok_or("withdrawal lost original surviving projection")?;
    let target=restore_survivor.unwrap_or(old);
    let projection=ScanoutProjection::new(melania_native::output_scale::ScaledOutput{
        logical_x:0,logical_y:0,..target.native_head()},target.orientation())
        .ok_or("withdrawal cannot normalize surviving output")?;
    let viewport=GpuViewport::for_single_origin_projection(projection,key.survivor)?;
    let mut layout=current.layout.clone();
    layout.reconfigure_projected(vec![projection]).map_err(|e|format!("withdrawal geometry: {e:?}"))?;
    let primary=current.layout.outputs().iter().min_by_key(|head|head.logical_x)
        .ok_or("withdrawal lost pinned primary layer output")?.id;
    if state.installed_withdrawal_shell_drain.as_ref().is_some_and(|drain|
        drain.rendered.is_none() || drain.connector!=key.survivor ||
        state.installed_scale_last_frame!=Some(drain.identity()) || restore_survivor.is_some()) {
        return Err("connector quarantine has no verified same-geometry surviving shell receipt".into());
    }
    if state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|
        drain.rendered.is_none() || state.installed_scale_last_frame!=Some(drain.identity()) ||
        state.known_window_surfaces.get(drain.slot)!=Some(&drain.surface) ||
        restore_survivor.is_some()) {
        return Err("connector quarantine has no verified retained app receipt on unchanged survivor".into());
    }
    let layer_check=if state.installed_scale_frame_fence {
        ScaleLayerCheck::Publication
    } else {ScaleLayerCheck::Boundary};
    let layer_roles=installed_scale_layer_roles(state,primary,layer_check)?;
    let layers=match restore_survivor {
        Some(original) if restore_raw.is_some()=>PreparedLayerWithdrawal::prepare_restoring_raw_survivor(&current.layout,&layout,key.removed,original,&layer_roles),
        Some(original)=>PreparedLayerWithdrawal::prepare_restoring_survivor(&current.layout,&layout,key.removed,original,&layer_roles),
        None=>PreparedLayerWithdrawal::prepare(&current.layout,&layout,key.removed,&layer_roles),
    }.map_err(|e|format!("withdrawal layer anchor plan: {e:?}"))?;
    let mut roles=Vec::new();
    for layer in &layer_roles {
        let surface=state.known_window_surfaces.get(layer.slot).filter(|surface|surface.is_alive())
            .ok_or("withdrawal lost original shell layer")?;
        let index=state.retained_shell_index(surface).ok_or("withdrawal lost original shell binding")?;
        let binding=&state.retained_panel_probe[index].as_ref().ok_or("withdrawal lost original shell state")?.binding;
        if binding.connector()==key.removed && !binding.automatic_output() {
            return Err("explicitly bound removed shell must be closed/recreated before recovery".into());
        }
        // Check the independently computed binding against both original
        // live globals, before either output is withdrawn.
        binding.stage_withdrawal_revision(&state.presented_output_membership,&current.layout,&layout,&layers,layer.slot)?;
        roles.push((layer.slot,surface.clone()));
    }
    let staged=state.direct_gpu_layout.stage_installed_withdrawal(&current.layout,&layout,viewport,key.removed)?;
    let mut apps=Vec::new();
    for (slot,rect) in state.direct_gpu_layout.bottom_to_top().filter(|(slot,_)|*slot>2) {
        let surface=state.known_window_surfaces.get(slot).filter(|surface|surface.is_alive())
            .ok_or("withdrawal lost an original app surface")?;
        let role=installed_display_app_role(state,slot,surface)?;
        if state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
            state.presented_output_membership.assignment(surface)!=Some(&current.assignment(rect,None)?) {
            return Err("withdrawal initial scope requires original settled visible roots".into());
        }
        if let Some(x11)=role.x11.as_ref() {
            let actual=x11.window.geometry();
            let next=staged.geometry(slot).ok_or("withdrawal lost exact X11 destination")?;
            if !state.installed_x11_topology_experiment || restore_survivor.is_some() || restore_raw.is_some() ||
                (actual.loc.x,actual.loc.y,actual.size.w,actual.size.h)!=(rect.x,rect.y,rect.width,rect.height) ||
                (next.width,next.height)!=(rect.width,rect.height) {
                return Err("withdrawal cannot resize, replace or move an unverified X11 retained buffer".into());
            }
        }
        apps.push(role);
        roles.push((slot,surface.clone()));
    }
    roles.sort_unstable_by_key(|(slot,_)|*slot);
    if roles.len()!=state.known_window_surfaces.live_count() || roles.len()<3 {
        return Err("withdrawal omitted an original live shell/app role".into());
    }
    let fence=state.native_presentation_guard.begin_installed_withdrawal(before,state.lifecycle.seat_active(),key,Instant::now())
        .map_err(|e|format!("withdrawal presentation quarantine: {e:?}"))?;
    state.installed_scale_frame_fence=true;
    Ok((InstalledWithdrawalBridgePlan{key,udev,fence,original:current.clone(),
        original_scene:state.direct_gpu_layout.clone(),roles,apps,layers,
        next:DirectOutputLayout{layout,legacy_physical_scale:None},candidate_scene:staged,restore_raw},layer_roles))
}

/// Publish one actual survivor, after the renderer independently stages
/// the scene and supplies a fresh real CRTC receipt in a new routing
/// revision. Unplug is not a fake ordinary frame or a new libseat login.
#[allow(dead_code)]
fn publish_installed_withdrawal_bridge(
    state:&mut BridgeState,global_bridge:&mut LiveMultiModeBridge,
    notice:&melania_native::native_gbm_scanout::InstalledWithdrawalSceneNotice,
    owner:&OwnedSeatCard,card_path:&Path,plan:InstalledWithdrawalBridgePlan,
)->Result<PresentationToken,Box<dyn Error>> {
    use std::os::fd::AsFd;
    if plan.key!=notice.key || state.gpu_watch.connector_reprobe_pending()!=Some(plan.udev) ||
        !state.installed_scale_frame_fence || !state.installed_scale_deferred_shm_is_safe() ||
        state.verified_shm_outputs.as_ref().is_none_or(|current|
            current.legacy_physical_scale!=plan.original.legacy_physical_scale ||
            current.layout.logical().revision()!=plan.original.layout.logical().revision() ||
            current.layout.projections()!=plan.original.layout.projections()) ||
        state.direct_gpu_layout!=plan.original_scene ||
        state.known_window_surfaces.live_count()!=plan.roles.len() ||
        state.known_window_surfaces.retiring_count()!=0 ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
        global_bridge.globals.len()!=2 || !global_bridge.globals.contains_key(&plan.key.removed) ||
        !global_bridge.globals.contains_key(&plan.key.survivor) ||
        plan.candidate_scene.viewport()!=notice.viewport {
        return Err("withdrawal publication lost its pinned original scene or udev revision".into());
    }
    let survivor=state.presented_output_membership.registered_output(plan.key.survivor)
        .ok_or("withdrawal lost original surviving wl_output resource")?;
    let layer_geometry=plan.layers.geometry_if_current(&plan.original.layout,&plan.next.layout)
        .map_err(|_|"withdrawal layer reflow plan is stale")?;
    let mut expected=Vec::new();
    let mut assignments=Vec::new();
    let mut bindings=Vec::new();
    let survivor_scale=plan.next.layout.outputs().first().ok_or("missing surviving scale")?.scale;
    let mut x11_moves=Vec::new();
    for (slot,surface) in &plan.roles {
        if !surface.is_alive() || state.known_window_surfaces.get(*slot)!=Some(surface) {
            return Err("withdrawal publication replaced an original Wayland role".into());
        }
        let rect=if *slot<=2 {
            let index=state.retained_shell_index(surface).ok_or("withdrawal lost layer role")?;
            let role=state.retained_panel_probe[index].as_ref().ok_or("withdrawal lost layer state")?;
            let entry=layer_geometry.iter().find(|entry|entry.role.slot==*slot)
                .ok_or("withdrawal missing original layer geometry")?;
            if !role.mapped || role.destroyed || role.inflight.is_some() ||
                role.configure.is_none_or(|(_,extent)|extent!=(entry.role.original.width,entry.role.original.height)) ||
                role.acknowledged!=Some((entry.role.original.width,entry.role.original.height)) {
                return Err("withdrawal original layer changed before publication".into());
            }
            if role.pending.as_ref().is_some_and(|(_,flight)|!matches!(flight,
                RetainedPanelFlight::Pixels(source,_,area) if source.is_alive() &&
                    area.rect==entry.role.original && area.clipped==entry.role.original)) {
                return Err("withdrawal encountered a foreign pending layer redraw".into());
            }
            let binding=role.binding.stage_withdrawal_revision(&state.presented_output_membership,
                &plan.original.layout,&plan.next.layout,&plan.layers,*slot)?;
            let changed=entry.role.original!=entry.target || entry.role.connector!=entry.target_connector;
            bindings.push((index,binding,entry.target,changed));
            assignments.push((surface.clone(),SurfaceOutputAssignment{entered:vec![plan.key.survivor],
                preferred:Some((plan.key.survivor,survivor_scale))}));
            entry.target
        } else {
            let rect=plan.candidate_scene.geometry(*slot).ok_or("withdrawal lost staged original app")?;
            let pinned=plan.apps.iter().find(|role|role.slot==*slot)
                .ok_or("withdrawal lost original app family")?;
            if &installed_display_app_role(state,*slot,surface)?!=pinned {
                return Err("withdrawal original XDG or X11 family changed before publication".into());
            }
            if let Some(x11)=pinned.x11.as_ref() {
                let prior=plan.original_scene.geometry(*slot).ok_or("withdrawal lost exact X11 original geometry")?;
                let actual=x11.window.geometry();
                if (actual.loc.x,actual.loc.y,actual.size.w,actual.size.h)!=(prior.x,prior.y,prior.width,prior.height) ||
                    (prior.width,prior.height)!=(rect.width,rect.height) {
                    return Err("withdrawal X11 geometry or extent changed before receipt".into());
                }
                x11_moves.push((*slot,x11.clone(),rect,(prior.x,prior.y)!=(rect.x,rect.y)));
            }
            let assignment=plan.next.assignment(rect,None)?;
            if assignment.entered.as_slice()!=[plan.key.survivor] {
                return Err("withdrawal did not place original XDG root on surviving head".into());
            }
            assignments.push((surface.clone(),assignment));
            rect
        };
        expected.push((*slot,rect));
    }
    if expected!=notice.rects {return Err("withdrawal worker and independent bridge geometry disagree".into());}
    let fd=owner.live_fd()?;
    notice.verify_live_scanout(fd.as_fd(),plan.next.layout.projections())?;
    let changed_mode=if let Some(original)=plan.restore_raw {
        let modes=notice.scanout.readback_modes()?;
        let actual=modes.iter().find(|mode|mode.connector==plan.key.survivor)
            .ok_or("withdrawal rollback lost actual surviving raw mode")?;
        if !notice.raw_restored() || actual.timing!=original {
            return Err("withdrawal did not actually restore the originally verified surviving raw timing".into());
        }
        let timing=melania_native::outputs::exact_mode_key(&original.0).ok_or("withdrawal restored mode invalid")?;
        Some(Mode{size:(i32::from(timing.width),i32::from(timing.height)).into(),
            refresh:i32::try_from(timing.refresh_millihz)?})
    } else {
        if notice.raw_restored() {return Err("withdrawal unexpectedly restored an unselected raw timing".into());}
        None
    };
    let (width,height)=notice.viewport.size();
    if !state.window_interaction.resize_output(width,height) {
        return Err("withdrawal cannot update input viewport".into());
    }
    state.confirmed_multihead_pointer_layout.confirm_mode(plan.candidate_scene.clone())?;
    state.absolute_output_devices.accepted_motion(None);
    state.pointer_position=notice.viewport.clamp_pointer(state.pointer_position.x,state.pointer_position.y).into();
    let mut redraws=Vec::new();
    for (index,binding,target,changed) in bindings {
        let role=state.retained_panel_probe[index].as_mut().expect("verified original layer");
        role.binding=binding;
        role.pointer_area=Some(ConfirmedShellPointerArea{rect:target,clipped:target});
        if changed {
            if let Some((_,flight))=role.pending.take() {
                let RetainedPanelFlight::Pixels(source,callbacks,_)=flight else {
                    return Err("withdrawal attempted to supersede shell removal".into());
                };
                if source.is_alive(){source.release();}
                redraws.extend(callbacks);
            }
            let extent=(target.width,target.height);
            role.surface.with_pending_state(|state|state.size=Some(extent.into()));
            let serial=role.surface.send_configure();
            role.configure=Some((serial,extent));
            role.acknowledged=None;
            role.reflow_pending=Some((plan.key.generation,serial,extent));
        }
    }
    let before=plan.original.layout.projections().iter().find(|projection|projection.native_head().id==plan.key.survivor)
        .ok_or("withdrawal lost current survivor transform")?;
    let after=plan.next.layout.projections().first().ok_or("withdrawal lost restored survivor transform")?;
    let changed_transform=(before.orientation()!=after.orientation()).then(||projection_output_transform(after.orientation()));
    let changed_scale=(before.native_head().scale!=after.native_head().scale).then(||{
        let scale=after.native_head().scale.numerator();
        if scale==120 {Scale::Integer(1)}else{Scale::Fractional(f64::from(scale)/120.0)}
    });
    let restored_survivor_geometry=changed_transform.is_some() || changed_scale.is_some() || changed_mode.is_some();
    state.verified_shm_outputs=Some(plan.next);
    state.direct_gpu_layout=plan.candidate_scene;
    for (slot,x11,rect,moved) in x11_moves {
        if x11.window.xwm_id()!=Some(x11.xwm) || x11.window.window_id()!=x11.xid ||
            state.native_x11_slot(x11.xwm,&x11.window)!=Some(slot) {
            return Err("withdrawal lost original X11 identity".into());
        }
        if moved {x11.window.configure(Rectangle::from_loc_and_size((rect.x,rect.y),(rect.width,rect.height)))?;}
        println!("MELANIA_NATIVE_INSTALLED_TOPOLOGY_X11_ROLE_VERIFIED phase=withdrawal slot={slot} xid={} x={} y={} width={} height={} moved={moved}",
            x11.xid,rect.x,rect.y,rect.width,rect.height);
    }
    let retiring=global_bridge.globals.remove(&plan.key.removed).ok_or("withdrawal lost retiring global")?;
    state.presented_output_membership.withdraw_confirmed(plan.key.removed,
        assignments.iter().map(|(surface,membership)|(surface,membership.clone())).collect())?;
    state.retired_output_globals.schedule(retiring.clone(),Instant::now())?;
    state.display_handle.disable_global::<BridgeState>(retiring);
    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_GLOBAL_DISABLED=true");
    survivor.change_current_state(changed_mode,changed_transform,changed_scale,Some((0,0).into()));
    if let Some(mode)=changed_mode {survivor.set_preferred(mode);}
    state.output=survivor;
    if state.installed_lock_primary.is_some() {state.installed_lock_primary=Some(plan.key.survivor);}
    let mode=notice.scanout.readback_modes()?.into_iter().next().ok_or("withdrawal omitted surviving mode")?;
    let key=melania_native::outputs::exact_mode_key(&mode.timing.0)
        .ok_or("withdrawal survivor has invalid verified timing key")?;
    let projection=notice.scanout.projections().first().ok_or("withdrawal lost surviving projection")?;
    global_bridge.base=vec![(projection.native_head(),key,projection.orientation())];
    let verified=notice.verify_live_scanout(owner.live_fd()?.as_fd(),
        state.verified_shm_outputs.as_ref().expect("published survivor").layout.projections());
    let token=state.native_presentation_guard.finish_installed_withdrawal(
        plan.fence,notice.proof,state.lifecycle.seat_active(),Instant::now(),|_|verified.is_ok())
        .map_err(|e|format!("withdrawal new presentation proof: {e:?}"))?;
    if !state.gpu_watch.finish_connector_reprobe(plan.udev,card_path) {
        state.native_presentation_guard.revoke();
        return Err("withdrawal lost latest same-card reprobe".into());
    }
    // Only the fresh independently verified survivor repaint can release
    // the previously quarantined same-size shell pixels and callbacks.
    let callback_time=(state.continuous_frame_count as u32).saturating_mul(16);
    if let Some(drain)=state.installed_withdrawal_shell_drain.take() {
        let role=state.retained_panel_probe.get(drain.index).and_then(|entry|entry.as_ref())
            .ok_or("withdrawal lost quarantined shell role")?;
        if role.slot!=drain.slot || role.surface.wl_surface()!=&drain.surface ||
            !drain.surface.is_alive() || !role.mapped || role.destroyed ||
            role.binding.connector()!=plan.key.survivor || role.reflow_pending.is_some() ||
            role.pointer_area.is_none_or(|area|area.rect!=drain.area.rect || area.clipped!=drain.area.clipped) ||
            !role.binding.still_current(&state.presented_output_membership,
                &state.verified_shm_outputs.as_ref().ok_or("missing surviving shell layout")?.layout) {
            state.native_presentation_guard.revoke();
            return Err("survivor publication changed quarantined shell identity or geometry".into());
        }
        let (buffer,callbacks)=drain.rendered.ok_or("shell redraw has no verified retained receipt")?;
        let same_pending=role.pending.as_ref().is_some_and(|(_,job)|
            matches!(job,RetainedPanelFlight::Pixels(next,_,_) if *next==buffer));
        let same_deferred=role.deferred.as_ref().is_some_and(|candidate|candidate.source==buffer);
        for callback in callbacks {if callback.is_alive(){callback.done(callback_time);}}
        if buffer.is_alive() && !same_pending && !same_deferred {buffer.release();}
        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SHELL_DRAIN_PRESENTED sequence={} slot={}",drain.planned.ticket.sequence,drain.slot);
    }
    if let Some(drain)=state.installed_withdrawal_app_drain.take() {
        let rect=state.direct_gpu_layout.geometry(drain.slot)
            .ok_or("survivor publication lost quarantined app geometry")?;
        let live=state.verified_shm_outputs.as_ref().ok_or("missing surviving app layout")?;
        let assigned=live.assignment(rect,None)?;
        if state.known_window_surfaces.get(drain.slot)!=Some(&drain.surface) ||
            !drain.surface.is_alive() || state.direct_gpu_layout.is_visible(drain.slot)!=Some(true) ||
            (rect.width,rect.height)!=drain.extent || assigned.entered.as_slice()!=[plan.key.survivor] ||
            state.presented_output_membership.assignment(&drain.surface)!=Some(&assigned) {
            state.native_presentation_guard.revoke();
            return Err("survivor publication changed quarantined app identity or extent".into());
        }
        let notify=drain.rendered.ok_or("app redraw has no verified retained receipt")?;
        if notify && !state.direct_gpu_clients.has_waiting_for(&drain.surface) {
            let delivered=complete_presented_frame(&drain.surface,callback_time);
            state.frame_callback_count=state.frame_callback_count.saturating_add(delivered);
        }
        let same_waiting=state.direct_gpu_shm_waiting.iter().any(|(buffer,_,_)|buffer==&drain.buffer);
        if drain.buffer.is_alive() && !same_waiting {drain.buffer.release();}
        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_DRAIN_PRESENTED sequence={} slot={}",drain.planned.ticket.sequence,drain.slot);
    }
    // A redraw hint is not presentation feedback; newly configured shell
    // pixels still require their own real subsequent KMS receipt.
    for callback in redraws {if callback.is_alive(){callback.done(callback_time);}}
    if restored_survivor_geometry {
        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_SURVIVOR_GEOMETRY_RESTORED generation={} connector={}",
            plan.key.generation,plan.key.survivor);
    }
    println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_PUBLISHED survivor={} removed={} roles={}",
        plan.key.survivor,plan.key.removed,plan.roles.len());
    Ok(token)
}

/// Retain the deliberately withdrawn connector's original projection
/// and exact mode label, as well as the independently observed survivor
/// route. The discarded temporary trial is never the reconnect baseline.
#[allow(dead_code)]
struct InstalledReconnectBridgeSeed {
    before:PresentationToken,
    routing:u64,
    returning:melania_native::output_scale::ScanoutProjection,
    returning_mode:melania_native::outputs::ExactModeKey,
    survivor:melania_native::native_output_topology::ActiveOutputRoute,
    survivor_timing:melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>,
}

#[allow(dead_code)]
struct InstalledReconnectBridgePlan {
    key:melania_native::native_presentation_guard::InstalledReconnectKey,
    udev:melania_native::native_gpu_watch::ConnectorReprobe,
    fence:melania_native::native_presentation_guard::InstalledReconnectFence,
    original:DirectOutputLayout,
    original_scene:RetainedGpuLayout,
    roles:Vec<(u64,WlSurface)>,
    apps:Vec<InstalledDisplayRole>,
    layers:Vec<melania_native::layer_surface_layout::LayerReflowRole>,
    next:DirectOutputLayout,
    candidate_scene:RetainedGpuLayout,
    survivor_front:melania_native::native_output_topology::ActiveOutputRoute,
    returning_mode:melania_native::outputs::ExactModeKey,
}

/// The original survivor still has its exact raw route/timing and the
/// known returning connector has no attached encoder. Check the actual
/// same live libseat FD independently before quarantining the bridge.
#[allow(dead_code)]
fn prepare_installed_reconnect_bridge(
    state:&mut BridgeState,owner:&OwnedSeatCard,
    seed:&InstalledReconnectBridgeSeed,before:PresentationToken,
    key:melania_native::native_presentation_guard::InstalledReconnectKey,
    udev:melania_native::native_gpu_watch::ConnectorReprobe,
)->Result<InstalledReconnectBridgePlan,Box<dyn Error>> {
    use std::os::fd::{AsFd,BorrowedFd};
    use drm::control::Device as ControlDevice;
    struct Readback<'a>(&'a OwnedFd);
    impl AsFd for Readback<'_> {fn as_fd(&self)->BorrowedFd<'_>{self.0.as_fd()}}
    impl drm::Device for Readback<'_> {}
    impl drm::control::Device for Readback<'_> {}
    if seed.before!=before || seed.routing!=key.previous_routing ||
        key.returning!=seed.returning.native_head().id || key.survivor!=u32::from(seed.survivor.connector) ||
        state.gpu_watch.connector_reprobe_pending()!=Some(udev) ||
        state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(before) ||
        state.continuous_inflight.is_some() || state.continuous_pending.is_some() ||
        state.direct_gpu_pending.is_some() || !state.direct_gpu_clients.is_idle() ||
        state.direct_gpu_shm_inflight.is_some() || state.direct_gpu_removal_inflight.is_some() ||
        !state.direct_gpu_removal_queue.is_empty() || state.continuous_client_ledger.waiting_len()!=0 ||
        state.known_window_surfaces.retiring_count()!=0 ||
        state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
        state.lock_input.input_blocked() ||
        state.presented_output_membership.registered_output(key.returning).is_some() ||
        state.presented_output_membership.registered_output(key.survivor).is_none() {
        return Err("reconnect cannot fence an unsettled original one-head desktop".into());
    }
    let returning=drm::control::from_u32::<drm::control::connector::Handle>(key.returning)
        .ok_or("reconnect invalid returning connector")?;
    let read=||->Result<melania_native::native_output_topology::ActiveOutputRoute,Box<dyn Error>>{
        let card=Readback(owner.live_fd()?);
        melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
        let (routes,timings)=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
        let live=routes.single_active()?;
        let mut expected=seed.survivor;expected.original_fb=live.original_fb;
        if live!=expected || timings.as_slice()!=[seed.survivor_timing] {
            return Err("reconnect changed original surviving KMS route/timing".into());
        }
        let info=card.get_connector(returning,false)?;
        if info.state()!=drm::control::connector::State::Connected || info.current_encoder().is_some() ||
            !info.modes().iter().any(|mode|melania_native::outputs::exact_mode_key(mode)==Some(seed.returning_mode)) {
            return Err("reconnect bridge did not independently see the original connected inactive head".into());
        }
        melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(live)
    };
    let survivor_front=read()?;
    if read()?!=survivor_front {return Err("reconnect one-head raw readback changed during preparation".into());}
    let current=state.verified_shm_outputs.as_ref().ok_or("reconnect lost original layout")?;
    if current.legacy_physical_scale.is_some() || current.layout.projections().len()!=1 ||
        current.layout.projections()[0].native_head().id!=key.survivor {
        return Err("reconnect lost original normalized one-head layout".into());
    }
    let (layout,viewport)=melania_native::retained_gpu_layout::stage_installed_reconnect_layout(&current.layout,seed.returning)?;
    let staged=state.direct_gpu_layout.stage_installed_reconnect(&current.layout,&layout,viewport)?;
    let layers=installed_scale_layer_roles(state,key.survivor,ScaleLayerCheck::Boundary)?;
    let mut roles=Vec::new();
    for layer in &layers {
        let surface=state.known_window_surfaces.get(layer.slot).filter(|surface|surface.is_alive())
            .ok_or("reconnect lost an original shell role")?;
        let index=state.retained_shell_index(surface).ok_or("reconnect lost original shell state")?;
        let binding=&state.retained_panel_probe[index].as_ref().ok_or("reconnect missing original shell binding")?.binding;
        binding.stage_unchanged_output_revision(&state.presented_output_membership,&current.layout,&layout)?;
        roles.push((layer.slot,surface.clone()));
    }
    let mut apps=Vec::new();
    for (slot,rect) in state.direct_gpu_layout.bottom_to_top().filter(|(slot,_)|*slot>2) {
        let surface=state.known_window_surfaces.get(slot).filter(|surface|surface.is_alive())
            .ok_or("reconnect lost original application")?;
        let role=installed_display_app_role(state,slot,surface)?;
        if state.direct_gpu_layout.is_visible(slot)!=Some(true) ||
            state.presented_output_membership.assignment(surface)!=Some(&current.assignment(rect,None)?) ||
            staged.geometry(slot)!=Some(rect) {
            return Err("reconnect changed original visible root or geometry".into());
        }
        if let Some(x11)=role.x11.as_ref() {
            let actual=x11.window.geometry();
            if !state.installed_x11_topology_experiment ||
                (actual.loc.x,actual.loc.y,actual.size.w,actual.size.h)!=(rect.x,rect.y,rect.width,rect.height) {
                return Err("reconnect lost settled original X11 geometry".into());
            }
        }
        apps.push(role);
        roles.push((slot,surface.clone()));
    }
    roles.sort_unstable_by_key(|(slot,_)|*slot);
    if roles.len()!=state.known_window_surfaces.live_count() || roles.len()<3 {
        return Err("reconnect omitted an original live shell/app role".into());
    }
    let fence=state.native_presentation_guard.begin_installed_reconnect(before,state.lifecycle.seat_active(),key,Instant::now())
        .map_err(|e|format!("reconnect presentation quarantine: {e:?}"))?;
    state.installed_scale_frame_fence=true;
    Ok(InstalledReconnectBridgePlan{key,udev,fence,original:current.clone(),
        original_scene:state.direct_gpu_layout.clone(),roles,apps,layers,
        next:DirectOutputLayout{layout,legacy_physical_scale:None},candidate_scene:staged,
        survivor_front,returning_mode:seed.returning_mode})
}

/// Advertise a new Output object only after proving both real successor
/// CRTC repaints. Existing layer resources/geometry and window placement
/// stay unchanged; the returning global is a fresh protocol identity.
#[allow(dead_code)]
fn publish_installed_reconnect_bridge(
    state:&mut BridgeState,global_bridge:&mut LiveMultiModeBridge,
    notice:&melania_native::native_gbm_scanout::InstalledReconnectSceneNotice,
    owner:&OwnedSeatCard,card_path:&Path,plan:InstalledReconnectBridgePlan,
)->Result<PresentationToken,Box<dyn Error>> {
    use std::os::fd::AsFd;
    if plan.key!=notice.key || state.gpu_watch.connector_reprobe_pending()!=Some(plan.udev) ||
        !state.installed_scale_frame_fence || !state.installed_scale_deferred_shm_is_safe() ||
        state.verified_shm_outputs.as_ref().is_none_or(|current|
            current.legacy_physical_scale!=plan.original.legacy_physical_scale ||
            current.layout.logical().revision()!=plan.original.layout.logical().revision() ||
            current.layout.projections()!=plan.original.layout.projections()) ||
        state.direct_gpu_layout!=plan.original_scene ||
        state.known_window_surfaces.live_count()!=plan.roles.len() ||
        state.known_window_surfaces.retiring_count()!=0 ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
        global_bridge.globals.len()!=1 || !global_bridge.globals.contains_key(&plan.key.survivor) ||
        global_bridge.globals.contains_key(&plan.key.returning) ||
        state.presented_output_membership.registered_output(plan.key.returning).is_some() ||
        plan.candidate_scene.viewport()!=notice.viewport {
        return Err("reconnect publication lost the exact original scene or udev revision".into());
    }
    if !notice.proof.scanout().iter().any(|(connector,crtc,old,_)|
        *connector==plan.key.survivor && *crtc==u32::from(plan.survivor_front.crtc) &&
        *old==u32::from(plan.survivor_front.original_fb)) {
        return Err("reconnect repaint lost independently observed original surviving front".into());
    }
    notice.verify_live_scanout(owner.live_fd()?.as_fd(),plan.next.layout.projections())?;
    let modes=notice.scanout.readback_modes()?;
    let returning_mode=modes.iter().find(|mode|mode.connector==plan.key.returning)
        .and_then(|mode|melania_native::outputs::exact_mode_key(&mode.timing.0))
        .ok_or("reconnect missing actual returning raw mode")?;
    if returning_mode!=plan.returning_mode {
        return Err("reconnect returning timing differs from its original verified mode".into());
    }
    let survivor=state.presented_output_membership.registered_output(plan.key.survivor)
        .ok_or("reconnect lost original surviving wl_output resource")?;
    let survivor_mode=modes.iter().find(|mode|mode.connector==plan.key.survivor)
        .and_then(|mode|melania_native::outputs::exact_mode_key(&mode.timing.0))
        .ok_or("reconnect missing actual surviving raw mode")?;
    if global_bridge.base.len()!=1 || global_bridge.base[0].0.id!=plan.key.survivor ||
        global_bridge.base[0].1!=survivor_mode {
        return Err("reconnect actual surviving mode changed".into());
    }
    let returning=plan.next.layout.projections().iter().find(|projection|projection.native_head().id==plan.key.returning)
        .copied().ok_or("reconnect missing staged returning projection")?;
    let mut expected=Vec::new();
    let mut assignments=Vec::new();
    let mut bindings=Vec::new();
    let survivor_scale=plan.original.layout.outputs().first().ok_or("missing surviving scale")?.scale;
    let live_layers=installed_scale_layer_roles(state,plan.key.survivor,ScaleLayerCheck::Publication)?;
    if live_layers!=plan.layers {return Err("reconnect changed original shell geometry before publication".into());}
    for (slot,surface) in &plan.roles {
        if !surface.is_alive() || state.known_window_surfaces.get(*slot)!=Some(surface) {
            return Err("reconnect publication replaced an original Wayland role".into());
        }
        let rect=if *slot<=2 {
            let index=state.retained_shell_index(surface).ok_or("reconnect lost layer role")?;
            let role=state.retained_panel_probe[index].as_ref().ok_or("reconnect lost layer state")?;
            let entry=plan.layers.iter().find(|layer|layer.slot==*slot).ok_or("reconnect lost layer geometry")?;
            let binding=role.binding.stage_unchanged_output_revision(&state.presented_output_membership,&plan.original.layout,&plan.next.layout)?;
            bindings.push((index,binding));
            assignments.push((surface.clone(),SurfaceOutputAssignment{entered:vec![plan.key.survivor],
                preferred:Some((plan.key.survivor,survivor_scale))}));
            entry.original
        } else {
            let rect=plan.candidate_scene.geometry(*slot).ok_or("reconnect lost original app geometry")?;
            let pinned=plan.apps.iter().find(|role|role.slot==*slot)
                .ok_or("reconnect lost original app family")?;
            if &installed_display_app_role(state,*slot,surface)?!=pinned {
                return Err("reconnect original XDG or X11 family changed before publication".into());
            }
            if let Some(x11)=pinned.x11.as_ref() {
                let actual=x11.window.geometry();
                if (actual.loc.x,actual.loc.y,actual.size.w,actual.size.h)!=(rect.x,rect.y,rect.width,rect.height) {
                    return Err("reconnect silently changed original X11 placement".into());
                }
                println!("MELANIA_NATIVE_INSTALLED_TOPOLOGY_X11_ROLE_VERIFIED phase=reconnect slot={} xid={} x={} y={} width={} height={} moved=false",
                    slot,x11.xid,rect.x,rect.y,rect.width,rect.height);
            }
            let prior=state.presented_output_membership.assignment(surface).ok_or("reconnect lost original app membership")?;
            let assignment=plan.next.assignment(rect,prior.preferred.map(|(head,_)|head))?;
            if !assignment.entered.contains(&plan.key.survivor) {
                return Err("reconnect detached an original application from its surviving head".into());
            }
            assignments.push((surface.clone(),assignment));
            rect
        };
        expected.push((*slot,rect));
    }
    if expected!=notice.rects {return Err("reconnect worker and independent bridge geometry disagree".into());}
    let output=Output::new(format!("Melania-{}",plan.key.returning),PhysicalProperties{
        size:(0,0).into(),subpixel:Subpixel::Unknown,make:"Melania".into(),model:"Native KMS output".into(),
    });
    let head=returning.desktop_head();
    let mode=Mode{size:(i32::from(returning_mode.width),i32::from(returning_mode.height)).into(),
        refresh:i32::try_from(returning_mode.refresh_millihz)?};
    let scale=if head.scale.numerator()==120 {Scale::Integer(1)}
        else {Scale::Fractional(f64::from(head.scale.numerator())/120.0)};
    output.change_current_state(Some(mode),Some(projection_output_transform(returning.orientation())),Some(scale),
        Some((head.logical_x,head.logical_y).into()));
    output.set_preferred(mode);
    let (width,height)=notice.viewport.size();
    if !state.window_interaction.resize_output(width,height) {
        return Err("reconnect cannot update input viewport".into());
    }
    state.confirmed_multihead_pointer_layout.confirm_mode(plan.candidate_scene.clone())?;
    state.absolute_output_devices.accepted_motion(None);
    state.pointer_position=notice.viewport.clamp_pointer(state.pointer_position.x,state.pointer_position.y).into();
    let handle=state.display_handle.clone();
    if state.multihead_fractional.is_none() && head.scale.numerator()!=120 {
        state.multihead_fractional=Some((FractionalScaleManagerState::new::<BridgeState>(&handle),
            ViewporterState::new::<BridgeState>(&handle)));
    }
    let global=state.presented_output_membership.reconnect_confirmed(plan.key.returning,output,
        assignments.iter().map(|(surface,membership)|(surface,membership.clone())).collect(),
        |output|output.create_global::<BridgeState>(&handle))?;
    if global_bridge.globals.insert(plan.key.returning,global).is_some() {
        return Err("reconnect advertised a duplicate returning global".into());
    }
    for (index,binding) in bindings {
        state.retained_panel_probe[index].as_mut().expect("verified original layer").binding=binding;
    }
    state.verified_shm_outputs=Some(plan.next);
    state.direct_gpu_layout=plan.candidate_scene;
    state.output=survivor;
    global_bridge.base.push((returning.native_head(),returning_mode,returning.orientation()));
    let verified=notice.verify_live_scanout(owner.live_fd()?.as_fd(),
        state.verified_shm_outputs.as_ref().expect("published reconnect layout").layout.projections());
    let token=state.native_presentation_guard.finish_installed_reconnect(
        plan.fence,notice.proof,state.lifecycle.seat_active(),Instant::now(),|_|verified.is_ok())
        .map_err(|e|format!("reconnect new presentation proof: {e:?}"))?;
    if !state.gpu_watch.finish_connector_reprobe(plan.udev,card_path) {
        state.native_presentation_guard.revoke();
        return Err("reconnect lost latest same-card reprobe".into());
    }
    println!("MELANIA_NATIVE_INSTALLED_RECONNECT_BRIDGE_PUBLISHED survivor={} returning={} roles={}",
        plan.key.survivor,plan.key.returning,plan.roles.len());
    Ok(token)
}

/// Keep does not replay a mode setting or complete an ordinary frame.
/// Check the live current fronts, unchanged exact raw timings and every
/// original role against the same candidate before settling the policy.
fn confirm_installed_scale_scene(
    state:&BridgeState,notice:&melania_native::native_gbm_scanout::InstalledScaleSceneNotice,
    owner:&OwnedSeatCard,saved:&mut PublishedInstalledScaleScene,generation:u64,
)->Result<(),Box<dyn Error>> {
    use std::os::fd::AsFd;
    if notice.rejected || !notice.kept || notice.restored || notice.generation()!=generation ||
        !notice.proof.verified_receipts().is_empty() || !state.installed_scale_frame_fence ||
        !state.installed_scale_deferred_shm_is_safe() ||
        state.known_window_surfaces.live_count()!=saved.roles.len() ||
        state.known_window_surfaces.retiring_count()!=0 ||
        state.direct_gpu_layout!=saved.candidate_scene ||
        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() ||
        notice.viewport!=state.direct_gpu_layout.viewport() {
        return Err("scale Keep lost its fenced candidate role inventory".into());
    }
    let epoch=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
        .ok_or("scale Keep lost the active presentation")?;
    if notice.proof.preview_epoch()!=saved.epoch || saved.epoch.presentation!=epoch {
        return Err("scale Keep lost its original acquisition".into());
    }
    let current=&state.verified_shm_outputs.as_ref().ok_or("Keep lost published layout")?.layout;
    let mut rects=Vec::new();
    for role in &saved.roles {
        let slot=&role.slot;
        let surface=&role.surface;
        if !surface.is_alive() || state.known_window_surfaces.get(*slot)!=Some(surface) {
            return Err("scale Keep replaced an original Wayland resource".into());
        }
        let rect=if *slot<=2 {
            let index=state.retained_shell_index(surface).ok_or("Keep lost shell role")?;
            let role=state.retained_panel_probe[index].as_ref().ok_or("Keep lost shell binding")?;
            if !role.mapped || role.destroyed || role.slot!=*slot ||
                !role.binding.still_current(&state.presented_output_membership,current) {
                return Err("Keep changed the original layer scope".into());
            }
            role.pointer_area.ok_or("Keep lost shell geometry")?.rect
        } else {
            if installed_display_app_role(state,*slot,surface)?!=*role {
                return Err("Keep replaced the original managed app identity".into());
            }
            state.direct_gpu_layout.geometry(*slot).ok_or("Keep lost app geometry")?
        };
        rects.push((*slot,rect));
    }
    if rects!=notice.rects {return Err("Keep failed the complete scene geometry check".into());}
    let fd=owner.live_fd()?;
    notice.proof.verify_live_scanout(fd.as_fd(),epoch,current.projections())?;
    let mut rendered=ScaledDesktopLayout::default();
    rendered.reconfigure_projected(notice.proof.projections().to_vec())
        .map_err(|e|format!("Keep rendered geometry: {e:?}"))?;
    saved.policy.confirm(generation,&rendered,current,notice.proof.readback_modes()?,
        Some(saved.epoch),Instant::now()).map_err(|e|format!("installed scale Keep: {e:?}"))?;
    println!("MELANIA_NATIVE_INSTALLED_SCALE_KEEP_SETTLED generation={generation} elapsed_ms={}",saved.published_at.elapsed().as_millis());
    Ok(())
}

#[derive(PartialEq)]
struct InstalledSleepRole {
    slot: u64,
    surface: WlSurface,
    x11: Option<InstalledSleepX11>,
}

#[derive(PartialEq)]
struct InstalledSleepX11 {
    window: X11Surface,
    xwm: XwmId,
    xid: u32,
}

/// Pin the actual installed resources in confirmed render order. XWayland
/// roles remain identity witnesses only: this check cannot reopen input or
/// authorize a frame submission under a retired presentation epoch.
/// No client commit or recycled numeric slot may substitute a saved role.
fn installed_sleep_live_shm_roles(
    state:&BridgeState,snapshot:&melania_native::retained_gpu_layout::ConfirmedShmRecovery,
)->Result<Vec<InstalledSleepRole>,&'static str>{
    use melania_native::retained_gpu_layout::NativeSceneBand;
    let windows=snapshot.scene().windows();
    if windows.is_empty() || !snapshot.unbacked().is_empty() ||
        state.known_window_surfaces.live_count()!=windows.len() ||
        state.known_window_surfaces.retiring_count()!=0 {
        return Err("installed sleep cannot pin the full confirmed SHM inventory");
    }
    let live=&state.verified_shm_outputs.as_ref()
        .ok_or("installed sleep lacks confirmed Wayland outputs")?.layout;
    windows.iter().map(|saved|{
        let surface=state.known_window_surfaces.get(saved.id)
            .filter(|surface|surface.is_alive())
            .ok_or("installed sleep lost an original Wayland resource")?;
        let xdg=state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface);
        let x11=state.native_x11_roles.iter().find(|(role,_)|role==surface).map(|(_,window)|window);
        let mut pinned_x11=None;
        if let Some(index)=state.retained_shell_index(surface) {
            if x11.is_some() || xdg {
                return Err("installed sleep shell has multiple role families");
            }
            let role=state.retained_panel_probe[index].as_ref()
                .ok_or("installed sleep lost the retained shell binding")?;
            if !saved.visible || !role.mapped || role.destroyed || role.slot!=saved.id ||
                saved.band()!=NativeSceneBand::from(role.role.band()) ||
                saved.layer_output()!=Some(role.binding.connector()) ||
                role.pointer_area.is_none_or(|area|area.rect!=saved.rect) ||
                !role.binding.still_current(&state.presented_output_membership,live) {
                return Err("installed sleep shell surface no longer matches its confirmed layer");
            }
        } else {
            if saved.band()!=NativeSceneBand::Toplevel || saved.layer_output().is_some() ||
                state.direct_gpu_layout.geometry(saved.id)!=Some(saved.rect) ||
                state.direct_gpu_layout.is_visible(saved.id)!=Some(saved.visible) {
                return Err("installed sleep app no longer matches its confirmed SHM placement");
            }
            if let Some(window)=x11 {
                let xwm=state.native_xwm.as_ref().map(|wm|wm.id())
                    .ok_or("installed sleep lost the original X11 window manager")?;
                if !state.installed_renderer_transport || !saved.visible || xdg ||
                    !state.direct_gpu_slots.contains(&saved.id) ||
                    !window.alive() || !window.is_mapped() || window.is_override_redirect() ||
                    window.xwm_id()!=Some(xwm) || window.wl_surface().as_ref()!=Some(surface) ||
                    !surface.client().is_some_and(|client|
                        client.get_data::<smithay::xwayland::XWaylandClientData>().is_some()) {
                    return Err("installed sleep lost the mapped X11 resource");
                }
                pinned_x11=Some(InstalledSleepX11{
                    window:window.clone(),xwm,xid:window.window_id(),
                });
            } else if !xdg {
                return Err("installed sleep app has no original XDG or X11 role");
            }
        }
        Ok(InstalledSleepRole{slot:saved.id,surface:surface.clone(),x11:pinned_x11})
    }).collect()
}

// Retain resource identity and order, not a count that could silently
// admit a substitute role. Only this bounded copied-SHM scene is eligible.
fn vt_live_shm_roles(state:&BridgeState,count:u64,direct:bool)->Result<Vec<(u64,WlSurface)>,Box<dyn Error>> {
    retained_sleep_or_vt_roles(state,count,direct,false)
}

fn retained_sleep_or_vt_roles(state:&BridgeState,count:u64,direct:bool,identity_only_x11:bool)
    ->Result<Vec<(u64,WlSurface)>,Box<dyn Error>> {
    if direct {
        if state.direct_gpu_layout.bottom_to_top().count()!=count as usize ||
           state.known_window_surfaces.live_count()!=count as usize ||
           state.known_window_surfaces.retiring_count()!=0 ||
           state.direct_gpu_slots.len()!=count as usize {
            return Err("direct SHM VT retained scene/role inventory changed".into());
        }
        // Preserve the actual resources in stack order, not merely the
        // reusable slot numbers. Before and after fresh KMS these must match.
        return state.direct_gpu_layout.bottom_to_top().map(|(slot,_)|{
            let surface=state.known_window_surfaces.get(slot)
                .filter(|surface| surface.is_alive() && state.direct_gpu_slots.contains(&slot) &&
                    (if identity_only_x11 && slot==2 {
                        qemu_x11_sleep_identity::mapped_role(state,slot,surface).is_some()
                    } else {state.native_gpu_root(surface)}))
                .ok_or("direct SHM VT lost a live mapped XDG role")?;
            Ok((slot,surface.clone()))
        }).collect();
    }
    if state.multi_scene.window_count()!=count as usize ||
       state.known_window_surfaces.live_count()!=count as usize {
        return Err("VT retained scene/role count changed".into());
    }
    (1..=count).map(|id| {
        let surface=state.known_window_surfaces.get(id)
            .filter(|surface| surface.is_alive() && state.multi_scene.position(id).is_some())
            .ok_or("VT lost a live mapped SHM role")?;
        Ok((id,surface.clone()))
    }).collect()
}

/// Keep the diagnostic's second protected scanout live until an independent
/// QMP observer has sampled it. The byte is a test barrier, not authority to
/// authenticate or awaken a session. No such device is opened in normal use.
fn wait_for_qemu_sleep_capture()->Result<(),Box<dyn Error>> {
    wait_for_qemu_wake_capture(b'B',"BLACKOUT")
}

fn wait_for_qemu_wake_capture(expected:u8,stage:&str)->Result<(),Box<dyn Error>> {
    melania_native::native_gbm_scanout::qemu_sleep_capture_barrier(expected,stage)
}

/// Admit two private, preloaded, one-use pipes only in an explicitly
/// isolated live-lock test. This is not a production credential interface.
fn qemu_live_lock_credential_pipes()->Result<Option<std::collections::VecDeque<fs::File>>,Box<dyn Error>> {
    use std::os::fd::FromRawFd;
    let value=match std::env::var("MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS") {
        Ok(value)=>value,
        Err(std::env::VarError::NotPresent)=>return Ok(None),
        Err(_)=>return Err("invalid isolated live credential channels".into()),
    };
    if std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref()!=Ok("YES_DISPOSABLE_QEMU")
        || std::env::var_os("MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD").is_some()
        || unsafe {libc::getuid()}==0 {
        return Err("live lock credential channels require an isolated non-root QEMU session".into());
    }
    let ids=value.split(',').map(|fd|fd.parse::<i32>().ok().filter(|id|(3..=63).contains(id)))
        .collect::<Option<Vec<_>>>().ok_or("invalid isolated live credential descriptors")?;
    let [first,second]=ids.as_slice() else {return Err("expected two isolated credential channels".into());};
    if first==second {return Err("duplicate isolated credential descriptor".into());}
    let mut identities=std::collections::BTreeSet::new();
    for &fd in &ids {
        let mut stat:libc::stat=unsafe {std::mem::zeroed()};
        let flags=unsafe {libc::fcntl(fd,libc::F_GETFL)};
        if flags<0 || (flags & libc::O_ACCMODE)!=libc::O_RDONLY ||
            unsafe {libc::fstat(fd,&mut stat)}!=0 || stat.st_mode & libc::S_IFMT!=libc::S_IFIFO ||
            !identities.insert((stat.st_dev,stat.st_ino)) ||
            unsafe {libc::fcntl(fd,libc::F_SETFD,libc::FD_CLOEXEC)}!=0 ||
            unsafe {libc::fcntl(fd,libc::F_SETFL,flags|libc::O_NONBLOCK)}!=0 {
            return Err("invalid private ordinary-lock credential pipe".into());
        }
    }
    Ok(Some(ids.into_iter().map(|fd|unsafe {fs::File::from_raw_fd(fd)}).collect()))
}

fn read_qemu_wake_credential(mut channel:fs::File)
->Result<melania_native::native_wake_auth::Password,Box<dyn Error>> {
    let mut bytes=vec![0u8;64].into_boxed_slice();
    // The guest launcher preloads exactly 64 ASCII hex characters in
    // this private nonblocking pipe; EOF rejects trailing frames.
    let complete=channel.read_exact(&mut bytes).is_ok() &&
        bytes.iter().all(u8::is_ascii_hexdigit) &&
        matches!(channel.read(&mut [0u8;1]),Ok(0));
    // Transfer to the zeroizing type on both success and failure.
    let secret=melania_native::native_wake_auth::Password::from_owned(bytes);
    if !complete {return Err("invalid disposable wake credential frame".into());}
    secret.ok_or_else(||"invalid disposable wake credential".into())
}

/// Isolated wake input: ordinary Wayland input stays revoked throughout.
fn probe_installed_protected_wake_keyboard(
    mut probe:libinput::Libinput,state:&mut BridgeState,owner:&OwnedSeatCard,
    seat_is_active:impl Fn()->bool,
    protected:&NativePresentationGuard,
    review:&InstalledWakeReview,
    mut pump:impl FnMut(&mut BridgeState)->Result<(),Box<dyn Error>>,
    snapshot:&melania_native::retained_gpu_layout::ConfirmedShmRecovery,
    original_roles:&[InstalledSleepRole],
    publish_locked:impl FnOnce(usize,&BridgeState)->Result<
        melania_native::session_lock::InstalledWakeEntryCandidate,Box<dyn Error>>,
)->Result<Option<InstalledWakePromotion>,Box<dyn Error>>{
    use libinput::event::{DeviceEvent,EventTrait,
        keyboard::{KeyState as DeviceKeyState,KeyboardEvent as LibinputKeyboard,KeyboardEventTrait}};
    use std::os::fd::AsFd;
    use melania_native::input_registry::{InputCapabilities,NativeInputRegistry};
    use melania_native::session_lock::{InstalledWakeAuthStatus,InstalledWakePromptCommand};
    let verify=|state:&BridgeState|->Result<(),Box<dyn Error>> {
        if !seat_is_active() || !state.lock_input.input_blocked() ||
            state.lifecycle.seat_active() ||
            !state.native_presentation_guard.permanently_revoked() ||
            state.gpu_watch.revoked() {
            return Err("installed wake input probe lost its protected seat fence".into());
        }
        owner.verify_identity()?;
        melania_native::native_drm_master::verify_drm_master(owner.live_fd()?.as_fd())?;
        Ok(())
    };
    verify(state)?;
    if probe.resume().is_err() {
        probe.suspend();
        return Err("installed protected wake could not enumerate libinput".into());
    }
    let result=(||->Result<Option<InstalledWakePromotion>,Box<dyn Error>> {
        let mut registry=NativeInputRegistry::default();
        registry.set_seat_active(true);
        let mut publish=Some(publish_locked);
        let mut opened=None;
        let mut pending:Option<melania_native::session_lock::InstalledWakeEntryCandidate>=None;
        loop {
            pump(state)?;
            verify(state)?;
            probe.dispatch()?;
            let mut observed:Option<(String,u64)>=None;
            for event in &mut probe {
                match event {
                    libinput::Event::Device(DeviceEvent::Added(event))=>{
                        let device=EventTrait::device(&event);
                        let id=InputDevice::id(&device);
                        if observed.as_ref().is_some_and(|(previous,_)|previous==&id) {observed=None;}
                        if device.has_capability(DeviceCapability::Keyboard) {
                            registry.device_added(id,
                                InputCapabilities{keyboard:true,pointer:false,touch:false})
                                .map_err(|error|format!("fresh keyboard registration failed: {error:?}"))?;
                        }
                    },
                    libinput::Event::Device(DeviceEvent::Removed(event))=>{
                        let device=EventTrait::device(&event);
                        let id=InputDevice::id(&device);
                        if observed.as_ref().is_some_and(|(previous,_)|previous==&id) {observed=None;}
                        registry.device_removed(&id);
                    },
                    libinput::Event::Keyboard(LibinputKeyboard::Key(key))=>{
                        if let Some(cutoff)=opened {
                            let device=EventTrait::device(&key);
                            let id=InputDevice::id(&device);
                            if key.time_usec()>cutoff && key.key_state()==DeviceKeyState::Pressed &&
                                registry.is_registered_keyboard(&id) {
                                observed=Some((id,key.time_usec()));
                            }
                        }
                    },
                    _=>{},
                }
            }
            let count=registry.counts().0;
            if opened.is_some() {
                if let Some((id,timestamp))=observed {
                    verify(state)?;
                    let layout=state.installed_lock_layout.as_deref()
                        .ok_or("installed wake lacks an admitted keyboard layout")?;
                    let mut keyboard=pending.take().ok_or("installed wake lacks a pending editor")?
                        .bind_keyboard(&state.lock_input,protected,&registry,id,timestamp,layout)
                        .ok_or("installed wake keyboard was replaced or no longer admissible")?;
                    if !keyboard.still_bound(&state.lock_input,protected,&registry) {
                        return Err("installed wake decoder lost its protected scope".into());
                    }
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_KEYBOARD_BOUND=true");
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_KEY_OBSERVED=true");
                    let layout=layout.to_owned();
                    let italian=layout=="it";
                    let (reply,ready)=std::sync::mpsc::sync_channel(1);
                    review.try_send(InstalledWakePromptCommand::Ready(italian,reply))
                        .map_err(|_|"installed wake Ready request failed")?;
                    let ready=ready.recv_timeout(Duration::from_secs(3))?;
                    verify(state)?;
                    let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
                    if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
                        return Err(std::io::Error::last_os_error().into());
                    }
                    let cutoff=u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
                        .and_then(|seconds|seconds.checked_add(stamp.tv_nsec as u64/1000))
                        .ok_or("installed Ready input clock overflow")?;
                    let mut auth=keyboard.arm(ready,&mut state.lock_input,protected,&registry,&layout,cutoff)
                        .ok_or("installed wake authentication did not arm")?;
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_READY=true");
                    std::io::stdout().flush()?;
                    let mut auth_until=Instant::now()+Duration::from_secs(18);
                    let mut awaiting_retry=false;
                    let mut retried=false;
                    let mut denied_after=0u64;
                    let mut submitted=false;
                    while Instant::now()<auth_until {
                        pump(state)?;
                        verify(state)?;
                        probe.dispatch()?;
                        for event in &mut probe {
                            match event {
                                libinput::Event::Device(DeviceEvent::Removed(event))=>{
                                    registry.device_removed(&InputDevice::id(&EventTrait::device(&event)));
                                },
                                libinput::Event::Device(DeviceEvent::Added(event))=>{
                                    let device=EventTrait::device(&event);
                                    if device.has_capability(DeviceCapability::Keyboard) {
                                        registry.device_added(InputDevice::id(&device),
                                            InputCapabilities{keyboard:true,pointer:false,touch:false})
                                            .map_err(|_|"installed wake keyboard registration changed")?;
                                    }
                                },
                                libinput::Event::Keyboard(LibinputKeyboard::Key(key))=>{
                                    verify(state)?;
                                    let device=InputDevice::id(&EventTrait::device(&key));
                                    if awaiting_retry {
                                        if key.key()!=28 || key.key_state()!=DeviceKeyState::Pressed ||
                                            key.time_usec()<=denied_after || !auth.retry_device(&registry,&device) {
                                            continue;
                                        }
                                        let (reply,ready)=std::sync::mpsc::sync_channel(1);
                                        review.try_send(InstalledWakePromptCommand::Retry(italian,reply))
                                            .map_err(|_|"installed wake retry Ready request failed")?;
                                        let ready=ready.recv_timeout(Duration::from_secs(3))?;
                                        verify(state)?;
                                        let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
                                        if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
                                            return Err(std::io::Error::last_os_error().into());
                                        }
                                        let cutoff=u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
                                            .and_then(|seconds|seconds.checked_add(stamp.tv_nsec as u64/1000))
                                            .ok_or("installed retry clock overflow")?;
                                        auth.rearm(ready,&mut state.lock_input,protected,&registry,&layout,cutoff)
                                            .ok_or("installed wake authentication did not rearm")?;
                                        awaiting_retry=false;
                                        retried=true;
                                        submitted=false;
                                        auth_until=Instant::now()+Duration::from_secs(18);
                                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_RETRY_READY=true");
                                        std::io::stdout().flush()?;
                                    } else if let Some(code)=key.key().checked_add(8) {
                                        submitted|=auth.key(&mut state.session_reauth,&state.lock_input,protected,&registry,
                                            &device,key.time_usec(),key.seat_key_count(),code,
                                            key.key_state()==DeviceKeyState::Pressed)?;
                                    }
                                },
                                _=>{},
                            }
                        }
                        if awaiting_retry {continue;}
                        match auth.poll(&mut state.session_reauth,&mut state.lock_input,protected,&registry) {
                            InstalledWakeAuthStatus::Waiting=>{},
                            InstalledWakeAuthStatus::Denied if submitted=>{
                                let (reply,painted)=std::sync::mpsc::sync_channel(1);
                                review.try_send(InstalledWakePromptCommand::Rejected(italian,reply))
                                    .map_err(|_|"installed wake denial repaint request failed")?;
                                painted.recv_timeout(Duration::from_secs(3))?;
                                verify(state)?;
                                if retried {return Err("installed wake retry denied".into());}
                                let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
                                if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
                                    return Err(std::io::Error::last_os_error().into());
                                }
                                denied_after=u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
                                    .and_then(|seconds|seconds.checked_add(stamp.tv_nsec as u64/1000))
                                    .ok_or("installed rejection clock overflow")?;
                                awaiting_retry=true;
                                auth_until=Instant::now()+Duration::from_secs(15);
                                println!("MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true");
                                std::io::stdout().flush()?;
                            },
                            InstalledWakeAuthStatus::Denied|InstalledWakeAuthStatus::Lost=>return Err("installed wake lost authentication scope".into()),
                            InstalledWakeAuthStatus::RestoreRequired=>{
                                verify(state)?;
                                if installed_sleep_live_shm_roles(state,snapshot)?.as_slice()!=original_roles {
                                    return Err("installed authenticated replay lost an original Wayland role".into());
                                }
                                let permit=auth.take_restore_permit()
                                    .ok_or("installed wake lost its authenticated replay permit")?;
                                let (reply,receipt)=std::sync::mpsc::sync_channel(1);
                                review.try_send(InstalledWakePromptCommand::Replay(
                                    permit,snapshot.scene().clone(),reply))
                                    .map_err(|_|"installed wake renderer did not admit replay")?;
                                let proof=receipt.recv_timeout(Duration::from_secs(5))?;
                                verify(state)?;
                                if !proof.matches_pending(&state.lock_input,protected,seat_is_active()) ||
                                    installed_sleep_live_shm_roles(state,snapshot)?.as_slice()!=original_roles {
                                    return Err("installed wake replay lost its original protected scope".into());
                                }
                                let pending=proof.stage_normal_promotion(
                                    &state.lock_input,&state.native_presentation_guard,protected,seat_is_active())?;
                                if pending.proposed_normal_ticket().is_none() ||
                                    !pending.matches_pending(&state.lock_input,protected,seat_is_active()) ||
                                    !state.native_presentation_guard.permanently_revoked() {
                                    return Err("installed wake could not stage a fresh normal epoch".into());
                                }
                                let offer=pending.offer().ok_or("installed normal epoch has no handoff")?;
                                let (reply,ready)=std::sync::mpsc::sync_channel(1);
                                review.try_send(InstalledWakePromptCommand::StageNormal(offer,reply))
                                    .map_err(|_|"installed renderer no longer accepts a normal handoff")?;
                                let ready=ready.recv_timeout(Duration::from_secs(3))?;
                                verify(state)?;
                                if !pending.confirm_render_owner(&ready,&state.lock_input,protected,seat_is_active()) ||
                                    installed_sleep_live_shm_roles(state,snapshot)?.as_slice()!=original_roles {
                                    return Err("installed normal handoff is no longer current".into());
                                }
                                println!("MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_OWNER_CHECKED=true");
                                return Ok(Some((pending,ready)));
                            },
                        }
                    }
                    state.session_reauth.invalidate_for_seat_loss(&mut state.lock_input);
                    return Err("installed wake authentication timed out".into());
                }
            } else if count!=0 {
                verify(state)?;
                pending=Some(publish.take().ok_or("installed wake keyboard was already announced")?(count,state)?);
                let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
                if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
                    return Err(std::io::Error::last_os_error().into());
                }
                let cutoff=u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
                    .and_then(|seconds|seconds.checked_add(stamp.tv_nsec as u64/1000))
                    .ok_or("installed wake input clock overflow")?;
                verify(state)?;
                // No expiry before the user begins interacting. In
                // particular, a powered-off keyboard may be attached later.
                opened=Some(cutoff);
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_KEYBOARDS_FENCED={count}");
                std::io::stdout().flush()?;
            }
        }
    })();
    probe.suspend();
    result
}

/// QEMU-only narrow delivery to the two retained fixture windows,
/// after the fresh authenticated KMS receipt. This does not reactivate
/// the regular Wayland event loop, graphics worker or old seat epoch.
fn probe_qemu_authenticated_wake_input(
    mut probe:libinput::Libinput,state:&mut BridgeState,display:&mut Display<BridgeState>,
    retained:&[(u64,WlSurface)],eligible:impl Fn()->bool,required_slot:Option<u64>,
    x11:Option<&qemu_x11_sleep_identity::Identity>,
)->Result<WlSurface,Box<dyn Error>> {
    use libinput::event::{
        keyboard::{KeyState as DeviceKeyState,KeyboardEvent as LibinputKeyboard,KeyboardEventTrait},
        pointer::{ButtonState as DeviceButtonState,PointerEvent as LibinputPointer,PointerEventTrait},
    };
    if !eligible() || state.lifecycle.seat_active() ||
       !state.native_presentation_guard.permanently_revoked() ||
       retained_sleep_or_vt_roles(state,2,true,x11.is_some())?!=retained ||
       !qemu_x11_sleep_identity::matches_optional(state,x11) ||
       (x11.is_some() && required_slot!=Some(2)) {
        return Err("wake libinput lost the new DRM lease or retained roles".into());
    }
    let keyboard=state.seat.get_keyboard().ok_or("missing QEMU wake keyboard")?;
    let pointer=state.seat.get_pointer().ok_or("missing QEMU wake pointer")?;
    if probe.resume().is_err() {
        probe.suspend();
        return Err("authenticated wake failed to resume libinput".into());
    }
    let result=(||->Result<WlSurface,Box<dyn Error>> {
        probe.dispatch()?;
        for _ in &mut probe {}
        let started=Instant::now();
        println!("MELANIA_NATIVE_SLEEP_AUTH_INPUT_READY=true");
        std::io::stdout().flush()?;
        let (mut keys,mut click)=(0u8,0u8);
        let mut pointed=None;
        while started.elapsed()<Duration::from_secs(8) {
            if !eligible() || state.gpu_watch.revoked() || state.native_clipboard_epoch().is_some() ||
                !qemu_x11_sleep_identity::matches_optional(state,x11) {
                return Err("authenticated wake input lost the seat".into());
            }
            probe.dispatch()?;
            for event in &mut probe {
                if !eligible() {return Err("wake input lost lease before delivery".into());}
                match event {
                    libinput::Event::Pointer(LibinputPointer::MotionAbsolute(motion)) if click==0=>{
                        let viewport=state.direct_gpu_layout.viewport();
                        let (width,height)=viewport.size();
                        let point:Point<f64,Logical>=viewport.clamp_pointer(
                            motion.absolute_x_transformed(width as u32),
                            motion.absolute_y_transformed(height as u32),
                        ).into();
                        let hit=state.direct_gpu_layout.hit_test(point.x,point.y)
                            .and_then(|id|retained.iter().find(|(slot,role)|*slot==id && role.is_alive()));
                        let hit=hit.filter(|(slot,_)|required_slot.is_none_or(|target|*slot==target));
                        let Some((id,surface))=hit else {
                            pointed=None;
                            if x11.is_none() {
                                pointer.motion(state,None,&MotionEvent{location:point,
                                    serial:SERIAL_COUNTER.next_serial(),time:(motion.time_usec()/1000) as u32});
                                pointer.frame(state);
                            }
                            continue;
                        };
                        // X11 only needs trusted real USB hit-testing to
                        // choose the pinned target for F9. Do not send
                        // pointer.enter/motion to the Wayland proxy (which
                        // would open an unrelated cursor-surface stream).
                        if x11.is_none() {
                            let rect=state.direct_gpu_layout.geometry(*id).ok_or("missing wake pointer geometry")?;
                            let origin:Point<f64,Logical>=(f64::from(rect.x),f64::from(rect.y)).into();
                            state.pointer_position=point;
                            pointer.motion(state,Some((surface.clone(),origin)),&MotionEvent{
                                location:point,serial:SERIAL_COUNTER.next_serial(),time:(motion.time_usec()/1000) as u32,
                            });
                            pointer.frame(state);
                        }
                        pointed=Some(surface.clone());
                    },
                    libinput::Event::Pointer(LibinputPointer::Button(button))
                        if pointed.is_some() && button.button()==0x110=>{
                        let button_state=match (click,button.button_state()) {
                            (0,DeviceButtonState::Pressed)=>{
                                click=1;
                                let role=pointed.clone().ok_or("missing wake pointer role")?;
                                let target=if x11.is_some() {
                                    let window=qemu_x11_sleep_identity::mapped_role(state,2,&role)
                                        .filter(|_|qemu_x11_sleep_identity::matches_optional(state,x11))
                                        .ok_or("scoped wake input lost the original X11 target")?.clone();
                                    Some(NativeKeyboardTarget::X11{role:role.clone(),window})
                                } else {state.native_keyboard_target(Some(role.clone()))};
                                keyboard.set_focus(state,target,
                                    SERIAL_COUNTER.next_serial());
                                state.focused=Some(role);
                                ButtonState::Pressed
                            },
                            (1,DeviceButtonState::Released)=>{click=2;ButtonState::Released},
                            _=>continue,
                        };
                        if x11.is_none() {
                            pointer.button(state,&ButtonEvent{
                                button:button.button(),state:button_state,
                                serial:SERIAL_COUNTER.next_serial(),time:(button.time_usec()/1000) as u32,
                            });
                            pointer.frame(state);
                        }
                    },
                    libinput::Event::Keyboard(LibinputKeyboard::Key(key)) if click==2 && key.key()==67=>{
                        let pressed=match (keys,key.key_state()) {
                            (0,DeviceKeyState::Pressed)=>{keys=1;KeyState::Pressed},
                            (1,DeviceKeyState::Released)=>{keys=2;KeyState::Released},
                            _=>continue,
                        };
                        keyboard.input::<(),_>(state,(key.key()+8).into(),pressed,
                            SERIAL_COUNTER.next_serial(),(key.time_usec()/1000) as u32,
                            |_,_,_|FilterResult::Forward);
                    },
                    _=>{},
                }
            }
            if keys==2 && pointed.is_some() && click==2 {
                display.flush_clients()?;
                println!("MELANIA_NATIVE_SLEEP_AUTH_LIBINPUT_KEY_AND_POINTER=true");
                std::io::stdout().flush()?;
                return pointed.ok_or_else(||"wake input lost its target".into());
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
        Err("no fresh QEMU keyboard and pointer events after authenticated wake".into())
    })();
    probe.suspend();
    revoke_wayland_input_for_lost_seat(state);
    display.flush_clients()?;
    result
}

fn probe_qemu_authenticated_wake_redraw(
    state:&mut BridgeState,display:&mut Display<BridgeState>,role:WlSurface,
    retained:&[(u64,WlSurface)],eligible:impl Fn()->bool,
    redraw:&mut melania_native::native_gbm_scanout::QemuWakeRedraw<'_>,
    count:u32, capture_byte:u8, capture_stage:&str,
    x11:Option<&qemu_x11_sleep_identity::Identity>,
)->Result<(),Box<dyn Error>> {
    let (id,_) = retained.iter().find(|(_,candidate)|candidate==&role)
        .ok_or("post-wake input target is no longer retained")?;
    let rect=state.direct_gpu_layout.geometry(*id).ok_or("wake redraw missing role geometry")?;
    let ready=|state:&BridgeState|->bool {
        eligible() && !state.gpu_watch.revoked() && !state.lifecycle.seat_active() &&
        state.native_presentation_guard.permanently_revoked() &&
        state.native_clipboard_epoch().is_none() &&
        retained_sleep_or_vt_roles(state,2,true,x11.is_some()).is_ok_and(|roles| roles==retained) &&
        qemu_x11_sleep_identity::matches_optional(state,x11)
    };
    if !ready(state) || state.qemu_wake_frame.is_some() || (x11.is_some() && (*id!=2 || count!=1)) {
        return Err("scoped wake redraw requires a fresh lease and exact retained roles".into());
    }
    state.qemu_wake_frame=Some(QemuWakeFrameSlot{role,size:(rect.width,rect.height),
        x11:x11.is_some(),x11_callback:None,x11_red_buffer_discarded:false,frame:None,failed:false});
    let started=Instant::now();
    let result=(||->Result<(),Box<dyn Error>>{
        let mut completed=0u32;
        while ready(state) && started.elapsed()<Duration::from_secs(24) {
            // No listener accept or input dispatch. The known client may
            // have exactly one pending SHM commit at a time; the ordinary
            // renderer remains revoked throughout.
            display.dispatch_clients(state)?;
            let slot=state.qemu_wake_frame.as_mut().ok_or("wake redraw slot disappeared")?;
            if slot.failed || !slot.role.is_alive() {return Err("unexpected wake redraw request".into());}
            if let Some(frame)=slot.frame.take() {
                if !ready(state) {return Err("seat lost before scoped wake redraw".into());}
                let stage=format!("{capture_stage}_{}",completed+1);
                redraw(*id,melania_native::native_gbm_scanout::QemuWakeImage::Shm(frame.pixels),
                    &mut ||wait_for_qemu_wake_capture(capture_byte,&stage))?;
                if !ready(state) {return Err("seat lost before wake callback".into());}
                frame.buffer.release();
                let had_callback=frame.callback.is_some();
                if let Some(callback)=frame.callback {
                    callback.done(started.elapsed().as_millis() as u32);
                }
                display.flush_clients()?;
                completed+=1;
                if x11.is_some() {
                    println!("MELANIA_NATIVE_X11_FRESH_KMS_FRAME=true protocol_callback={had_callback}");
                } else {
                    println!("MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE={completed}");
                }
                std::io::stdout().flush()?;
                if completed==count {return Ok(());}
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
        Err("scoped client SHM stream did not finish on the verified wake lease".into())
    })();
    state.qemu_wake_frame=None;
    result
}

fn qemu_s3_start_old_protocol_global(
    state:&mut BridgeState,pre_import:Option<GlesRenderer>,
)->Result<(),Box<dyn Error>> {
    if state.qemu_s3_dma_protocol.is_some() || state.client_dmabuf_global.is_some() ||
        state.client_dmabuf_renderer.is_some() {
        return Err("scoped sleep protocol must be separate from ordinary DMA-BUF".into());
    }
    let (_,role)=vt_live_shm_roles(state,2,true)?.into_iter().find(|(slot,_)|*slot==2)
        .ok_or("scoped sleep protocol requires the original right role")?;
    let peer=qemu_s3_scoped_peer::RetainedPeer::pin(&role).ok_or("right role lost its exact Wayland peer")?;
    let old=state.dmabuf.create_global_with_filter::<BridgeState,_>(
        &state.display_handle,qemu_s3_scoped_peer::fixture_formats(),peer.filter());
    println!("MELANIA_NATIVE_S3_PROTOCOL_OLD_EXPORTED surface={}",role.id().protocol_id());
    let pre_epoch=if pre_import.is_some() {
        Some(state.native_presentation_guard.ticket(state.lifecycle.seat_active())
            .ok_or("pre-S3 GPU scope requires the live original seat")?)
    } else {None};
    state.qemu_s3_dma_protocol=Some(QemuS3DmaProtocol{
        peer,role,old,fresh:None,renderer:pre_import,imported:None,pending:None,
        pre_epoch,pre_buffer:None,pre_presented:false,presented:false,old_failed:false,returned:false,failed:false,
    });
    Ok(())
}

fn qemu_s3_probe_fresh_protocol(
    state:&mut BridgeState,display:&mut Display<BridgeState>,role:&WlSurface,
    retained:&[(u64,WlSurface)],eligible:&dyn Fn()->bool,owner:&OwnedSeatCard,path:&Path,
    redraw:&mut melania_native::native_gbm_scanout::QemuWakeRedraw<'_>,
)->Result<(),Box<dyn Error>> {
    let ready=|state:&BridgeState| eligible() && !state.gpu_watch.revoked() &&
        !state.lifecycle.seat_active() && state.native_presentation_guard.permanently_revoked() &&
        state.client_dmabuf_global.is_none() && state.client_dmabuf_renderer.is_none() &&
        vt_live_shm_roles(state,2,true).is_ok_and(|roles|roles==retained);
    if !ready(state) || state.qemu_wake_frame.is_some() || state.explicit_syncobj.is_some() {
        return Err("fresh protocol scope requires protected replay on the exact retained roles".into());
    }
    let (renderer,available)=stage_wayland_dmabuf_importer(owner,path,true,false)?;
    let formats=qemu_s3_scoped_peer::fixture_formats();
    if !available.contains(&formats[0]) {
        return Err("fresh renderer does not advertise the bounded client format".into());
    }
    if !ready(state) {
        return Err("fresh protocol scope lost the authenticated lease while staging EGL".into());
    }
    let scope=state.qemu_s3_dma_protocol.as_mut().ok_or("pre-sleep exact peer scope missing")?;
    if &scope.role!=role || !role.client().is_some_and(|client|scope.peer.accepts_commit(&client,role)) ||
        scope.fresh.is_some() || scope.failed {
        return Err("scoped protocol right surface/peer differs from pre-sleep".into());
    }
    let fresh=state.dmabuf.create_global_with_filter::<BridgeState,_>(
        &state.display_handle,formats,scope.peer.filter());
    if fresh==scope.old {return Err("fresh protocol must use a distinct export".into());}
    scope.fresh=Some(fresh);
    scope.renderer=Some(renderer);
    println!("MELANIA_NATIVE_S3_PROTOCOL_FRESH_EXPORTED surface={}",role.id().protocol_id());
    let start=Instant::now();
    let result=(||->Result<(),Box<dyn Error>> {
        display.flush_clients()?;
        while ready(state) && start.elapsed()<Duration::from_secs(12) {
            // The isolated wake gate checked both KMS fronts and the
            // original two roles. Do not accept new transport connections.
            display.dispatch_clients(state)?;
            if !ready(state) {return Err("fresh protocol lost its protected scope".into());}
            let current=state.qemu_s3_dma_protocol.as_mut().ok_or("fresh protocol slot disappeared")?;
            if current.failed {return Err("unexpected scoped protocol operation".into());}
            if let Some(callback)=current.pending.take() {
                let (buffer,_,dmabuf)=current.imported.as_ref().ok_or("frame lost its exact imported object")?;
                if !buffer.is_alive() || !callback.is_alive() {
                    return Err("scoped DMA-BUF or callback died before KMS".into());
                }
                let buffer=buffer.clone();
                let dmabuf=dmabuf.clone();
                let slot=retained.iter().find(|(slot,surface)|*slot==2 && surface==role)
                    .map(|(slot,_)|*slot).ok_or("scoped DMA-BUF lost retained right slot")?;
                redraw(slot,melania_native::native_gbm_scanout::QemuWakeImage::Dmabuf(dmabuf),
                    &mut ||wait_for_qemu_wake_capture(b'T',"DUAL_REDRAW_1"))?;
                if !ready(state) || !buffer.is_alive() || !callback.is_alive() {
                    return Err("scoped DMA-BUF lost ownership after the independent capture".into());
                }
                println!("MELANIA_NATIVE_S3_DMA_ACK_AFTER_CAPTURE surface={} buffer={}",
                    role.id().protocol_id(),buffer.id().protocol_id());
                buffer.release();
                callback.done(start.elapsed().as_millis() as u32);
                state.qemu_s3_dma_protocol.as_mut().ok_or("fresh protocol slot disappeared after capture")?
                    .presented=true;
                println!("MELANIA_NATIVE_SLEEP_AUTH_REDRAW_CALLBACK_AFTER_CAPTURE=1");
            }
            display.flush_clients()?;
            let current=state.qemu_s3_dma_protocol.as_ref().ok_or("fresh protocol slot disappeared")?;
            if current.old_failed && current.presented && current.returned {
                println!("MELANIA_NATIVE_S3_DMA_SAME_PEER_PRESENTED=true");
                return Ok(());
            }
            std::thread::park_timeout(Duration::from_millis(10));
        }
        Err("original peer did not complete the scoped DMA-BUF presentation".into())
    })();
    let mut scope=state.qemu_s3_dma_protocol.take().ok_or("scoped protocol cleanup lost ownership")?;
    state.dmabuf.disable_global::<BridgeState>(&state.display_handle,&fresh);
    state.dmabuf.destroy_global::<BridgeState>(&state.display_handle,fresh);
    state.dmabuf.destroy_global::<BridgeState>(&state.display_handle,scope.old);
    drop(scope.imported.take());
    drop(scope.renderer.take());
    drop(scope);
    // Notify registry removal before the retained client is allowed to
    // disconnect, so the exact right role stays alive through import.
    display.flush_clients()?;
    result
}

/// Only two idle test clients may cross the preparation boundary. Their
/// ordinary input and frames remain suspended after wake; only a separate
/// fresh, protected scanout may run.
fn qemu_sleep_idle_pair(state:&BridgeState)->bool {
    let stable_frames=if state.qemu_x11_sleep_identity {
        state.qemu_s3_dma_protocol.is_none() && state.continuous_frame_count>=2
    } else {
        let frames=match state.qemu_s3_dma_protocol.as_ref() {
            Some(scope) if scope.pre_epoch.is_some() => {
                if scope.failed || !scope.pre_presented || scope.pre_buffer.is_some() ||
                    !state.client_dmabuf_imports.is_empty() {return false;}
                3
            }
            _=>2,
        };
        state.continuous_frame_count==frames && u64::from(state.frame_callback_count)==frames
    };
    stable_frames &&
    state.continuous_inflight.is_none() && state.continuous_pending.is_none() &&
    state.continuous_client_ledger.waiting_len()==0 &&
    state.direct_gpu_clients.is_idle() && state.direct_gpu_pending.is_none() &&
    state.direct_gpu_shm_waiting.is_empty() && state.direct_gpu_shm_inflight.is_none() &&
    state.direct_gpu_removal_queue.is_empty() && state.direct_gpu_removal_inflight.is_none() &&
    state.direct_gpu_move_inflight.is_none() && state.direct_gpu_raise_inflight.is_none() &&
    state.direct_gpu_visibility_inflight.is_none() &&
    retained_sleep_or_vt_roles(state,2,true,state.qemu_x11_sleep_identity).is_ok() &&
    (!state.qemu_x11_sleep_identity || qemu_x11_sleep_identity::capture(state).is_ok()) &&
    (!state.qemu_x11_sleep_replay || state.qemu_x11_sleep_painted)
}

type InstalledLoginCheck<'a> = dyn Fn(&str)->Result<(),Box<dyn Error>>+'a;

pub fn run() -> Result<(),Box<dyn Error>> {
    run_with_login(None)
}

pub fn run_for_installed_login(check:&InstalledLoginCheck<'_>) -> Result<(),Box<dyn Error>> {
    run_with_login(Some(check))
}

fn run_with_login(installed_login:Option<&InstalledLoginCheck<'_>>) -> Result<(),Box<dyn Error>> {
    run_with_profile(installed_login,None,false,false,false)
}

/// Validate this same authenticated seat and the root-owned shell assets.
/// The installed preview build reaches it; stock session entries cannot.
#[cfg(feature="installed-session-preview")]
pub(crate) fn run_for_verified_package(
    check:&InstalledLoginCheck<'_>,
    login:Arc<melania_native::native_logind_session::NativeLoginSnapshot>,
    xwayland:bool,
    display_preview:bool,mixed_scale_fixture:bool,
)->Result<(),Box<dyn Error>> {
    let package=native_shell_child::PackagedShell::observe(login,display_preview && !mixed_scale_fixture)?;
    run_with_profile(Some(check),Some(&package),xwayland,display_preview,mixed_scale_fixture)
}

fn run_with_profile(installed_login:Option<&InstalledLoginCheck<'_>>,
    package:Option<&native_shell_child::PackagedShell>,
    xwayland:bool,
    display_preview:bool,mixed_scale_fixture:bool,
)->Result<(),Box<dyn Error>> {
    if mixed_scale_fixture && (!display_preview || xwayland) || display_preview && package.is_none() {
        return Err("typed mixed-scale preview requires its own authenticated VM session".into());
    }
    if xwayland && (!cfg!(all(feature="installed-session-preview",melania_staged_xwayland)) || package.is_none()) {
        return Err("XWayland preview requires the explicit authenticated package entry".into());
    }
    let installed_renderer=package.is_some();
    if xwayland && display_preview && melania_native::native_gbm_scanout::installed_display_lock_vm_opt_in() &&
        !melania_native::native_gbm_scanout::installed_display_x11_sleep_vm_opt_in() {
        return Err("combined disposable display/lock proof has no XWayland admission yet".into());
    }
    // Only the explicit root-owned disposable VM path admits the
    // initial settled XWayland connector lifecycle. The regular X11
    // display preview retains its existing stricter topology gate.
    let installed_x11_topology_experiment=if installed_renderer && xwayland && display_preview && !mixed_scale_fixture {
        use std::os::unix::fs::MetadataExt;
        let root=std::path::Path::new("/run/melania-native-login");
        let profile=std::path::Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
        root.symlink_metadata().is_ok_and(|m|m.is_dir() && m.uid()==0 && m.mode()&0o022==0) &&
            root.join("DISPOSABLE").symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
            profile.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
            std::fs::read_to_string(profile).ok().as_deref()==Some("mixed-scale-generic-display-xwayland-reconnect\n")
    } else {false};
    if installed_renderer && std::env::vars_os().any(|(name,_)|{
        let name=name.as_encoded_bytes();
        name.starts_with(b"MELANIA_NATIVE_") || name.starts_with(b"MELANIA_QEMU_") ||
            name==b"DISPLAY" || name==b"WAYLAND_DISPLAY"
    }) {
        return Err("packaged session refuses diagnostic or nested environment settings".into());
    }
    let shutdown_flag=Arc::new(AtomicBool::new(false));
    // Main has already required explicit consent, QEMU DMI and dedicated VT.
    let (prepared_vt_enabled,idle_vt_loss,pending_vt_loss,dual_idle_vt,gbm_shm_vt,direct_shm_vt)=match std::env::var("MELANIA_NATIVE_PREPARED_VT").as_deref() {
        Err(std::env::VarError::NotPresent)=>(false,false,false,false,false,false),
        Ok("YES_DISPOSABLE_QEMU")=>(true,false,false,false,false,false),
        Ok("IDLE_LOSS_DISPOSABLE_QEMU")=>(true,true,false,false,false,false),
        Ok("DUAL_IDLE_LOSS_DISPOSABLE_QEMU")=>(true,true,false,true,false,false),
        Ok("GBM_SHM_IDLE_LOSS_DISPOSABLE_QEMU")=>(true,true,false,true,true,false),
        Ok("DIRECT_SHM_IDLE_LOSS_DISPOSABLE_QEMU")=>(true,true,false,true,false,true),
        Ok("PENDING_LOSS_DISPOSABLE_QEMU")=>(true,false,true,false,false,false),
        _=>return Err("bad isolated VT opt-in".into()),
    };
    let retained_slots=if dual_idle_vt {2} else {1};
    let (mut session,notifier)=LibSeatSession::new()?;
    let seat_name=session.seat();
    if let Some(check)=installed_login {check(&seat_name)?;}
    if let Some(package)=package {package.check_renderer_seat(&seat_name)?;}
    // Like a production Smithay backend, monitor DRM devices through the
    // SAME seat/event loop as libinput and libseat. This is read-only udev
    // discovery: only the isolated KMS experiment may open a DRM card.
    let udev=UdevBackend::new(&seat_name)?;
    let gpu_watch=NativeGpuWatch::from_discovered(
        udev.device_list().map(|(device_id,path)|
            (device_id as u64,path.to_path_buf()))
    );
    if gpu_watch.revoked() {
        return Err("native DRM device baseline contains conflicting IDs".into());
    }
    let mut context=Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
        session.clone().into()
    );
    context.udev_assign_seat(&seat_name)
        .map_err(|_|"Cannot bind libinput to QEMU libseat")?;
    let mut display=Display::<BridgeState>::new()?;
    let mut handle=display.handle();
    let output=if installed_renderer {
        Output::new("Melania-primary".into(),PhysicalProperties{
            size:(0,0).into(), subpixel:Subpixel::Unknown,
            make:"Melania".into(),model:"Verified native KMS output".into(),
        })
    } else {
    Output::new("MELANIA-QEMU-1".into(),PhysicalProperties{
        size:(0,0).into(),subpixel:Subpixel::Unknown,
        make:"Melania".into(),model:"Virtual display (QEMU only)".into(),
    })
    };
    // Protocol-only probes keep the historical emulated mode. An actual
    // direct SHM GPU session will fill this from the same real libseat
    // descriptor as its KMS presenter before any client can connect.
    let mut advertised_mode=Mode{size:(1280,800).into(),refresh:60_000};
    let mut seats=SeatState::new();
    let mut seat=seats.new_wl_seat(&handle,"melania-native-seat0");
    seat.add_keyboard(Default::default(),250,40)?;
    seat.add_pointer();
    // The global is not advertised outside the explicitly isolated wire
    // probe. A trusted test-process PID is checked against SO_PEERCRED.
    let trusted_lock_pid=if std::env::var("MELANIA_NATIVE_LOCK_WIRE_PROBE").as_deref()==Ok("YES_QEMU_VM"){
        if std::env::var("MELANIA_NATIVE_WAYLAND_EXPERIMENT").as_deref()!=Ok("YES_QEMU_VM"){
            return Err("lock wire probe requires disposable QEMU".into());
        }
        Some(std::env::var("MELANIA_NATIVE_TRUSTED_LOCK_PID").ok()
            .and_then(|v|v.parse::<u32>().ok()).filter(|pid|*pid>1)
            .ok_or("lock wire probe requires trusted locker PID")?)
    }else{None};
    let lock_wire_manager=trusted_lock_pid.map(|pid|
        SessionLockManagerState::new::<BridgeState,_>(&handle,move|client|{
            client.get_data::<BridgeClientState>().is_some_and(|data|data.kernel_peer_pid==Some(pid))
        }));
    let mut state=BridgeState{
        qemu_wake_frame:None,
        qemu_s3_dma_protocol:None,
        compositor:CompositorState::new::<BridgeState>(&handle),
        qemu_x11_sleep_identity:false,qemu_x11_sleep_replay:false,qemu_x11_sleep_painted:false,native_xwayland_shell:None,native_xwm:None,native_x11_clipboard_loop:None,
        native_x11_clipboard_revision:0,native_x11_clipboard_offer:None,
        native_wayland_clipboard:None,native_x11_roles:Vec::new(),
        native_x11_initial_buffers:Vec::new(),native_x11_resize:None,
        native_x11_mode_pending:None,native_x11_mode_inflight:None,
        shm:ShmState::new::<BridgeState>(&handle,vec![]),
        dmabuf:DmabufState::new(),
        client_dmabuf_global:None,
        client_dmabuf_epochs:Default::default(),
        explicit_syncobj:None,explicit_acquires:Vec::new(),explicit_release:None,
        explicit_sync_error:None,explicit_release_count:0,
        client_dmabuf_renderer:None,
        client_dmabuf_imports:Vec::new(),
        direct_gpu_sender:None,direct_gpu_pending:None,candidate_copy:None,candidate_callback:None,candidate_observed:None,
        direct_gpu_clients:Default::default(),
        direct_gpu_shm_waiting:Vec::new(),direct_gpu_shm_inflight:None,
        direct_gpu_slots:Default::default(),direct_gpu_removal_inflight:None,
        direct_gpu_removal_queue:Default::default(),
        direct_gpu_layout:Default::default(),confirmed_multihead_pointer_layout:ConfirmedPointerScene::default(),
        absolute_output_names:None,absolute_output_devices:AbsoluteOutputDevices::default(),direct_gpu_move_inflight:None,
        persistent_xdg_resize_receipt:None,
        direct_gpu_visibility_inflight:None,direct_gpu_selected:None,direct_gpu_raise_inflight:None,
        gpu_forwarded_left:None,gpu_forwarded_keys:BTreeSet::new(),gpu_resize_pending:None,gpu_resize_latest:None,
        gpu_restore_rects:Default::default(),gpu_managed_configure:None,gpu_visibility_queue:Default::default(),
        data_device:DataDeviceState::new::<BridgeState>(&handle),
        primary_selection:PrimarySelectionState::new::<BridgeState>(&handle),
        display_handle:handle.clone(),
        output_manager:OutputManagerState::new_with_xdg_output::<BridgeState>(&handle),
        fractional_qemu:None,multihead_fractional:None,verified_shm_outputs:None,presented_output_membership:NativeOutputMembership::default(),
        retired_output_globals:Default::default(),
        output,
        pixel_probe:std::env::var("MELANIA_NATIVE_CLIENT_PIXELS")
            .as_deref()==Ok("YES_QEMU_VM"),pixel_ready:false,
        pixel_frame_count:0,
        pixel_frame_target:if std::env::var("MELANIA_NATIVE_REOPEN_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM") {6} else if std::env::var("MELANIA_NATIVE_CLOSE_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM") {5} else if std::env::var("MELANIA_NATIVE_DRAG_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM") {4} else if std::env::var("MELANIA_NATIVE_LIVE_STREAM")
            .as_deref()==Ok("YES_QEMU_VM") {3} else if std::env::var("MELANIA_NATIVE_CLIENT_UPDATES")
            .as_deref()==Ok("YES_QEMU_VM") {2} else {1},
        live_stream:installed_renderer || std::env::var("MELANIA_NATIVE_LIVE_STREAM")
            .as_deref()==Ok("YES_QEMU_VM"),
        frame_callbacks_probe:installed_renderer || std::env::var("MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS")
            .as_deref()==Ok("YES_QEMU_VM"),
        frame_callback_count:0,
        render_scheduler:RenderScheduler::default(),
        continuous_redraw:ContinuousRedraw::default(),continuous_pending:None,
        continuous_kms_mode:installed_renderer || std::env::var("MELANIA_NATIVE_CONTINUOUS_KMS")
            .as_deref()==Ok("YES_QEMU_VM"),
        persistent_kms_mode:installed_renderer || std::env::var("MELANIA_NATIVE_PERSISTENT_KMS")
            .as_deref()==Ok("YES_DISPOSABLE_QEMU"),
        installed_renderer_transport:installed_renderer,
        installed_scale_frame_fence:false,installed_display_lock_experiment:display_preview && !mixed_scale_fixture &&
            melania_native::native_gbm_scanout::installed_display_lock_vm_opt_in(),
        installed_display_transaction_busy:false,installed_display_lock_pending:None,installed_withdrawal_parked:false,installed_withdrawal_shell_drain:None,installed_withdrawal_app_drain:None,installed_reconnect_eligible:false,installed_x11_topology_experiment,installed_scale_last_frame:None,
        persistent_shutdown_requested:false,
        persistent_shutdown_signal:Arc::clone(&shutdown_flag),
        continuous_worker:None,continuous_inflight:None,
        continuous_presentation_token:None,
        continuous_submission_failure:Default::default(),
        prepared_vt:if prepared_vt_enabled {PreparedVt::Armed} else {PreparedVt::Off},
        vt_pending_shm:None,
        native_presentation_guard:NativePresentationGuard::default(),
        continuous_client_ledger:if std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE")
            .as_deref()==Ok("YES_QEMU_VM") ||
            std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").as_deref()==Ok("YES_QEMU_VM") {
                ClientCommitLedger::with_capacity(16).expect("bounded QEMU receipts")
            } else {ClientCommitLedger::new()}, 
        continuous_frame_count:0,
        copied_ack_trace:None,
        continuous_frame_target:if std::env::var("MELANIA_NATIVE_REAL_GTK_PIXEL_KMS")
            .as_deref()==Ok("YES_QEMU_VM") {
                if std::env::var("MELANIA_NATIVE_REAL_GTK_START_KMS")
                    .as_deref()==Ok("YES_QEMU_VM") {3}
                else if std::env::var("MELANIA_NATIVE_REAL_GTK_TWO_FRAME")
                    .as_deref()==Ok("YES_QEMU_VM") {2} else {1}
            } else if std::env::var("MELANIA_NATIVE_CONTINUOUS_REOPEN")
            .as_deref()==Ok("YES_QEMU_VM") {14} else if std::env::var("MELANIA_NATIVE_DYNAMIC_POINTER_PROOF")
            .as_deref()==Ok("YES_QEMU_VM") {13} else {
                // The historical scenario remains twelve frames by default.
                // Extended QEMU-only trials can exercise up to 64 actual
                // wl_shm -> Smithay -> KMS ACK cycles with the same receiver.
                native_frame_budget::frame_budget(
                    std::env::var("MELANIA_NATIVE_QEMU_FRAME_TARGET").ok().as_deref(),12
                )?
            },
        continuous_reopen_mode:std::env::var("MELANIA_NATIVE_CONTINUOUS_REOPEN")
            .as_deref()==Ok("YES_QEMU_VM"),
        continuous_close_frame_presented:false,
        continuous_reopen_frame_presented:false,
        continuous_two_window_presented:false,
        multi_window_mode:std::env::var("MELANIA_NATIVE_TWO_WINDOWS")
            .as_deref()==Ok("YES_QEMU_VM"),
        async_kms_mode:std::env::var("MELANIA_NATIVE_ASYNC_KMS")
            .as_deref()==Ok("YES_QEMU_VM"),
        drag_redraw_mode:std::env::var("MELANIA_NATIVE_DRAG_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM"),
        close_redraw_mode:std::env::var("MELANIA_NATIVE_CLOSE_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM"),close_frame_presented:false,
        reopen_redraw_mode:std::env::var("MELANIA_NATIVE_REOPEN_REDRAW")
            .as_deref()==Ok("YES_QEMU_VM"),reopen_frame_presented:false,
        presented_layout_generation:0,
        drag_frame_presented:false,two_window_frame_presented:false,
        async_stream:None,async_pending:None,
        multi_scene:MultiWindowScene::default(),
        dynamic_window_mode:std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE")
            .as_deref()==Ok("YES_QEMU_VM"),
        dynamic_scene:DynamicWindowScene::new(1280,800,[58,33,27,0])
            .expect("bounded disposable QEMU output"),
        dynamic_confirmed_frame:None,
        dynamic_xdg_resize_mode:std::env::var("MELANIA_NATIVE_XDG_RESIZE")
            .as_deref()==Ok("YES_QEMU_VM"),
        dynamic_pointer_proof_mode:std::env::var("MELANIA_NATIVE_DYNAMIC_POINTER_PROOF")
            .as_deref()==Ok("YES_QEMU_VM"),
        dynamic_toplevels:Vec::new(),
        managed_xdg_mode:std::env::var("MELANIA_NATIVE_MANAGED_XDG")
            .as_deref()==Ok("YES_QEMU_VM"),
        managed_windows:Vec::new(),
        auto_tile_keys:AutoTileKeyHandler::default(),
        tile_swap_keys:TileSwapKeyHandler::default(),
        tab_stack_mode:std::env::var("MELANIA_NATIVE_TAB_STACKS")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_MANAGED_XDG")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_TWO_WINDOWS")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_CONTINUOUS_KMS")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_PERSISTENT_KMS")
            .as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            (std::env::var("MELANIA_NATIVE_AUTO_TILING")
                .as_deref()!=Ok("YES_QEMU_VM") ||
             std::env::var("MELANIA_NATIVE_COMBINED_TAB_TILING")
                .as_deref()==Ok("YES_QEMU_VM")),
        tab_groups:TabGroups::default(),
        tab_resize_transaction:TabResizeTransaction::default(),
        combined_tab_tiling_mode:std::env::var("MELANIA_NATIVE_COMBINED_TAB_TILING")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_TAB_STACKS").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_AUTO_TILING").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_MANAGED_XDG").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_TWO_WINDOWS").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").as_deref()==Ok("YES_DISPOSABLE_QEMU"),
        tab_resize_started_at:None,
        tab_resize_images:Vec::new(),
        tab_keys:TabKeyHandler::default(),
        auto_tiling:{
            let mut model=AutoTiling::default();
            // Explicit guest-only switch. This is not an automatic tiling
            // feature of production login and cannot affect the host DE.
            if std::env::var("MELANIA_NATIVE_AUTO_TILING")
                .as_deref()==Ok("YES_QEMU_VM") &&
               // For stacked groups start floating, then a REAL Super+Y
               // opt-in arms the grouped XDG transaction after both roles
               // have accepted their initial buffers.
               std::env::var("MELANIA_NATIVE_COMBINED_TAB_TILING")
                .as_deref()!=Ok("YES_QEMU_VM") &&
               std::env::var("MELANIA_NATIVE_MANAGED_XDG")
                .as_deref()==Ok("YES_QEMU_VM") &&
               std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE")
                .as_deref()==Ok("YES_QEMU_VM") &&
               std::env::var("MELANIA_NATIVE_TWO_WINDOWS")
                .as_deref()==Ok("YES_QEMU_VM") {
                model.set_enabled(true);
            }
            model
        },
        managed_pending_sizes:Vec::new(),
        managed_pending_resize:Vec::new(),
        native_popup_roles:Vec::new(),
        grabbed_popup_roles:Vec::new(),
        last_popup_press:None,
        suppressed_popup_button:None,
        window_interaction:WindowInteraction::default(),
        keyboard_window_cycle:KeyboardWindowCycle::default(),
        snap_keys:SnapKeyHandler::default(),
        popup_escape_held:false,
        last_xdg_press:None,
        focus_follows_pointer_mode:std::env::var("MELANIA_NATIVE_FOCUS_FOLLOWS_POINTER")
            .as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_MANAGED_XDG").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_TWO_WINDOWS").as_deref()==Ok("YES_QEMU_VM"),
        pointer_buttons_held:BTreeSet::new(),
        known_window_surfaces:if installed_renderer {
                // Slots 1 and 2 belong to the panel and desktop. Use the
                // same bounded registry already supported by the renderer.
                WindowSlots::with_capacity(melania_native::window_slots::MAX_DYNAMIC_SLOTS)
                    .expect("bounded installed window registry")
            } else if std::env::var("MELANIA_NATIVE_DYNAMIC_SCENE")
            .as_deref()==Ok("YES_QEMU_VM") ||
            std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").as_deref()==Ok("YES_QEMU_VM") ||
            std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL").as_deref()==Ok("YES_DISPOSABLE_QEMU") {
                WindowSlots::with_capacity(16).expect("bounded QEMU window registry")
            } else {WindowSlots::default()}, 
        stream:None,
        xdg_shell:XdgShellState::new::<BridgeState>(&handle),
        layer_shell:WlrLayerShellState::new::<BridgeState>(&handle),
        retained_panel_probe_enabled:false,retained_panel_probe:std::array::from_fn(|_|None),
        retained_next_role:0,retained_ticket:None,
        native_shell_child_pid:None,native_shell_bootstrap_painted:false,
        native_desktop_child_pid:None,native_desktop_bootstrap_painted:false,
        native_desktop_pointer_fixture:false,native_start_fixture:false,native_start_search_fixture:false,native_start_settings_fixture:false,native_start_search_held:None,native_start_left_device:None,native_desktop_right_device:None,
        layer_pixels_mode:std::env::var("MELANIA_NATIVE_LAYER_PIXELS")
            .as_deref()==Ok("YES_QEMU_VM"),
        gtk_layer_mode:std::env::var("MELANIA_NATIVE_GTK_MULTISURFACE")
            .as_deref()==Ok("YES_QEMU_VM"),
        real_gtk_pixel_kms_mode:std::env::var("MELANIA_NATIVE_REAL_GTK_PIXEL_KMS")
            .as_deref()==Ok("YES_QEMU_VM"),
        layer_surfaces:Vec::new(),
        xdg_toplevel_count:0,layer_surface_count:0,
        seats,seat,focused:None,pointer_position:(0.0,0.0).into(),
        lifecycle:NativeLifecycle::default(),gpu_watch,delivered_keys:0,
        lock_input_probe:std::env::var("MELANIA_NATIVE_LOCK_INPUT_PROBE").as_deref()==Ok("YES_QEMU_VM"),
        live_lock_hold:None,
        installed_lock:None,installed_lock_gesture:Default::default(),
        installed_lock_layout:None,installed_lock_primary:None,installed_lock_focus:None,
        qemu_lock_shortcut:false,qemu_lock_gesture:Default::default(),
        lock_input:Default::default(),session_reauth:Default::default(),qemu_prompt_keyboard:None,qemu_prompt_auth:false,qemu_prompt_submission:None,blocked_keys:0,blocked_buttons:0,
        lock_wire_manager,lock_wire_pending:None,lock_wire_surface:None,
        lock_wire_requested_at:None,lock_wire_finished_at:None,lock_wire_error:false,
        qemu_start_super_down:None,delivered_buttons:0,delivered_motions:0,
        delivered_scroll_frames:0,
    };
    // Enabling a text_input_v3 global without a real input-method endpoint
    // would silently drop client commits. Pair both protocol globals and
    // restrict the privileged IME bind to an explicitly trusted guest PID.
    // No IME is exposed by default, and this alone is NOT keyboard/IME parity.
    let ime_probe=std::env::var("MELANIA_NATIVE_TEXT_INPUT_IME")
        .as_deref()==Ok("YES_QEMU_VM");
    let trusted_ime_pid=if ime_probe {
        if std::env::var("MELANIA_NATIVE_WAYLAND_EXPERIMENT")
            .as_deref()!=Ok("YES_QEMU_VM") {
            return Err("text input+IME probe may only run in disposable QEMU VM".into());
        }
        let pid=std::env::var("MELANIA_NATIVE_TRUSTED_IME_PID")
            .ok().and_then(|text|text.parse::<u32>().ok())
            .filter(|pid|*pid>1)
            .ok_or("QEMU IME requires actual trusted client process PID")?;
        Some(pid)
    } else {None};
    let _text_input_global=if trusted_ime_pid.is_some() {
        Some(TextInputManagerState::new::<BridgeState>(&handle))
    } else {None};
    let _input_method_global=if let Some(pid)=trusted_ime_pid {
        Some(InputMethodManagerState::new::<BridgeState,_>(&handle,
            move|client|{
                // The actual SO_PEERCRED is captured at accept() before
                // Smithay creates the client. get_credentials() on a
                // freshly registered backend can be unavailable; do not
                // silently hide the trusted global on that failure.
                // Never authorize by a self-reported application identity.
                client.get_data::<BridgeClientState>()
                    .is_some_and(|data|trusted_ime_peer(data.kernel_peer_pid,pid))
            }))
    } else {None};
    if trusted_ime_pid.is_some() {
        println!("MELANIA_NATIVE_QEMU_TEXT_INPUT_V3_AND_PID_GATED_IME_READY=true");
    }
    // Never pretend an inactive libseat owns the first KMS presentation.
    state.native_presentation_guard.arm_initial(session.is_active())
        .map_err(|_|"isolated native bridge requires initially active libseat")?;
    state.lifecycle.on_session(SessionEvent::ActivateSession);
    state.render_scheduler.set_seat_active(true);
    state.continuous_redraw.set_seat_active(true);
    let backend=LibinputInputBackend::new(context.clone());
    let mut startup_input_context=context.clone();
    let mut events=calloop::EventLoop::<BridgeState>::try_new()?;
    // Clones share the SAME libinput context: the udev GPU-loss handler
    // must actually suspend it, not just ignore subsequent input events.
    let mut udev_input_context=context.clone();
    let mut resume_input_context=context.clone();
    let normal_input_source=events.handle().insert_source(backend,|event,_,state|handle_input(state,event))?;
    events.handle().insert_source(notifier,move |event,_,state|{
        match event {
            SessionEvent::PauseSession=>{
                state.prepared_vt=match state.prepared_vt {
                    PreparedVt::Off=>PreparedVt::Off,
                    PreparedVt::AwaitPause=>{
                        println!("MELANIA_NATIVE_PREPARED_VT_PAUSE_OBSERVED=true");
                        PreparedVt::Paused
                    },
                    // This is a separate guest-only runtime path. Any
                    // in-flight client frame or topology change fails closed.
                    PreparedVt::Armed if idle_vt_loss &&
                        state.continuous_inflight.is_none() &&
                        state.continuous_client_ledger.waiting_len()==0 &&
                        (!direct_shm_vt || (state.direct_gpu_clients.is_idle() &&
                            state.direct_gpu_pending.is_none() && state.direct_gpu_shm_waiting.is_empty() &&
                            state.direct_gpu_shm_inflight.is_none() && state.direct_gpu_removal_queue.is_empty() &&
                            state.direct_gpu_removal_inflight.is_none() &&
                            state.direct_gpu_move_inflight.is_none() && state.direct_gpu_raise_inflight.is_none() &&
                            state.direct_gpu_visibility_inflight.is_none())) &&
                        state.continuous_frame_count==retained_slots &&
                        u64::from(state.frame_callback_count)==retained_slots=>
                    {
                        println!("MELANIA_NATIVE_IDLE_VT_PAUSE_OBSERVED=true");
                        PreparedVt::IdleRevoked
                    },
                    PreparedVt::Armed if pending_vt_loss &&
                        state.continuous_client_ledger.waiting_len()==0 &&
                        state.continuous_frame_count==1 && state.frame_callback_count==1 &&
                        state.continuous_inflight.as_ref().is_some_and(|(_,clients,_)|
                            clients.len()==1 && state.known_window_surfaces.get(1)==Some(&clients[0].0))=>
                    {
                        let (_,mut clients,_)=state.continuous_inflight.take().expect("checked one pending SHM client");
                        state.vt_pending_shm=clients.pop();
                        println!("MELANIA_NATIVE_PENDING_VT_PAUSE_OBSERVED=true");
                        PreparedVt::PendingRevoked
                    },
                    _=>PreparedVt::Failed,
                };
                // Poison rendering BEFORE any Wayland focus/selection change.
                state.native_presentation_guard.revoke();
                revoke_client_dmabuf_gpu(state);
                revoke_wayland_input_for_lost_seat(state);
                // Revoke *before* suspending input. Outstanding DRM worker
                // completions are no longer eligible for Wayland callbacks.
                // A revoked callback is not enough: a pending transport job
                // could still ask the KMS presenter for a new page flip.
                // Interrupt the socket and join its worker BEFORE returning
                // from the libseat pause notification. The outer error path
                // then joins the DRM presenter, attempts CRTC restoration,
                // and releases the card through libseat.
                state.continuous_worker.take();
                state.continuous_inflight.take();
                state.continuous_presentation_token.take();
                state.continuous_pending=None;
                context.suspend();
            },
            SessionEvent::ActivateSession=>{
                if state.prepared_vt==PreparedVt::Paused {
                    // Smithay has observed libseat enable. No input or client
                    // work until reacquisition and a new kernel scanout.
                    state.prepared_vt=PreparedVt::Reacquire;
                    return;
                }
                if state.prepared_vt.blocks_input() {
                    state.prepared_vt=PreparedVt::Failed;
                    return;
                }
                // Outside the prepared CPU trial, this bridge has NO complete DRM/GBM/VT re-acquisition.
                // libseat reactivation alone cannot restore keyboard focus,
                // thaw libinput, or re-enable rendering after a revoked KMS
                // epoch. Keep the whole session inactive until safe teardown.
                if state.native_presentation_guard.permanently_revoked() {
                    context.suspend();
                    state.lifecycle.on_session(SessionEvent::PauseSession);
                    state.render_scheduler.set_seat_active(false);
                    state.continuous_redraw.set_seat_active(false);
                    state.continuous_pending=None;
                    return;
                }
                if context.resume().is_err() {
                    state.native_presentation_guard.revoke();
                    revoke_client_dmabuf_gpu(state);
                    // A partially resumed device must not retain clipboard,
                    // pointer serials or keyboard focus from its old VT epoch.
                    revoke_wayland_input_for_lost_seat(state);
                    context.suspend();
                    // If libinput cannot resume, never re-use a socket or
                    // presentation ticket from the old DRM/VT generation.
                    state.continuous_worker.take();
                    state.continuous_inflight.take();
                    state.continuous_presentation_token.take();
                    state.lifecycle.on_session(SessionEvent::PauseSession);
                    state.render_scheduler.set_seat_active(false);
                    state.continuous_redraw.set_seat_active(false);
                    state.continuous_pending=None;
                    return;
                }
            }
        }
        let active=matches!(event,SessionEvent::ActivateSession);
        state.lifecycle.on_session(event);
        state.render_scheduler.set_seat_active(active);
        state.continuous_redraw.set_seat_active(active);
        if !active {
            state.continuous_pending=None;
            state.window_interaction.cancel();
            state.keyboard_window_cycle.reset();
            state.popup_escape_held=false;
            state.snap_keys.reset();
            state.auto_tile_keys.reset();
            state.tile_swap_keys.reset();
        }
    })?;
    let installed_connector_reprobe=std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0));
    let installed_connector_notification=installed_connector_reprobe.clone();
    events.handle().insert_source(udev,move |event,_,state|{
        // Do not trust an old framebuffer, CRTC route or GBM handle after
        // any real udev GPU topology change. This bridge cannot re-acquire
        // and rebuild those kernel resources, so it must abort safely.
        let change=match &event {
            UdevEvent::Added{device_id,path}=>DeviceChange::Added{
                id:*device_id as u64,path:path.to_path_buf()},
            UdevEvent::Changed{device_id}=>DeviceChange::Changed{
                id:*device_id as u64},
            UdevEvent::Removed{device_id}=>DeviceChange::Removed{
                id:*device_id as u64},
        };
        // Only the explicit installed generic two-head controller may
        // park a same-card Changed. It never authorizes a KMS change;
        // the worker and bridge must prove a genuine original connector
        // withdrawal. All other card loss and unsettled frames remain
        // on the irreversible strict path.
        let shell_drain=if display_preview && !mixed_scale_fixture && !xwayland &&
            state.verified_shm_outputs.as_ref().is_some_and(|layout|layout.layout.projections().len()==2) &&
            state.installed_withdrawal_shell_drain.is_none() && state.installed_withdrawal_app_drain.is_none() &&
            !state.installed_scale_frame_fence {
            installed_withdrawal_shell_candidate(state)
        } else {None};
        let app_drain=if display_preview && !mixed_scale_fixture && !xwayland &&
            state.verified_shm_outputs.as_ref().is_some_and(|layout|layout.layout.projections().len()==2) &&
            state.installed_withdrawal_shell_drain.is_none() && state.installed_withdrawal_app_drain.is_none() &&
            !state.installed_scale_frame_fence && shell_drain.is_none() {
            installed_withdrawal_app_candidate(state)
        } else {None};
        let candidate=display_preview && !mixed_scale_fixture && (!xwayland || state.installed_x11_topology_experiment) &&
            state.native_x11_mode_pending.is_none() && state.native_x11_mode_inflight.is_none() &&
            state.native_x11_resize.is_none() &&
            state.verified_shm_outputs.as_ref().is_some_and(|layout|
                layout.layout.projections().len()==2 ||
                layout.layout.projections().len()==1 && state.installed_reconnect_eligible) &&
            (!state.installed_scale_frame_fence || state.installed_withdrawal_parked || state.gpu_watch.connector_reprobe_pending().is_some()) &&
            state.installed_scale_last_frame.is_some() &&
            (state.continuous_inflight.is_none() || shell_drain.is_some() ||
                state.installed_withdrawal_shell_drain.as_ref().is_some_and(|drain|drain.rendered.is_none()) ||
                app_drain.is_some() || state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|drain.rendered.is_none())) &&
            state.continuous_pending.is_none() && state.direct_gpu_pending.is_none() &&
            (state.direct_gpu_shm_inflight.is_none() || app_drain.is_some() ||
                state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|drain.rendered.is_none())) &&
            state.direct_gpu_removal_inflight.is_none() &&
            state.direct_gpu_move_inflight.is_none() && state.direct_gpu_raise_inflight.is_none() &&
            state.direct_gpu_visibility_inflight.is_none() && !state.lock_input.input_blocked() &&
            state.window_interaction.active_key().is_none() && state.pointer_buttons_held.is_empty();
        let reason=if candidate {
            use melania_native::native_gpu_watch::ConnectorChangeDecision;
            match state.gpu_watch.observe_connector_candidate(&change) {
                ConnectorChangeDecision::Deferred(reprobe)=>{
                    state.installed_scale_frame_fence=true;
                    if let Some(drain)=shell_drain {
                        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SHELL_DRAIN_PARKED sequence={} slot={}",drain.planned.ticket.sequence,drain.slot);
                        state.installed_withdrawal_shell_drain=Some(drain);
                    }
                    if let Some(drain)=app_drain {
                        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_DRAIN_PARKED sequence={} slot={}",drain.planned.ticket.sequence,drain.slot);
                        state.installed_withdrawal_app_drain=Some(drain);
                    }
                    installed_connector_notification.store(reprobe.sequence(),std::sync::atomic::Ordering::Release);
                    state.lifecycle.on_udev(event);
                    println!("MELANIA_NATIVE_INSTALLED_CONNECTOR_REPROBE_PARKED=true");
                    return;
                },
                ConnectorChangeDecision::Revoked(reason)=>Some(reason),
                ConnectorChangeDecision::Ignored=>None,
            }
        } else {state.gpu_watch.observe(&change)};
        state.lifecycle.on_udev(event);
        if let Some(reason)=reason {
            if state.prepared_vt!=PreparedVt::Off {
                state.prepared_vt=PreparedVt::Failed;
            }
            let canceled_drain=state.persistent_stop_pending() &&
                state.continuous_inflight.is_some();
            // Revoke BEFORE KMS transport teardown. The outer error branch
            // joins the presenter, attempts CRTC rollback and calls libseat
            // close() on the original device FD; no Wayland callback is sent.
            state.native_presentation_guard.revoke();
            revoke_wayland_input_for_lost_seat(state);
            revoke_client_dmabuf_gpu(state);
            state.continuous_worker.take();
            state.continuous_inflight.take();
            state.continuous_presentation_token.take();
            state.continuous_pending=None;
            state.lifecycle.on_session(SessionEvent::PauseSession);
            state.render_scheduler.set_seat_active(false);
            state.continuous_redraw.set_seat_active(false);
            // Unlike filtering later handle_input() callbacks, suspending the
            // shared libinput context actually closes the revoked seat's
            // input stream. No resume until a fresh DRM/GBM acquisition.
            udev_input_context.suspend();
            eprintln!("MELANIA_NATIVE_DRM_TOPOLOGY_REVOKED={reason:?}");
            if canceled_drain {
                println!("MELANIA_NATIVE_DRM_CHANGE_CANCELED_DRAIN=true");
            }
        }
    })?;

    // The packaged presenter uses the typed libseat transport, not a
    // diagnostic client-pixel stream. Validate the effective profile here.
    let live_stream=state.live_stream;
    if live_stream && !installed_renderer && !state.pixel_probe {
        return Err("live KMS stream needs explicit QEMU client-pixel probe".into());
    }
    if state.frame_callbacks_probe && !live_stream {
        return Err("frame presentation probe needs live VM Rust DRM stream".into());
    }
    if state.continuous_kms_mode &&
       (!live_stream || !state.frame_callbacks_probe || state.async_kms_mode) {
        return Err("continuous KMS requires a dedicated QEMU probe".into());
    }
    let continuous_two_windows=std::env::var("MELANIA_NATIVE_CONTINUOUS_TWO_WINDOWS")
        .as_deref()==Ok("YES_QEMU_VM");
    if state.continuous_kms_mode &&
       (state.multi_window_mode != continuous_two_windows) {
        return Err("continuous QEMU window layout flags must agree".into());
    }
    // Extended frame counts are for the existing plain QEMU continuous
    // renderer only: GTK three-frame captures, interactive pointer and
    // close/reopen proofs have fixed frame numbers and separate invariants.
    if std::env::var_os("MELANIA_NATIVE_QEMU_FRAME_TARGET").is_some() &&
       (!state.continuous_kms_mode || state.real_gtk_pixel_kms_mode ||
        state.continuous_reopen_mode || state.dynamic_pointer_proof_mode ||
        state.layer_pixels_mode || state.gtk_layer_mode) {
        return Err("extended native frames require plain QEMU continuous KMS".into());
    }
    if state.continuous_reopen_mode &&
       (!state.continuous_kms_mode || !state.multi_window_mode) {
        return Err("continuous reopen requires two real windows in disposable QEMU".into());
    }
    if state.dynamic_window_mode &&
       (!state.continuous_kms_mode || !state.multi_window_mode ||
        state.continuous_reopen_mode || !continuous_two_windows) {
        return Err("dynamic KMS requires dedicated two-window QEMU proof".into());
    }
    let gtk_role_protocol_only=std::env::var("MELANIA_NATIVE_SHELL_PROBE")
        .as_deref()==Ok("YES_QEMU_VM");
    if state.gtk_layer_mode && !state.layer_pixels_mode && !gtk_role_protocol_only {
        return Err("native GTK multisurface requires QEMU layer pixels or role-only smoke".into());
    }
    if state.layer_pixels_mode &&
       (!state.dynamic_window_mode || !state.continuous_kms_mode ||
        !state.multi_window_mode || !state.frame_callbacks_probe ||
        state.continuous_reopen_mode) {
        return Err("native layer pixels require isolated QEMU dynamic multi-client KMS".into());
    }
    if state.real_gtk_pixel_kms_mode &&
       (!state.gtk_layer_mode || !state.layer_pixels_mode ||
        !state.dynamic_window_mode || !state.continuous_kms_mode ||
        !state.live_stream || !state.frame_callbacks_probe ||
        !state.multi_window_mode || !state.pixel_probe || gtk_role_protocol_only ||
        state.continuous_reopen_mode || state.dynamic_pointer_proof_mode) {
        return Err("real GTK pixel KMS requires isolated QEMU single-frame pipeline".into());
    }
    if state.managed_xdg_mode && !state.dynamic_window_mode &&
       std::env::var("MELANIA_NATIVE_SHELL_PROBE").as_deref()!=Ok("YES_QEMU_VM") {
        return Err("managed xdg requires QEMU dynamic KMS or role-only shell probe".into());
    }
    if std::env::var("MELANIA_NATIVE_MANAGED_MINIMIZE_QMP")
        .as_deref()==Ok("YES_QEMU_VM") &&
       (!state.managed_xdg_mode || !state.dynamic_window_mode ||
        !state.continuous_kms_mode || !state.multi_window_mode ||
        !state.frame_callbacks_probe || state.continuous_frame_target!=14 ||
        state.continuous_reopen_mode || state.dynamic_pointer_proof_mode ||
        state.real_gtk_pixel_kms_mode || state.layer_pixels_mode) {
        return Err("managed minimize pixel proof requires 14-frame isolated QEMU xdg KMS".into());
    }
    if state.dynamic_xdg_resize_mode && !state.dynamic_window_mode {
        return Err("xdg resize configure is only permitted in disposable QEMU dynamic mode".into());
    }
    if state.dynamic_pointer_proof_mode &&
       (!state.dynamic_xdg_resize_mode || !state.dynamic_window_mode ||
        !state.continuous_kms_mode || state.continuous_reopen_mode) {
        return Err("dynamic pointer frame13 requires real xdg resize and opt-in VM KMS".into());
    }
    if state.multi_window_mode && !state.continuous_kms_mode &&
       (!live_stream || !state.frame_callbacks_probe ||
        state.pixel_frame_target!=if state.reopen_redraw_mode {6} else if state.close_redraw_mode {5} else if state.drag_redraw_mode {4} else {3}) {
        return Err("two real windows require bounded QEMU streaming and callbacks".into());
    }
    if state.async_kms_mode && !state.multi_window_mode {
        return Err("nonblocking KMS probe only enabled for QEMU two-window mode".into());
    }
    if state.drag_redraw_mode &&
       (!state.multi_window_mode || !state.async_kms_mode) {
        return Err("native layout redraw only supported with QEMU async two-window mode".into());
    }
    if state.close_redraw_mode &&
       (!state.drag_redraw_mode || !state.async_kms_mode || !state.live_stream) {
        return Err("close redraw needs QEMU two-window async KMS drag mode".into());
    }
    if state.reopen_redraw_mode &&
       (!state.close_redraw_mode || !state.multi_window_mode) {
        return Err("reopen redraw requires an isolated QEMU close-redraw test".into());
    }
    // SINGLE-PROCESS QEMU CHECKPOINT: use a private UnixStream pair to pass
    // the live Smithay wl_shm frames to the real Rust DRM/KMS presenter.
    // The presenter is compiled into this executable, not an external KMS
    // process. This is still a disposable VM proof, NOT a libseat-owned
    // production GPU, atomic rollback or login-manager session.
    let integrated_kms=installed_renderer || std::env::var("MELANIA_NATIVE_IN_PROCESS_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    let persistent_kms=state.persistent_kms_mode;
    let direct_shm_only=installed_renderer || native_frame_budget::direct_shm_only_qemu_mode()?;
    let boot_output_size=native_frame_budget::qemu_gpu_boot_size(direct_shm_only)?;
    let qemu_system_sleep=match std::env::var("MELANIA_NATIVE_QEMU_SLEEP_QUIESCE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if integrated_kms && persistent_kms && direct_shm_only &&
            !prepared_vt_enabled && boot_output_size==(1280,800)=>true,
        _=>return Err("system sleep requires the isolated direct SHM guest".into()),
    };

    let qemu_x11_sleep_replay=match std::env::var("MELANIA_NATIVE_QEMU_X11_SLEEP_REPLAY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_system_sleep &&
            std::env::var("MELANIA_NATIVE_QEMU_X11_SLEEP_IDENTITY").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_QEMU_DUAL_REPLAY").as_deref()==Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("X11 pixel replay requires the isolated original-client S3 fixture".into()),
    };
    let qemu_x11_sleep_identity=match std::env::var("MELANIA_NATIVE_QEMU_X11_SLEEP_IDENTITY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_system_sleep &&
            std::env::var("MELANIA_NATIVE_XWAYLAND").as_deref()==Ok("YES_QEMU_VM") &&
            std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_RESIZE").as_deref()==Ok("YES_QEMU_VM") &&
            (qemu_x11_sleep_replay || std::env::var_os("MELANIA_NATIVE_QEMU_DUAL_REPLAY").is_none()) &&
            ["MELANIA_NATIVE_QEMU_DUAL_REPLAY_INPUT","MELANIA_NATIVE_QEMU_DUAL_REPLAY_REDRAW","MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT","MELANIA_NATIVE_QEMU_S3_DMABUF_PROTOCOL",
             "MELANIA_NATIVE_XWAYLAND_MIXED_QEMU","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE",
             "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT"].iter().all(|key|std::env::var_os(*key).is_none())=>true,
        _=>return Err("X11 sleep identity requires a protected, plain dual-output guest without input or clipboard".into()),
    };
    state.qemu_x11_sleep_identity=qemu_x11_sleep_identity;
    state.qemu_x11_sleep_replay=qemu_x11_sleep_replay;

    let qemu_dual_retained_sleep=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_RETAINED_SLEEP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_system_sleep &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            (qemu_x11_sleep_identity || std::env::var_os("MELANIA_NATIVE_XWAYLAND").is_none()) &&
            ["MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
             "MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE"].iter().all(|key|std::env::var_os(*key).is_none())=>true,
        _=>return Err("retained dual wake requires the isolated black-frame fixture".into()),
    };
    let qemu_dual_pam=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_RETAINED_PAM").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_retained_sleep &&
            std::env::var_os("MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD").is_some() &&
            std::env::var_os("MELANIA_QEMU_SLEEP_POST_AUTH_INPUT").is_none() => true,
        _=>return Err("dual wake PAM requires the isolated ordinary-account black-only fixture".into()),
    };
    if qemu_x11_sleep_identity && !qemu_dual_pam {
        return Err("X11 sleep identity requires the isolated ordinary-account dual PAM proof".into());
    }
    if qemu_dual_retained_sleep && !qemu_dual_pam &&
        std::env::var_os("MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD").is_some() {
        return Err("ordinary retained-dual wake cannot consume a credential".into());
    }

    let qemu_dual_replay=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_REPLAY").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_pam=>true,
        _=>return Err("dual replay requires the isolated dual PAM guest".into()),
    };
    let qemu_x11_sleep_redraw=match std::env::var("MELANIA_NATIVE_QEMU_X11_SLEEP_REDRAW").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_replay && qemu_x11_sleep_replay &&
            qemu_x11_sleep_identity=>true,
        _=>return Err("scoped X11 F9 requires original-client, protected dual PAM and retained replay".into()),
    };
    let qemu_dual_input=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_REPLAY_INPUT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_replay=>true,
        _=>return Err("dual wake input requires separately opted-in authenticated replay".into()),
    };
    let qemu_dual_redraw=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_REPLAY_REDRAW").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_input=>true,
        _=>return Err("dual wake redraw requires the isolated right-role input proof".into()),
    };
    let qemu_dual_fresh_import=match std::env::var("MELANIA_NATIVE_QEMU_DUAL_FRESH_IMPORT").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_redraw=>true,
        _=>return Err("fresh dual-wake import requires the isolated authenticated redraw proof".into()),
    };
    let qemu_dual_client_protocol=match std::env::var("MELANIA_NATIVE_QEMU_S3_DMABUF_PROTOCOL").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_fresh_import=>true,
        _=>return Err("scoped S3 protocol import requires the isolated fresh GPU lane".into()),
    };
    let qemu_dual_pre_dma=match std::env::var("MELANIA_NATIVE_QEMU_S3_PRE_DMA").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if qemu_dual_client_protocol=>true,
        _=>return Err("pre-S3 DMA-BUF requires the isolated same-client GPU lane".into()),
    };
    let multihead_xwayland_prereqs=direct_shm_only && integrated_kms && persistent_kms &&
        std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
        std::env::var("MELANIA_NATIVE_XWAYLAND").as_deref()==Ok("YES_QEMU_VM") &&
        std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_RESIZE").as_deref()==Ok("YES_QEMU_VM");
    let mixed_xwayland=match std::env::var("MELANIA_NATIVE_XWAYLAND_MIXED_QEMU").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if multihead_xwayland_prereqs && !prepared_vt_enabled &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XWAYLAND_WIRE_TEST").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT").is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT").is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP").is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").is_none()=>true,
        _=>return Err("mixed XWayland requires the explicit plain-orientation, untimed two-head compatibility guest".into()),
    };
    let xwayland_multihead=multihead_xwayland_prereqs && (mixed_xwayland ||
        std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").is_none());
    if direct_shm_only && (state.dynamic_window_mode || state.multi_window_mode ||
        state.managed_xdg_mode || state.gtk_layer_mode || state.layer_pixels_mode ||
        trusted_ime_pid.is_some() || (std::env::var_os("MELANIA_NATIVE_XWAYLAND").is_some() && !xwayland_multihead)) {
        return Err("retained SHM-only GPU proof requires plain XDG roots or an explicitly admitted multihead XWayland guest".into());
    }
    let persistent_direct=direct_shm_only || native_frame_budget::persistent_direct_gpu_mode_matches(
        std::env::var("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_KMS").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").ok().as_deref(),
        std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_QEMU_FRAME_TARGET").ok().as_deref(),
        std::env::var("MELANIA_NATIVE_GPU_ROLLING_RETIRE").ok().as_deref(),
    );
    if std::env::var_os("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU").is_some() &&
        (!persistent_direct || !integrated_kms ||
         std::env::var("MELANIA_NATIVE_DIRECT_CLIENT_GBM").as_deref()!=Ok("YES_QEMU_VM") ||
         std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_KMS").as_deref()!=Ok("YES_QEMU_VM") ||
         std::env::var("MELANIA_NATIVE_GPU_WAYLAND_KMS").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
         state.managed_xdg_mode || state.gtk_layer_mode || state.layer_pixels_mode ||
         std::env::var_os("MELANIA_NATIVE_EXPLICIT_SYNC").is_some()) {
        return Err("persistent direct GPU requires isolated QEMU retained DMA-BUF session".into());
    }
    if std::env::var_os("MELANIA_NATIVE_RETAINED_SHM_GPU").is_some() &&
        (std::env::var("MELANIA_NATIVE_RETAINED_SHM_GPU").as_deref()!=Ok("YES_QEMU_VM") || !persistent_direct) {
        return Err("retained SHM upload requires explicit persistent direct GPU QEMU mode".into());
    }
    // The server may announce zwp_linux_dmabuf_v1 ONLY in this explicit
    // disposable VM GPU-import experiment, never on a generic shell probe
    // or a physical host that still falls back to labwc.
    let client_dmabuf_probe=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF")
        .as_deref()==Ok("YES_QEMU_VM");
    if client_dmabuf_probe && (
        !integrated_kms || !state.continuous_kms_mode ||
        !state.live_stream || state.async_kms_mode
    ) {
        return Err("QEMU client DMA-BUF protocol requires the integrated continuous KMS bridge".into());
    }
    let gpu_client_kms=std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_KMS")
        .as_deref()==Ok("YES_QEMU_VM");
    if gpu_client_kms && (
        !client_dmabuf_probe || !integrated_kms ||
        state.dynamic_window_mode || state.multi_window_mode ||
        (!persistent_direct && state.continuous_frame_target!=if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("LIVE_RESIZE_QEMU_VM") {21} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("RESIZE_QEMU_VM") {20} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("STACK_QEMU_VM") {19} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("VISIBILITY_QEMU_VM") {17} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("LIVE_QEMU_VM") {15} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE")
            .as_deref()==Ok("YES_QEMU_VM") {14} else if std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW")
            .as_deref()==Ok("YES_QEMU_VM") {13} else {12}) || state.layer_pixels_mode ||
        state.gtk_layer_mode || (persistent_kms && !persistent_direct) ||
        !state.frame_callbacks_probe
    ) {
        return Err("QEMU client DMA-BUF KMS requires the exact single-output 12-frame isolated experiment".into());
    }
    let direct_gpu=direct_shm_only || std::env::var("MELANIA_NATIVE_DIRECT_CLIENT_GBM")
        .as_deref()==Ok("YES_QEMU_VM");
    if std::env::var_os("MELANIA_NATIVE_DIRECT_CLIENT_GBM").is_some() &&
       (!direct_gpu || !gpu_client_kms ||
        std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU").as_deref()!=Ok("YES_QEMU_VM") ||
        (!persistent_direct && std::env::var_os("MELANIA_NATIVE_GPU_WAYLAND_KMS").is_some())) {
        return Err("direct client GBM requires the isolated two-GPU 12-frame mode".into());
    }
    if std::env::var_os("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").is_some() &&
        (!direct_gpu || std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW")
            .as_deref()!=Ok("YES_QEMU_VM")) {
        return Err("retained GPU scene requires direct isolated GBM mode".into());
    }
    if std::env::var_os("MELANIA_NATIVE_DIRECT_GPU_MOVE").is_some() &&
        (!direct_gpu || !matches!(std::env::var("MELANIA_NATIVE_DIRECT_GPU_MOVE").as_deref(),Ok("YES_QEMU_VM"|"LIVE_QEMU_VM"|"VISIBILITY_QEMU_VM"|"STACK_QEMU_VM"|"RESIZE_QEMU_VM"|"LIVE_RESIZE_QEMU_VM")) ||
         std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").as_deref()!=Ok("YES_QEMU_VM")) {
        return Err("GPU drag requires isolated retained scene mode".into());
    }
    let explicit_sync_probe=std::env::var("MELANIA_NATIVE_EXPLICIT_SYNC")
        .as_deref()==Ok("YES_QEMU_VM");
    // Direct GPU source retirement has not yet been validated with explicit-sync.
    if explicit_sync_probe && direct_gpu {
        return Err("combined explicit sync and direct GPU requires separate lifetime validation".into());
    }
    if explicit_sync_probe && (!gpu_client_kms ||
        std::env::var("MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU").as_deref()!=Ok("YES_QEMU_VM")) {
        return Err("explicit sync requires isolated two-DMA-BUF KMS experiment".into());
    }
    if persistent_kms && (
        !integrated_kms || state.continuous_reopen_mode ||
        state.dynamic_pointer_proof_mode || state.dynamic_xdg_resize_mode ||
        state.real_gtk_pixel_kms_mode || state.gtk_layer_mode ||
        state.layer_pixels_mode ||
        std::env::var_os("MELANIA_NATIVE_QEMU_FRAME_TARGET").is_some() ||
        std::env::var_os("MELANIA_QEMU_CONTINUOUS_FRAMES").is_some()
    ) {
        return Err("persistent KMS requires in-process QEMU without finite DRM/GTK proofs".into());
    }
    // Never register native login or run outside the existing disposable
    // VM + dedicated VT guard in main.rs/receiver.
    let prepare_vt=Arc::new(AtomicBool::new(false));
    let live_lock_signal=Arc::new(AtomicBool::new(false));
    let mut live_lock_reply:Option<(melania_native::session_lock::QemuLockReviewReply,bool)>=None;
    let mut published_live_lock=None;
    let mut qemu_prompt_frame=None;
    let mut qemu_prompt_pending=None;
    let graphical_mode=std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL");
    let qemu_graphical_auth=graphical_mode.as_deref()==Ok("AUTH_DISPOSABLE_QEMU");
    let qemu_graphical_hold=qemu_graphical_auth ||
        graphical_mode.as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if qemu_graphical_auth &&
        (unsafe {libc::getuid()}==0 ||
         std::env::var_os("MELANIA_NATIVE_QEMU_LIVE_AUTH_FDS").is_some() ||
         std::env::var_os("MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD").is_some()) {
        return Err("graphical PAM proof requires isolated non-root keyboard-only credentials".into());
    }
    state.qemu_prompt_auth=qemu_graphical_auth;
    state.qemu_lock_shortcut=std::env::var("MELANIA_QEMU_INSTALLED_LOCK_SHORTCUT")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if state.qemu_lock_shortcut && !qemu_graphical_auth {
        return Err("installed lock shortcut requires the isolated graphical PAM proof".into());
    }
    let live_auth_signal=Arc::new(AtomicBool::new(false));
    let mut live_auth_pipes=qemu_live_lock_credential_pipes()?;
    let mut live_auth_pending=false;
    let mut live_auth_denied=false;
    let mut live_denied_key_floor:Option<u32>=None;
    let mut live_denied_keys_observed=false;
    let mut live_auth_restored=false;
    if prepared_vt_enabled {
        let gpu_opt_in=std::env::var("MELANIA_NATIVE_GPU_WAYLAND_KMS");
        let persistent_gpu=std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND");
        let selected_backend=if gbm_shm_vt || direct_shm_vt {
            gpu_opt_in.as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            persistent_gpu.as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var_os("MELANIA_QEMU_GPU_AERO_BLUR").is_none()
        } else {
            matches!(gpu_opt_in, Err(std::env::VarError::NotPresent)) &&
            matches!(persistent_gpu, Err(std::env::VarError::NotPresent))
        };
        if !selected_backend || !persistent_kms || !integrated_kms || client_dmabuf_probe ||
           direct_gpu!=direct_shm_vt || (direct_shm_vt && !direct_shm_only) ||
           explicit_sync_probe || state.dynamic_window_mode ||
           state.multi_window_mode!=(dual_idle_vt && !direct_shm_vt) ||
           trusted_ime_pid.is_some() ||
           std::env::var_os("MELANIA_NATIVE_XWAYLAND").is_some() ||
           std::env::var_os("MELANIA_QEMU_KMS_REVOKE_DRAIN_PROBE").is_some() {
            return Err("VT proof needs a matching isolated SHM persistent KMS scene".into());
        }
        if !idle_vt_loss && !pending_vt_loss {
            signal_hook::flag::register(SIGUSR1,Arc::clone(&prepare_vt))?;
        }
    }
    if persistent_kms {
        for signal in [SIGINT,SIGTERM] {
            signal_hook::flag::register(signal,shutdown_flag.clone())?;
        }
        println!("MELANIA_NATIVE_PERSISTENT_KMS_STARTED=true");
        if persistent_direct {println!("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_STARTED=true");}
        if direct_shm_only {println!("MELANIA_NATIVE_DIRECT_SHM_ONLY_STARTED=true");}
    }
    if integrated_kms && !installed_renderer && (
        !state.continuous_kms_mode || !state.live_stream ||
        !state.frame_callbacks_probe || state.async_kms_mode ||
        std::env::var("MELANIA_QEMU_CONTINUOUS_KMS").as_deref()
            !=Ok("YES_DISPOSABLE_QEMU") ||
        (!persistent_kms &&
         std::env::var("MELANIA_QEMU_CONTINUOUS_FRAMES")
             .ok().as_deref()!=Some(state.continuous_frame_target.to_string().as_str()))
    ) {
        return Err("in-process KMS requires matching QEMU frame targets and explicit safeguards".into());
    }
    // The DRM descriptor must correspond to the actual primary device
    // discovered by Smithay udev on THIS libseat seat. Never guess card0
    // or silently choose a GPU when the current compositor has no output
    // routing for multiple cards.
    let selected_kms_card=if integrated_kms {
        Some(state.gpu_watch.single_primary_card()
            .map_err(|error|format!("QEMU seat DRM selection rejected: {error:?}"))?
            .to_path_buf())
    } else {None};
    // The session owns this store independently of its DRM presenter.
    // It is intentionally not replayed into a new epoch until live roles
    // and the new GPU acquisition have been validated.
    let recovery:melania_native::retained_gpu_layout::SharedShmRecovery=Default::default();
    let mut integrated_thread=None;
    let mut integrated_drm:Option<OwnedSeatCard>=None;
    // Include every fallible initialization in the cleanup boundary. An error
    // while binding the Wayland socket, creating the DRM worker, or flushing
    // startup output must join the embedded presenter before libseat closes
    // the original DRM descriptor; not just errors in the dispatch loop.
    // Keep ownership outside the renderer cleanup closure so exit/error
    // both retire these exact children even when a Wayland/DRM step fails.
    let mut native_portals:Option<native_portal_controller::PortalController>=None;
    let mut native_portal_socket:Option<std::ffi::OsString>=None;
    let run_result=(||->Result<(),Box<dyn Error>> {
    let mut vt_baseline=None;
    let mut sleep_restore_rx:Option<(QemuSleepRoute,std::sync::mpsc::Receiver<QemuSleepRoute>)>=None;
    let mut sleep_gate=SystemSleepGate::default();
    let mut qemu_wake_credential=match std::env::var("MELANIA_NATIVE_QEMU_SLEEP_AUTH_FD") {
        Ok(value) if qemu_system_sleep && unsafe {libc::getuid()}!=0=>{
            use std::os::fd::FromRawFd;
            let fd=value.parse::<i32>().ok().filter(|fd|(3..=63).contains(fd))
                .ok_or("invalid disposable wake credential descriptor")?;
            let mut stat:libc::stat=unsafe {std::mem::zeroed()};
            if unsafe {libc::fstat(fd,&mut stat)}!=0 ||
               stat.st_mode & libc::S_IFMT != libc::S_IFIFO ||
               unsafe {libc::fcntl(fd,libc::F_SETFD,libc::FD_CLOEXEC)}!=0 ||
               unsafe {libc::fcntl(fd,libc::F_SETFL,libc::O_NONBLOCK)}!=0 {
                return Err("disposable wake requires a private credential pipe".into());
            }
            Some(unsafe {fs::File::from_raw_fd(fd)})
        },
        Ok(_)=>return Err("disposable wake credentials require an ordinary QEMU sleep client".into()),
        Err(std::env::VarError::NotPresent)=>None,
        Err(_)=>return Err("invalid disposable wake credential channel".into()),
    };
    let mut sleep_armed=false;
    let mut sleep_ready=false;
    let mut sleep_epoch:Option<SleepEpoch>=None;
    let mut sleep_retired_route=None;
    // No KMS authorization lives in this snapshot. Pin the exact host
    // Wayland resources and immutable confirmed SHM, never old EGL handles.
    let mut original_sleep_x11=None;
    let mut sleep_retained_pair:Option<(SleepEpoch,Vec<(u64,WlSurface)>,
        melania_native::retained_gpu_layout::ConfirmedShmReplay)>=None;
    let sleep_inbox=std::rc::Rc::new(std::cell::RefCell::new(std::collections::VecDeque::new()));

    let mut vt_clients=Vec::new();
    let mut vt_direct_plan=None;
    let mut vt_deadline=None;
    let mut mode_roundtrip_rx=None;
    let mut candidate_tx=None;
    let mut published_mode_candidate=None;
    let mut candidate_presented=None;
    let mut candidate_layouts:Option<(RetainedGpuLayout,RetainedGpuLayout)>=None;
    let mut parked_callback:Option<(WlSurface,WlCallback)>=None;
    let mut restored_mode_seen=false;
    let mode_roundtrip=std::env::var("MELANIA_NATIVE_VM_RETAINED_MODE_ROUNDTRIP")
        .as_deref()==Ok("YES_DISPOSABLE_QEMU");
    if mode_roundtrip && qemu_system_sleep {
        return Err("system sleep cannot overlap a mode preview".into());
    }
    if mode_roundtrip && (!integrated_kms || !direct_shm_only || prepared_vt_enabled) {
        return Err("retained mode receipt requires the isolated direct SHM presenter".into());
    }
    let fractional_shm=match std::env::var("MELANIA_NATIVE_DIRECT_SHM_FRACTIONAL_QEMU").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if integrated_kms && direct_shm_only && !prepared_vt_enabled &&
            !mode_roundtrip && boot_output_size==(1280,800) && trusted_lock_pid.is_none() &&
            !state.lock_input_probe && !state.dynamic_xdg_resize_mode &&
            std::env::var_os("MELANIA_NATIVE_PERSISTENT_GPU_RESIZE").is_none()=>true,
        _=>return Err("fractional SHM requires the isolated one-output fixed-size QEMU presenter".into()),
    };
    let multihead_shm=installed_renderer || match std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if integrated_kms && persistent_kms && direct_shm_only &&
            !fractional_shm && !mode_roundtrip && !prepared_vt_enabled &&
            (!qemu_system_sleep || qemu_dual_retained_sleep) &&
            !client_dmabuf_probe && !explicit_sync_probe && trusted_lock_pid.is_none() &&
            !state.lock_input_probe=>true,
        _=>return Err("multihead SHM requires the isolated persistent native XDG mode".into()),
    };
    let panel_opt_in=std::env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL");
    let retained_panel_lock=panel_opt_in.as_deref()==Ok("INSTALLED_LOCK_DISPOSABLE_QEMU");
    let native_empty_lock=panel_opt_in.as_deref()==Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU");
    let native_shell_start=installed_renderer || panel_opt_in.as_deref()==Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU") ||
        native_empty_lock;
    let desktop_bootstrap=installed_renderer || match std::env::var("MELANIA_NATIVE_QEMU_DESKTOP_BOOTSTRAP").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if native_shell_start && !native_empty_lock=>true,
        Ok("AUTH_DISPOSABLE_QEMU") if native_empty_lock=>true,
        _=>return Err("desktop bootstrap requires isolated installed shell startup".into()),
    };
    state.native_desktop_pointer_fixture=match std::env::var("MELANIA_NATIVE_QEMU_DESKTOP_POINTER").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if desktop_bootstrap && !native_empty_lock=>true,
        _=>return Err("desktop pointer proof requires the installed unlocked wallpaper profile".into()),
    };
    let native_start_opt_in=std::env::var("MELANIA_NATIVE_QEMU_START");
    let native_start_lock=native_start_opt_in.as_deref()==Ok("AUTH_DISPOSABLE_QEMU");
    state.native_start_fixture=match native_start_opt_in.as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if desktop_bootstrap && !native_empty_lock &&
            !state.native_desktop_pointer_fixture=>true,
        Ok("AUTH_DISPOSABLE_QEMU") if desktop_bootstrap && native_empty_lock &&
            installed_login.is_some() && qemu_graphical_auth && state.qemu_lock_shortcut=>true,
        _=>return Err("Start proof requires its isolated installed wallpaper profile".into()),
    };
    state.native_start_search_fixture=match std::env::var("MELANIA_NATIVE_QEMU_START_SEARCH").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.native_start_fixture && !native_empty_lock=>true,
        _=>return Err("Start search requires the isolated unlocked Start profile".into()),
    };
    state.native_start_settings_fixture=match std::env::var("MELANIA_NATIVE_QEMU_START_SETTINGS").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if state.native_start_search_fixture && desktop_bootstrap &&
            installed_login.is_some() && !native_empty_lock && !qemu_graphical_auth &&
            !state.qemu_lock_shortcut=>true,
        _=>return Err("Start Settings requires the isolated unlocked installed search profile".into()),
    };
    let panel_scope=multihead_shm && !qemu_system_sleep && !xwayland_multihead &&
        std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
        ["MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT","MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP",
         "MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW","MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR",
         "MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT"].iter().all(|key|std::env::var_os(*key).is_none());
    state.retained_panel_probe_enabled=installed_renderer || match panel_opt_in.as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if panel_scope &&
            std::env::var_os("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").is_none()=>true,
        Ok("INSTALLED_LOCK_DISPOSABLE_QEMU") if panel_scope && installed_login.is_some() &&
            qemu_graphical_auth && state.qemu_lock_shortcut &&
            std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").as_deref()==Ok("YES_DISPOSABLE_QEMU")=>true,
        Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU") if panel_scope && installed_login.is_some() &&
            !state.qemu_lock_shortcut && !qemu_graphical_hold && trusted_lock_pid.is_none() &&
            trusted_ime_pid.is_none() &&
            std::env::var_os("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").is_none() &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").is_none()=>true,
        Ok("INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU") if panel_scope && installed_login.is_some() &&
            qemu_graphical_auth && state.qemu_lock_shortcut && trusted_lock_pid.is_none() &&
            trusted_ime_pid.is_none() &&
            std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE").is_none()=>true,
        _=>return Err("retained panel requires the isolated multihead desktop proof".into()),
    };
    if std::env::var_os("MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH").is_some() &&
        (!multihead_shm || qemu_system_sleep || xwayland_multihead || state.dynamic_xdg_resize_mode ||
         std::env::var("MELANIA_NATIVE_QEMU_SHIFTED_PREDETACH").as_deref()!=Ok("YES_DISPOSABLE_QEMU")) {
        return Err("shifted preview requires the isolated native two-head SHM worker".into());
    }
    if std::env::var_os("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR_LEFT_DENSE").is_some() &&
        (!qemu_preview_left_dense() || !multihead_shm || qemu_system_sleep || xwayland_multihead ||
         std::env::var("MELANIA_NATIVE_QEMU_PREVIEW_SURVIVOR").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
         std::env::var("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").as_deref()!=Ok("YES_DISPOSABLE_QEMU") ||
         std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ROTATED_RIGHT").is_some() ||
         std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_HALF_TURN").is_some()) {
        return Err("150% survivor requires the isolated unrotated two-head withdrawal fixture".into());
    }
    if !multihead_shm && (std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP").is_some() ||
        std::env::var_os("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MIXED_SCALE").is_some()) {
        return Err("secondary output bootstrap is reserved to the isolated XDG multihead worker".into());
    }
    if xwayland_multihead && !multihead_shm {
        return Err("native multihead XWayland cannot fall back to another presenter".into());
    }
    let bound_absolute=match std::env::var("MELANIA_NATIVE_XDG_SHM_BOUND_ABSOLUTE").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if multihead_shm && !xwayland_multihead=>true,
        _=>return Err("bound absolute input requires the isolated direct two-head SHM backend".into()),
    };
    let mut installed_wake_baseline=None;
    let mut installed_shell_source=None;
    let mut multi_head_ready=None;
    let mut multi_mode_rx=None;
    let mut installed_scale_requests=None;
    let mut installed_scale_requested=false;
    let mut installed_scale_choice:Option<InstalledGeometrySelection>=None;
    let mut installed_orientation_epoch:Option<melania_native::native_mode_preview::ModePreviewEpoch>=None;
    let mut installed_orientation_catalog:Option<Arc<melania_native::InstalledOrientationCatalog>>=None;
    let mut installed_orientation_prepared:Option<melania_native::PreparedInstalledOrientation>=None;
    let mut installed_resolution_before:Option<Vec<melania_native::native_mode_preview::OutputMode<melania_native::InstalledRawMode>>>=None;
    let mut installed_refresh_prepared:Option<InstalledRefreshBridgeScene>=None;
    let mut installed_refresh_control:Option<Arc<melania_native::InstalledRefreshControl>>=None;
    let mut installed_scale_restore_requested=false;
    let mut installed_scale_keep:Option<u64>=None;
    let mut installed_scale_keep_sent=false;
    let mut multi_retire_rx:Option<(QemuSleepRoute,std::sync::mpsc::Receiver<QemuSleepRoute>)>=None;
    let mut multi_mode_bridge=LiveMultiModeBridge::default();
    let mut installed_scale_pinned_roles:Option<PublishedInstalledScaleScene>=None;
    let mut installed_withdrawal_plan:Option<InstalledWithdrawalBridgePlan>=None;
    let mut installed_withdrawal_discarded_trial:Option<u64>=None;
    let mut installed_withdrawal_admission:Option<(PresentationToken,
        melania_native::native_presentation_guard::InstalledTopologyKey,
        Option<u64>,melania_native::native_frame_order::FrameIdentity,
        std::sync::mpsc::SyncSender<Vec<melania_native::layer_surface_layout::LayerReflowRole>>,
        Instant)>=None;
    let mut installed_withdrawal_pending_since:Option<Instant>=None;
    // Explicit, root-owned disposable test barrier. The product drain
    // policy does not depend on these markers or delayed ACK consumption.
    let race_kind=if display_preview && !mixed_scale_fixture && !xwayland {
        use std::os::unix::fs::MetadataExt;
        let root=std::path::Path::new("/run/melania-native-login");
        let profile=std::path::Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
        if root.symlink_metadata().is_ok_and(|m|m.is_dir() && m.uid()==0 && m.mode()&0o022==0) &&
            root.join("DISPOSABLE").symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
            profile.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) {
            match std::fs::read_to_string(profile).ok().as_deref() {
                Some("mixed-scale-generic-display-withdrawal-app-race\n")=>Some(true),
                Some("mixed-scale-generic-display-withdrawal-shell-race\n")=>Some(false),
                _=>None,
            }
        } else {None}
    } else {None};
    let mut installed_race_hold=None::<(melania_native::native_frame_order::FrameIdentity,Instant)>;
    let mut installed_fixture_withdrawal_fenced=None::<Instant>;
    let mut installed_fixture_reconnect_fenced=None::<Instant>;
    let mut installed_reconnect_seed:Option<InstalledReconnectBridgeSeed>=None;
    let mut installed_reconnect_plan:Option<InstalledReconnectBridgePlan>=None;
    let mut installed_reconnect_admission:Option<(PresentationToken,
        melania_native::native_presentation_guard::InstalledReconnectKey,
        melania_native::native_frame_order::FrameIdentity,
        melania_native::output_scale::ScanoutProjection,std::sync::mpsc::SyncSender<()>,Instant)>=None;
    // Explicit isolated installed mixed VM only. Reuse the existing
    // Settings MODE protocol and authenticated same-user private socket.
    // Normal packaged sessions do not expose this diagnostic endpoint.
    let mut installed_scale_control=if display_preview {
        let endpoint=melania_native::native_mode_preview_ipc::QemuPreviewSocket::open()?;
        endpoint.announce();
        Some(endpoint)
    } else {None};
    let mut installed_scale_pending_notice:Option<melania_native::native_gbm_scanout::InstalledScaleSceneNotice>=None;
    let mut installed_scale_generations=melania_native::output_scale::InstalledScaleGenerations::default();
    let mut installed_scale_recovery=melania_native::output_scale::InstalledScaleRecoveryBudget::default();
    let mut direct_shm_connector=None;
    if installed_login.is_some() && (!integrated_kms || !persistent_kms || !multihead_shm) {
        return Err("installed compositor admission requires the persistent integrated two-output worker".into());
    }
    if integrated_kms {
        if let Some(check)=installed_login {
            check(&seat_name)?;
            println!("MELANIA_NATIVE_INSTALLED_RUNTIME_LOGIN_BOUND=true");
        }
        if !session.is_active() || !state.lifecycle.seat_active() {
            return Err("cannot acquire QEMU DRM card from an inactive libseat session".into());
        }
        // In contrast with the historical separate-process receiver, this
        // path obtains DRM from the SAME libseat seat as Smithay/libinput.
        // Only a clone of the FD crosses into the DRM thread; the original
        // FD remains registered until the verified rollback/join succeeds.
        let card_path=selected_kms_card.as_deref()
            .ok_or("integrated KMS requires a seat-discovered DRM primary device")?;
        integrated_drm=Some(OwnedSeatCard::acquire(&mut session,card_path,None)?);
        let owner=integrated_drm.as_ref().ok_or("missing integrated KMS lease")?;
        let mut mode_receipts=None;
        let mut sleep_restore=None;
        if !multihead_shm && (prepared_vt_enabled || direct_shm_only) {
            let route=read_vt_route(owner)?;
            if direct_shm_only {
                let observed=melania_native::native_output_topology::observe_startup_outputs(
                    &route.0,&route.1,|mode|melania_native::outputs::exact_mode_key(&mode))?;
                let [head]=observed.as_slice() else {
                    return Err("single-output QEMU presenter requires one observed active output".into());
                };
                let (active,timing,key)=(head.route,head.original,head.key);
                // The exact fixture boot size must already be active in
                // the kernel. Do not select or advertise an unproven mode.
                if (key.width,key.height)!=boot_output_size || timing.position!=(0,0) {
                    return Err("direct SHM experimental output size or viewport is unsupported".into());
                }
                if mode_roundtrip {
                    let token=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                        .ok_or("missing live presentation token for retained mode receipt")?;
                    let (tx,rx)=std::sync::mpsc::sync_channel(1);
                    let (copy_tx,copy_rx)=std::sync::mpsc::sync_channel(1);
                    candidate_tx=Some(copy_tx);
                    mode_receipts=Some((token,tx,copy_rx));
                    mode_roundtrip_rx=Some((rx,[u32::from(active.connector),u32::from(active.crtc),
                        u32::from(active.original_encoder)],timing.mode));
                }
                direct_shm_connector=Some(u32::from(active.connector));
                advertised_mode=Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
                    refresh:i32::try_from(key.refresh_millihz)?};
                state.direct_gpu_layout=RetainedGpuLayout::with_viewport(
                    melania_native::retained_gpu_layout::GpuViewport::new(i32::from(key.width),i32::from(key.height))?);
                println!("MELANIA_NATIVE_WL_OUTPUT_KMS_TIMING={}x{} refresh_millihz={}",
                    key.width,key.height,key.refresh_millihz);
            }
            if qemu_system_sleep {
                let (receipt,rx)=std::sync::mpsc::sync_channel(1);
                sleep_restore=Some(QemuSleepRestoreProof{original:route.clone(),receipt});
                sleep_restore_rx=Some((route.clone(),rx));
            }
            if prepared_vt_enabled {vt_baseline=Some((owner.identity(),route));}
        }
        println!("MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_INITIAL=true");
        println!("MELANIA_NATIVE_SEAT_DRM_CARD={}",card_path.display());
        if client_dmabuf_probe {
            // No bogus protocol advertisement: create the actual libseat-
            // owned GBM/EGL/GLES importer FIRST, filter the live GPU format/
            // modifier table, and only then publish the Wayland global.
            let independent_importer=direct_gpu &&
                std::env::var("MELANIA_NATIVE_GPU_ROLLING_RETIRE").as_deref()==Ok("YES_QEMU_VM");
            let (renderer,formats)=stage_wayland_dmabuf_importer(
                owner,card_path,independent_importer,false)?;
            state.client_dmabuf_renderer=Some(renderer);
            state.client_dmabuf_global=Some(state.dmabuf.create_global::<BridgeState>(&handle,formats));
            println!("MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true");
            if explicit_sync_probe {
                let sync_fd=owner.duplicate_live_fd()?;
                let sync_device=DrmDeviceFd::new(DeviceFd::from(sync_fd));
                if !supports_syncobj_eventfd(&sync_device) {
                    return Err("explicit sync requires actual DRM syncobj eventfd support".into());
                }
                state.explicit_syncobj=Some(DrmSyncobjState::new::<BridgeState>(&handle,sync_device));
                println!("MELANIA_NATIVE_WAYLAND_EXPLICIT_SYNC_GLOBAL_READY=true");
            }
        }
        if std::env::var("MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD").as_deref()==Ok("YES_DISPOSABLE_QEMU") &&
            (!multihead_shm || !persistent_kms || state.lock_input_probe || state.lock_wire_manager.is_some()) {
            return Err("isolated live renderer needs its own persistent dual-output worker".into());
        }
        let staged=if let Some(package)=package {
            installed_wake_baseline=Some((owner.identity(),read_seat_route(owner)?));
            let epoch=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                .ok_or("no current Wayland presentation epoch for installed worker")?;
            let (staged,ready,source,lock,modes,scale_requests)=stage_installed_shm_backend(owner,card_path,&seat_name,epoch,package,display_preview,mixed_scale_fixture,installed_connector_reprobe.clone())?;
            multi_mode_rx=modes;
            installed_scale_requests=scale_requests;
            if let Some((controller,layout))=lock {
                state.installed_lock_primary=ready.projections.iter()
                    .min_by_key(|projection|projection.native_head().logical_x)
                    .map(|projection|projection.native_head().id);
                state.installed_lock=Some(controller);
                state.installed_lock_layout=Some(layout);
            }
            state.direct_gpu_layout=RetainedGpuLayout::with_viewport(ready.viewport);
            multi_head_ready=Some(ready);
            installed_shell_source=Some(source);
            staged
        } else if multihead_shm {
            let epoch=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                .ok_or("no current Wayland presentation epoch for multihead worker")?;
            let retirement=if std::env::var("MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT").as_deref()
                ==Ok("YES_DISPOSABLE_QEMU") {
                let original=read_vt_route(owner)?;
                let (receipt,rx)=std::sync::mpsc::sync_channel(1);
                multi_retire_rx=Some((original.clone(),rx));
                Some(QemuSleepRestoreProof{original,receipt})
            } else {None};
            let (staged,ready,modes)=stage_embedded_multi_shm(owner,card_path,epoch,bound_absolute || qemu_x11_sleep_redraw,retirement,
                qemu_dual_retained_sleep.then(||recovery.clone()))?;
            multi_mode_rx=Some(modes);
            state.direct_gpu_layout=RetainedGpuLayout::with_viewport(ready.viewport);
            multi_head_ready=Some(ready);
            staged
        } else {
            stage_embedded_kms(owner,direct_gpu,&recovery,pending_vt_loss,false,mode_receipts,sleep_restore)?
        };
        state.continuous_worker=Some(staged.worker);
        state.direct_gpu_sender=staged.gpu_sender;
        state.live_lock_hold=staged.live_lock;
        if state.live_lock_hold.is_some() {
            if !state.qemu_lock_shortcut {
                signal_hook::flag::register(SIGUSR1,Arc::clone(&live_lock_signal))?;
            }
            if live_auth_pipes.is_some() {
                signal_hook::flag::register(SIGUSR2,Arc::clone(&live_auth_signal))?;
            }
        } else if live_auth_pipes.is_some() || qemu_graphical_hold {
            return Err("live lock auth requires the isolated renderer".into());
        }
        integrated_thread=Some(staged.presenter);
        println!("MELANIA_NATIVE_LIBSEAT_DRM_ACQUIRED=true");
        println!("MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true");
    }
    // Create the global only after its current/preferred mode is known.
    // In particular no stale synthetic 60 Hz mode leaks onto the GPU wire.
    if let Some(ready)=multi_head_ready {
        installed_orientation_epoch=ready.installed_scale_roundtrip.as_ref().map(|proof|proof.preview_epoch());
        multi_mode_bridge.isolated_refresh_routing=ready.isolated_refresh_routing;
        multi_mode_bridge.half_turn_connector=ready.live_half_turn_connector;
        multi_mode_bridge.portrait_connector=ready.live_portrait_connector;
        // Use the same kernel-confirmed logical extent for libinput,
        // placement and authenticated pointer grabs. Keeping the old
        // 1280x800 interaction bounds traps an X11/XDG drag on head 1.
        let (width,height)=ready.viewport.size();
        state.window_interaction=WindowInteraction::with_output(width,height)
            .ok_or("worker-confirmed multihead interaction viewport is invalid")?;
        println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_INTERACTION_VIEWPORT={width}x{height}");
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure_projected(ready.projections)
            .map_err(|error|format!("invalid worker-confirmed multihead layout: {error:?}"))?;
        if bound_absolute!=ready.absolute_output_names.is_some() {
            return Err("named input inventory is not bound to the confirmed output acquisition".into());
        }
        state.absolute_output_names=ready.absolute_output_names;
        let mut ordered=layout.outputs().to_vec();
        ordered.sort_unstable_by_key(|head|head.logical_x);
        if mixed_xwayland {
            let [left,right]=ordered.as_slice() else {return Err("mixed XWayland lost its exact output cohort".into());};
            if (left.logical_x,left.logical_y,left.physical_width,left.physical_height,left.scale.numerator())
                    !=(0,0,1280,800,120) ||
               (right.logical_x,right.logical_y,right.physical_width,right.physical_height,right.scale.numerator())
                    !=(1280,0,1024,768,180) ||
               ready.viewport.size()!=(1963,512) ||
               layout.projections().iter().any(|projection|projection.orientation()!=
                   melania_native::native_mode_preview::OutputOrientation::Normal) ||
               ready.modes.get(right.id).is_none_or(|mode|mode.refresh_millihz!=60004) {
                return Err("mixed XWayland is not backed by the isolated 100%/150% connector geometry".into());
            }
            println!("MELANIA_NATIVE_XWAYLAND_MIXED_COHORT=120,180");
        }
        for (index,head) in ordered.into_iter().enumerate() {
            let key=ready.modes.get(head.id).ok_or("worker-confirmed head lacks a kernel mode")?;
            let projection=layout.projections().iter().find(|projection|projection.native_head().id==head.id)
                .ok_or("worker-confirmed head lacks a scanout projection")?;
            let orientation=projection.orientation();
            multi_mode_bridge.base.push((projection.native_head(),key,orientation));
            let output=if index==0 {state.output.clone()} else {
                Output::new(format!("Melania-{}",head.id),PhysicalProperties{
                    size:(0,0).into(),subpixel:Subpixel::Unknown,
                    make:"Melania".into(),model:"Native KMS output".into(),
                })
            };
            let mode=Mode{size:(i32::from(key.width),i32::from(key.height)).into(),
                refresh:i32::try_from(key.refresh_millihz)?};
            let scale=if head.scale.numerator()==120 {Scale::Integer(1)}
                else {Scale::Fractional(f64::from(head.scale.numerator())/120.0)};
            // The disposable boot case supports portrait; live admission
            // still accepts only its previously verified rotations.
            let transform=projection_output_transform(orientation);
            output.change_current_state(Some(mode),Some(transform),Some(scale),
                Some((head.logical_x,head.logical_y).into()));
            output.set_preferred(mode);
            state.presented_output_membership.register(head.id,output.clone())?;
            let global=output.create_global::<BridgeState>(&handle);
            if multi_mode_bridge.globals.insert(head.id,global).is_some() {
                return Err("two outputs advertised the same connector identity".into());
            }
            println!("MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector={} size={}x{} refresh_millihz={}",
                head.id,key.width,key.height,key.refresh_millihz);
        }
        // A live display controller can negotiate a fractional scale
        // after starting with two 100% outputs. Advertise the actual
        // fractional-scale/viewport protocol before clients bind even
        // when the original verified integer projection is 120/120.
        if display_preview || layout.outputs().iter().any(|head|head.scale.numerator()!=120) {
            state.multihead_fractional=Some((
                FractionalScaleManagerState::new::<BridgeState>(&handle),
                ViewporterState::new::<BridgeState>(&handle)));
            if display_preview && !mixed_scale_fixture {
                println!("MELANIA_NATIVE_INSTALLED_GENERIC_FRACTIONAL_PROTOCOL_READY=true");
            }
        }
        state.verified_shm_outputs=Some(DirectOutputLayout{layout,legacy_physical_scale:None});
    } else {
    state.output.change_current_state(Some(advertised_mode),Some(Transform::Normal),
        fractional_shm.then_some(Scale::Fractional(1.5)),Some((0,0).into()));
    state.output.set_preferred(advertised_mode);
    state.output.create_global::<BridgeState>(&handle);
    if let Some(connector)=direct_shm_connector {
        let scale=OutputScale120::new(if fractional_shm {180}else{120})
            .map_err(|_|"invalid direct SHM scale")?;
        state.presented_output_membership.register(connector,state.output.clone())?;
        let mut layout=ScaledDesktopLayout::default();
        layout.reconfigure(vec![ScaledOutput{
            id:connector,logical_x:0,logical_y:0,
            physical_width:u32::try_from(advertised_mode.size.w)?,
            physical_height:u32::try_from(advertised_mode.size.h)?,scale,
        }]).map_err(|error|format!("invalid verified direct SHM output layout: {error:?}"))?;
        state.verified_shm_outputs=Some(DirectOutputLayout{layout,legacy_physical_scale:Some(scale)});
        if fractional_shm {
            state.fractional_qemu=Some((connector,FractionalScaleManagerState::new::<BridgeState>(&handle),
                ViewporterState::new::<BridgeState>(&handle)));
        }
    }
    }
    // The initial libinput DeviceAdded events are one-shot. Register them
    // only after the scanout worker has supplied the verified connector
    // inventory; otherwise already-plugged absolute devices lose their
    // udev binding while later hotplugged devices retain it. The event loop
    // has not dispatched any Wayland or input source yet.
    startup_input_context.dispatch()?;
    for event in &mut startup_input_context {
        if let libinput::Event::Device(libinput::event::DeviceEvent::Added(added))=event {
            register(&mut state,libinput::event::EventTrait::device(&added));
        }
    }
    if std::env::var("MELANIA_NATIVE_XWAYLAND").as_deref()==Ok("YES_QEMU_VM") {
        if !persistent_direct || !state.persistent_gpu_resize() ||
            state.explicit_syncobj.is_some() || state.layer_pixels_mode {
            return Err("native XWayland requires isolated persistent direct GPU mode without finite layer/explicit-sync probes".into());
        }
        state.native_xwayland_shell=Some(
            smithay::wayland::xwayland_shell::XWaylandShellState::new::<BridgeState>(&handle));
        start_native_xwayland(&handle,events.handle())?;
    }
    let frame_listener=if live_stream && !integrated_kms {
        let path=if state.continuous_kms_mode {
            "/run/melania-native-qemu/continuous-frame-stream.sock"
        } else {"/run/melania-native-qemu/frame-stream.sock"};
        let listener=UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        println!("MELANIA_NATIVE_FRAME_STREAM_SOCKET_READY=true");
        Some(listener)
    } else {None};
    // VM-only user-private control socket. Never advertise a production
    // display-manager session from this experimental seat bridge.
    let control_listener=if state.managed_xdg_mode || (state.native_xwayland_shell.is_some() && !qemu_x11_sleep_identity) {
        let runtime=PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")
            .ok_or("QEMU native control requires XDG_RUNTIME_DIR")?);
        let meta=fs::symlink_metadata(&runtime)?;
        if !meta.file_type().is_dir() || meta.permissions().mode()&0o077!=0 {
            return Err("QEMU native control runtime must be private (0700)".into());
        }
        let path=runtime.join(format!("melania-{}-control.sock",std::process::id()));
        let listener=UnixListener::bind(&path)?;
        let cleanup=NativeControlSocket(path.clone());
        fs::set_permissions(&path,fs::Permissions::from_mode(0o600))?;
        listener.set_nonblocking(true)?;
        println!("MELANIA_NATIVE_CONTROL_SOCKET_READY={}",path.display());
        Some((listener,cleanup))
    } else {None};
    type SleepSnapshot=std::sync::mpsc::Receiver<
        melania_native::retained_gpu_layout::ConfirmedShmRecovery>;
    enum InstalledSleepStep {
        PrepareDisplay{was_locked:bool},
        DrainAwake,
        Retiring(Result<SleepSnapshot,&'static str>),
    }
    let installed_sleep_prepare=std::rc::Rc::new(std::cell::RefCell::new(None));
    let mut installed_sleep_retired=false;
    let installed_resume_notice=std::rc::Rc::new(std::cell::Cell::new(false));
    let installed_sleep_authority=std::rc::Rc::new(std::cell::Cell::new(false));
    let mut installed_sleep_before=None;
    let mut installed_wake_protected=false;
    let mut installed_sleep_scene=None;
    let mut installed_sleep_roles=None;
    let mut installed_sleep_display_seed=None;
    let installed_sleep_focus=std::rc::Rc::new(std::cell::RefCell::new(None::<WlSurface>));
    // The packaged compositor uses the real logind authority independently
    // of the diagnostic S3 loop. Retire the old lease before sleep; reopen
    // normal input only after authenticated protected replay on a fresh lease.
    let _installed_sleep_lifetime=if installed_renderer && !qemu_system_sleep {
        let (lifetime,source)=spawn_repeating_system_sleep_dispatch()?;
        let pending=installed_sleep_prepare.clone();
        let resumed=installed_resume_notice.clone();
        let focus=installed_sleep_focus.clone();
        let authority=installed_sleep_authority.clone();
        let mut sleep_input_context=resume_input_context.clone();
        let mut armed=false;
        events.handle().insert_source(source,move |event,_,state|{
            use calloop::channel::Event::{Closed,Msg};
            match event {
                Msg(SleepDispatch::Armed)=>{
                    armed=true;
                    authority.set(true);
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_ARMED=true");
                },
                Msg(SleepDispatch::Preparing(preparation))=>{
                    let mut pending=pending.borrow_mut();
                    if let Some((_,step,_))=pending.as_mut() {
                        *step=InstalledSleepStep::Retiring(Err("installed sleep overlapped an unfinished retirement"));
                        return;
                    }
                    let suspend_count=installed_kernel_suspend_count();
                    if state.installed_display_lock_experiment {
                        let was_locked=state.lock_input.input_blocked();
                        let isolated=if was_locked {true}else{
                            *focus.borrow_mut()=state.focused.clone();
                            begin_lock_input_isolation(state)
                        };
                        if isolated && !was_locked {
                            println!("MELANIA_NATIVE_INSTALLED_SLEEP_AWAKE_INPUT_FENCED=true");
                        }
                        let step=if isolated && state.installed_lock.is_some() &&
                            !state.installed_display_transaction_busy &&
                            melania_native::native_gbm_scanout::installed_display_sleep_vm_opt_in() {
                            // The main owner checks the exact raw modes and
                            // catalog before revoking the original lease.
                            InstalledSleepStep::PrepareDisplay{was_locked}
                        } else {InstalledSleepStep::Retiring(
                            Err("combined VM sleep requires settled original display and protected input"))};
                        *pending=Some((preparation,step,suspend_count));
                        return;
                    }
                    if !state.lock_input.input_blocked() {
                        *focus.borrow_mut()=state.focused.clone();
                        let step=if begin_lock_input_isolation(state) && state.installed_lock.is_some() {
                            println!("MELANIA_NATIVE_INSTALLED_SLEEP_AWAKE_INPUT_FENCED=true");
                            InstalledSleepStep::DrainAwake
                        } else {
                            InstalledSleepStep::Retiring(Err("awake sleep could not isolate an installed session"))
                        };
                        *pending=Some((preparation,step,suspend_count));
                        return;
                    }
                    state.native_presentation_guard.revoke();
                    state.lifecycle.on_session(SessionEvent::PauseSession);
                    state.render_scheduler.set_seat_active(false);
                    state.continuous_redraw.set_seat_active(false);
                    state.continuous_pending=None;
                    *focus.borrow_mut()=state.installed_lock_focus.clone();
                    let retire=state.installed_lock.as_mut().ok_or("protected renderer is missing")
                        .and_then(|controller|controller.retire_protected_for_sleep());
                    revoke_wayland_input_for_lost_seat(state);
                    sleep_input_context.suspend();
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_OLD_EPOCH_REVOKED=true");
                    *pending=Some((preparation,InstalledSleepStep::Retiring(retire),suspend_count));
                },
                Msg(SleepDispatch::Resumed(_))=>{
                    // Authority alone is not display readiness. Only a
                    // verified new presentation epoch may lift the fence.
                    resumed.set(true);
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_RESUME_FENCED=true");
                },
                Msg(SleepDispatch::Failed(_))|Closed if armed=>{
                    armed=false;
                    authority.set(false);
                    resumed.set(false);
                    state.native_presentation_guard.revoke();
                    state.lifecycle.on_session(SessionEvent::PauseSession);
                    state.render_scheduler.set_seat_active(false);
                    state.continuous_redraw.set_seat_active(false);
                    state.continuous_pending=None;
                    revoke_wayland_input_for_lost_seat(state);
                    sleep_input_context.suspend();
                    eprintln!("MELANIA_NATIVE_INSTALLED_SLEEP_AUTHORITY_LOST=true");
                },
                Msg(SleepDispatch::Failed(_))|Closed=>{
                    eprintln!("MELANIA_NATIVE_INSTALLED_SLEEP_UNAVAILABLE=true");
                },
            }
        }).map_err(|_|"could not register installed native sleep source")?;
        Some(lifetime)
    } else {None};
    let _sleep_lifetime=if qemu_system_sleep {
        if control_listener.is_some() || frame_listener.is_some() {
            return Err("system sleep fixture must not expose control or external KMS IPC".into());
        }
        let (lifetime,source)=spawn_system_sleep_dispatch()?;
        let inbox=sleep_inbox.clone();
        let mut sleep_input_context=resume_input_context.clone();
        events.handle().insert_source(source,move |event,_,state|{
            use calloop::channel::Event::{Closed,Msg};
            // Revoke immediately in the reactor callback, before another
            // source in the same dispatch can deliver ordinary input.
            let old=if matches!(&event,Msg(SleepDispatch::Preparing(_)) |
                Msg(SleepDispatch::Failed(_)) | Closed) {
                let ticket=if qemu_sleep_idle_pair(state) {
                    state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                } else {None};
                state.native_presentation_guard.revoke();
                state.lifecycle.on_session(SessionEvent::PauseSession);
                state.render_scheduler.set_seat_active(false);
                state.continuous_redraw.set_seat_active(false);
                revoke_wayland_input_for_lost_seat(state);
                sleep_input_context.suspend();
                ticket
            } else {None};
            inbox.borrow_mut().push_back((event,old));
        }).map_err(|_|"could not register QEMU sleep source")?;
        Some(lifetime)
    } else {None};
    let mut control_poller=NativeControlPoller::new();
    let listener=ListeningSocket::bind_auto("melania-native-seat",1..=8)?;
    let idle_wake_probe=std::env::var("MELANIA_NATIVE_READY_WAKE_QEMU").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU");
    if std::env::var_os("MELANIA_NATIVE_READY_WAKE_QEMU").is_some() &&
        (!idle_wake_probe || !persistent_kms || !direct_shm_only || prepared_vt_enabled ||
            control_listener.is_some() || frame_listener.is_some()) {
        return Err("readiness wake requires the isolated direct SHM session without VT or control IPC".into());
    }
    #[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
    let mut packaged_x11:Option<PackagedX11Startup>=None;
    let copied_scene_scope=!idle_wake_probe && persistent_kms && integrated_kms &&
        !direct_gpu && !explicit_sync_probe && !prepared_vt_enabled && !qemu_system_sleep &&
        control_listener.is_none() && frame_listener.is_none() && !state.gtk_layer_mode &&
        state.native_xwayland_shell.is_none() &&
        std::env::var("MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND").as_deref()==Ok("YES_DISPOSABLE_QEMU");
    let copied_scene_wake=match std::env::var("MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_QEMU").as_deref() {
        Err(std::env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if copied_scene_scope=>true,
        _=>return Err("copied scene readiness wake requires the isolated in-process persistent QEMU scene".into()),
    };
    state.copied_ack_trace=match std::env::var("MELANIA_NATIVE_COPIED_ACK_TRACE_QEMU").as_deref() {
        Err(std::env::VarError::NotPresent)=>None,
        Ok("YES_DISPOSABLE_QEMU") if copied_scene_scope && state.continuous_frame_target==12=>
            Some(Vec::with_capacity(50)),
        _=>return Err("receipt timing requires the isolated 49-frame copied scene".into()),
    };
    let readiness=std::rc::Rc::new(std::cell::Cell::new([0u64;2]));
    if idle_wake_probe || copied_scene_wake {
        use calloop::{generic::Generic,Interest,Mode,PostAction};
        use std::os::fd::AsFd;
        // Only wake the loop. Do not dispatch Wayland requests in these
        // callbacks: libseat/udev revocation must still be processed first.
        for (index,fd) in [listener.as_fd(),display.as_fd()].into_iter().enumerate() {
            let hits=readiness.clone();
            events.handle().insert_source(
                Generic::new(fd.try_clone_to_owned()?,Interest::READ,Mode::Edge),
                move |_,_,_| {
                    let mut counts=hits.get();
                    counts[index]=counts[index].saturating_add(1);
                    hits.set(counts);
                    Ok(PostAction::Continue)
                },
            )?;
        }
    }
    let mut idle_waits=0u64;
    let mut copied_scene_client_wakes=0u64;
    let socket=listener.socket_name().ok_or("Missing native Wayland socket name")?;
    let shell_source=match installed_shell_source {
        Some(source)=>source,
        None if !installed_renderer=>native_shell_child::ShellSource::DisposableQemu,
        None=>return Err("installed shell has no verified scanout receipt".into()),
    };
    if let Some(package)=package {
        installed_login.ok_or("missing authenticated native portal login check")?(&seat_name)?;
        let stamp=package.capture_portal_socket(socket)?;
        native_portal_socket=Some(socket.to_os_string());
        native_portals=Some(native_portal_controller::PortalController::new(Instant::now(),stamp));
    }
    let mut native_shell_child=if native_shell_start && !installed_renderer {
        installed_login.ok_or("missing authenticated native shell login check")?(&seat_name)?;
        let child=shell_source.spawn_role(socket,ShellProcessRole::Panel,installed_scale_control.as_ref().map(|endpoint|endpoint.path()))?;
        state.native_shell_child_pid=Some(child.pid());
        println!("MELANIA_NATIVE_SHELL_BOOTSTRAP_CHILD_PID={}",child.pid());
        Some(child)
    } else {None};
    let mut native_desktop_child:Option<native_shell_child::NativeShellChild>=None;
    println!("MELANIA_NATIVE_WAYLAND_SOCKET_READY={}",socket.to_string_lossy());
    println!("MELANIA_NATIVE_WAYLAND_RENDER_READY=false");
    if boot_output_size==(1280,800) {
        println!("MELANIA_NATIVE_WL_OUTPUT_ADVERTISED=1280x800");
    } else {
        println!("MELANIA_NATIVE_WL_OUTPUT_ADVERTISED={}x{}",boot_output_size.0,boot_output_size.1);
    }
    std::io::stdout().flush()?;
    // Only a disposable QEMU VM may select shell protocol handshake mode.
    // The parent process enforces the opt-in, DMI and Linux VT gates.
    let shell_probe=std::env::var("MELANIA_NATIVE_SHELL_PROBE")
        .as_deref()==Ok("YES_QEMU_VM");
    // A separate, strictly protocol-only smoke launches the real GTK4
    // process in QEMU. It must not be mistaken for a pixel/KMS proof.
    let real_gtk_smoke=std::env::var("MELANIA_NATIVE_REAL_GTK_SMOKE")
        .as_deref()==Ok("YES_QEMU_VM");
    if real_gtk_smoke && (!shell_probe || !state.gtk_layer_mode ||
                          state.layer_pixels_mode || state.continuous_kms_mode) {
        return Err("real GTK startup smoke requires QEMU five-layer role-only mode".into());
    }
    // A longer, explicitly bounded VM frame sequence needs more than the
    // historical twelve-frame watchdog. Keep the old 70-second default;
    // scale only this QEMU experiment (never a production login session).
    if state.lock_input_probe&&(shell_probe||trusted_ime_pid.is_some()||state.pixel_probe||
        state.continuous_kms_mode||state.layer_pixels_mode||state.managed_xdg_mode){
        return Err("lock input probe requires isolated headless seat mode".into());
    }
    if trusted_lock_pid.is_some()&&(state.lock_input_probe||shell_probe||trusted_ime_pid.is_some()||state.pixel_probe||state.continuous_kms_mode||state.layer_pixels_mode||state.managed_xdg_mode){
        return Err("lock wire probe requires isolated headless mode".into());
    }
    let mut lock_input_seen_at:Option<Instant>=None;
    let continuous_deadline_secs=state.continuous_frame_target
        .saturating_mul(3).clamp(70,240);
    let deadline=Instant::now()+Duration::from_secs(
        // This isolated 3-process Wayland IME handshake waits for actual
        // kernel-PID-filtered registry, editor focus and deactivate events.
        // Unlike the 27s historical QEMU role smoke, it requires an
        // explicitly bounded protocol window; NEVER enable in login.
        if trusted_ime_pid.is_some() {105}
        else if state.continuous_kms_mode {continuous_deadline_secs}
        else if state.reopen_redraw_mode {68}
        else if state.close_redraw_mode {55}
        else if state.drag_redraw_mode {45} else {27}
    );
    // Accepted kernel peer PIDs do not prove an IME global bind or UTF-8 commit.
    // After all peers have disconnected the independent QEMU guest must still
    // validate both protocol clients' true events, not mere server uptime.
    let ime_guest_lifecycle=trusted_ime_pid.map(|_|Arc::new(ImeGuestLifecycle::default()));
    let mut ime_trusted_connections:u32=0;
    let mut ime_untrusted_connections:u32=0;
    let mut both_shell_roles_seen_at=None;
    let mut real_gtk_seen_since=None;
    let mut pixel_ready_since=None;
    let mut continuous_ready_since=None;
    // Always unwind the integrated renderer before libseat drops its FD.
    // A client error, libseat pause or Wayland dispatch failure must NOT
    // bypass KMS rollback by returning directly from this function.
    let mut last_portal_tick:Option<Instant>=None;
    while (persistent_kms && !shutdown_flag.load(Ordering::Relaxed)) ||
          (!persistent_kms && Instant::now()<deadline) {
        // Accept the Rust DRM consumer before processing client commits;
        // the socket is private to this disposable VM, not the host.
        if state.live_stream && state.stream.is_none() && state.async_stream.is_none() && state.continuous_worker.is_none() {
            if let Some(listener)=&frame_listener {
                match listener.accept() {
                    Ok((stream,_))=>{
                        stream.set_write_timeout(Some(Duration::from_secs(7)))?;
                        stream.set_read_timeout(Some(Duration::from_secs(8)))?;
                        if state.continuous_kms_mode {
                            state.continuous_worker=Some(ContinuousKmsWorker::spawn(stream)?);
                            println!("MELANIA_NATIVE_CONTINUOUS_KMS_WORKER_STARTED=true");
                        } else if state.async_kms_mode {
                            state.async_stream=Some(AsyncKmsWorker::spawn(stream));
                            println!("MELANIA_NATIVE_ASYNC_KMS_WORKER_STARTED=true");
                        } else {
                            state.stream=Some(stream);
                        }
                        println!("MELANIA_NATIVE_FRAME_STREAM_CONNECTED=true");
                        let _=std::io::stdout().flush();
                    }
                    Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>{},
                    Err(error)=>return Err(error.into()),
                }
            }
        }
        // Worker replies still use the fast poll while a frame is in
        // flight. At rest, real listening/Wayland FD readiness wakes us;
        // keep a bounded fallback for ownership checks and the signal latch.
        let copied_scene_settled=copied_scene_wake && state.continuous_frame_count>0 &&
            state.continuous_worker.is_some() && state.continuous_pending.is_none() &&
            state.continuous_presentation_token.is_none() &&
            state.continuous_client_ledger.waiting_len()==0 &&
            state.continuous_redraw.seat_active() && !state.continuous_redraw.needs_redraw() &&
            state.continuous_redraw.pending().is_none() &&
            state.continuous_redraw.presented_generation()==Some(state.multi_scene.layout_generation());
        let idle_wait=(idle_wake_probe || copied_scene_settled) && state.continuous_inflight.is_none() &&
            state.direct_gpu_pending.is_none() && state.direct_gpu_clients.is_idle() &&
            state.direct_gpu_removal_queue.is_empty() &&
            state.direct_gpu_removal_inflight.is_none() && state.explicit_acquires.is_empty();
        let wait=if idle_wait {
            idle_waits=idle_waits.saturating_add(1);
            Duration::from_millis(250)
        } else {Duration::from_millis(12)};
        let edges_before=if idle_wait && copied_scene_wake { Some(readiness.get()[1]) } else {None};
        // Input dispatch can request a lock. Compute the current
        // private transaction state first; the ordinary input is fenced
        // before any preliminary collision can abort the VM session.
        state.installed_display_transaction_busy=state.installed_display_lock_experiment &&
            (installed_scale_choice.is_some() || installed_scale_requested ||
             installed_scale_pinned_roles.is_some() || installed_refresh_control.is_some() ||
             state.installed_scale_frame_fence || state.gpu_watch.connector_reprobe_pending().is_some() ||
             installed_layer_reflow_pending(&state) ||
             state.verified_shm_outputs.as_ref().is_none_or(|layout|layout.layout.projections().len()!=2));
        let phase_started=Instant::now();
        events.dispatch(Some(wait),&mut state)?;
        for retired in state.retired_output_globals.due(Instant::now()) {
            state.display_handle.remove_global::<BridgeState>(retired);
            println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_GLOBAL_GRACE_EXPIRED=true");
        }
        if display_preview && phase_started.elapsed()>=Duration::from_millis(250) {
            println!("MELANIA_NATIVE_INSTALLED_BRIDGE_SLOW_PHASE=event_dispatch elapsed_ms={}",phase_started.elapsed().as_millis());
        }
        if edges_before.is_some_and(|before| readiness.get()[1]>before) {
            copied_scene_client_wakes=copied_scene_client_wakes.saturating_add(1);
        }
        {
            let mut pending=installed_sleep_prepare.borrow_mut();
            if let Some((preparation,step,_))=pending.as_mut() {
                if Instant::now()>=preparation.deadline() {
                    return Err("installed graphics retirement exceeded its sleep budget".into());
                }
                // The protected wake path can spend arbitrarily long away
                // from the ordinary portal timer. Before retiring DRM and
                // releasing the inhibitor, drain only the already-owned
                // portal health observation. No new query during sleep.
                if let Some(portals)=native_portals.as_mut() {
                    if !portals.quiesce_health_for_sleep(Instant::now())? {continue;}
                }
                if let InstalledSleepStep::PrepareDisplay{was_locked}=step {
                    if !*was_locked {
                        state.poll_continuous_kms()?;
                        if state.continuous_inflight.is_some() {continue;}
                    }
                    if state.installed_display_transaction_busy || installed_scale_choice.is_some() ||
                        installed_scale_requested || installed_scale_pinned_roles.is_some() ||
                        installed_refresh_control.is_some() || state.gpu_watch.connector_reprobe_pending().is_some() ||
                        installed_connector_reprobe.load(std::sync::atomic::Ordering::Acquire)!=0 ||
                        installed_sleep_display_seed.is_some() || !state.lock_input.input_blocked() {
                        return Err("display sleep lost its settled original transaction boundary".into());
                    }
                    let (identity,baseline)=installed_wake_baseline.as_ref()
                        .ok_or("display sleep lost original console route")?;
                    let owner=integrated_drm.as_ref().ok_or("display sleep lacks active DRM owner")?;
                    if owner.identity()!=*identity || !installed_same_console_modes(baseline,&read_seat_route(owner)?) {
                        return Err("display sleep does not admit a kept raw mode or changed topology yet".into());
                    }
                    let layout=&state.verified_shm_outputs.as_ref()
                        .ok_or("display sleep lost original live projections")?.layout;
                    installed_sleep_display_seed=Some(melania_native::output_scale::InstalledDisplayResumeSeed::prepare_settled_original(
                        layout,installed_scale_generations,true).ok_or("display sleep cannot preserve a non-original projection yet")?);
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_SEED_PINNED revision={} next_generation={}",
                        layout.logical().revision(),installed_scale_generations.candidate());
                    if *was_locked {
                        state.native_presentation_guard.revoke();
                        state.lifecycle.on_session(SessionEvent::PauseSession);
                        state.render_scheduler.set_seat_active(false);
                        state.continuous_redraw.set_seat_active(false);
                        state.continuous_pending=None;
                        *installed_sleep_focus.borrow_mut()=state.installed_lock_focus.clone();
                        let retire=state.installed_lock.as_mut().ok_or("protected renderer is missing")
                            .and_then(|controller|controller.retire_protected_for_sleep());
                        revoke_wayland_input_for_lost_seat(&mut state);
                        resume_input_context.suspend();
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_OLD_EPOCH_REVOKED=true");
                        *step=InstalledSleepStep::Retiring(retire);
                    } else {*step=InstalledSleepStep::DrainAwake;}
                }
                if matches!(step,InstalledSleepStep::DrainAwake) {
                    // Input/ordinary submissions are already locked. Let
                    // only the last admitted frame return its real KMS ACK.
                    // poll never submits another frame while locked.
                    state.poll_continuous_kms()?;
                    if state.continuous_inflight.is_some() {continue;}
                    let primary=state.installed_lock_primary.ok_or("awake sleep lacks an admitted primary")?;
                    let snapshot=state.installed_lock.as_mut().ok_or("awake sleep lost its installed renderer")?
                        .retire_awake_for_sleep(&state.lock_input,&state.native_presentation_guard,
                            state.lifecycle.seat_active(),primary)?;
                    state.native_presentation_guard.revoke();
                    state.lifecycle.on_session(SessionEvent::PauseSession);
                    state.render_scheduler.set_seat_active(false);
                    state.continuous_redraw.set_seat_active(false);
                    state.continuous_pending=None;
                    revoke_wayland_input_for_lost_seat(&mut state);
                    resume_input_context.suspend();
                    *step=InstalledSleepStep::Retiring(Ok(snapshot));
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_OLD_EPOCH_REVOKED=true");
                }
                if let InstalledSleepStep::Retiring(result)=step {
                    result.as_ref().map_err(|error|*error)?;
                }
                revoke_client_dmabuf_gpu(&mut state);
                state.continuous_inflight.take();
                state.continuous_presentation_token.take();
                let worker=integrated_thread.as_ref().ok_or("installed sleep lost its renderer")?;
                // Keep the control transport alive until the renderer has
                // consumed its private retirement command at a frame boundary.
                if !worker.is_finished() {continue;}
                state.continuous_worker.take();
                let (preparation,step,suspend_count)=pending.take().ok_or("installed sleep lost its inhibitor")?;
                let InstalledSleepStep::Retiring(snapshot)=step else {
                    return Err("installed sleep renderer retired before snapshot request".into());
                };
                integrated_thread.take().ok_or("installed sleep lost its renderer")?.join()
                    .map_err(|_|"installed renderer panicked before sleep")?
                    .map_err(|error|format!("installed renderer rollback failed: {error}"))?;
                installed_sleep_scene=Some(snapshot?.try_recv()
                    .map_err(|_|"retired installed renderer did not yield a confirmed scene")?);
                installed_sleep_roles=installed_sleep_scene.as_ref()
                    .map(|snapshot|installed_sleep_live_shm_roles(&state,snapshot)).transpose()?;
                if let Some(roles)=installed_sleep_roles.as_ref() {
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_RETAINED_SHM_ROLES={}",roles.len());
                    if melania_native::native_gbm_scanout::installed_display_x11_sleep_vm_opt_in() {
                        let x11=roles.iter().filter_map(|role|role.x11.as_ref().map(|x11|(role.slot,x11))).collect::<Vec<_>>();
                        let [(slot,window)]=x11.as_slice() else {return Err("protected X11 sleep requires exactly one retained X11 app".into());};
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_X11_ROLE_VERIFIED phase=before slot={slot} xid={}",window.xid);
                    }
                }
                if installed_sleep_display_seed.is_some() {
                    // The retired worker's mode mailbox and presentation
                    // epoch cannot authorize any post-resume display choice.
                    installed_scale_requests.take();
                    multi_mode_rx.take();
                    installed_orientation_epoch=None;
                    installed_orientation_catalog=None;
                    state.installed_scale_last_frame=None;
                }
                let mut owner=integrated_drm.take().ok_or("installed sleep lost its DRM device")?;
                owner.verify_identity()?;
                owner.release()?;
                let clock=preparation.notice().clock;
                if suspend_count.zip(installed_kernel_suspend_count()).is_some_and(|(a,b)|a!=b) ||
                    clock.zip(SleepClockSample::read().ok()).and_then(|(a,b)|a.proven_gap_ns(b)).is_some() {
                    return Err("system slept before installed renderer retirement finished".into());
                }
                installed_sleep_before=Some((clock,suspend_count));
                preparation.finish_quiescing().map_err(|error|error.to_string())?;
                installed_sleep_retired=true;
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true");
            }
        }
        // Keep the Wayland server and original roles alive without polling
        // a stopped renderer or accepting commits for its old lease. Wake
        // cannot clear this gate until the new protected scanout exists.
        if installed_sleep_retired {
            if installed_resume_notice.get() && !installed_wake_protected && session.is_active() {
                installed_resume_notice.set(false);
                let (clock,suspend_count)=installed_sleep_before.take()
                    .ok_or("missing installed sleep preparation")?;
                let measured=clock.zip(SleepClockSample::read().ok())
                    .and_then(|(before,after)|before.proven_gap_ns(after));
                let kernel=installed_completed_one_suspend(suspend_count,installed_kernel_suspend_count());
                if !kernel && measured.is_none() {
                    return Err("logind reported resume without verified installed system sleep".into());
                }
                println!("MELANIA_NATIVE_INSTALLED_SLEEP_EVIDENCE kernel={kernel} clock={}",measured.is_some());
                if state.gpu_watch.revoked() || integrated_thread.is_some() || integrated_drm.is_some() {
                    return Err("installed wake lost its stable DRM identity or retained an old lease".into());
                }
                let (identity,baseline)=installed_wake_baseline.take()
                    .ok_or("installed wake lacks an original console route")?;
                let package=package.ok_or("installed wake lost package login authority")?;
                package.check_renderer_seat(&seat_name)?;
                let path=selected_kms_card.as_deref().ok_or("installed wake lacks a DRM path")?;
                integrated_drm=Some(OwnedSeatCard::acquire(&mut session,path,Some(identity))?);
                let owner=integrated_drm.as_ref().ok_or("installed wake DRM acquisition missing")?;
                let protected=state.native_presentation_guard.installed_protected_successor()
                    .map_err(|error|format!("could not mint installed protected wake epoch: {error:?}"))?;
                let epoch=protected.ticket(true).ok_or("installed protected token missing")?;
                let primary=state.installed_lock_primary.ok_or("installed wake lacks an admitted primary")?;
                let display_resume=installed_sleep_display_seed.as_ref()
                    .map(|seed|(seed.clone(),installed_connector_reprobe.clone()));
                let (staged,outputs,review,controller,wake_display)=stage_installed_protected_wake(
                    owner,path,epoch,baseline.clone(),primary,display_resume)?;
                integrated_thread=Some(staged.presenter);
                state.continuous_worker=Some(staged.worker);
                package.check_renderer_seat(&seat_name)?;
                installed_wake_protected=true;
                if let Some(snapshot)=installed_sleep_scene.as_ref() {
                    // The scene stays on the session side. The protected
                    // worker does not receive or render those client pixels.
                    let roles=installed_sleep_live_shm_roles(&state,snapshot)?;
                    if installed_sleep_roles.as_deref()!=Some(roles.as_slice()) {
                        return Err("installed sleep wake replaced an original Wayland resource".into());
                    }
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_SHM_ROLES={}",roles.len());
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_WAKE_ORIGINAL_ROLE_SET_VERIFIED=true");
                    // The protected editor is the sole reader of libinput.
                    // Keep the remaining sources responsive to seat, sleep
                    // authority, device changes and shutdown while locked.
                    let handle=events.handle();
                    handle.disable(&normal_input_source)?;
                    let promotion=probe_installed_protected_wake_keyboard(
                        resume_input_context.clone(),&mut state,owner,||session.is_active(),&protected,&review,
                        |state|{
                            events.dispatch(Some(Duration::from_millis(25)),state)?;
                            if shutdown_flag.load(Ordering::Relaxed) || !installed_sleep_authority.get() ||
                                installed_sleep_prepare.borrow().is_some() || installed_resume_notice.get() ||
                                integrated_thread.as_ref().is_none_or(|worker|worker.is_finished()) {
                                return Err("installed protected wake authority or renderer retired".into());
                            }
                            Ok(())
                        },
                        snapshot,&roles,|_keyboards,state|{
                        let (reply,coverage)=std::sync::mpsc::sync_channel(1);
                        review.try_send(melania_native::session_lock::InstalledWakePromptCommand::Review(reply))
                            .map_err(|_|"installed wake review request failed")?;
                        let coverage=coverage.recv_timeout(Duration::from_secs(2))?;
                        if !coverage.matches(epoch,primary,outputs) ||
                            !session.is_active() || !state.lock_input.input_blocked() ||
                            state.lifecycle.seat_active() ||
                            !state.native_presentation_guard.permanently_revoked() || state.gpu_watch.revoked() {
                            return Err("installed wake lost coverage after keyboard discovery".into());
                        }
                        owner.verify_identity()?;
                        let pending=coverage.pending_entry_scope(
                            &state.lock_input,&state.native_presentation_guard,
                            &protected,session.is_active())
                            .ok_or("installed wake could not scope a fresh password editor")?;
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_ENTRY_SCOPE=true");
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_INPUT_COVERAGE_RECHECKED=true");
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_NEW_PROTECTED_SCANOUTS={outputs}");
                        std::io::stdout().flush()?;
                        Ok(pending)
                    });
                    handle.enable(&normal_input_source)?;
                    if let Some((pending,ready))=promotion? {
                        use std::os::fd::AsFd;
                        package.check_renderer_seat(&seat_name)?;
                        owner.verify_identity()?;
                        melania_native::native_drm_master::verify_drm_master(owner.live_fd()?.as_fd())?;
                        if !session.is_active() || state.gpu_watch.revoked() ||
                            !state.native_presentation_guard.permanently_revoked() ||
                            installed_sleep_live_shm_roles(&state,snapshot)?!=roles {
                            return Err("installed wake lost its live session before publication".into());
                        }
                        // Re-enumerate the normal libinput source while the
                        // lifecycle is still fenced. No calloop dispatch
                        // occurs before the renderer accepts publication.
                        if resume_input_context.resume().is_err() {
                            resume_input_context.suspend();
                            return Err("installed wake could not resume normal libinput".into());
                        }
                        let (normal,publication)=pending.publish(
                            ready,&mut state.lock_input,&protected,session.is_active())?;
                        let (committed,receipt)=std::sync::mpsc::sync_channel(1);
                        review.try_send(melania_native::session_lock::InstalledWakePromptCommand::PublishNormal(
                            publication,committed)).map_err(|_|"installed wake renderer rejected publication")?;
                        receipt.recv_timeout(Duration::from_secs(3))?;
                        owner.verify_identity()?;
                        melania_native::native_drm_master::verify_drm_master(owner.live_fd()?.as_fd())?;
                        if !session.is_active() || state.gpu_watch.revoked() {
                            return Err("installed wake lost DRM/input ownership after publication".into());
                        }
                        match (installed_sleep_display_seed.take(),wake_display) {
                            (Some(seed),Some(channels))=>{
                                let publication=channels.publication.recv_timeout(Duration::from_secs(2))?;
                                let token=normal.ticket(session.is_active())
                                    .ok_or("display wake lacks authenticated normal presentation token")?;
                                let layout=&state.verified_shm_outputs.as_ref()
                                    .ok_or("display wake lost original published output geometry")?.layout;
                                let next=seed.reconcile_verified_projection(layout)
                                    .ok_or("display wake could not advance old catalog revision")?;
                                if publication.layout_revision!=next.logical().revision() ||
                                    publication.next_generations!=seed.next_generations() ||
                                    publication.next_generations!=installed_scale_generations ||
                                    publication.proof.verified_receipts().len()!=2 {
                                    return Err("display wake lost monotonic catalog or fresh repaint cohort".into());
                                }
                                publication.proof.verify_live_scanout(owner.live_fd()?.as_fd(),token,next.projections())?;
                                let bindings=state.retained_panel_probe.iter().enumerate()
                                    .filter_map(|(index,role)|role.as_ref().map(|role|(index,role)))
                                    .map(|(index,role)|Ok::<_,Box<dyn Error>>((index,role.binding.stage_unchanged_output_revision(
                                        &state.presented_output_membership,layout,&next)?)))
                                    .collect::<Result<Vec<_>,_>>()?;
                                for (index,binding) in bindings {
                                    state.retained_panel_probe[index].as_mut().expect("verified retained shell binding").binding=binding;
                                }
                                state.verified_shm_outputs.as_mut().expect("verified original output layout").layout=next;
                                installed_orientation_epoch=Some(publication.proof.preview_epoch());
                                installed_orientation_catalog=None;
                                state.installed_scale_last_frame=None;
                                multi_mode_rx=Some(channels.modes);
                                installed_scale_requests=Some(channels.requests);
                                println!("MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_CHANNEL_REOPENED revision={} next_generation={}",
                                    publication.layout_revision,publication.next_generations.candidate());
                            },
                            (None,None)=>{},
                            _=>return Err("unexpected installed protected display channel handoff".into()),
                        }
                        if melania_native::native_gbm_scanout::installed_display_x11_sleep_vm_opt_in() {
                            let after=installed_sleep_live_shm_roles(&state,snapshot)?;
                            if after!=roles {return Err("protected X11 wake lost its original role set".into());}
                            let x11=after.iter().filter_map(|role|role.x11.as_ref().map(|x11|(role.slot,x11))).collect::<Vec<_>>();
                            let [(slot,window)]=x11.as_slice() else {return Err("protected X11 wake lost its retained X11 app".into());};
                            println!("MELANIA_NATIVE_INSTALLED_SLEEP_X11_ROLE_VERIFIED phase=after slot={slot} xid={}",window.xid);
                        }
                        state.native_presentation_guard=normal;
                        state.direct_gpu_sender=staged.gpu_sender;
                        state.installed_lock=Some(controller);
                        // Geometry was matched to the live original roles
                        // and the renderer verified every replayed KMS front.
                        state.confirmed_multihead_pointer_layout=state.confirmed_multihead_pointer_layout
                            .stage_verified_seat_successor(state.direct_gpu_layout.clone())?;
                        state.lifecycle.on_session(SessionEvent::ActivateSession);
                        state.render_scheduler.set_seat_active(true);
                        state.continuous_redraw.set_seat_active(true);
                        if let Some(role)=installed_sleep_focus.borrow_mut().take().filter(|role|
                            roles.iter().any(|saved|&saved.surface==role &&
                                state.direct_gpu_layout.is_visible(saved.slot)==Some(true))) {
                            if let Some(target)=state.native_keyboard_target(Some(role.clone())) {
                                let keyboard=state.seat.get_keyboard().expect("keyboard");
                                keyboard.set_focus(&mut state,Some(target),SERIAL_COUNTER.next_serial());
                                state.focused=Some(role);
                            }
                        }
                        installed_wake_baseline=Some((identity,baseline));
                        installed_wake_protected=false;
                        installed_sleep_retired=false;
                        installed_sleep_scene=None;
                        installed_sleep_roles=None;
                        if let Some(portals)=native_portals.as_mut() {
                            portals.resume_health_after_sleep(Instant::now())?;
                        }
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true");
                        std::io::stdout().flush()?;
                    }
                } else {
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_NEW_PROTECTED_SCANOUTS={outputs}");
                }
            }
            if installed_wake_protected && integrated_thread.as_ref().is_none_or(|worker|worker.is_finished()) {
                return Err("installed wake lost its protected renderer".into());
            }
            if installed_sleep_retired {continue;}
        }
        if qemu_system_sleep {
            use calloop::channel::Event::{Closed,Msg};
            let mut queue=sleep_inbox.borrow_mut();
            while let Some((notice,old))=queue.pop_front() {
                match notice {
                    Msg(SleepDispatch::Armed) if !sleep_armed=>{
                        sleep_armed=true;
                    }
                    Msg(SleepDispatch::Preparing(prepare)) if sleep_ready && sleep_epoch.is_none()=>{
                        let old=old.ok_or("sleep began without the verified idle SHM pair")?;
                        let before=prepare.notice().clock.ok_or("missing preparation clock bracket")?;
                        let epoch=sleep_gate.preparing(old,Some(before))
                            .map_err(|e|format!("system sleep gate rejected preparation: {e:?}"))?;
                        if !session.is_active() || state.gpu_watch.revoked() {
                            return Err("system sleep fixture lost the live DRM seat".into());
                        }
                        // Stop the old transport first. Without a pending
                        // flip, EOF forces the presenter to roll back.
                        revoke_client_dmabuf_gpu(&mut state);
                        if qemu_dual_client_protocol {
                            let old=state.qemu_s3_dma_protocol.as_ref()
                                .ok_or("pre-sleep scoped DMA-BUF global is missing")?.old;
                            state.dmabuf.disable_global::<BridgeState>(&state.display_handle,&old);
                        }
                        state.continuous_worker.take();
                        let until=prepare.deadline();
                        let worker=integrated_thread.as_ref().ok_or("sleep missing GPU presenter")?;
                        while !worker.is_finished() {
                            if Instant::now()>=until {
                                return Err("GPU presenter did not retire before the sleep deadline".into());
                            }
                            std::thread::park_timeout(Duration::from_millis(2));
                        }
                        integrated_thread.take().ok_or("sleep lost GPU presenter")?.join()
                            .map_err(|_|"GPU presenter panicked before sleep")?
                            .map_err(|e|format!("pre-sleep KMS rollback failed: {e}"))?;
                        let roles=retained_sleep_or_vt_roles(&state,2,true,qemu_x11_sleep_identity)?;
                        if qemu_x11_sleep_identity &&
                            original_sleep_x11.as_ref()!=Some(&qemu_x11_sleep_identity::capture(&state)?) {
                            return Err("original X11 identity changed before KMS retirement".into());
                        }
                        let plan={
                            let cache=recovery.lock().map_err(|_|"sleep SHM backing poisoned")?;
                            cache.prepare_renderer_replay(&state.direct_gpu_layout)?
                        };
                        sleep_retained_pair=Some((epoch,roles,plan));
                        println!("MELANIA_NATIVE_SLEEP_RETAINED_SHM_STAGED=2");
                        let mut owner=integrated_drm.take().ok_or("sleep missing DRM lease")?;
                        // DrmDeviceFd's last Drop can release DRM master even
                        // while libseat still owns its open FD. Consume the
                        // worker's live checked receipt, never probe after drop.
                        let (original,receipt)=if qemu_dual_retained_sleep {
                            multi_retire_rx.take()
                        } else {sleep_restore_rx.take()}
                            .ok_or("sleep missing pre-release route receipt channel")?;
                        if receipt.try_recv()?!=original {
                            return Err("pre-sleep KMS rollback receipt differs from the original route".into());
                        }
                        owner.verify_identity()?;
                        let identity=owner.identity();
                        owner.release()?;
                        if qemu_dual_retained_sleep {
                            println!("MELANIA_NATIVE_DUAL_SLEEP_PRIOR_DRM_RELEASE_VERIFIED=true");
                        }
                        sleep_retired_route=Some((original,identity));
                        if before.proven_gap_ns(SleepClockSample::read()?).is_some() {
                            return Err("kernel slept before Melania finished retiring the old lease".into());
                        }
                        prepare.finish_quiescing().map_err(|e|e.to_string())?;
                        sleep_epoch=Some(epoch);
                        println!("MELANIA_NATIVE_SLEEP_DRM_RESTORED_AND_RELEASED=true");
                        std::io::stdout().flush()?;
                    }
                    Msg(SleepDispatch::Resumed(resume))=>{
                        let epoch=sleep_epoch.ok_or("wake arrived before the old lease was retired")?;
                        let ns=sleep_gate.resumed(epoch,resume.clock)
                            .map_err(|e|format!("system sleep gate rejected wake: {e:?}"))?
                            .filter(|ns|(1_000_000_000..30_000_000_000).contains(ns))
                            .ok_or("no independently measured guest sleep after retirement")?;
                        if sleep_gate.allows_ordinary_input() ||
                            !state.native_presentation_guard.permanently_revoked() ||
                            integrated_drm.is_some() || integrated_thread.is_some() {
                            return Err("wake unexpectedly reopened the old graphics/input lease".into());
                        }
                        println!("MELANIA_NATIVE_SLEEP_KERNEL_GAP_NS={ns}");
                        let (original,identity)=sleep_retired_route.take()
                            .ok_or("verified sleep lost the retired connector identity")?;
                        if !session.is_active() || state.gpu_watch.revoked() {
                            return Err("wake did not have a live, stable libseat device".into());
                        }
                        let path=selected_kms_card.as_deref().ok_or("wake DRM path missing")?;
                        let mut owner=OwnedSeatCard::acquire(&mut session,path,Some(identity))?;
                        let fresh_route=read_vt_route(&owner)?;
                        if fresh_route!=original {
                            return Err("wake DRM route changed before protected scanout".into());
                        }
                        if qemu_dual_retained_sleep {
                            // Verify the exact retained scene before painting black
                            // on the fresh seat. The isolated renderer accepts
                            // neither client pixels before PAM nor ordinary input.
                            let (staged_epoch,roles,plan)=sleep_retained_pair.take()
                                .ok_or("dual wake lacks the pre-sleep SHM scene")?;
                            if staged_epoch!=epoch ||
                                retained_sleep_or_vt_roles(&state,2,true,qemu_x11_sleep_identity)?!=roles {
                                return Err("dual wake lost its original live Wayland roles".into());
                            }
                            {
                                let cache=recovery.lock().map_err(|_|"dual wake SHM backing poisoned")?;
                                cache.validate_live_renderer_replay(&state.direct_gpu_layout,&plan)?;
                            }
                            println!("MELANIA_NATIVE_DUAL_SLEEP_RETAINED_SCENE_VERIFIED=2");
                            let fd=owner.duplicate_live_fd()?;
                            let live=state.direct_gpu_layout.clone();
                            let mut sentinel=NativePresentationGuard::default();
                            sentinel.revoke();
                            let revoked=std::mem::replace(&mut state.native_presentation_guard,sentinel);
                            let wake=melania_native::native_gbm_scanout::qemu_protect_dual_after_system_sleep(
                                fd,&fresh_route,&mut sleep_gate,epoch,&revoked,
                                ||session.is_active() && owner.verify_identity().is_ok(),
                                ||wait_for_qemu_wake_capture(b'D',"DUAL_BLACKOUT"),
                                ||if qemu_dual_pam {
                                    read_qemu_wake_credential(qemu_wake_credential.take()
                                        .ok_or("missing disposable dual PAM credential")?).map(Some)
                                } else {Ok(None)},
                                qemu_dual_replay.then(||melania_native::native_gbm_scanout::QemuDualWakeReplay{
                                    retain_live_background:qemu_x11_sleep_replay,
                                    scene:plan,cache:&recovery,live:&live,
                                    observe:Box::new(|eligible,redraw|{
                                        if qemu_x11_sleep_replay &&
                                            (!eligible() || original_sleep_x11.as_ref()!=Some(&qemu_x11_sleep_identity::capture(&state)?)) {
                                            return Err("scoped X11 replay lost its original mapped client".into());
                                        }
                                        wait_for_qemu_wake_capture(b'S',"DUAL_SCENE")?;
                                        if qemu_x11_sleep_replay &&
                                            (!eligible() || original_sleep_x11.as_ref()!=Some(&qemu_x11_sleep_identity::capture(&state)?)) {
                                            return Err("original mapped X11 client changed during verified replay capture".into());
                                        }
                                        if qemu_x11_sleep_redraw {
                                            let pinned=original_sleep_x11.as_ref().ok_or("missing original X11 pin")?;
                                            let target=probe_qemu_authenticated_wake_input(
                                                resume_input_context.clone(),&mut state,&mut display,
                                                &roles,eligible,Some(2),Some(pinned))?;
                                            probe_qemu_authenticated_wake_redraw(&mut state,&mut display,target,
                                                &roles,eligible,redraw,1,b'F',"X11_REDRAW",Some(pinned))?;
                                        }
                                        if qemu_dual_input {
                                            let target=probe_qemu_authenticated_wake_input(
                                                resume_input_context.clone(),&mut state,&mut display,
                                                &roles,eligible,Some(2),None)?;
                                            if !roles.iter().any(|(slot,surface)|*slot==2 && *surface==target)
                                                || !eligible() {
                                                return Err("scoped dual wake input lost the right retained role".into());
                                            }
                                            println!("MELANIA_NATIVE_DUAL_SLEEP_REPLAY_RIGHT_INPUT=true");
                                            if qemu_dual_client_protocol {
                                                qemu_s3_probe_fresh_protocol(&mut state,&mut display,&target,
                                                    &roles,eligible,&owner,path,redraw)?;
                                            } else if qemu_dual_redraw {
                                                probe_qemu_authenticated_wake_redraw(&mut state,&mut display,target.clone(),
                                                    &roles,eligible,redraw,1,b'T',"DUAL_REDRAW",None)?;
                                            }
                                            if qemu_dual_fresh_import {
                                                // Exercise a new local texture after the authenticated
                                                // redraw, with both fronts still owned and verified.
                                                // This must not publish the protocol or retain a renderer.
                                                if !eligible() || state.client_dmabuf_global.is_some() ||
                                                    state.client_dmabuf_renderer.is_some() {
                                                    return Err("fresh dual-wake import requires an unpublished verified scene".into());
                                                }
                                                let (importer,formats)=stage_wayland_dmabuf_importer(&owner,path,true,true)?;
                                                drop(importer);
                                                if !eligible() || state.client_dmabuf_global.is_some() ||
                                                    state.client_dmabuf_renderer.is_some() {
                                                    return Err("fresh dual-wake import disturbed the verified replay scope".into());
                                                }
                                                println!("MELANIA_NATIVE_DUAL_WAKE_LOCAL_DMABUF_IMPORT=true formats={}",formats.len());
                                            }
                                        }
                                        Ok(())
                                    }),
                                }),
                            );
                            state.native_presentation_guard=revoked;
                            wake?;
                            if qemu_x11_sleep_identity {
                                let post=qemu_x11_sleep_identity::capture(&state)?;
                                if original_sleep_x11.take().as_ref()!=Some(&post) ||
                                    !state.native_presentation_guard.permanently_revoked() ||
                                    state.lifecycle.seat_active() || sleep_gate.allows_ordinary_input() {
                                    return Err("original X11 identity changed across S3 and protected PAM".into());
                                }
                                post.report("AFTER");
                            }
                        } else if let Some(channel)=qemu_wake_credential.take() {
                            use melania_native::native_gbm_scanout::{
                                qemu_replay_after_authenticated_sleep,QemuAuthenticatedWake,
                            };
                            let (staged_epoch,roles,plan)=sleep_retained_pair.take()
                                .ok_or("authenticated wake lacks the pre-sleep SHM scene")?;
                            if staged_epoch!=epoch || vt_live_shm_roles(&state,2,true)?!=roles {
                                return Err("authenticated wake has different live Wayland roles".into());
                            }
                            let fd=owner.duplicate_live_fd()?;
                            // Borrow an immutable snapshot during replay;
                            // no Wayland requests or calloop input dispatch
                            // run in this scope. Keep an explicitly revoked
                            // sentinel installed during the scoped callback.
                            let live=state.direct_gpu_layout.clone();
                            let mut sentinel=NativePresentationGuard::default();
                            sentinel.revoke();
                            let revoked=std::mem::replace(&mut state.native_presentation_guard,sentinel);
                            let wake=qemu_replay_after_authenticated_sleep(
                                fd,&fresh_route,QemuAuthenticatedWake{
                                    gate:&mut sleep_gate,epoch,revoked:&revoked,
                                    topology:std::num::NonZeroU64::MIN,scene:plan,
                                    cache:&recovery,live:&live,
                                },
                                ||session.is_active() && owner.verify_identity().is_ok(),
                                ||{
                                    wait_for_qemu_sleep_capture()?;
                                    read_qemu_wake_credential(channel)
                                },
                                |redraw|{
                                    wait_for_qemu_wake_capture(b'A',"AUTH_SCENE")?;
                                    if std::env::var("MELANIA_QEMU_SLEEP_POST_AUTH_INPUT").as_deref()
                                        ==Ok("YES_DISPOSABLE_QEMU") {
                                        let eligible=||session.is_active() && owner.verify_identity().is_ok();
                                        let target=probe_qemu_authenticated_wake_input(resume_input_context.clone(),
                                            &mut state,&mut display,&roles,&eligible,None,None)?;
                                        probe_qemu_authenticated_wake_redraw(&mut state,&mut display,target,
                                            &roles,eligible,redraw,
                                            melania_native::native_gbm_scanout::QEMU_AUTH_WAKE_STREAM_FRAMES,b'R',"AUTH_REDRAW",None)?;
                                    }
                                    Ok(())
                                },
                            );
                            state.native_presentation_guard=revoked;
                            wake?;
                        } else {
                            let output=u32::from(fresh_route.0.single_active()?.connector);
                            // Only the local gate gets a fresh token. The live
                            // Wayland guard and input lifecycle stay revoked.
                            let protected_lease=sleep_gate.qemu_fresh_protected_lease(
                                epoch,&state.native_presentation_guard,session.is_active(),output)
                                .map_err(|e|format!("wake fresh lease gate failed: {e:?}"))?;
                            println!("MELANIA_NATIVE_SLEEP_FRESH_PROTECTED_LEASE=true");
                            qemu_protect_after_system_sleep(owner.duplicate_live_fd()?,&fresh_route,protected_lease,|receipt|{
                                if !receipt.confirm(&mut sleep_gate)
                                    .map_err(|e|format!("wake protected output gate failed: {e:?}"))?
                                {
                                    return Err("wake protected frame did not cover all outputs".into());
                                }
                                if sleep_gate.allows_ordinary_input() {
                                    return Err("a protected wake frame authorized ordinary input".into());
                                }
                                println!("MELANIA_NATIVE_SLEEP_PROTECTED_RECEIPT_CONSUMED=true");
                                println!("MELANIA_NATIVE_SLEEP_PROTECTED_COVERAGE_WITHOUT_UNLOCK=true");
                                let (staged_epoch,roles,plan)=sleep_retained_pair.take()
                                    .ok_or("protected wake lacks the pre-sleep SHM scene")?;
                                if staged_epoch!=epoch || vt_live_shm_roles(&state,2,true)?!=roles {
                                    return Err("protected wake has different live Wayland roles".into());
                                }
                                {
                                    let cache=recovery.lock().map_err(|_|"wake SHM backing poisoned")?;
                                    cache.validate_live_renderer_replay(&state.direct_gpu_layout,&plan)?;
                                }
                                // The old application scene is retained, not
                                // rendered. Report no pixels or buffer content.
                                println!("MELANIA_NATIVE_SLEEP_PROTECTED_RETAINED_SHM_MATCHED=2");
                                wait_for_qemu_sleep_capture()?;
                                Ok(())
                            })?;
                        }
                        owner.verify_identity()?;
                        owner.release()?;
                        if sleep_gate.allows_ordinary_input() || state.lifecycle.seat_active() ||
                            !state.native_presentation_guard.permanently_revoked() {
                            return Err("protected wake cannot reopen the Wayland session".into());
                        }
                        println!("MELANIA_NATIVE_SLEEP_WAKE_LEASE_REMAINS_REVOKED=true");
                        println!("NATIVE_SESSION_READY=false");
                        std::io::stdout().flush()?;
                        return Ok(());
                    }
                    Msg(SleepDispatch::Failed(error))=>return Err(format!("system sleep: {error}").into()),
                    Closed=>return Err("system sleep authority closed before verified wake".into()),
                    _=>return Err("unexpected system sleep fixture event".into()),
                }
            }
            if sleep_epoch.is_some() {
                // No Wayland admissions, dispatch, frame/IPC or input
                // until a protected lease exists and authentication succeeds.
                continue;
            }
            if sleep_armed && !sleep_ready && qemu_sleep_idle_pair(&state) {
                if qemu_dual_client_protocol && state.qemu_s3_dma_protocol.is_none() {
                    let pre_import=if qemu_dual_pre_dma {
                        let owner=integrated_drm.as_ref().ok_or("pre-S3 DMA-BUF lost DRM owner")?;
                        let path=selected_kms_card.as_deref().ok_or("pre-S3 DMA-BUF lost DRM path")?;
                        let (renderer,formats)=stage_wayland_dmabuf_importer(owner,path,true,false)?;
                        if !formats.contains(&qemu_s3_scoped_peer::fixture_formats()[0]) {
                            return Err("pre-S3 EGL did not admit scoped client format".into());
                        }
                        Some(renderer)
                    } else {None};
                    qemu_s3_start_old_protocol_global(&mut state,pre_import)?;
                    display.flush_clients()?;
                    if qemu_dual_pre_dma {continue;}
                }
                if qemu_dual_pre_dma {
                    state.qemu_s3_dma_protocol.as_mut().ok_or("lost pre-S3 DMA-BUF scope")?
                        .renderer.take();
                    println!("MELANIA_NATIVE_S3_PRE_DMA_RENDERER_RETIRED=true");
                }
                if qemu_x11_sleep_identity {
                    let before=qemu_x11_sleep_identity::capture(&state)?;
                    before.report("BEFORE");
                    if qemu_x11_sleep_replay {
                        verify_live_presentation(&mut state,integrated_drm.as_ref())?;
                        wait_for_qemu_wake_capture(b'X',"X11_PRESLEEP")?;
                        verify_live_presentation(&mut state,integrated_drm.as_ref())?;
                        if !qemu_sleep_idle_pair(&state) ||
                            qemu_x11_sleep_identity::capture(&state)?!=before {
                            return Err("original X11 scene changed across pre-sleep capture".into());
                        }
                    }
                    original_sleep_x11=Some(before);
                }
                sleep_ready=true;
                println!("MELANIA_NATIVE_SLEEP_QUIESCENT_CLIENTS_ARMED=true");
                std::io::stdout().flush()?;
            }
        }
        state.continuous_submission_failure.check()?;
        // The drain re-dispatches seat/udev and validates the real lease
        // before consuming any ACK. Do not process new Wayland work first.
        if state.persistent_stop_pending() {break;}
        if prepared_vt_enabled {
            if state.prepared_vt==PreparedVt::Failed ||
               vt_deadline.is_some_and(|deadline| Instant::now()>=deadline) {
                return Err("prepared VT transition was revoked or timed out".into());
            }
            if prepare_vt.swap(false,Ordering::Relaxed) {
                if state.prepared_vt!=PreparedVt::Armed ||
                   state.continuous_frame_count!=1 || state.frame_callback_count!=1 ||
                   state.continuous_inflight.is_some() ||
                   state.continuous_client_ledger.waiting_len()!=0 ||
                   state.multi_scene.window_count()!=1 ||
                   state.known_window_surfaces.live_count()!=1 {
                    return Err("prepared VT requires an idle client with a verified first SHM frame".into());
                }
                vt_clients=vt_live_shm_roles(&state,retained_slots,false)?;
                integrated_drm.as_ref().ok_or("prepared VT missing old lease")?.live_fd()?;
                state.prepared_vt=PreparedVt::AwaitPause;
                state.native_presentation_guard.revoke();
                revoke_wayland_input_for_lost_seat(&mut state);
                state.render_scheduler.set_seat_active(false);
                state.continuous_redraw.set_seat_active(false);
                resume_input_context.suspend();
                state.continuous_worker.take();
                // Do this on the ORIGINAL active VT, before asking the
                // kernel to switch and libseat to relinquish DRM master.
                integrated_thread.take().ok_or("prepared VT missing old presenter")?.join()
                    .map_err(|_|"prepared VT old presenter panicked")?
                    .map_err(|error|format!("prepared VT rollback failed: {error}"))?;
                let mut owner=integrated_drm.take().ok_or("prepared VT missing old lease after join")?;
                let (_,route)=vt_baseline.as_ref().ok_or("prepared VT has no route baseline")?;
                if read_vt_route(&owner)?!=*route {
                    return Err("prepared VT old route did not fully roll back".into());
                }
                owner.release()?;
                vt_deadline=Some(Instant::now()+Duration::from_secs(30));
                println!("MELANIA_NATIVE_PREPARED_VT_ROLLBACK_RELEASED=true");
                std::io::stdout().flush()?;
            }
            if state.prepared_vt==PreparedVt::IdleRevoked ||
               state.prepared_vt==PreparedVt::PendingRevoked {
                if session.is_active() || state.gpu_watch.revoked() {
                    return Err("idle VT pause did not preserve a quiescent SHM client and stable node".into());
                }
                vt_clients=vt_live_shm_roles(&state,retained_slots,direct_shm_vt)?;
                // The PauseSession callback stopped reads and invalidated
                // tickets. libseat has already acknowledged the VT disable,
                // so the old thread must explicitly report loss of master
                // rather than write or claim a successful rollback.
                let retired=integrated_thread.take().ok_or("idle VT missing old presenter")?.join()
                    .map_err(|_|"idle VT old presenter panicked")?;
                match retired {
                    Err(EmbeddedKmsFailure::DrmMasterRevoked)=>{},
                    Err(error)=>return Err(format!("idle VT refused unexpected presenter error: {error}").into()),
                    Ok(())=>return Err("idle VT old presenter did not attest loss of DRM master".into()),
                }
                let mut owner=integrated_drm.take().ok_or("idle VT missing old lease after join")?;
                owner.verify_identity()?;
                owner.release()?;
                if direct_shm_vt {
                    let cache=recovery.lock().map_err(|_|"SHM VT recovery backing poisoned")?;
                    vt_direct_plan=Some(cache.prepare_renderer_replay(&state.direct_gpu_layout)?);
                    println!("MELANIA_NATIVE_DIRECT_SHM_VT_LOST_MASTER_AND_RETAINED_PLAN=true");
                }
                state.prepared_vt=PreparedVt::Paused;
                vt_deadline=Some(Instant::now()+Duration::from_secs(30));
                if gbm_shm_vt {
                    println!("MELANIA_NATIVE_GBM_SHM_VT_LOST_MASTER_AND_RELEASED=true");
                }
                if pending_vt_loss {
                    println!("MELANIA_NATIVE_PENDING_VT_LOST_MASTER_AND_RELEASED=true");
                } else {
                    println!("MELANIA_NATIVE_IDLE_VT_LOST_MASTER_AND_RELEASED=true");
                }
                std::io::stdout().flush()?;
            }
            if matches!(state.prepared_vt,PreparedVt::AwaitPause|PreparedVt::Paused) {
                // Preserve role and connection objects, without accepting
                // connections, reading commits or delivering anything.
                continue;
            }
            if state.prepared_vt==PreparedVt::Reacquire {
                let (identity,old)=vt_baseline.as_ref().ok_or("prepared VT has no route baseline")?;
                if !session.is_active() || state.gpu_watch.revoked() {
                    return Err("prepared VT activation lacks a live stable seat".into());
                }
                let path=selected_kms_card.as_deref().ok_or("prepared VT missing DRM path")?;
                let owner=OwnedSeatCard::acquire(&mut session,path,Some(*identity))?;
                let new=read_vt_route(&owner)?;
                // Without active-lease rollback, require the kernel to have
                // restored the original framebuffer itself. Never adopt an
                // externally replaced FB as our new rollback baseline.
                if (idle_vt_loss || pending_vt_loss) && new!=*old {
                    return Err("idle VT fresh lease did not find the original kernel framebuffer and route".into());
                }
                melania_native::native_output_probe_plan::verify_vt_output_restore(&old.0,&new.0)?;
                melania_native::native_output_topology::verify_restored_output_timings(&old.1,&new.1)?;
                if vt_live_shm_roles(&state,retained_slots,direct_shm_vt)?!=vt_clients {
                    return Err("VT retained roles changed before opening the new presenter".into());
                }
                if pending_vt_loss {
                    let (surface,buffer)=state.vt_pending_shm.take()
                        .ok_or("pending VT lost the original client buffer")?;
                    if Some(&surface)!=vt_clients.first().map(|(_,role)|role) ||
                       smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok() ||
                       !matches!(state.continuous_client_ledger.stage(surface,buffer),Ok(None)) {
                        return Err("pending VT client buffer cannot be safely resubmitted".into());
                    }
                }
                let staged=stage_embedded_kms(&owner,direct_shm_vt,&recovery,false,direct_shm_vt,None,None)?;
                state.continuous_worker=Some(staged.worker);
                state.direct_gpu_sender=staged.gpu_sender;
                integrated_thread=Some(staged.presenter);
                integrated_drm=Some(owner);
                state.native_presentation_guard.arm_fresh_lease(true)
                    .map_err(|_|"prepared VT cannot arm new presentation epoch")?;
                state.lifecycle.on_session(SessionEvent::ActivateSession);
                state.render_scheduler.set_seat_active(true);
                state.continuous_redraw.set_seat_active(true);
                if direct_shm_vt {
                    let replay=vt_direct_plan.take().ok_or("missing confirmed direct SHM VT scene")?;
                    state.direct_gpu_pending=Some((0,DirectGpuUpdate::ReplayConfirmedShm(replay)));
                }
                state.prepared_vt=PreparedVt::FirstScanout;
                println!("MELANIA_NATIVE_PREPARED_VT_FRESH_ROUTE_VERIFIED=true");
                state.submit_continuous_frame()?;
            }
            if state.prepared_vt==PreparedVt::FirstScanout {
                verify_live_presentation(&mut state,integrated_drm.as_ref())?;
                state.poll_continuous_kms()?;
                if state.continuous_inflight.is_none() {
                    let expected_callbacks=retained_slots+u64::from(pending_vt_loss);
                    if state.continuous_frame_count!=retained_slots+1 ||
                       u64::from(state.frame_callback_count)!=expected_callbacks ||
                       state.continuous_redraw.presented_generation()!=Some(state.multi_scene.layout_generation()) ||
                       vt_live_shm_roles(&state,retained_slots,direct_shm_vt)?!=vt_clients {
                        return Err("prepared VT did not replay the same retained client through real KMS".into());
                    }
                    if direct_shm_vt {
                        // This remains a SHM-only Wayland protocol probe.
                        // Verify the fresh import path after the real KMS
                        // receipt, without publishing any DMA-BUF global.
                        let owner=integrated_drm.as_ref().ok_or("missing fresh VT DRM lease")?;
                        let path=selected_kms_card.as_deref().ok_or("missing fresh VT DRM node")?;
                        let (importer,formats)=stage_wayland_dmabuf_importer(owner,path,true,true)?;
                        drop(importer);
                        verify_live_presentation(&mut state,integrated_drm.as_ref())?;
                        if state.client_dmabuf_global.is_some() || state.client_dmabuf_renderer.is_some() {
                            return Err("SHM-only VT importer probe must not publish DMA-BUF".into());
                        }
                        println!("MELANIA_NATIVE_FRESH_VT_LOCAL_DMABUF_IMPORT=true formats={}",formats.len());
                    }
                    if resume_input_context.resume().is_err() {
                        resume_input_context.suspend();
                        return Err("prepared VT failed to resume libinput after fresh scanout".into());
                    }
                    state.prepared_vt=PreparedVt::Complete;
                    vt_deadline=None;
                    println!("MELANIA_NATIVE_PREPARED_VT_RETAINED_SCANOUT=true");
                    if dual_idle_vt { println!("MELANIA_NATIVE_DUAL_IDLE_VT_RETAINED_XDG_ROLES=2"); }
                    // Flush the replayed callback only after checking the
                    // fresh kernel receipt and the correct live client.
                    display.flush_clients()?;
                    std::io::stdout().flush()?;
                }
                continue;
            }
        }
        if state.native_x11_resize.as_ref().is_some_and(|(_,_,since)|since.elapsed()>=Duration::from_secs(3)) {
            if let Some((surface,_,_))=state.native_x11_resize.take() {
                if let Some(slot)=state.known_window_surfaces.id_of(&surface) {
                    state.window_interaction.cancel_for_key(slot);
                    if state.native_x11_mode_pending.as_ref().is_some_and(|(id,_,_,_)|*id==slot) {
                        state.native_x11_mode_pending=None;
                    }
                    if state.gpu_resize_latest.as_ref().is_some_and(|(id,_,_)|*id==slot) {
                        state.gpu_resize_latest=None;
                    }
                    if let Some(old)=state.direct_gpu_layout.geometry(slot) {
                        if let Some((_,x11))=state.native_x11_roles.iter().find(|(role,_)|role==&surface) {
                            let _=x11.configure(Rectangle::from_loc_and_size(
                                (old.x,old.y),(old.width,old.height)));
                        }
                    }
                }
                eprintln!("MELANIA_NATIVE_X11_RESIZE_TIMEOUT=true");
            }
        }
        // On pause or identity loss, unwind rather than accept stale ACKs:
        // the VM bridge still has no full DRM/GBM re-acquisition.
        verify_live_presentation(&mut state, integrated_drm.as_ref())?;
        // Actual Unix socket acceptance is separate from the Wayland
        // registry roundtrip. Keep PID-gated IME diagnostics anchored to
        // kernel SO_PEERCRED, never an app-supplied name or declared PID.
        if let (Some(portals),Some(package))=(native_portals.as_mut(),package) {
            use native_portal_controller::Progress;
            let portal_now=Instant::now();
            if display_preview {
                if let Some(last)=last_portal_tick {
                    let elapsed=portal_now.saturating_duration_since(last);
                    if elapsed>=Duration::from_millis(250) {
                        println!("MELANIA_NATIVE_INSTALLED_BRIDGE_PORTAL_GAP_MS={}",elapsed.as_millis());
                    }
                }
                last_portal_tick=Some(portal_now);
            }
            match portals.tick(package,&seat_name,socket,portal_now) {
                Progress::ShellMayStart=>{
                    if native_shell_child.is_some() {
                        return Err("duplicate native shell startup authorization".into());
                    }
                    installed_login.ok_or("missing authenticated native shell login check")?(&seat_name)?;
                    let child=shell_source.spawn_role(socket,ShellProcessRole::Panel,installed_scale_control.as_ref().map(|endpoint|endpoint.path()))?;
                    state.native_shell_child_pid=Some(child.pid());
                    println!("MELANIA_NATIVE_PORTALS_READY=true");
                    println!("MELANIA_NATIVE_SHELL_BOOTSTRAP_CHILD_PID={}",child.pid());
                    native_shell_child=Some(child);
                }
                Progress::Retired|Progress::Failed=>{
                    return Err("native portal startup or ownership failed".into());
                }
                Progress::Waiting=>{}
            }
        }
        if let Some(child)=native_shell_child.as_mut() { child.require_alive()?; }
        if let Some(child)=native_desktop_child.as_mut() { child.require_alive()?; }
        if desktop_bootstrap && state.native_shell_bootstrap_painted && native_desktop_child.is_none() {
            installed_login.ok_or("missing authenticated desktop bootstrap login check")?(&seat_name)?;
            let child=shell_source.spawn_role(socket,ShellProcessRole::Desktop,installed_scale_control.as_ref().map(|endpoint|endpoint.path()))?;
            state.native_desktop_child_pid=Some(child.pid());
            println!("MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID={}",child.pid());
            native_desktop_child=Some(child);
        }
        #[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
        if xwayland {
            if let Some(startup)=packaged_x11.as_ref() {
                if startup.result.get()==Some(false) ||
                    (startup.result.get().is_none() && startup.since.elapsed()>Duration::from_secs(8)) {
                    return Err("packaged XWayland failed to establish a live window manager".into());
                }
            } else if state.native_shell_bootstrap_painted && state.native_desktop_bootstrap_painted {
                let package=package.ok_or("missing verified XWayland package profile")?;
                package.check_renderer_seat(&seat_name)?;
                installed_login.ok_or("missing verified XWayland login check")?(&seat_name)?;
                let epoch=state.native_clipboard_epoch().filter(|_| state.persistent_gpu_resize() &&
                    !state.gpu_watch.revoked()).ok_or("packaged XWayland needs an active presentation epoch")?;
                state.native_xwayland_shell=Some(XWaylandShellState::new::<BridgeState>(&handle));
                packaged_x11=Some(start_packaged_xwayland(&handle,events.handle(),epoch)?);
            }
        }
        while let Some(stream)=listener.accept()? {
            let mut kernel_peer_pid=None;
            let mut trusted_ime_socket=false;
            if trusted_ime_pid.is_some()||trusted_lock_pid.is_some()||state.native_shell_child_pid.is_some()||native_portals.is_some() {
                use std::os::fd::AsRawFd;
                let mut credentials=libc::ucred{pid:0,uid:0,gid:0};
                let mut length=std::mem::size_of::<libc::ucred>() as libc::socklen_t;
                let result=unsafe {
                    libc::getsockopt(stream.as_raw_fd(),libc::SOL_SOCKET,
                        libc::SO_PEERCRED,
                        (&mut credentials as *mut libc::ucred).cast(),
                        &mut length)
                };
                if result!=0 || length as usize!=std::mem::size_of::<libc::ucred>() {
                    return Err("Wayland IME guest socket peer credentials unavailable".into());
                }
                kernel_peer_pid=u32::try_from(credentials.pid).ok().filter(|pid|*pid>1);
                if state.native_shell_child_pid.is_some() || native_portals.is_some() {
                    if credentials.uid!=unsafe { libc::geteuid() } {continue;}
                    if installed_renderer && !state.native_desktop_bootstrap_painted {
                        let gtk_peer=native_portals.as_mut().and_then(|p|p.gtk_peer_pid());
                        let exact_panel=state.native_shell_child_pid.is_some() &&
                            kernel_peer_pid==state.native_shell_child_pid;
                        let exact_desktop=state.native_desktop_child_pid.is_some() &&
                            kernel_peer_pid==state.native_desktop_child_pid;
                        let exact_gtk=gtk_peer.is_some() && kernel_peer_pid==gtk_peer;
                        if !(exact_panel||exact_desktop||exact_gtk) {continue;}
                        if exact_gtk {println!("MELANIA_NATIVE_PORTAL_ORDINARY_PEER=true");}
                    }
                    if state.native_start_settings_fixture &&
                        kernel_peer_pid!=state.native_shell_child_pid &&
                        kernel_peer_pid!=state.native_desktop_child_pid {
                        let Some(pid)=kernel_peer_pid else {continue;};
                        if std::fs::read_link(format!("/proc/{pid}/exe")).ok().as_deref()!=
                            Some(std::path::Path::new("/mnt/melania-native-package/melania-settings")) {
                            continue;
                        }
                        println!("MELANIA_NATIVE_START_SETTINGS_KERNEL_PEER={pid}");
                    }
                    if state.native_shell_child_pid.is_some() && kernel_peer_pid==state.native_shell_child_pid {
                        println!("MELANIA_NATIVE_SHELL_BOOTSTRAP_KERNEL_PEER=true");
                    }
                    if state.native_desktop_child_pid.is_some() && kernel_peer_pid==state.native_desktop_child_pid {
                        println!("MELANIA_NATIVE_DESKTOP_BOOTSTRAP_KERNEL_PEER=true");
                    }
                }
                if trusted_lock_pid.is_some(){
                    println!("MELANIA_NATIVE_LOCK_WIRE_PEER_TRUSTED={}",kernel_peer_pid==trusted_lock_pid);
                }
                if trusted_ime_pid.is_some(){
                println!("MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_KERNEL_PID={}",credentials.pid);
                let allowed=kernel_peer_pid.is_some() && kernel_peer_pid==trusted_ime_pid;
                trusted_ime_socket=allowed;
                if allowed {
                    ime_trusted_connections=ime_trusted_connections.saturating_add(1);
                } else {
                    ime_untrusted_connections=ime_untrusted_connections.saturating_add(1);
                }
                println!("MELANIA_NATIVE_IME_WAYLAND_ACCEPTED_TRUSTED_PID={}",allowed);
                }
                let _=std::io::stdout().flush();
            }
            handle.insert_client(stream,Arc::new(BridgeClientState{
                kernel_peer_pid,
                ime_guest_lifecycle:ime_guest_lifecycle.as_ref()
                    .map(|tracker|(Arc::clone(tracker),trusted_ime_socket)),
                ..BridgeClientState::default()
            }))?;
        }
        let phase_started=Instant::now();
        display.dispatch_clients(&mut state)?;
        if display_preview && phase_started.elapsed()>=Duration::from_millis(250) {
            println!("MELANIA_NATIVE_INSTALLED_BRIDGE_SLOW_PHASE=wayland_dispatch elapsed_ms={}",phase_started.elapsed().as_millis());
        }
        state.replay_native_x11_initial_buffers();
        state.continuous_submission_failure.check()?;
        if state.persistent_stop_pending() {break;}
        if trusted_lock_pid.is_some(){
            if state.lock_wire_error{return Err("invalid lock wire request or buffer".into());}
            if state.lock_wire_pending.is_some()&&state.lock_wire_requested_at.is_some_and(|t|t.elapsed()>=Duration::from_secs(8)){
                state.lock_wire_pending.take();display.flush_clients()?;
                return Err("lock wire configure/commit deadline exceeded".into());
            }
            if state.lock_wire_finished_at.is_some_and(|t|t.elapsed()>=Duration::from_secs(3)){
                println!("MELANIA_NATIVE_LOCK_WIRE_REFUSED_NO_SCANOUT=true");
                println!("MELANIA_NATIVE_SESSION_READY=false");
                return Ok(());
            }
        }
        state.poll_explicit_acquires()?;
        // The old USB keyboard/pointer smoke exit predicate does not apply to
        // this real IME probe. Wait for the single kernel-authenticated IME
        // connection and two distinct untrusted peers (editor, intruder) to
        // actually disconnect. This is a lifecycle receipt, NOT text success:
        // the guest also requires real Activate/Done/CommitString/Deactivate
        // and UTF-8 payload markers from the separate Wayland clients.
        if ime_guest_lifecycle.as_ref().is_some_and(|tracker|
            tracker.all_three_disconnected(
                ime_trusted_connections,ime_untrusted_connections
            )) {
            println!("MELANIA_NATIVE_QEMU_IME_THREE_PEER_DISCONNECTS_VERIFIED=true");
            println!("MELANIA_NATIVE_SESSION_READY=false");
            return Ok(());
        }
        // Fail closed if any grouped client withholds XDG ACK or pixels.
        // The previously confirmed retained scene is not repositioned.
        if state.tab_resize_started_at.is_some_and(|start|
            start.elapsed()>=Duration::from_secs(12)) {
            let pending=state.tab_resize_transaction.epoch();
            state.tab_resize_transaction.revoke();
            state.tab_resize_images.clear();
            state.tab_resize_started_at=None;
            eprintln!("MELANIA_NATIVE_COMBINED_TILING_TIMEOUT={pending:?}");
        }
        // The QEMU native IPC socket cannot stall the Wayland/libinput
        // thread while a peer waits to send EOF or read a large LIST reply.
        if let Some((listener,_cleanup))=&control_listener {
            control_poller.pump(listener,|request|state.control_command(request))?;
        }
        // Even a missing worker must not hide an error raised in an IPC,
        // input, or delayed explicit-acquire commit callback.
        state.continuous_submission_failure.check()?;
        if state.persistent_stop_pending() {break;}
        if state.async_kms_mode && state.async_stream.is_some() {
            state.poll_async_kms()?;
        }
        if let Some(rx)=multi_mode_rx.as_ref() {
            match rx.try_recv() {
                Ok(LiveMultiModeEvent::Preview(notice))=>{
                    multi_mode_bridge.apply(&mut state,&notice)?;
                    display.flush_clients()?;
                    notice.observed.try_send(()).map_err(|_|"expired Wayland mode notice acknowledgement")?;
                }
                Ok(LiveMultiModeEvent::Withdrawal(notice))=>{
                    // Use the same live owned card, with an independent
                    // readback first. The retained repaint is NOT a frame
                    // callback for either original client surface.
                    let owner=integrated_drm.as_ref().ok_or("preview survivor has no original live card")?;
                    multi_mode_bridge.apply_withdrawal(&mut state,&notice,owner)?;
                    display.flush_clients()?;
                    notice.observed.try_send(()).map_err(|_|"expired Wayland survivor acknowledgement")?;
                }
                Ok(LiveMultiModeEvent::SelectedRefresh(notice))=>{
                    let revision=multi_mode_bridge.isolated_refresh_routing
                        .ok_or("selected refresh arrived on a geometry-only bridge")?;
                    let live=state.native_presentation_guard.ticket(state.lifecycle.seat_active());
                    let ack=state.presented_output_membership.publish_selected_refresh(
                        &notice.publication,live,revision)?;
                    display.flush_clients()?;
                    notice.observed.try_send(ack).map_err(|_|"selected refresh publication acknowledgment expired")?;
                }
                Ok(LiveMultiModeEvent::InstalledWithdrawalAdmission{before,key,discarded_trial,last,observed})=>{
                    if !display_preview || mixed_scale_fixture || (xwayland && !state.installed_x11_topology_experiment) ||
                        installed_withdrawal_plan.is_some() || installed_withdrawal_admission.is_some() ||
                        installed_scale_pending_notice.is_some() || installed_refresh_control.is_some() ||
                        !installed_withdrawal_scope_matches(&state,installed_scale_choice.as_ref(),
                            installed_scale_pinned_roles.as_ref(),installed_scale_requested,
                            installed_scale_restore_requested || installed_scale_keep_sent || installed_scale_keep.is_some(),
                            installed_scale_generations,key,discarded_trial) ||
                        installed_orientation_epoch!=Some(melania_native::native_mode_preview::ModePreviewEpoch{
                            presentation:before,routing_revision:key.previous_routing}) ||
                        (state.installed_scale_last_frame!=Some(last) &&
                            !state.installed_withdrawal_shell_drain.as_ref().is_some_and(|drain|
                                drain.identity()==last && drain.rendered.is_none()) &&
                            !state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|
                                drain.identity()==last && drain.rendered.is_none())) ||
                        (state.continuous_inflight.is_some() &&
                            !state.installed_withdrawal_shell_drain.as_ref().is_some_and(|drain|
                                drain.identity()==last && drain.rendered.is_none()) &&
                            !state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|
                                drain.identity()==last && drain.rendered.is_none())) ||
                        state.continuous_pending.is_some() || state.direct_gpu_pending.is_some() ||
                        (!state.direct_gpu_clients.is_idle() &&
                            !state.installed_scale_deferred_shm_is_safe() &&
                            !state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|
                                drain.identity()==last && drain.rendered.is_none())) {
                        return Err("unsettled, foreign or unsolicited installed withdrawal admission".into());
                    }
                    // If the renderer observed the physical disconnect first,
                    // park immediately, but wait for the real same-card udev
                    // notification before granting the quarantined admission.
                    state.installed_scale_frame_fence=true;
                    state.installed_withdrawal_parked=true;
                    installed_withdrawal_admission=Some((before,key,discarded_trial,last,observed,Instant::now()));
                }
                Ok(LiveMultiModeEvent::InstalledWithdrawalScene(notice))=>{
                    if !display_preview || mixed_scale_fixture || (xwayland && !state.installed_x11_topology_experiment) ||
                        installed_withdrawal_admission.is_some() ||
                        installed_withdrawal_discarded_trial!=notice.discarded_trial ||
                        installed_orientation_epoch.is_none_or(|epoch|epoch.presentation!=notice.before) {
                        return Err("installed survivor arrived on an unrelated display controller".into());
                    }
                    let plan=installed_withdrawal_plan.take().ok_or("withdrawal scene has no quarantined admission")?;
                    let owner=integrated_drm.as_ref().ok_or("installed withdrawal lost original owned card")?;
                    let card_path=selected_kms_card.as_deref().ok_or("installed withdrawal has no known original card path")?;
                    let returning_template=installed_scale_pinned_roles.as_ref().map(|saved|saved.original.layout.projections())
                        .unwrap_or_else(||plan.original.layout.projections()).iter()
                        .find(|projection|projection.native_head().id==plan.key.removed).copied()
                        .ok_or("withdrawal lost original reconnect projection")?;
                    let old_mode=state.presented_output_membership.registered_output(plan.key.removed)
                        .and_then(|output|output.current_mode()).ok_or("withdrawal lost original returning wl_output mode")?;
                    let published_mode=melania_native::outputs::ExactModeKey{
                        width:u16::try_from(old_mode.size.w)?,height:u16::try_from(old_mode.size.h)?,
                        refresh_millihz:u32::try_from(old_mode.refresh)?,
                    };
                    let returning_mode=if let Some(saved)=installed_scale_pinned_roles.as_ref() {
                        let original=saved.policy.original_raw_mode(plan.key.removed)
                            .ok_or("withdrawal lost original verified raw mode of disappearing trial")?;
                        melania_native::outputs::exact_mode_key(&original.0)
                            .ok_or("withdrawal original returning timing invalid")?
                    } else {published_mode};
                    if (u32::from(returning_mode.width),u32::from(returning_mode.height))!=
                        (returning_template.native_head().physical_width,returning_template.native_head().physical_height) {
                        return Err("withdrawal reconnect seed raw mode differs from original projection".into());
                    }
                    let token=publish_installed_withdrawal_bridge(&mut state,&mut multi_mode_bridge,&notice,owner,card_path,plan)?;
                    let (routes,timings)=read_seat_route(owner)?;
                    let survivor=routes.single_active()?;
                    let [survivor_timing]=timings.as_slice() else {return Err("withdrawal lost actual survivor timing".into());};
                    if u32::from(survivor.connector)!=notice.key.survivor || survivor.crtc!=survivor_timing.crtc ||
                        state.presented_output_membership.registered_output(notice.key.removed).is_some() ||
                        installed_reconnect_seed.is_some() {
                        return Err("withdrawal did not establish exact original reconnect seed".into());
                    }
                    installed_reconnect_seed=Some(InstalledReconnectBridgeSeed{
                        before:token,routing:notice.proof.routing_revision(),returning:returning_template,
                        returning_mode,survivor,survivor_timing:*survivor_timing,
                    });
                    state.installed_reconnect_eligible=true;
                    display.flush_clients()?;
                    notice.observed.try_send(token).map_err(|_|"withdrawal survivor token was not consumed")?;
                    if let Some(discarded)=installed_withdrawal_discarded_trial.take() {
                        installed_scale_pinned_roles.take().ok_or("withdrawal lost retired preview")?;
                        installed_scale_requested=false;
                        installed_scale_restore_requested=false;
                        installed_scale_keep_sent=false;
                        installed_scale_keep=None;
                        installed_scale_choice=None;
                        installed_orientation_prepared=None;
                        installed_scale_recovery=Default::default();
                        installed_scale_recovery.restored(Instant::now(),installed_layer_reflow_pending(&state));
                        println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_PREVIEW_RETIRED generation={discarded}");
                    }
                    installed_scale_generations.advance().ok_or("withdrawal bridge generation exhausted")?;
                    installed_orientation_epoch=None;
                    installed_orientation_catalog=None;
                    installed_withdrawal_pending_since=None;
                    state.installed_withdrawal_parked=false;
                    state.installed_scale_frame_fence=false;
                    state.installed_scale_last_frame=None;
                    state.submit_continuous_frame()?;
                }
                Ok(LiveMultiModeEvent::InstalledReconnectAdmission{before,key,last,returning,observed})=>{
                    if !display_preview || mixed_scale_fixture || (xwayland && !state.installed_x11_topology_experiment) ||
                        !state.installed_reconnect_eligible || installed_reconnect_plan.is_some() ||
                        installed_reconnect_admission.is_some() || installed_withdrawal_plan.is_some() ||
                        installed_withdrawal_admission.is_some() ||
                        installed_scale_requested || installed_scale_choice.is_some() ||
                        installed_scale_pinned_roles.is_some() || installed_refresh_control.is_some() ||
                        installed_scale_pending_notice.is_some() || key.generation!=installed_scale_generations.candidate() ||
                        installed_reconnect_seed.as_ref().is_none_or(|seed|seed.before!=before ||
                            seed.routing!=key.previous_routing || seed.returning!=returning ||
                            key.returning!=seed.returning.native_head().id || key.survivor!=u32::from(seed.survivor.connector)) ||
                        state.installed_scale_last_frame!=Some(last) ||
                        state.continuous_inflight.is_some() || state.continuous_pending.is_some() ||
                        state.direct_gpu_pending.is_some() || !state.direct_gpu_clients.is_idle() {
                        return Err("unsettled, foreign or unsolicited installed reconnect admission".into());
                    }
                    state.installed_scale_frame_fence=true;
                    state.installed_withdrawal_parked=true;
                    installed_reconnect_admission=Some((before,key,last,returning,observed,Instant::now()));
                }
                Ok(LiveMultiModeEvent::InstalledReconnectScene(notice))=>{
                    if !display_preview || mixed_scale_fixture || (xwayland && !state.installed_x11_topology_experiment) || !state.installed_reconnect_eligible ||
                        installed_reconnect_admission.is_some() || installed_withdrawal_admission.is_some() ||
                        installed_reconnect_seed.as_ref().is_none_or(|seed|seed.before!=notice.before ||
                            seed.routing!=notice.key.previous_routing || seed.returning.native_head().id!=notice.key.returning) {
                        return Err("installed reconnect scene arrived on an unrelated display controller".into());
                    }
                    let plan=installed_reconnect_plan.take().ok_or("reconnect scene has no quarantined admission")?;
                    let owner=integrated_drm.as_ref().ok_or("reconnect lost original owned card")?;
                    let card_path=selected_kms_card.as_deref().ok_or("reconnect lacks original known card path")?;
                    let token=publish_installed_reconnect_bridge(&mut state,&mut multi_mode_bridge,&notice,owner,card_path,plan)?;
                    display.flush_clients()?;
                    notice.observed.try_send(token).map_err(|_|"reconnect successor token was not consumed")?;
                    installed_reconnect_seed.take();
                    state.installed_reconnect_eligible=false;
                    installed_scale_generations.advance().ok_or("reconnect bridge generation exhausted")?;
                    installed_orientation_epoch=Some(melania_native::native_mode_preview::ModePreviewEpoch{
                        presentation:token,routing_revision:notice.proof.routing_revision()});
                    installed_orientation_catalog=None;
                    installed_withdrawal_pending_since=None;
                    state.installed_withdrawal_parked=false;
                    state.installed_scale_frame_fence=false;
                    state.installed_scale_last_frame=None;
                    state.submit_continuous_frame()?;
                }
                Ok(LiveMultiModeEvent::InstalledRefresh(notice))=>{
                    use std::os::fd::AsFd;
                    let expected_generation=if notice.restored {installed_scale_generations.restoration()}else{installed_scale_generations.candidate()};
                    if !display_preview || notice.generation!=expected_generation ||
                        !state.installed_scale_frame_fence || !installed_scale_requested ||
                        state.continuous_inflight.is_some() || state.direct_gpu_pending.is_some() ||
                        !state.installed_scale_deferred_shm_is_safe() {
                        return Err("installed refresh notice crossed an active ordinary frame".into());
                    }
                    let Some(InstalledGeometrySelection::Refresh{choice,catalog})=installed_scale_choice.as_ref()
                        else {return Err("installed refresh event lacks selected catalog".into());};
                    let prepared=installed_refresh_prepared.as_ref().ok_or("installed refresh lost original scene proof")?;
                    let current=state.verified_shm_outputs.as_ref().ok_or("installed refresh lost original layout")?;
                    let active=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                        .ok_or("installed refresh lost active presentation")?;
                    let epoch=installed_orientation_epoch.filter(|epoch|epoch.presentation==active)
                        .ok_or("installed refresh lost original acquisition")?;
                    if prepared.roles!=installed_refresh_roles(&state)? || prepared.layout!=state.direct_gpu_layout ||
                        !notice.publication.matches_installed_refresh(&prepared.prepared,epoch,
                            installed_scale_generations.candidate(),notice.restored) ||
                        notice.restored!=installed_refresh_control.is_some() ||
                        installed_refresh_control.as_ref().is_some_and(|control|!Arc::ptr_eq(control,&notice.control)) {
                        return Err("installed refresh selected event, scope or retained roles changed".into());
                    }
                    let owner=integrated_drm.as_ref().ok_or("installed refresh lost original DRM owner")?;
                    let fd=owner.live_fd()?;
                    catalog.verify_refresh_readback(fd.as_fd(),Some(epoch),&current.layout,*choice,notice.restored,||{
                        if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(active) {
                            return Err("installed refresh lost original live presentation".into());
                        }
                        owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                    })?;
                    let ack=state.presented_output_membership.publish_selected_refresh(
                        &notice.publication,Some(active),epoch.routing_revision)?;
                    if !notice.restored {installed_refresh_control=Some(Arc::clone(&notice.control));}
                    display.flush_clients()?;
                    notice.observed.try_send(ack).map_err(|_|"installed refresh bridge acknowledgment expired")?;
                    println!("MELANIA_NATIVE_INSTALLED_REFRESH_WAYLAND_PUBLISHED generation={} restored={} connector={} refresh_millihz={}",
                        notice.generation,notice.restored,choice.connector,
                        if notice.restored {prepared.prepared.original.refresh_millihz}else{prepared.prepared.candidate.refresh_millihz});
                }
                Ok(LiveMultiModeEvent::InstalledRefreshReady{control,generation})=>{
                    if generation!=installed_scale_generations.candidate() || !state.installed_scale_frame_fence ||
                        !installed_refresh_control.as_ref().is_some_and(|active|Arc::ptr_eq(active,&control)) {
                        return Err("installed refresh ready receipt replaced the original transaction".into());
                    }
                    state.installed_scale_frame_fence=false;
                    state.submit_continuous_frame()?;
                }
                Ok(LiveMultiModeEvent::InstalledRefreshSettled{control,generation,restored})=>{
                    use std::os::fd::AsFd;
                    let expected_generation=if restored {installed_scale_generations.restoration()}else{installed_scale_generations.candidate()};
                    if generation!=expected_generation || !state.installed_scale_frame_fence ||
                        !installed_refresh_control.as_ref().is_some_and(|active|Arc::ptr_eq(active,&control)) ||
                        !state.installed_scale_deferred_shm_is_safe() {
                        return Err("installed refresh settlement replaced the original transaction".into());
                    }
                    let Some(InstalledGeometrySelection::Refresh{choice,catalog})=installed_scale_choice.as_ref()
                        else {return Err("installed refresh settlement lost catalog choice".into());};
                    let prepared=installed_refresh_prepared.as_ref().ok_or("installed refresh settlement lost scene")?;
                    if prepared.roles!=installed_refresh_roles(&state)? || prepared.layout!=state.direct_gpu_layout {
                        return Err("installed refresh settlement changed original roles".into());
                    }
                    let active=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                        .ok_or("installed refresh lost active presentation")?;
                    let epoch=installed_orientation_epoch.filter(|epoch|epoch.presentation==active)
                        .ok_or("installed refresh lost original acquisition")?;
                    let current=state.verified_shm_outputs.as_ref().ok_or("installed refresh lost layout")?;
                    let owner=integrated_drm.as_ref().ok_or("installed refresh lost DRM owner")?;
                    let fd=owner.live_fd()?;
                    catalog.verify_refresh_readback(fd.as_fd(),Some(epoch),&current.layout,*choice,restored,||{
                        if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(active) {
                            return Err("installed refresh lost live presentation".into());
                        }
                        owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                    })?;
                    // Raw timing changed even though no logical rectangle
                    // changed. Refresh the exact retained shell bindings
                    // to the next published catalog revision atomically.
                    let mut next=current.layout.clone();
                    next.invalidate_timing_revision();
                    let bindings=state.retained_panel_probe.iter().enumerate().filter_map(|(index,role)|role.as_ref().map(|role|(index,role)))
                        .map(|(index,role)|Ok::<_,Box<dyn Error>>((index,role.binding.stage_unchanged_output_revision(
                            &state.presented_output_membership,&current.layout,&next)?)))
                        .collect::<Result<Vec<_>,_>>()?;
                    for (index,binding) in bindings {
                        state.retained_panel_probe[index].as_mut().expect("verified retained shell binding").binding=binding;
                    }
                    state.verified_shm_outputs.as_mut().expect("verified original output layout").layout=next;
                    installed_scale_generations.advance().ok_or("installed refresh generation exhausted")?;
                    installed_scale_requested=false;
                    installed_scale_restore_requested=false;
                    installed_scale_keep_sent=false;
                    installed_scale_choice=None;
                    installed_orientation_catalog=None;
                    installed_refresh_prepared=None;
                    installed_refresh_control=None;
                    installed_scale_keep=None;
                    state.installed_scale_last_frame=None;
                    state.installed_scale_frame_fence=false;
                    state.submit_continuous_frame()?;
                }
                Ok(LiveMultiModeEvent::InstalledScale(notice))=>{
                    if !display_preview {
                        return Err("installed scale witness on a non-installed preview lane".into());
                    }
                    if installed_scale_pending_notice.replace(notice).is_some() {
                        return Err("overlapping installed scale scene receipts".into());
                    }
                }
                Err(std::sync::mpsc::TryRecvError::Disconnected) if multi_mode_bridge.saved.is_some() ||
                    installed_scale_requested || installed_scale_pinned_roles.is_some() || installed_scale_pending_notice.is_some() ||
                    installed_withdrawal_plan.is_some() || installed_withdrawal_admission.is_some() ||
                    installed_reconnect_plan.is_some() || installed_reconnect_admission.is_some() ||
                    state.gpu_watch.connector_reprobe_pending().is_some()=>{
                    return Err("native multihead mode worker vanished before Wayland restore".into());
                }
                Err(std::sync::mpsc::TryRecvError::Empty|std::sync::mpsc::TryRecvError::Disconnected)=>{},
            }
        }
        if let Some(udev)=state.gpu_watch.connector_reprobe_pending() {
            let since=*installed_withdrawal_pending_since.get_or_insert_with(Instant::now);
            if since.elapsed()>=Duration::from_secs(8) {
                state.gpu_watch.fail_connector_reprobe(udev);
                state.native_presentation_guard.revoke();
                return Err("installed connector reprobe did not publish its verified survivor before deadline".into());
            }
            if let Some((before,key,discarded_trial,last,observed,received))=installed_withdrawal_admission.take() {
                if received.elapsed()<Duration::from_secs(4) &&
                    (state.installed_withdrawal_shell_drain.as_ref().is_some_and(|drain|
                        drain.identity()==last && drain.rendered.is_none()) ||
                     state.installed_withdrawal_app_drain.as_ref().is_some_and(|drain|
                        drain.identity()==last && drain.rendered.is_none())) {
                    installed_withdrawal_admission=Some((before,key,discarded_trial,last,observed,received));
                } else {
                if received.elapsed()>=Duration::from_secs(4) ||
                    state.installed_scale_last_frame!=Some(last) || installed_refresh_control.is_some() ||
                    !installed_withdrawal_scope_matches(&state,installed_scale_choice.as_ref(),
                        installed_scale_pinned_roles.as_ref(),installed_scale_requested,
                        installed_scale_restore_requested || installed_scale_keep_sent || installed_scale_keep.is_some(),
                        installed_scale_generations,key,discarded_trial) {
                    return Err("installed connector admission lost its original settled frame".into());
                }
                let owner=integrated_drm.as_ref().ok_or("withdrawal admission lost original owned card")?;
                let card_path=selected_kms_card.as_deref().ok_or("withdrawal admission lost original card path")?;
                melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                    card_path,owner.live_fd()?,Some(owner.identity()))?;
                let restore_survivor=if discarded_trial.is_some() && installed_scale_choice.as_ref().is_some_and(|choice|choice.connector()==key.survivor) {
                    let saved=installed_scale_pinned_roles.as_ref().ok_or("withdrawal lost original selected-survivor trial")?;
                    Some(saved.original.layout.projections().iter().find(|projection|projection.native_head().id==key.survivor)
                        .copied().ok_or("withdrawal lost original surviving projection")?)
                } else {None};
                let restore_raw=if discarded_trial.is_some() && installed_scale_choice.as_ref().is_some_and(|choice|
                    choice.connector()==key.survivor && matches!(choice,InstalledGeometrySelection::Resolution{..})) {
                    let saved=installed_scale_pinned_roles.as_ref().ok_or("withdrawal lost original selected-survivor raw trial")?;
                    Some(saved.policy.original_raw_mode(key.survivor).ok_or("withdrawal lost original surviving raw timing")?)
                } else {None};
                let (plan,roles)=prepare_installed_withdrawal_bridge(&mut state,before,key,udev,restore_survivor,restore_raw)?;
                if installed_withdrawal_plan.replace(plan).is_some() {
                    return Err("overlapping installed connector quarantines".into());
                }
                installed_withdrawal_discarded_trial=discarded_trial;
                observed.try_send(roles).map_err(|_|"withdrawal renderer did not receive admitted original layer plan")?;
                println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_ADMITTED survivor={} removed={}",key.survivor,key.removed);
                }
            }
            if let Some((before,key,last,returning,observed,received))=installed_reconnect_admission.take() {
                let seed=installed_reconnect_seed.as_ref().ok_or("reconnect lost original returning template")?;
                if received.elapsed()>=Duration::from_secs(4) ||
                    state.installed_scale_last_frame!=Some(last) ||
                    installed_scale_requested || installed_scale_choice.is_some() ||
                    installed_withdrawal_plan.is_some() || installed_withdrawal_admission.is_some() ||
                    installed_scale_pinned_roles.is_some() || installed_refresh_control.is_some() ||
                    seed.returning!=returning {
                    return Err("reconnect admission lost the settled surviving frame".into());
                }
                let owner=integrated_drm.as_ref().ok_or("reconnect admission lost original owned card")?;
                let card_path=selected_kms_card.as_deref().ok_or("reconnect admission lost original card path")?;
                melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                    card_path,owner.live_fd()?,Some(owner.identity()))?;
                let plan=prepare_installed_reconnect_bridge(&mut state,owner,seed,before,key,udev)?;
                if installed_reconnect_plan.replace(plan).is_some() {
                    return Err("overlapping installed reconnect quarantines".into());
                }
                observed.try_send(()).map_err(|_|"reconnect renderer did not receive admitted original scene")?;
                println!("MELANIA_NATIVE_INSTALLED_RECONNECT_BRIDGE_ADMITTED survivor={} returning={}",key.survivor,key.returning);
            }
        } else if installed_withdrawal_admission.as_ref().is_some_and(|(_,_,_,_,_,received)|
            received.elapsed()>=Duration::from_secs(4)) || installed_reconnect_admission.as_ref().is_some_and(|(_,_,_,_,_,received)|
                received.elapsed()>=Duration::from_secs(4)) {
            return Err("installed withdrawal lacked real same-card udev notification".into());
        }
        if let Some((rx,route,initial_timing))=mode_roundtrip_rx.as_ref() {
            use melania_native::native_mode_preview::{ModeTransitionNotice,OutputOrientation};
            use std::sync::mpsc::TryRecvError;
            let ticket=state.native_presentation_guard.ticket(state.lifecycle.seat_active());
            match rx.try_recv() {
                Ok(ModeTransitionNotice::Candidate{epoch,before,visible,restore_fb,layout})=>{
                    let key=melania_native::outputs::exact_mode_key(&visible.timing)
                        .ok_or("invalid live candidate receipt timing")?;
                    if restored_mode_seen || published_mode_candidate.is_some() ||
                        ticket!=Some(epoch) || before.route!=*route || visible.route!=*route ||
                        before.timing!=*initial_timing || visible.orientation!=OutputOrientation::Normal ||
                        before.orientation!=OutputOrientation::Normal ||
                        before.framebuffer==0 || visible.framebuffer==0 || before.framebuffer==visible.framebuffer ||
                        restore_fb==0 || restore_fb==before.framebuffer || restore_fb==visible.framebuffer ||
                        (key.width,key.height)!=(1024,768) {
                        return Err("stale or inexact live candidate receipt".into());
                    }
                    // Experiment shows wl_output while the DRM mode really
                    // is active. Worker still holds the ordinary frame 2
                    // ACK; interactive layout changes are a separate step.
                    let role=state.known_window_surfaces.get(2).cloned()
                        .ok_or("missing inflight B surface for candidate")?;
                    if state.continuous_frame_count!=1 ||
                        state.continuous_presentation_token!=Some(epoch) ||
                        state.continuous_inflight.as_ref().is_none_or(|(_,clients,_)|
                            !clients.iter().any(|(surface,_)|surface==&role)) {
                        return Err("candidate receipt without a matching in-flight B frame".into());
                    }
                    let viewport=melania_native::retained_gpu_layout::GpuViewport::new(
                        i32::from(key.width),i32::from(key.height))?;
                    let expected=state.direct_gpu_layout.stage_viewport(viewport)?;
                    if candidate_layouts.is_some() || expected!=layout ||
                        layout.bottom_to_top().count()!=2 {
                        return Err("candidate hit-test layout differs from rendered scene".into());
                    }
                    // Protect the older callback from being accidentally
                    // attached to the new commit on this same surface.
                    let mut callbacks=with_states(&role,|states|{
                        std::mem::take(&mut states.cached_state.get::<SurfaceAttributes>()
                            .current().frame_callbacks)
                    });
                    if callbacks.len()!=1 {return Err("missing single ordinary B callback".into());}
                    parked_callback=callbacks.pop().map(|callback|(role,callback));
                    let original=std::mem::replace(&mut state.direct_gpu_layout,expected);
                    candidate_layouts=Some((original,layout));
                    state.pointer_position=viewport.clamp_pointer(
                        state.pointer_position.x,state.pointer_position.y).into();
                    println!("MELANIA_NATIVE_CANDIDATE_INPUT_VIEWPORT=1024x768 windows=2");
                    state.output.change_current_state(Some(Mode{
                        size:(i32::from(key.width),i32::from(key.height)).into(),
                        refresh:i32::try_from(key.refresh_millihz)?,
                    }),None,None,None);
                    state.candidate_copy=Some((epoch,candidate_tx.take()
                        .ok_or("missing one-use candidate commit lane")?));
                    published_mode_candidate=Some((before,visible,restore_fb));
                    println!("MELANIA_NATIVE_WAYLAND_LIVE_MODE=1024x768 refresh_millihz={}",key.refresh_millihz);
                }
                Ok(ModeTransitionNotice::ClientPresented{epoch,visible,observed})=>{
                    let (before,announced,restore_fb)=published_mode_candidate
                        .ok_or("candidate client presentation before mode announcement")?;
                    let (commit_epoch,role,callback)=state.candidate_callback.take()
                        .ok_or("candidate presentation without a committed callback")?;
                    if restored_mode_seen || candidate_presented.is_some() ||
                        state.candidate_observed.is_some() || ticket!=Some(epoch) ||
                        commit_epoch!=epoch || state.continuous_presentation_token!=Some(epoch) ||
                        visible.route!=*route || visible.orientation!=announced.orientation ||
                        visible.timing!=announced.timing || visible.framebuffer==0 ||
                        visible.framebuffer==announced.framebuffer || visible.framebuffer==before.framebuffer ||
                        visible.framebuffer==restore_fb ||
                        state.known_window_surfaces.get(2)!=Some(&role) || !callback.is_alive() {
                        return Err("stale or inexact candidate client presentation".into());
                    }
                    state.candidate_observed=Some((epoch,role,observed));
                    candidate_presented=Some(visible);
                    callback.done(24);
                    println!("MELANIA_NATIVE_WAYLAND_CANDIDATE_FRAME_CALLBACK=true");
                }
                Ok(ModeTransitionNotice::Restored(receipt))=>{
                    let (before,announced,restore_fb)=published_mode_candidate
                        .ok_or("restoration without an announced candidate")?;
                    if restored_mode_seen || state.candidate_copy.is_some() ||
                        state.candidate_observed.is_some() ||
                        (before,announced)!=(receipt.before,receipt.continued) ||
                        candidate_presented!=Some(receipt.repainted) ||
                        !receipt.matches_session(ticket,*route,initial_timing,restore_fb) {
                        return Err("stale or inexact retained mode restoration receipt".into());
                    }
                    let (role,callback)=parked_callback.take()
                        .ok_or("missing ordinary callback after restore")?;
                    if state.known_window_surfaces.get(2)!=Some(&role) || !callback.is_alive() {
                        return Err("ordinary callback role lost before restore".into());
                    }
                    with_states(&role,|states|{
                        let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                        let callbacks=&mut attrs.current().frame_callbacks;
                        if !callbacks.is_empty() {return Err("unexpected B callback before restore");}
                        callbacks.push(callback);
                        Ok(())
                    })?;
                    let (original,expected)=candidate_layouts.take()
                        .ok_or("missing independently verified candidate viewport")?;
                    if state.direct_gpu_layout!=expected {
                        return Err("candidate scene changed without a confirmed layout transaction".into());
                    }
                    state.direct_gpu_layout=original;
                    let old_viewport=state.direct_gpu_layout.viewport();
                    state.pointer_position=old_viewport.clamp_pointer(
                        state.pointer_position.x,state.pointer_position.y).into();
                    println!("MELANIA_NATIVE_RESTORED_INPUT_VIEWPORT=1280x800 windows=2");
                    state.output.change_current_state(Some(advertised_mode),None,None,None);
                    restored_mode_seen=true;
                    println!("MELANIA_NATIVE_WAYLAND_LIVE_MODE_RESTORED=1280x800 refresh_millihz={}",advertised_mode.refresh);
                    println!("MELANIA_NATIVE_WAYLAND_RETAINED_MODE_RECEIPT=true");
                }
                Err(TryRecvError::Empty)=>{},
                Err(TryRecvError::Disconnected) if restored_mode_seen=>{},
                Err(TryRecvError::Disconnected)=>return Err("lost retained mode receipt channel".into()),
            }
        }
        // In the explicit fixture the render worker waits for the real
        // client to observe the candidate during frame 2. Queue the verified
        // restored wl_output before allowing that frame callback to be sent.
        let waiting_for_mode_restore=mode_roundtrip &&
            state.continuous_frame_count==1 && !restored_mode_seen;
        if let Some(app)=race_kind.filter(|_|installed_race_hold.is_none() &&
            !state.installed_scale_frame_fence && state.gpu_watch.connector_reprobe_pending().is_none()) {
            use std::os::unix::fs::MetadataExt;
            let file=if app {"withdrawal-app-race"}else{"withdrawal-shell-race"};
            let witness=std::path::Path::new("/run/melania-native-login").join(file);
            let value=if app {"installed-withdrawal-app-race\n"}else{"installed-withdrawal-shell-race\n"};
            if witness.symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o777==0o444) &&
                std::fs::read_to_string(witness).ok().as_deref()==Some(value) {
                let candidate=if app {
                    installed_withdrawal_app_candidate(&state).map(|d|(d.identity(),d.planned.ticket.sequence,d.slot))
                }else {
                    installed_withdrawal_shell_candidate(&state).map(|d|(d.identity(),d.planned.ticket.sequence,d.slot))
                };
                if let Some((frame,sequence,slot))=candidate {
                    installed_race_hold=Some((frame,Instant::now()));
                    if app {println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_RACE_HELD sequence={sequence} slot={slot}");}
                    else {println!("MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SHELL_RACE_HELD sequence={sequence} slot={slot}");}
                }
            }
        }
        let hold_race_receipt=installed_race_hold.is_some_and(|(frame,_)|{
            let same=if race_kind==Some(true) {
                state.continuous_inflight.as_ref().is_some_and(|(planned,_,_)|
                    melania_native::native_frame_order::FrameIdentity::new(
                        planned.ticket.epoch,planned.ticket.sequence,planned.generation)==frame)
            } else {
                state.retained_ticket.is_some_and(|(_,_,planned)|
                    melania_native::native_frame_order::FrameIdentity::new(
                        planned.ticket.epoch,planned.ticket.sequence,planned.generation)==frame)
            };
            same && state.gpu_watch.connector_reprobe_pending().is_none()
        });
        if hold_race_receipt && installed_race_hold.is_some_and(|(_,since)|since.elapsed()>=Duration::from_secs(8)) {
            return Err("disposable withdrawal race did not observe a real same-card change".into());
        }
        // Withdrawal and reconnect quarantine both intentionally retire
        // their predecessor normal token. The ordinary ACK lane is empty
        // and must stay closed until the independent new scanout receipt.
        let topology_quarantined=(installed_withdrawal_plan.is_some() || installed_reconnect_plan.is_some()) &&
            state.installed_withdrawal_parked && state.gpu_watch.connector_reprobe_pending().is_some();
        if topology_quarantined &&
            (state.continuous_inflight.is_some() || state.continuous_pending.is_some() ||
             state.continuous_presentation_token.is_some() || state.retained_ticket.is_some() ||
             state.direct_gpu_pending.is_some() || state.native_presentation_guard.ticket(state.lifecycle.seat_active()).is_some()) {
            return Err("ordinary frame or presentation token crossed connector quarantine".into());
        }
        if state.continuous_kms_mode && state.continuous_worker.is_some() &&
            !waiting_for_mode_restore && !hold_race_receipt && !topology_quarantined {
            state.poll_continuous_kms()?;
        }
        // Exact disposable root witness for a settled ordinary or
        // live-preview boundary. This does not authorize a topology
        // mutation and is absent on normal sessions. The host must still
        // perform the actual unplug/replug and prove real connector state.
        if display_preview && !mixed_scale_fixture && (!xwayland || state.installed_x11_topology_experiment) &&
            !state.installed_scale_frame_fence && fixture_topology_boundary_settled(&state) &&
            installed_withdrawal_admission.is_none() && installed_withdrawal_plan.is_none() &&
            installed_reconnect_admission.is_none() && installed_reconnect_plan.is_none() &&
            state.gpu_watch.connector_reprobe_pending().is_none() {
            use std::os::unix::fs::MetadataExt;
            let root=std::path::Path::new("/run/melania-native-login");
            let profile=std::path::Path::new("/mnt/melania-native-package/packaged-preview-mixed-scale");
            let trusted_file=|path:&std::path::Path|path.symlink_metadata().is_ok_and(|m|
                m.is_file() && m.uid()==0 && m.mode()&0o777==0o444);
            let mode=if root.symlink_metadata().is_ok_and(|m|m.is_dir() && m.uid()==0 && m.mode()&0o022==0) &&
                root.join("DISPOSABLE").symlink_metadata().is_ok_and(|m|m.is_file() && m.uid()==0 && m.mode()&0o022==0) &&
                trusted_file(profile) {std::fs::read_to_string(profile).ok()}else{None};
            let idle=!installed_scale_requested && installed_scale_choice.is_none() &&
                installed_scale_pinned_roles.is_none() && installed_refresh_control.is_none();
            let active=installed_scale_requested && installed_scale_choice.is_some() &&
                installed_refresh_control.is_none() && !installed_scale_restore_requested &&
                !installed_scale_keep_sent && installed_scale_keep.is_none() &&
                installed_scale_pinned_roles.as_mut().is_some_and(|saved|
                    saved.policy.confirmation_window(Some(saved.epoch),Instant::now())
                        .is_some_and(|(generation,remaining)|generation==installed_scale_generations.candidate() &&
                            remaining>=Duration::from_secs(8)));
            let heads=state.verified_shm_outputs.as_ref().map(|layout|layout.layout.projections().len()).unwrap_or(0);
            let withdrawal=root.join("withdrawal-fence");
            let reconnect=root.join("reconnect-fence");
            if installed_fixture_withdrawal_fenced.is_none() && heads==2 &&
                ((matches!(mode.as_deref(),Some("mixed-scale-generic-display-withdrawal\n"|"mixed-scale-generic-display-reconnect\n"|
                     "mixed-scale-generic-display-withdrawal-primary\n"|"mixed-scale-generic-display-xwayland-reconnect\n")) && idle) ||
                    (matches!(mode.as_deref(),Some("mixed-scale-generic-display-withdrawal-preview\n"|
                     "mixed-scale-generic-display-withdrawal-orientation-preview\n"|
                     "mixed-scale-generic-display-withdrawal-resolution-preview\n")) && active)) &&
                trusted_file(&withdrawal) &&
                std::fs::read_to_string(&withdrawal).ok().as_deref()==Some("installed-topology-withdrawal\n") {
                state.installed_scale_frame_fence=true;
                state.installed_withdrawal_parked=true;
                installed_fixture_withdrawal_fenced=Some(Instant::now());
                println!("MELANIA_NATIVE_INSTALLED_TOPOLOGY_WITHDRAWAL_SETTLED_FENCE=true");
            } else if installed_fixture_withdrawal_fenced.is_some() && installed_fixture_reconnect_fenced.is_none() &&
                heads==1 && idle && state.installed_reconnect_eligible && installed_reconnect_seed.is_some() &&
                matches!(mode.as_deref(),Some("mixed-scale-generic-display-reconnect\n"|"mixed-scale-generic-display-xwayland-reconnect\n")) && trusted_file(&reconnect) &&
                std::fs::read_to_string(&reconnect).ok().as_deref()==Some("installed-topology-reconnect\n") {
                state.installed_scale_frame_fence=true;
                state.installed_withdrawal_parked=true;
                installed_fixture_reconnect_fenced=Some(Instant::now());
                println!("MELANIA_NATIVE_INSTALLED_TOPOLOGY_RECONNECT_SETTLED_FENCE=true");
            }
        }
        if installed_fixture_reconnect_fenced.or(installed_fixture_withdrawal_fenced)
            .is_some_and(|start|start.elapsed()>=Duration::from_secs(8)) &&
            state.installed_withdrawal_parked && state.gpu_watch.connector_reprobe_pending().is_none() {
            return Err("disposable topology fence did not observe a real same-card change".into());
        }
        // The mixed-scale worker may start ONLY from this settled
        // bridge boundary. A GTK shell redraw may have been submitted
        // after the fourth role appeared; drain it first and fence
        // admissions before sending the exact last acknowledged frame.
        use melania_native::native_mode_preview::PreviewState;
        if state.installed_display_lock_pending.is_some() {
            use melania_control::display_mode::{ModeCommand,ModeReply};
            if state.installed_display_lock_pending.as_ref().is_some_and(|pending|
                    Instant::now()>=pending.deadline || !pending.gesture.is_current(state.lifecycle.input_registry())) ||
                !state.lifecycle.seat_active() || state.native_presentation_guard.ticket(true).is_none() ||
                state.gpu_watch.connector_reprobe_pending().is_some() ||
                state.verified_shm_outputs.as_ref().is_none_or(|current|current.layout.projections().len()!=2) {
                return Err("display rollback protection exceeded its bounded original input/output scope".into());
            }
            if !installed_scale_requested && installed_scale_choice.is_some() &&
                installed_scale_pinned_roles.is_none() && installed_refresh_control.is_none() {
                installed_scale_choice=None;
                installed_orientation_prepared=None;
                installed_orientation_catalog=None;
                installed_scale_keep=None;
            }
            // Never undo a Keep that was already accepted before the
            // gesture. Otherwise issue explicit revert immediately after
            // an actual candidate publishes, with its current generation.
            if installed_scale_keep.is_none() && !installed_scale_keep_sent &&
                !installed_scale_restore_requested && !installed_layer_reflow_pending(&state) {
                if let Some(saved)=installed_scale_pinned_roles.as_mut() {
                    let active=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                        .map(|presentation|melania_native::native_mode_preview::ModePreviewEpoch{
                            presentation,routing_revision:saved.epoch.routing_revision});
                    let now=Instant::now();
                    if let Some((generation,_))=saved.policy.confirmation_window(active,now) {
                        saved.policy.request_revert(generation,active,now)
                            .map_err(|error|format!("protection priority display rollback: {error:?}"))?;
                        saved.explicit_revert=true;
                        println!("MELANIA_NATIVE_INSTALLED_LOCK_DISPLAY_ROLLBACK_REQUESTED generation={generation}");
                    }
                } else if let Some(control)=installed_refresh_control.as_ref() {
                    let now=Instant::now();
                    let active=installed_orientation_epoch.filter(|epoch|
                        state.native_presentation_guard.ticket(state.lifecycle.seat_active())==Some(epoch.presentation));
                    if let ModeReply::Preview{generation,..}=control.request(active,ModeCommand::Status,now) {
                        if control.request(active,ModeCommand::Revert(generation),now)!=ModeReply::Accepted {
                            return Err("protection priority refresh rollback was refused".into());
                        }
                        println!("MELANIA_NATIVE_INSTALLED_LOCK_DISPLAY_ROLLBACK_REQUESTED generation={generation}");
                    }
                }
            }
            if !installed_scale_requested && installed_scale_choice.is_none() &&
                installed_scale_pinned_roles.is_none() && installed_refresh_control.is_none() &&
                !state.installed_scale_frame_fence && !installed_layer_reflow_pending(&state) {
                let pending=state.installed_display_lock_pending.take().ok_or("missing fenced lock intent")?;
                println!("MELANIA_NATIVE_INSTALLED_LOCK_DISPLAY_SETTLED=true");
                finish_installed_lock_from_key(&mut state,pending.gesture,&pending.device)?;
            }
        }
        if let Some(endpoint)=installed_scale_control.as_mut() {
            use melania_control::{display_mode::{ModeCommand,ModeReply},
                display_catalog::{ScaleChoice,ScaleCommand,ScaleReply}};
            use melania_native::native_mode_preview_ipc::{DisplayRequest,InstalledDisplayReply};
            endpoint.pump_installed_request(|request|match request {
                DisplayRequest::Mode(command)=>InstalledDisplayReply::Mode((||{
                if state.installed_display_lock_pending.is_some() && command!=ModeCommand::Status {
                    return ModeReply::Rejected;
                }
                if state.gpu_watch.connector_reprobe_pending().is_some() || installed_withdrawal_admission.is_some() || installed_withdrawal_plan.is_some() ||
                    installed_reconnect_admission.is_some() || installed_reconnect_plan.is_some() {
                    return if command==ModeCommand::Status {ModeReply::Pending}else{ModeReply::Rejected};
                }
                if let Some(control)=installed_refresh_control.as_ref() {
                    if command!=ModeCommand::Status && state.lock_input.input_blocked() {return ModeReply::Rejected;}
                    let active=installed_orientation_epoch.filter(|epoch|
                        state.native_presentation_guard.ticket(state.lifecycle.seat_active())==Some(epoch.presentation));
                    return control.request(active,command,Instant::now());
                }
                if matches!(installed_scale_choice.as_ref(),Some(InstalledGeometrySelection::Refresh{..})) {
                    return if command==ModeCommand::Status {ModeReply::Pending}else{ModeReply::Rejected};
                }
                if matches!(installed_scale_choice.as_ref(),Some(InstalledGeometrySelection::Resolution{..})) &&
                    installed_scale_pinned_roles.is_none() {
                    return if command==ModeCommand::Status {ModeReply::Pending}else{ModeReply::Rejected};
                }
                if installed_layer_reflow_pending(&state) {
                    return if command==ModeCommand::Status {ModeReply::Pending} else {ModeReply::Rejected};
                }
                let Some(saved)=installed_scale_pinned_roles.as_mut() else {
                    return if command==ModeCommand::Status {ModeReply::Idle} else {ModeReply::Rejected};
                };
                let active=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                    .map(|presentation|melania_native::native_mode_preview::ModePreviewEpoch{
                        presentation,routing_revision:saved.epoch.routing_revision});
                let now=Instant::now();
                match command {
                    ModeCommand::Status if installed_scale_keep.is_some()=>ModeReply::Pending,
                    ModeCommand::Status=>match saved.policy.confirmation_window(active,now) {
                        Some((generation,remaining))=>ModeReply::Preview{generation,
                            remaining_ms:remaining.as_nanos().div_ceil(1_000_000) as u64},
                        _ if matches!(saved.policy.tick(active,now),PreviewState::RestoreRequired|PreviewState::Restoring)=>ModeReply::Pending,
                        _=>ModeReply::Idle,
                    },
                    ModeCommand::Revert(id) if saved.policy.confirmation_window(active,now)
                        .is_some_and(|(generation,_)|generation==id) &&
                        installed_scale_keep.is_none() && !state.lock_input.input_blocked() =>
                    {
                        if saved.policy.request_revert(id,active,now).is_ok() {
                            saved.explicit_revert=true;
                            println!("MELANIA_NATIVE_INSTALLED_SCALE_REVERT_ACCEPTED generation={id}");
                            ModeReply::Accepted
                        } else {ModeReply::Rejected}
                    },
                    ModeCommand::Keep(id) if installed_scale_keep.is_none() &&
                        !state.lock_input.input_blocked() && saved.policy.confirmation_window(active,now)
                            .is_some_and(|(generation,_)|generation==id)=>{
                        installed_scale_keep=Some(id);
                        println!("MELANIA_NATIVE_INSTALLED_SCALE_KEEP_ACCEPTED generation={id}");
                        ModeReply::Accepted
                    },
                    _=>ModeReply::Rejected,
                }

                })()),
                DisplayRequest::Scale(command)=>InstalledDisplayReply::Scale((||{
                if installed_scale_requested || installed_scale_choice.is_some() || state.installed_scale_frame_fence ||
                    state.installed_scale_last_frame.is_none() || state.installed_display_lock_pending.is_some() || installed_layer_reflow_pending(&state) || state.lock_input.input_blocked() ||
                    state.native_presentation_guard.ticket(state.lifecycle.seat_active()).is_none() {
                    if matches!(command,ScaleCommand::Try(_)) {
                        println!("MELANIA_NATIVE_INSTALLED_SCALE_SELECTION_REJECTED=busy_or_unverified");
                    }
                    return ScaleReply::Rejected;
                }
                let Some(current)=state.verified_shm_outputs.as_ref() else {return ScaleReply::Rejected;};
                let heads=current.layout.outputs();
                let Some(right)=heads.iter().max_by_key(|head|head.logical_x) else {return ScaleReply::Rejected;};
                if heads.len()!=2 || state.known_window_surfaces.live_count()<3 ||
                    state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() {
                    return ScaleReply::Rejected;
                }
                let revision=current.layout.logical().revision();
                let connector=match command {
                    ScaleCommand::PrimaryOptions=>heads.iter().min_by_key(|head|head.logical_x).expect("two output heads").id,
                    ScaleCommand::Try(choice)=>choice.connector,
                    _=>right.id,
                };
                let Some(selected)=heads.iter().find(|head|head.id==connector) else {return ScaleReply::Rejected;};
                let current120=selected.scale.numerator();
                // TRY already includes the exact catalog revision and
                // connector. Recheck that one choice, not every possible
                // scale; admission is still fenced on settled geometry.
                if let ScaleCommand::Try(choice)=command {
                    if choice.revision==revision && choice.connector==connector &&
                        installed_scale_candidate_supported(&state,choice) {
                        installed_scale_choice=Some(InstalledGeometrySelection::Scale(choice));
                        println!("MELANIA_NATIVE_INSTALLED_SCALE_SELECTED revision={} connector={} scale120={}",
                            choice.revision,choice.connector,choice.scale120);
                        return ScaleReply::Queued;
                    }
                    println!("MELANIA_NATIVE_INSTALLED_SCALE_SELECTION_REJECTED=unsupported_or_stale");
                    return ScaleReply::Rejected;
                }
                let choices=melania_control::display_catalog::SCALE_OPTIONS;
                let mask=choices.into_iter().enumerate().fold(0u16,|mask,(i,scale120)| {
                    if installed_scale_candidate_supported(&state,ScaleChoice{revision,connector,scale120}) {
                        mask | (1u16<<i)
                    } else {mask}
                });
                let mut options=melania_control::display_catalog::scale_options(mask);
                match command {
                    ScaleCommand::Query if mask!=0=>ScaleReply::Ready{revision,connector,current120,
                        offered120:options.find(|s|*s==150).or_else(||melania_control::display_catalog::scale_options(mask).next()).expect("nonempty catalog")},
                    ScaleCommand::Options|ScaleCommand::PrimaryOptions if mask!=0=>ScaleReply::Options{revision,connector,current120,mask},
                    _=>ScaleReply::Rejected,
                }

                })()),
                DisplayRequest::Catalog(command)=>InstalledDisplayReply::Catalog((||{
                use std::os::fd::AsFd;
                use melania_control::display_catalog::{CatalogCommand,CatalogReply};
                if installed_scale_requested || installed_scale_choice.is_some() || state.installed_scale_frame_fence ||
                    state.installed_scale_last_frame.is_none() || state.installed_display_lock_pending.is_some() || installed_layer_reflow_pending(&state) ||
                    state.lock_input.input_blocked() ||
                    state.known_window_surfaces.live_count()<3 ||
                    state.known_window_surfaces.retiring_count()!=0 ||
                    state.presented_output_membership.mapped_count()!=state.known_window_surfaces.live_count() {
                    return CatalogReply::Rejected;
                }
                let Some(epoch)=installed_orientation_epoch.filter(|epoch|
                    state.native_presentation_guard.ticket(state.lifecycle.seat_active())==Some(epoch.presentation))
                    else {return CatalogReply::Rejected;};
                let Some(current)=state.verified_shm_outputs.as_ref() else {return CatalogReply::Rejected;};
                if installed_orientation_catalog.as_ref().is_some_and(|catalog|
                    catalog.describe(Some(epoch),&current.layout,CatalogCommand::List)==CatalogReply::Rejected) {
                    installed_orientation_catalog=None;
                }
                // Cache only an exact catalog built at a genuine quiescent
                // ordinary boundary. Never while a KMS flip may change FB_ID.
                if installed_orientation_catalog.is_none() {
                    if command!=CatalogCommand::List || state.continuous_inflight.is_some() ||
                        state.continuous_pending.is_some() || state.direct_gpu_pending.is_some() ||
                        !state.direct_gpu_clients.is_idle() || !state.direct_gpu_shm_waiting.is_empty() ||
                        state.direct_gpu_shm_inflight.is_some() ||
                        !state.direct_gpu_removal_queue.is_empty() || state.direct_gpu_removal_inflight.is_some() ||
                        state.continuous_client_ledger.waiting_len()!=0 ||
                        state.window_interaction.active_key().is_some() || !state.pointer_buttons_held.is_empty() {
                        return CatalogReply::Rejected;
                    }
                    let masks=current.layout.projections().iter().map(|head|{
                        let id=head.native_head().id;
                        let current=match head.orientation() {
                            DisplayOrientation::Normal=>Orientation::Normal,
                            DisplayOrientation::Degrees90=>Orientation::Degrees90,
                            DisplayOrientation::Degrees180=>Orientation::Degrees180,
                            DisplayOrientation::Degrees270=>Orientation::Degrees270,
                        };
                        let mask=Orientation::ALL.into_iter().fold(current.bit(),|mask,orientation|
                            if installed_orientation_candidate_supported(&state,id,orientation) {mask|orientation.bit()} else {mask});
                        (id,mask)
                    }).collect::<Vec<_>>();
                    let Some(owner)=integrated_drm.as_ref() else {return CatalogReply::Rejected;};
                    let Ok(fd)=owner.live_fd() else {return CatalogReply::Rejected;};
                    match melania_native::InstalledOrientationCatalog::inspect_with_resolution(fd.as_fd(),epoch,&current.layout,&masks,
                        |connector,plan|installed_resolution_candidate_supported(&state,connector,plan),||{
                        if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(epoch.presentation) {
                            return Err("display catalog lost original seat".into());
                        }
                        owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                    }) {
                        Ok(catalog)=>installed_orientation_catalog=Some(Arc::new(catalog)),
                        Err(_)=>return CatalogReply::Rejected,
                    }
                }
                let Some(catalog)=installed_orientation_catalog.as_ref() else {return CatalogReply::Rejected;};
                if let CatalogCommand::Try(choice)=command {
                    if catalog.admits(Some(epoch),&current.layout,choice) &&
                        installed_orientation_candidate_supported(&state,choice.connector,choice.orientation) {
                        installed_scale_choice=Some(InstalledGeometrySelection::Orientation{
                            choice,catalog:Arc::clone(catalog)});
                        println!("MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED revision={} connector={} degrees={}",
                            choice.revision,choice.connector,choice.orientation.degrees());
                        return CatalogReply::Queued;
                    }
                    if catalog.admits_resolution(Some(epoch),&current.layout,choice) {
                        installed_scale_choice=Some(InstalledGeometrySelection::Resolution{choice,catalog:Arc::clone(catalog)});
                        println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED revision={} connector={} mode={}",
                            choice.revision,choice.connector,choice.mode);
                        return CatalogReply::Queued;
                    }
                    if catalog.admits_refresh(Some(epoch),&current.layout,choice) && installed_refresh_roles(&state).is_ok() {
                        installed_scale_choice=Some(InstalledGeometrySelection::Refresh{choice,catalog:Arc::clone(catalog)});
                        println!("MELANIA_NATIVE_INSTALLED_REFRESH_SELECTED revision={} connector={} mode={}",
                            choice.revision,choice.connector,choice.mode);
                        return CatalogReply::Queued;
                    }
                    return CatalogReply::Rejected;
                }
                catalog.describe(Some(epoch),&current.layout,command)

                })()),
            })?;
        }
        // A genuine connector reprobe is a separate transaction. No
        // stale Keep/expiry may race its new routing token. The original
        // trial is retained until actual survivor publication, then
        // explicitly retired. A failed reprobe never revives it.
        if state.gpu_watch.connector_reprobe_pending().is_none() &&
            installed_withdrawal_admission.is_none() && installed_withdrawal_plan.is_none() &&
            installed_reconnect_admission.is_none() && installed_reconnect_plan.is_none() {
        let refresh_decision=installed_refresh_control.as_ref().and_then(|control|
            control.decision(installed_orientation_epoch.filter(|epoch|
                state.native_presentation_guard.ticket(state.lifecycle.seat_active())==Some(epoch.presentation)),Instant::now()));
        if refresh_decision==Some(melania_native::InstalledRefreshDecision::Reprobe) {
            return Err("installed refresh lost its original presentation epoch".into());
        }
        let restore_due=if let Some(saved)=installed_scale_pinned_roles.as_mut() {
            let active=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                .map(|presentation|melania_native::native_mode_preview::ModePreviewEpoch{
                    presentation,routing_revision:saved.epoch.routing_revision});
            match saved.policy.tick(active,Instant::now()) {
                PreviewState::RestoreRequired=>true,
                PreviewState::ReprobeRequired=>return Err("installed scale timer lost its presentation epoch".into()),
                _=>false,
            }
        } else {refresh_decision==Some(melania_native::InstalledRefreshDecision::Restore)};
        let recovery_now=Instant::now();
        installed_scale_recovery.check_restore_boundary(recovery_now,restore_due && !installed_scale_restore_requested,
            installed_layer_reflow_pending(&state))?;
        installed_scale_recovery.check_restored_reflow(recovery_now,installed_layer_reflow_pending(&state))?;
        if restore_due && !installed_scale_keep_sent {installed_scale_keep=None;}
        let keep_due=(installed_scale_keep.is_some() || refresh_decision==Some(melania_native::InstalledRefreshDecision::Keep)) && !installed_scale_keep_sent && !restore_due;
        if let Some(requests)=installed_scale_requests.as_ref().filter(|_|
            (!installed_scale_requested && installed_scale_choice.is_some()) ||
            (restore_due && !installed_scale_restore_requested && !installed_scale_keep_sent) || keep_due) {
            let primary_change=installed_scale_choice.as_ref().is_some_and(|choice|!matches!(choice,InstalledGeometrySelection::Refresh{..}) && state.verified_shm_outputs.as_ref()
                .and_then(|current|current.layout.outputs().iter().min_by_key(|head|head.logical_x))
                .is_some_and(|primary|primary.id==choice.connector()));
            let layers_settled=!primary_change || state.retained_panel_probe.iter().flatten()
                .all(|role|role.pending.is_none() && role.inflight.is_none() && role.deferred.is_none() && role.reflow_pending.is_none());
            if layers_settled && state.known_window_surfaces.live_count()>=3 &&
                state.known_window_surfaces.retiring_count()==0 &&
                state.presented_output_membership.mapped_count()==state.known_window_surfaces.live_count() &&
                state.continuous_inflight.is_none() && state.continuous_pending.is_none() &&
                state.direct_gpu_pending.is_none() && state.direct_gpu_clients.is_idle() &&
                state.direct_gpu_shm_waiting.is_empty() && state.direct_gpu_shm_inflight.is_none() &&
                state.direct_gpu_removal_queue.is_empty() && state.direct_gpu_removal_inflight.is_none() &&
                state.continuous_client_ledger.waiting_len()==0 &&
                state.window_interaction.active_key().is_none() && state.pointer_buttons_held.is_empty() {
                if !restore_due && !keep_due && installed_scale_choice.as_ref().is_some_and(|choice|
                    !match choice {
                        InstalledGeometrySelection::Scale(choice)=>installed_scale_candidate_supported(&state,*choice),
                        InstalledGeometrySelection::Orientation{choice,catalog}=>{
                            state.verified_shm_outputs.as_ref().is_some_and(|current|
                                catalog.admits(installed_orientation_epoch,&current.layout,*choice)) &&
                                installed_orientation_candidate_supported(&state,choice.connector,choice.orientation)
                        },
                        InstalledGeometrySelection::Resolution{choice,catalog}=>{
                            state.verified_shm_outputs.as_ref().is_some_and(|current|
                                catalog.admits_resolution(installed_orientation_epoch,&current.layout,*choice))
                        },
                        InstalledGeometrySelection::Refresh{choice,catalog}=>{
                            state.verified_shm_outputs.as_ref().is_some_and(|current|
                                catalog.admits_refresh(installed_orientation_epoch,&current.layout,*choice)) &&
                                installed_refresh_roles(&state).is_ok()
                        },
                    }) {
                    // Scene changed between selection and the confirmed ordinary
                    // boundary. Do not send an unsupported request to KMS.
                    installed_scale_choice=None;
                    println!("MELANIA_NATIVE_INSTALLED_SCALE_SELECTION_INVALIDATED=true");
                    continue;
                }
                let last=state.installed_scale_last_frame.ok_or("scale request lacks a confirmed ordinary frame")?;
                let lease=state.native_presentation_guard.ticket(state.lifecycle.seat_active())
                    .ok_or("scale request lacks an active presentation")?;
                state.installed_scale_frame_fence=true;
                if restore_due {
                    if installed_refresh_control.is_none() {
                        let saved=installed_scale_pinned_roles.as_mut().ok_or("scale expiry lost original plan")?;
                        saved.policy.begin_restore(installed_scale_generations.restoration(),Some(saved.epoch),Instant::now())
                            .map_err(|e|format!("installed scale expiry rollback: {e:?}"))?;
                    }
                    installed_scale_restore_requested=true;
                } else if keep_due {installed_scale_keep_sent=true;}
                else {installed_scale_requested=true;}
                let choice=installed_scale_choice.as_ref().cloned().ok_or("display boundary lacks an authenticated selected head")?;
                let primary=state.verified_shm_outputs.as_ref().and_then(|current|
                    current.layout.outputs().iter().min_by_key(|head|head.logical_x)).map(|head|head.id);
                let layer_reflow=if !matches!(&choice,InstalledGeometrySelection::Refresh{..}) && primary==Some(choice.connector()) && !keep_due {
                    Some(installed_scale_layer_roles(&state,choice.connector(),ScaleLayerCheck::Boundary)?)
                } else {None};
                let generation=if restore_due {installed_scale_generations.restoration()} else {installed_scale_generations.candidate()};
                if !restore_due && !keep_due {
                    if let InstalledGeometrySelection::Resolution{choice,catalog}=&choice {
                        use std::os::fd::AsFd;
                        let preparation=(||->Result<melania_native::PreparedInstalledOrientation,Box<dyn Error>>{
                            let owner=integrated_drm.as_ref().ok_or("resolution lost original DRM owner")?;
                            let fd=owner.live_fd()?;
                            let current=state.verified_shm_outputs.as_ref().ok_or("resolution lost original layout")?;
                            let epoch=installed_orientation_epoch.filter(|epoch|epoch.presentation==lease)
                                .ok_or("resolution lost initial acquisition")?;
                            let prepared=catalog.prepare_resolution(fd.as_fd(),Some(epoch),&current.layout,*choice,generation,Instant::now(),||{
                                if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(lease) {
                                    return Err("resolution lost original seat".into());
                                }
                                owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                            })?;
                            if !installed_resolution_candidate_supported(&state,choice.connector,&prepared.layout) {
                                return Err("resolution selection lost its supported complete scene".into());
                            }
                            installed_resolution_before=Some(prepared.acquired);
                            Ok(melania_native::PreparedInstalledOrientation{layout:prepared.layout,preview:prepared.preview})
                        })();
                        match preparation {
                            Ok(prepared)=>installed_orientation_prepared=Some(prepared),
                            Err(_)=>{
                                state.installed_scale_frame_fence=false;
                                installed_scale_requested=false;
                                installed_scale_choice=None;
                                installed_orientation_catalog=None;
                                println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTION_INVALIDATED=true");
                                continue;
                            },
                        }
                    }
                    if let InstalledGeometrySelection::Orientation{choice,catalog}=&choice {
                        use std::os::fd::AsFd;
                        let preparation=(||->Result<melania_native::PreparedInstalledOrientation,Box<dyn Error>>{
                            let owner=integrated_drm.as_ref().ok_or("orientation lost original DRM owner")?;
                            let fd=owner.live_fd()?;
                            let current=state.verified_shm_outputs.as_ref().ok_or("orientation lost original layout")?;
                            let epoch=installed_orientation_epoch.filter(|epoch|epoch.presentation==lease)
                                .ok_or("orientation lost initial acquisition")?;
                            catalog.prepare(fd.as_fd(),Some(epoch),&current.layout,*choice,generation,Instant::now(),||{
                                if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(lease) {
                                    return Err("orientation lost original seat".into());
                                }
                                owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                            })
                        })();
                        match preparation {
                            Ok(prepared)=>installed_orientation_prepared=Some(prepared),
                            Err(_)=>{
                                state.installed_scale_frame_fence=false;
                                installed_scale_requested=false;
                                installed_scale_choice=None;
                                installed_orientation_catalog=None;
                                println!("MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTION_INVALIDATED=true");
                                continue;
                            },
                        }
                    }
                }
                if !restore_due && !keep_due {
                    if let InstalledGeometrySelection::Refresh{choice,catalog}=&choice {
                        use std::os::fd::AsFd;
                        let preparation=(||->Result<InstalledRefreshBridgeScene,Box<dyn Error>>{
                            let owner=integrated_drm.as_ref().ok_or("refresh lost original DRM owner")?;
                            let fd=owner.live_fd()?;
                            let current=state.verified_shm_outputs.as_ref().ok_or("refresh lost original layout")?;
                            let epoch=installed_orientation_epoch.filter(|epoch|epoch.presentation==lease)
                                .ok_or("refresh lost initial acquisition")?;
                            let roles=installed_refresh_roles(&state)?;
                            let prepared=catalog.prepare_refresh(fd.as_fd(),Some(epoch),&current.layout,*choice,generation,Instant::now(),||{
                                if state.native_presentation_guard.ticket(state.lifecycle.seat_active())!=Some(lease) {
                                    return Err("refresh lost original seat".into());
                                }
                                owner.live_fd().map(|_|()).map_err(|error|error.to_string())
                            })?;
                            Ok(InstalledRefreshBridgeScene{prepared,layout:state.direct_gpu_layout.clone(),roles})
                        })();
                        match preparation {
                            Ok(prepared)=>installed_refresh_prepared=Some(prepared),
                            Err(_)=>{
                                state.installed_scale_frame_fence=false;
                                installed_scale_requested=false;
                                installed_scale_choice=None;
                                installed_orientation_catalog=None;
                                println!("MELANIA_NATIVE_INSTALLED_REFRESH_SELECTION_INVALIDATED=true");
                                continue;
                            },
                        }
                    }
                }
                requests.try_send(melania_native::native_gbm_scanout::InstalledScaleRequest{lease,last,choice,generation,layer_reflow,restored:restore_due,kept:keep_due})
                    .map_err(|_|"installed scale boundary request channel unavailable")?;
                println!("MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_REQUESTED={} generation={}",last.sequence,last.generation);
            }
        }
        }
        // The fence prohibits any new ordinary sampling. Deferred live
        // redraws of the same original roles need not be drained before
        // publication; they will get their own ordinary KMS receipt.
        if state.continuous_inflight.is_none() && state.direct_gpu_pending.is_none() &&
            !state.direct_gpu_clients.has_active() {
            if let Some(notice)=installed_scale_pending_notice.take() {
                if !state.installed_scale_deferred_shm_is_safe() {
                    return Err("installed scale receipt encountered a foreign or changed deferred SHM role".into());
                }
                println!("MELANIA_NATIVE_INSTALLED_SCALE_FENCE_DEFERRED_SHM={} generation={}",
                    state.direct_gpu_clients.waiting_len(),notice.generation());
                let owner=integrated_drm.as_ref().ok_or("scale scene lacks original DRM card")?;
                if notice.rejected {
                    if notice.generation()!=installed_scale_generations.candidate() || !installed_scale_requested ||
                        installed_scale_restore_requested || installed_scale_keep_sent || installed_scale_pinned_roles.is_some() ||
                        installed_orientation_prepared.is_none() ||
                        !matches!(installed_scale_choice.as_ref(),Some(InstalledGeometrySelection::Resolution{..})) {
                        return Err("unsolicited or stale installed resolution rejection".into());
                    }
                    let epoch=installed_orientation_epoch.ok_or("resolution rejection lost the original acquisition")?;
                    let baseline=installed_resolution_before.take().ok_or("resolution rejection lost original raw timings")?;
                    verify_installed_resolution_rejection(&state,&notice,owner,epoch,&baseline)?;
                    let current=&state.verified_shm_outputs.as_ref().ok_or("rejected resolution lost output layout")?.layout;
                    let mut next=current.clone();
                    next.invalidate_timing_revision();
                    // Reissue catalog revision and retained shell bindings
                    // without changing any mode, scale, transform or pixel.
                    let bindings=state.retained_panel_probe.iter().enumerate().filter_map(|(index,role)|role.as_ref().map(|role|(index,role)))
                        .map(|(index,role)|Ok::<_,Box<dyn Error>>((index,role.binding.stage_unchanged_output_revision(
                            &state.presented_output_membership,current,&next)?)))
                        .collect::<Result<Vec<_>,_>>()?;
                    for (index,binding) in bindings {
                        state.retained_panel_probe[index].as_mut().expect("verified retained shell binding").binding=binding;
                    }
                    state.verified_shm_outputs.as_mut().expect("verified original output layout").layout=next;
                    display.flush_clients()?;
                    notice.observed.try_send(notice.proof).map_err(|_|"resolution rejection bridge receipt expired")?;
                    installed_scale_generations.advance().ok_or("resolution rejection generation exhausted")?;
                    installed_scale_requested=false;
                    installed_scale_restore_requested=false;
                    installed_scale_keep_sent=false;
                    installed_scale_choice=None;
                    installed_orientation_catalog=None;
                    installed_orientation_prepared=None;
                    installed_scale_keep=None;
                    state.installed_scale_last_frame=None;
                    state.installed_scale_frame_fence=false;
                    println!("MELANIA_NATIVE_INSTALLED_RESOLUTION_REJECTION_VERIFIED=true");
                    state.submit_continuous_frame()?;
                    continue;
                }
                installed_resolution_before=None;
                if notice.kept {
                    let generation=installed_scale_keep.take().ok_or("unsolicited installed scale Keep receipt")?;
                    if generation!=installed_scale_generations.candidate() {return Err("stale installed scale Keep generation".into());}
                    let saved=installed_scale_pinned_roles.as_mut().ok_or("Keep lost its original transaction")?;
                    confirm_installed_scale_scene(&state,&notice,owner,saved,generation)?;
                    installed_scale_pinned_roles.take();
                } else {
                    let choice=installed_scale_choice.as_ref().ok_or("display scene lacks authenticated choice")?;
                    let phase_started=Instant::now();
                    verify_installed_scale_scene(&mut state,&notice,owner,&mut installed_scale_pinned_roles,
                        installed_scale_generations,choice,&mut installed_orientation_prepared)?;
                    if display_preview && phase_started.elapsed()>=Duration::from_millis(250) {
                        println!("MELANIA_NATIVE_INSTALLED_BRIDGE_SLOW_PHASE=scale_publication elapsed_ms={}",phase_started.elapsed().as_millis());
                    }
                }
                display.flush_clients()?;
                let settled=notice.kept || notice.restored;
                if notice.restored {installed_scale_recovery.restored(Instant::now(),installed_layer_reflow_pending(&state));}
                notice.observed.try_send(notice.proof).map_err(|_|"scale scene bridge receipt expired")?;
                if settled {
                    installed_scale_generations.advance().ok_or("installed scale generation exhausted")?;
                    installed_scale_requested=false;
                    installed_scale_restore_requested=false;
                    installed_scale_keep_sent=false;
                    installed_scale_choice=None;
                    installed_orientation_catalog=None;
                    installed_orientation_prepared=None;
                    installed_scale_keep=None;
                    // A second transaction must start after a new ordinary
                    // frame in the newly published layout, not the old ACK.
                    state.installed_scale_last_frame=None;
                    println!("MELANIA_NATIVE_INSTALLED_SCALE_NEXT_GENERATION={}",installed_scale_generations.candidate());
                }
                // The trial itself remains fully interactive; only each
                // short DRM transition fences normal frame admissions.
                state.installed_scale_frame_fence=false;
                state.submit_continuous_frame()?;
            }
        }
        if state.lock_input.input_blocked() {
            if let Some(controller)=state.installed_lock.as_mut() {
                let quiescent=state.continuous_inflight.is_none();
                if controller.poll(&mut state.session_reauth,&mut state.lock_input,
                    &state.native_presentation_guard,state.lifecycle.input_registry(),
                    Instant::now(),installed_lock_clock_us()?,quiescent)? {
                    let retained=state.installed_lock_focus.take().filter(|surface|
                        surface.is_alive() && state.known_window_surfaces.id_of(surface)
                            .is_some_and(|slot|state.direct_gpu_layout.is_visible(slot)==Some(true)));
                    if let Some(role)=retained {
                        let target=state.native_keyboard_target(Some(role.clone()));
                        if let Some(target)=target {
                            let keyboard=state.seat.get_keyboard().expect("keyboard");
                            keyboard.set_focus(&mut state,Some(target),SERIAL_COUNTER.next_serial());
                            state.focused=Some(role);
                        }
                    }
                    if state.installed_display_lock_experiment {
                        // The next display change needs a fresh actual
                        // ordinary frame and fresh kernel catalog readback.
                        installed_orientation_catalog=None;
                        state.installed_scale_last_frame=None;
                    }
                    state.submit_continuous_frame()?;
                    println!("MELANIA_NATIVE_INSTALLED_LOCK_DESKTOP_RESTORED=true");
                }
            }
        }
        let local_lock=state.qemu_lock_shortcut &&
            state.qemu_lock_gesture.take_qemu_request(state.lifecycle.input_registry());
        if state.live_lock_hold.is_some() && (local_lock ||
            (!state.qemu_lock_shortcut && live_lock_signal.swap(false,Ordering::Relaxed))) {
            // Direct SHM publishes role membership only after its verified
            // KMS ACK. The legacy copied-scene two-window flag is not set by
            // this backend, even with both direct app surfaces on screen.
            let shown=state.presented_output_membership.mapped_count();
            let live=state.known_window_surfaces.live_count();
            let idle=state.continuous_inflight.is_none() && state.direct_gpu_pending.is_none() &&
                state.direct_gpu_clients.is_idle();
            let cohort=if native_empty_lock {
                let member=|kind:RetainedShellSurface,slot:u64| {
                    state.retained_panel_probe[kind.index()].as_ref().is_some_and(|layer|{
                        let role=layer.surface.wl_surface();
                        let connector=layer.binding.connector();
                        state.verified_shm_outputs.as_ref().is_some_and(|outputs|
                            layer.binding.still_current(&state.presented_output_membership,&outputs.layout)) &&
                        state.presented_output_membership.registered_output(connector).as_ref()==Some(&state.output) &&
                        layer.role==kind && layer.slot==slot && layer.mapped && !layer.destroyed && role.is_alive() &&
                        state.known_window_surfaces.get(layer.slot)==Some(role) &&
                        state.presented_output_membership.assignment(role)
                            .is_some_and(|assignment|assignment.entered.as_slice()==[connector]) &&
                        layer.pending.is_none() && layer.inflight.is_none() && layer.deferred.is_none()
                    })
                };
                let expected=if native_start_lock {3} else if desktop_bootstrap {2} else {1};
                let start=if native_start_lock {
                    member(RetainedShellSurface::Start,3) &&
                        state.current_start_panel_geometry().is_some_and(|panel|
                            state.retained_panel_probe[RetainedShellSurface::Start.index()]
                                .as_ref().is_some_and(|menu|menu.above_panel==Some(panel)))
                } else {state.retained_panel_probe[RetainedShellSurface::Start.index()].is_none()};
                let desktop=if desktop_bootstrap {
                    state.native_desktop_bootstrap_painted && state.native_desktop_child_pid.is_some() &&
                        member(RetainedShellSurface::Desktop,2)
                } else {state.retained_panel_probe[RetainedShellSurface::Desktop.index()].is_none()};
                state.native_shell_bootstrap_painted && state.native_shell_child_pid.is_some() &&
                    state.direct_gpu_slots.is_empty() && shown==expected && live==expected &&
                    state.known_window_surfaces.retiring_count()==0 && member(RetainedShellSurface::Panel,1) &&
                    desktop && start
            } else if retained_panel_lock {
                let app_slots=[1,2].into_iter().all(|slot| {
                    state.known_window_surfaces.get(slot).is_some_and(|app|
                        app.is_alive() && state.direct_gpu_slots.contains(&slot) &&
                        state.presented_output_membership.assignment(app)
                            .is_some_and(|assignment|!assignment.entered.is_empty()))
                });
                let panel=state.retained_panel_probe[RetainedShellSurface::Panel.index()].as_ref().is_some_and(|panel|{
                    let role=panel.surface.wl_surface();
                    let connector=panel.binding.connector();
                    state.verified_shm_outputs.as_ref().is_some_and(|outputs|
                        panel.binding.still_current(&state.presented_output_membership,&outputs.layout)) &&
                    state.presented_output_membership.registered_output(connector).as_ref()==Some(&state.output) &&
                    panel.slot==3 && panel.mapped && !panel.destroyed && role.is_alive() &&
                    state.known_window_surfaces.get(panel.slot)==Some(role) &&
                    state.presented_output_membership.assignment(role)
                        .is_some_and(|assignment|assignment.entered.as_slice()==[connector]) &&
                    panel.pending.is_none() && panel.inflight.is_none() && panel.deferred.is_none()
                });
                app_slots && panel && state.continuous_frame_count>=13 && shown==3 && live==3 &&
                    state.known_window_surfaces.retiring_count()==0
            } else {
                state.continuous_frame_count==12 && shown==2 && live==2
            };
            if state.lock_input.input_blocked() || state.persistent_stop_pending() || !cohort || !idle {
                return Err(format!(
                    "isolated live lock requires a settled direct desktop: frames={} mapped={shown} live={live} idle={idle}",
                    state.continuous_frame_count).into());
            }
            if !begin_lock_input_isolation(&mut state) {
                return Err("isolated live renderer did not obtain a pending request".into());
            }
            let (request,reply)=melania_native::session_lock::QemuLockReviewRequest::capture(
                &state.lock_input,&state.native_presentation_guard,state.lifecycle.seat_active())?;
            // Retain the sender until shutdown; dropping it during the
            // worker's first admission poll would invalidate this lane.
            state.live_lock_hold.as_ref().expect("checked hold sender").try_send(request)
                .map_err(|_|"isolated live lock renderer did not receive request")?;
            live_lock_reply=Some((reply,false));
            if local_lock {println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_LOCAL_SHORTCUT=true");}
            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_ISOLATED=true");
        }
        let mut newly_published_lock=None;
        if let Some((reply,reviewed))=live_lock_reply.as_mut() {
            if !*reviewed && reply.review_if_ready(&state.lock_input,&state.native_presentation_guard,
                state.lifecycle.seat_active())? {
                *reviewed=true;
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_REQUEST_RECHECKED=true");
            }
            if *reviewed {
                newly_published_lock=reply.publish_if_ready(&mut state.lock_input,
                    &state.native_presentation_guard,state.lifecycle.seat_active())?;
            }
        }
        if let Some(locked)=newly_published_lock {
            let (reply,_)=live_lock_reply.take().ok_or("lost live lock exchange")?;
            if qemu_graphical_hold {
                reply.request_qemu_prompt(&locked,false)?;
                qemu_prompt_pending=Some(false);
            }
            published_live_lock=Some((locked,reply));
            // No Wayland locker global or external authentication API.
            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_STATE_PUBLISHED=true");
        }
        if let Some(rejected)=qemu_prompt_pending {
            if let Some((locked,reply))=published_live_lock.as_ref() {
                if let Some(receipt)=reply.poll_qemu_prompt(locked,&state.lock_input,
                    &state.native_presentation_guard,state.lifecycle.seat_active(),rejected)? {
                    let frame=receipt.frame();
                    if qemu_prompt_frame.is_some_and(|prior|frame<=prior) {
                        return Err("graphical prompt repaint receipt is not fresh".into());
                    }
                    let mut stamp=libc::timespec{tv_sec:0,tv_nsec:0};
                    // Linux libinput input times and this boundary use CLOCK_MONOTONIC.
                    // SAFETY: stamp is a valid, writable timespec until the call returns.
                    if unsafe {libc::clock_gettime(libc::CLOCK_MONOTONIC,&mut stamp)}!=0 {
                        return Err("cannot obtain graphical keyboard admission time".into());
                    }
                    let now_us=u64::try_from(stamp.tv_sec)?.checked_mul(1_000_000)
                        .and_then(|secs|secs.checked_add(u64::try_from(stamp.tv_nsec).ok()?/1_000))
                        .ok_or("invalid graphical keyboard admission time")?;
                    state.qemu_prompt_keyboard=Some(receipt.arm_hold_keyboard(locked,&state.lock_input,
                        &state.native_presentation_guard,state.lifecycle.input_registry(),now_us)
                        .ok_or("graphical lock has no unique registered QEMU USB keyboard or live scope")?);
                    qemu_prompt_frame=Some(frame);
                    qemu_prompt_pending=None;
                    if rejected {
                        println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_REJECTED_BRIDGE_FRAME={frame}");
                    } else {
                        println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_BRIDGE_FRAME={frame}");
                    }
                }
            }
        }
        if state.qemu_prompt_keyboard.as_mut().is_some_and(|keyboard|
            !keyboard.reconcile(&state.lock_input,&state.native_presentation_guard,state.lifecycle.input_registry())){
            state.qemu_prompt_keyboard=None;
        }
        if qemu_graphical_auth && qemu_prompt_frame.is_some() && qemu_prompt_pending.is_none() &&
           !live_auth_restored &&
           state.lock_input.phase()==melania_native::session_lock::LockPhase::Locked &&
           state.qemu_prompt_keyboard.is_none() {
            state.qemu_prompt_submission=None;
            return Err("graphical PAM proof lost its current protected keyboard".into());
        }
        if let Some(password)=state.qemu_prompt_submission.take() {
            let (locked,_)=published_live_lock.as_ref().ok_or("graphical entry before protected lock")?;
            if !qemu_graphical_auth || live_auth_pending || live_auth_restored {
                return Err("unexpected graphical entry sequence".into());
            }
            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_SUBMISSION_RECEIVED=true");
            locked.submit(&mut state.session_reauth,&state.lock_input,
                &state.native_presentation_guard,state.lifecycle.seat_active(),password)?;
            live_auth_pending=true;
            println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL_PAM_STARTED=true");
        }
        if let Some(floor)=live_denied_key_floor {
            if state.lock_input.input_blocked() && state.blocked_keys.saturating_sub(floor)==2 &&
                !live_denied_keys_observed {
                live_denied_keys_observed=true;
                println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_KEY_PAIR_ISOLATED=true");
            }
        }
        if live_auth_signal.swap(false,Ordering::Relaxed) {
            let (locked,_)=published_live_lock.as_ref().ok_or("auth before protected lock")?;
            if live_auth_pending || live_auth_restored {
                return Err("overlapping or repeated live lock authentication".into());
            }
            let pipes=live_auth_pipes.as_mut().ok_or("missing isolated credential pipe")?;
            if live_auth_denied && !live_denied_keys_observed {
                return Err("diagnostic credential sequence did not observe a locked keyboard pair".into());
            }
            let expected_pipes=if live_auth_denied {1} else {2};
            if pipes.len()!=expected_pipes {
                return Err("invalid live lock authentication attempt order".into());
            }
            let password=read_qemu_wake_credential(pipes.pop_front()
                .ok_or("missing one-use isolated credential")?)?;
            locked.submit(&mut state.session_reauth,&state.lock_input,
                &state.native_presentation_guard,state.lifecycle.seat_active(),password)?;
            live_auth_pending=true;
        }
        if live_auth_pending {
            use melania_native::session_lock::QemuLockAuthentication;
            let (locked,reply)=published_live_lock.as_mut().ok_or("lost live auth scope")?;
            match locked.poll(reply,&mut state.session_reauth,&mut state.lock_input,
                &state.native_presentation_guard,state.lifecycle.seat_active(),live_auth_denied)? {
                QemuLockAuthentication::Idle=>return Err("live auth canceled without a result".into()),
                QemuLockAuthentication::Verifying=>{},
                QemuLockAuthentication::Denied if !live_auth_denied=>{
                    live_auth_denied=true;
                    if qemu_graphical_auth {
                        if state.qemu_prompt_keyboard.take().is_none() || qemu_prompt_pending.is_some() {
                            return Err("graphical denial lost its protected entry".into());
                        }
                        // A retry can only start after the renderer has
                        // presented a new protected frame on both heads.
                        reply.request_qemu_prompt(locked,true)?;
                        qemu_prompt_pending=Some(true);
                    } else {
                        live_denied_key_floor=Some(state.blocked_keys);
                    }
                    live_auth_pending=false;
                    println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_PAM_DENIED=true");
                },
                QemuLockAuthentication::Denied=>return Err("live lock fixture PAM did not accept the second attempt".into()),
                QemuLockAuthentication::Restoring if live_auth_denied=>{},
                QemuLockAuthentication::Restoring=>return Err("live lock fixture accepted an unexpected first attempt".into()),
                QemuLockAuthentication::Restored=>{
                    live_auth_pending=false;
                    live_auth_restored=true;
                    println!("MELANIA_NATIVE_QEMU_LIVE_LOCK_INPUT_RESTORED=true");
                    if (retained_panel_lock || native_empty_lock) &&
                        state.retained_panel_probe[RetainedShellSurface::Panel.index()].is_some() {
                        state.admit_acknowledged_panel_buffer(RetainedShellSurface::Panel.index())?;
                        if desktop_bootstrap {
                            state.admit_acknowledged_panel_buffer(RetainedShellSurface::Desktop.index())?;
                        }
                        state.submit_continuous_frame()?;
                    }
                },
            }
        }
        display.flush_clients()?;
        if state.continuous_kms_mode && !persistent_kms &&
           state.continuous_frame_count==state.continuous_frame_target {
            // Frame 13 in the optional tablet proof is compositor-owned
            // damage: NO new client commit and therefore NO callback.
            let compositor_only_minimize=std::env::var("MELANIA_NATIVE_MANAGED_MINIMIZE_QMP")
                .as_deref()==Ok("YES_QEMU_VM");
            let expected_callbacks=if state.gpu_live_resize_probe() {14} else if state.gpu_resize_probe() {13} else if state.dynamic_pointer_proof_mode ||
                compositor_only_minimize ||
                std::env::var("MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW").as_deref()==Ok("YES_QEMU_VM")
                {12} else {state.continuous_frame_target};
            if explicit_sync_probe && (state.explicit_release_count!=2 ||
                state.explicit_release.is_some() || !state.explicit_acquires.is_empty()) {
                return Err("explicit sync did not complete both real GPU release points".into());
            }
            if !state.real_gtk_pixel_kms_mode &&
               u64::from(state.frame_callback_count)!=expected_callbacks {
                return Err("Wayland callbacks not completed after continuous KMS".into());
            }
            // The real GTK program is a single panel, despite sharing the
            // existing multi-client-capable KMS machinery with old scenarios.
            if state.multi_window_mode && !state.continuous_two_window_presented {
                // The original multi-window invariant remains mandatory
                // outside this one-image, real GTK panel QEMU experiment.
                if !state.real_gtk_pixel_kms_mode {
                    return Err("continuous KMS did not present both retained windows".into());
                }
            }
            if state.continuous_reopen_mode &&
               (!state.continuous_close_frame_presented ||
                !state.continuous_reopen_frame_presented) {
                return Err("continuous close and reopen never reached the real CRTC".into());
            }
            // Keep dispatching display.sync for the client after the last
            // callback, rather than shutting down its socket prematurely.
            let since=continuous_ready_since.get_or_insert_with(Instant::now);
            if since.elapsed()>=Duration::from_secs(2) {
                println!("MELANIA_NATIVE_CONTINUOUS_WAYLAND_KMS_FRAMES_PASS={}",
                         state.continuous_frame_target);
                if state.real_gtk_pixel_kms_mode {
                    // This branch is reachable only after a genuine DRM FB_ID
                    // receipt, not after wl_surface.configure alone.
                    let start_overlay=std::env::var("MELANIA_NATIVE_REAL_GTK_START_KMS")
                        .as_deref()==Ok("YES_QEMU_VM");
                    let expected_count=if start_overlay {2} else {1};
                    if state.dynamic_scene.window_count()!=expected_count ||
                       !state.layer_surfaces.iter().any(|(name,role)|{
                           name=="melania-panel" &&
                           state.known_window_surfaces.get(1)==Some(role.wl_surface())
                       }) ||
                       (start_overlay &&
                        !state.layer_surfaces.iter().any(|(name,role)|{
                            name=="melania-start" &&
                            state.known_window_surfaces.get(2)==Some(role.wl_surface())
                        })) {
                        return Err("real GTK panel/Start did not own KMS image".into());
                    }
                    println!("MELANIA_NATIVE_REAL_GTK_PANEL_KMS_ACK={}",
                             state.continuous_frame_target);
                    if state.continuous_frame_target>=2 {
                        println!("MELANIA_NATIVE_REAL_GTK_TWO_FRAME_KMS_PASS=true");
                    }
                    if start_overlay && state.continuous_frame_target==3 {
                        println!("MELANIA_NATIVE_REAL_GTK_START_OVERLAY_KMS_PASS=true");
                    }
                }
                if state.continuous_reopen_mode {
                    println!("MELANIA_NATIVE_CONTINUOUS_REOPEN_14_FRAMES_PASS=true");
                }
                if state.dynamic_pointer_proof_mode {
                    println!("MELANIA_NATIVE_DYNAMIC_POINTER_FRAME13_PASS=true");
                }
                if let Some(join)=integrated_thread.take() {
                    let outcome=join.join()
                        .map_err(|_|"in-process KMS presenter panicked during rollback")?;
                    outcome.map_err(|e|format!("in-process KMS presenter failed: {e}"))?;
                    // The kernel presenter has completed verified rollback.
                    // Stop and join the IPC transport before closing the
                    // original DRM device through libseat, even on success.
                    state.continuous_worker.take();
                    // The DRM worker has completed the final kernel
                    // verification and restored the old CRTC/connector.
                    // libseat must now explicitly close its original device.
                    let Some(mut owner)=integrated_drm.take() else {
                        return Err("libseat DRM ownership disappeared before cleanup".into());
                    };
                    // Verify the actual kernel node once more AFTER the
                    // presenter has restored CRTC/FB_ID. Always release the
                    // libseat FD even if the identity changed during rollback.
                    // Any client-imported EGL image must be released before
                    // libseat.close, after all KMS workers have rolled back.
                    revoke_client_dmabuf_gpu(&mut state);
                    let identity_result=owner.verify_identity();
                    let release_result=owner.release();
                    release_result.map_err(|error|format!("{error}"))?;
                    identity_result.map_err(|error|format!("{error}"))?;
                    println!("MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true");
                    println!("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true");
                    println!("MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS={}",
                             state.continuous_frame_target);
                }
                println!("MELANIA_NATIVE_SESSION_READY=false");
                return Ok(());
            }
        }
        if state.pixel_probe && state.pixel_ready {
            let since=pixel_ready_since.get_or_insert_with(Instant::now);
            if since.elapsed()>=Duration::from_secs(
                if state.multi_window_mode {6} else {3}
            ) {
                println!("MELANIA_NATIVE_CLIENT_FRAME_SNAPSHOT_READY=true");
                println!("MELANIA_NATIVE_CLIENT_FRAME_COUNT={}",state.pixel_frame_count.min(3));
                if state.drag_redraw_mode {
                    // Destruction dirties the next scene, but cannot undo the
                    // fourth frame which KMS already acknowledged.
                    if state.pixel_frame_count<4 || !state.drag_frame_presented {
                        return Err("QEMU drag frame not acknowledged by KMS".into());
                    }
                    println!("MELANIA_NATIVE_DRAG_FRAME_VISIBLE=true");
                }
                if state.close_redraw_mode {
                    if state.pixel_frame_count<5 || !state.close_frame_presented {
                        return Err("QEMU close redraw not acknowledged by KMS".into());
                    }
                    println!("MELANIA_NATIVE_CLOSE_FRAME_VISIBLE=true");
                }
                if state.reopen_redraw_mode {
                    if state.pixel_frame_count!=6 || !state.reopen_frame_presented {
                        return Err("QEMU sixth KMS frame never presented both window surfaces".into());
                    }
                    println!("MELANIA_NATIVE_REOPEN_FRAME_VISIBLE=true");
                }
                if state.live_stream {
                    println!("MELANIA_NATIVE_KMS_STREAM_THREE_FRAMES=true");
                }
                if state.multi_window_mode {
                    if !state.two_window_frame_presented {
                        return Err("QEMU native scene never presented both client windows".into());
                    }
                    println!("MELANIA_NATIVE_TWO_REAL_WINDOWS_COMPOSITED=true");
                }
                if state.frame_callbacks_probe {
                    if state.frame_callback_count!=if state.reopen_redraw_mode {5} else if state.close_redraw_mode {4} else if state.drag_redraw_mode {3} else {state.pixel_frame_target as u32} {
                        return Err("not all Wayland frame callbacks completed after KMS".into());
                    }
                    println!("MELANIA_NATIVE_FRAME_CALLBACKS_PRESENTED_PASS=true");
                }
                println!("MELANIA_NATIVE_LIVE_KMS_RENDERING=false");
                println!("MELANIA_NATIVE_SESSION_READY=false");
                return Ok(());
            }
        }
        if real_gtk_smoke && state.layer_surfaces.iter()
            .any(|(name,_)|name=="melania-panel") {
            let since=real_gtk_seen_since.get_or_insert_with(Instant::now);
            // Give the actual GtkApplication time to finish constructing
            // widgets and process the Wayland configure; do NOT claim KMS.
            if since.elapsed()>=Duration::from_secs(5) {
                println!("MELANIA_NATIVE_REAL_GTK_PANEL_LAYER_CONFIGURED=true");
                println!("MELANIA_NATIVE_SESSION_READY=false");
                return Ok(());
            }
        }
        if shell_probe && !real_gtk_smoke && (if state.gtk_layer_mode {
            state.layer_surface_count>=gtk_layer_geometry::MAX_GTK_LAYER_SURFACES as u32
        } else {state.xdg_toplevel_count>0 && state.layer_surface_count>0}) {
            let since=both_shell_roles_seen_at.get_or_insert_with(Instant::now);
            // Let the real client receive, ack and finish its configure
            // roundtrips before closing the Wayland server.
            if since.elapsed()>=Duration::from_secs(3) {
                println!("MELANIA_NATIVE_XDG_TOPLEVEL_COUNT={}",state.xdg_toplevel_count);
                println!("MELANIA_NATIVE_LAYER_SURFACE_COUNT={}",state.layer_surface_count);
                println!("MELANIA_NATIVE_SHELL_PROTOCOLS_READY=true");
                println!("MELANIA_NATIVE_SHELL_RENDERED=false");
                println!("MELANIA_NATIVE_SESSION_READY=false");
                return Ok(());
            }
        }
        if state.lock_input_probe{
            if !state.lock_input.input_blocked() && state.delivered_keys>=2 && state.delivered_buttons>=2 && state.focused.is_some(){
                if !begin_lock_input_isolation(&mut state){return Err("lock input probe could not request isolation".into());}
                println!("MELANIA_NATIVE_LOCK_INPUT_GATE_ARMED=true");
                // Not locked: output coverage is not proven in this headless probe.
                display.flush_clients()?;
            }
            if state.lock_input.input_blocked(){
                if state.focused.is_some()||state.delivered_keys!=2||state.delivered_buttons!=2{
                    return Err("ordinary input or focus escaped lock-input gate".into());
                }
                if state.blocked_keys>=2&&state.blocked_buttons>=2{
                    let since=lock_input_seen_at.get_or_insert_with(Instant::now);
                    if since.elapsed()>=Duration::from_secs(3){
                        println!("MELANIA_NATIVE_LOCK_INPUT_BLOCKED_KEYS={}",state.blocked_keys);
                        println!("MELANIA_NATIVE_LOCK_INPUT_BLOCKED_BUTTONS={}",state.blocked_buttons);
                        println!("MELANIA_NATIVE_LOCK_INPUT_GATE_PASS=true");
                        println!("MELANIA_NATIVE_WAYLAND_INPUT_FORWARDED=true");
                        println!("MELANIA_NATIVE_SESSION_READY=false");
                        return Ok(());
                    }
                }
            }
        }
        if !state.lock_input_probe && trusted_ime_pid.is_none() && !shell_probe && !state.pixel_probe &&
           state.delivered_keys>=2 && state.delivered_buttons>=2 &&
           state.focused.is_some() {
            println!("MELANIA_NATIVE_WAYLAND_KEYBOARD_EVENTS={}",state.delivered_keys);
            println!("MELANIA_NATIVE_WAYLAND_POINTER_BUTTON_EVENTS={}",state.delivered_buttons);
            println!("MELANIA_NATIVE_WAYLAND_INPUT_FORWARDED=true");
            println!("MELANIA_NATIVE_SESSION_READY=false");
            return Ok(());
        }
    }
    if persistent_kms && shutdown_flag.load(Ordering::Relaxed) {
        if state.prepared_vt.blocks_input() {
            return Err("prepared VT aborted before fresh verified scanout".into());
        }
        // Stop generating new KMS jobs, but allow an already-submitted frame
        // to finish its real CRTC/vblank receipt before closing the transport.
        // A timeout or transport failure exits via the ERROR cleanup branch.
        state.persistent_shutdown_requested=true;
        let drain_deadline=Instant::now()+Duration::from_secs(4);
        if state.continuous_inflight.is_some() {
            println!("MELANIA_NATIVE_PERSISTENT_KMS_DRAIN_PENDING=true");
        }
        loop {
            // A pause or hotplug may already be queued when SIGTERM arrives.
            // Observe it before even a successfully queued ACK: otherwise
            // an old VT epoch may retire a frame during shutdown. Do not
            // accept or dispatch Wayland client work in this loop.
            events.dispatch(Some(Duration::ZERO), &mut state)?;
            verify_live_presentation(&mut state, integrated_drm.as_ref())?;
            if state.continuous_inflight.is_none() {
                break;
            }
            if Instant::now() >= drain_deadline {
                state.native_presentation_guard.revoke();
                return Err("persistent KMS failed to drain pending DRM flip before shutdown".into());
            }
            state.poll_continuous_kms()?;
            if state.continuous_inflight.is_some() {
                // Only after shutdown: never block the live event loop.
                std::thread::park_timeout(Duration::from_millis(10));
            }
        }
        if idle_wake_probe {
            let [listener_edges,client_edges]=readiness.get();
            println!("MELANIA_NATIVE_READY_WAKE_SAMPLE idle_waits={idle_waits} listener={listener_edges} client={client_edges}");
        }
        if copied_scene_wake {
            let [listener_edges,client_edges]=readiness.get();
            println!("MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_SAMPLE idle_waits={idle_waits} listener={listener_edges} client={client_edges} client_wakes_while_idle={copied_scene_client_wakes}");
        }
        if let Some(trace)=state.copied_ack_trace.take() {
            if trace.len()==49 && trace[0].0==1 && trace[0].1>0 && trace[0].2>0 &&
                trace.windows(2).all(|w|w[1].0==w[0].0+1 && w[1].1>=w[0].1 && w[1].2>w[0].2) {
                for (sequence,generation,monotonic_ns) in trace {
                    println!("MELANIA_NATIVE_COPIED_ACK_TRACE sequence={sequence} generation={generation} monotonic_ns={monotonic_ns}");
                }
            } else {
                println!("MELANIA_NATIVE_COPIED_ACK_TRACE_INVALID=true");
            }
        }
        println!("MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true");
        // A successful drain proves the active source completed. Waiting
        // sources never entered GLES sampling, so they may be canceled
        // without manufacturing a presentation or frame callback.
        if state.direct_gpu_sender.is_some() {
            if state.direct_gpu_clients.has_active() || state.direct_gpu_pending.is_some() ||
                state.direct_gpu_removal_inflight.is_some() || state.direct_gpu_shm_inflight.is_some() {
                return Err("persistent GPU shutdown left an active sampling or removal receipt".into());
            }
            let canceled=state.direct_gpu_clients.cancel_all_waiting();
            let count=canceled.len();
            for resource in canceled {
                state.client_dmabuf_imports.retain(|(known,_)|known!=&resource);
                state.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=&resource);
                resource.release();
            }
            display.flush_clients()?;
            println!("MELANIA_NATIVE_PERSISTENT_GPU_UNSAMPLED_CANCELED={count}");
        }
        state.native_presentation_guard.revoke();
        // With no jobs in flight this shuts down the writer; the receiver
        // observes EOF at a complete frame boundary, rolls the CRTC back,
        // frees FB objects and returns before libseat closes the device.
        state.continuous_worker.take();
        if let Some(join)=integrated_thread.take() {
            join.join()
                .map_err(|_|"persistent DRM rollback thread panicked")?
                .map_err(|error|format!("persistent DRM rollback failed: {error}"))?;
        } else {
            return Err("persistent DRM missing owned presenter thread".into());
        }
        let multi_restored=if let Some((original,receipt))=multi_retire_rx.take() {
            if receipt.try_recv()?!=original {
                return Err("multihead retirement returned the wrong original console route".into());
            }
            println!("MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_CONSUMED=true");
            true
        } else {false};
        let Some(mut owner)=integrated_drm.take() else {
            return Err("persistent DRM lost its libseat owner".into());
        };
        // The presenter has now returned after real CRTC restoration.
        // Queued removal reservations need no synthetic KMS receipts:
        // discard the entire revoked scene, not individual reusable IDs.
        if state.direct_gpu_sender.is_some() {
            state.direct_gpu_removal_queue.revoke();
            println!("MELANIA_NATIVE_PERSISTENT_DIRECT_GPU_ROLLBACK_JOINED=true");
            // Worker and its EGL resources have exited. Only CPU pixels
            // and layout metadata remain in the session-owned store.
            let cache=recovery.lock().map_err(|_|"SHM recovery backing poisoned")?;
            println!("MELANIA_NATIVE_SESSION_RECOVERY_AFTER_RENDERER_EXIT windows={} unbacked={} bytes={}",
                cache.scene().windows().len(),cache.unbacked().len(),cache.scene().used_bytes());
        }
        // A clean persistent shutdown must retain the same DRM primary
        // node identity even after the kernel CRTC rollback completed.
        // Run libseat.close regardless of identity verification outcome.
        revoke_client_dmabuf_gpu(&mut state);
        let identity_result=owner.verify_identity();
        let release_result=owner.release();
        release_result.map_err(|error|format!("{error}"))?;
        identity_result.map_err(|error|format!("{error}"))?;
        println!("MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true");
        println!("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true");
        println!("MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true");
        if multi_restored {
            println!("MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_RELEASED=true");
        }
        println!("NATIVE_SESSION_READY=false");
        return Ok(());
    }
    if trusted_ime_pid.is_some() {
        // No synthetic PASS: only real separate clients may certify the
        // input-method-v2 -> text-input-v3 UTF-8 commit/done handshake.
        return Err(format!(
            "QEMU real IME protocol roundtrip incomplete: trusted_kernel_peers={} untrusted_kernel_peers={} editor_focused={} (no UTF-8 commit/done proof; legacy keys={} buttons={} are NOT IME evidence)",
            ime_trusted_connections,ime_untrusted_connections,
            state.focused.is_some(),state.delivered_keys,state.delivered_buttons
        ).into());
    }
    Err(format!(
        "QEMU Wayland input bridge incomplete: focused={} keys={} buttons={}",
        state.focused.is_some(),state.delivered_keys,state.delivered_buttons
    ).into())
    })();
    if integrated_kms && run_result.is_err() {
        // Release client DMA-BUF EGL images and imported textures before
        // teardown of their libseat kernel GPU; never reuse the VT epoch.
        revoke_client_dmabuf_gpu(&mut state);
        // Close the pending-job producer first, allowing the KMS receiver
        // to observe EOF. Its normal error/Drop path attempts CRTC rollback.
        // Never release the libseat descriptor before this thread ends.
        state.continuous_worker.take();
        if let Some(join)=integrated_thread.take() {
            match join.join() {
                Ok(Ok(()))=>println!("MELANIA_NATIVE_IN_PROCESS_KMS_EARLY_STOP=true"),
                Ok(Err(error))=>eprintln!("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR={error}"),
                Err(_)=>eprintln!("MELANIA_NATIVE_IN_PROCESS_KMS_THREAD_PANICKED=true"),
            }
        }
        if let Some(mut owner)=integrated_drm.take() {
            match owner.release() {
                Ok(())=>println!("MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true"),
                Err(error)=>eprintln!("MELANIA_NATIVE_LIBSEAT_DRM_RELEASE_ERROR={error}"),
            }
        }
        println!("MELANIA_NATIVE_IN_PROCESS_KMS_ERROR_CLEANUP_ATTEMPTED=true");
    }
    // DRM release above is independent of vendor service teardown: a bad
    // broker cannot prevent kernel cleanup. The render loop is no longer
    // running, so this bounded retirement wait cannot stall live frames.
    let portal_result=if let (Some(mut portals),Some(package),Some(socket))=
        (native_portals.take(),package,native_portal_socket.take()) {
        use native_portal_controller::Progress;
        let deadline=Instant::now()+Duration::from_secs(17);
        portals.request_stop(Instant::now());
        loop {
            let now=Instant::now();
            match portals.tick(package,&seat_name,&socket,now) {
                Progress::Retired=>{
                    println!("MELANIA_NATIVE_PORTALS_RETIRED=true");
                    break Ok(());
                }
                Progress::Failed=>break Err("native portal retirement could not be verified"),
                _ if now>=deadline=>break Err("native portal retirement exceeded deadline"),
                _=>std::thread::park_timeout(Duration::from_millis(10)),
            }
        }
    } else {Ok(())};
    if let Err(error)=portal_result {
        eprintln!("MELANIA_NATIVE_PORTAL_RETIREMENT_FAILED={error}");
        if run_result.is_ok() {return Err(error.into());}
    }
    run_result
}

#[cfg(test)]
mod atomic_crtc_receipt_tests {
    use super::publish_verified_crtc_receipt;
    use std::{fs,path::PathBuf,time::{SystemTime,UNIX_EPOCH}};

    fn temp_receipt()->(PathBuf,PathBuf) {
        let nanos=SystemTime::now().duration_since(UNIX_EPOCH)
            .unwrap().as_nanos();
        let dir=std::env::temp_dir().join(format!(
            "melania-atomic-crtc-{}-{nanos}",std::process::id()
        ));
        fs::create_dir(&dir).unwrap();
        let marker=dir.join("managed-minimize-frame14-acked");
        (dir,marker)
    }

    #[test]
    fn completed_kernel_receipt_is_only_visible_after_atomic_rename() {
        let (dir,marker)=temp_receipt();
        publish_verified_crtc_receipt(&marker).unwrap();
        assert_eq!(fs::read_to_string(&marker).unwrap(),
                   "verified CRTC route and framebuffer ACK\n");
        assert!(!marker.with_extension("pending").exists());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn incomplete_staged_receipt_cannot_be_published_or_accepted() {
        let (dir,marker)=temp_receipt();
        fs::write(marker.with_extension("pending"),b"partial").unwrap();
        assert!(publish_verified_crtc_receipt(&marker).is_err());
        assert!(!marker.exists());
        assert_eq!(fs::read(&marker.with_extension("pending")).unwrap(),b"partial");
        fs::remove_dir_all(dir).unwrap();
    }
}

#[cfg(test)]
mod managed_role_commit_tests {
    use super::accepts_managed_role_buffer;

    #[test]
    fn role_resize_refuses_stale_client_images_until_matching_wl_shm_arrives() {
        assert!(accepts_managed_role_buffer(None,(360,224)));
        assert!(accepts_managed_role_buffer(None,(400,240)));
        assert!(!accepts_managed_role_buffer(Some((1280,800)),(360,224)));
        assert!(!accepts_managed_role_buffer(Some((1280,800)),(1280,799)));
        assert!(accepts_managed_role_buffer(Some((1280,800)),(1280,800)));
        assert!(!accepts_managed_role_buffer(Some((360,224)),(1280,800)));
        assert!(accepts_managed_role_buffer(Some((360,224)),(360,224)));
    }
}

#[cfg(test)]
mod native_xdg_move_grant_tests {
    use super::take_xdg_pointer_press;
    use smithay::utils::SERIAL_COUNTER;
    #[test]
    fn exact_real_press_serial_surface_and_one_shot_are_required() {
        let serial=SERIAL_COUNTER.next_serial();
        let unrelated=SERIAL_COUNTER.next_serial();
        let mut grant=Some((42u64,serial));
        assert!(!take_xdg_pointer_press(&mut grant,&42u64,unrelated));
        assert!(grant.is_none());
        grant=Some((42,serial));
        assert!(!take_xdg_pointer_press(&mut grant,&43,serial));
        assert!(grant.is_none());
        grant=Some((42,serial));
        assert!(take_xdg_pointer_press(&mut grant,&42,serial));
        assert!(!take_xdg_pointer_press(&mut grant,&42,serial));
    }
}

#[cfg(test)]
mod native_scroll_stage90_tests {
    use super::bounded_v120;

    #[test]
    fn fractional_wheel_units_round_with_finite_bounds() {
        assert_eq!(bounded_v120(Some(120.0)),Some(120));
        assert_eq!(bounded_v120(Some(-120.0)),Some(-120));
        assert_eq!(bounded_v120(Some(59.8)),Some(60));
        assert_eq!(bounded_v120(None),None);
    }

    #[test]
    fn corrupt_scroll_payload_cannot_reach_wayland() {
        assert_eq!(bounded_v120(Some(f64::NAN)),None);
        assert_eq!(bounded_v120(Some(f64::INFINITY)),None);
        assert_eq!(bounded_v120(Some(1e30)),None);
    }
}

#[cfg(test)]
mod trusted_ime_peer_tests {
    use super::trusted_ime_peer;
    #[test]
    fn only_exact_kernel_socket_pid_is_privileged() {
        assert!(trusted_ime_peer(Some(1201),1201));
        assert!(!trusted_ime_peer(Some(1202),1201));
        assert!(!trusted_ime_peer(None,1201));
        assert!(!trusted_ime_peer(Some(1),1));
        assert!(!trusted_ime_peer(Some(0),1201));
        assert!(!trusted_ime_peer(Some(1201),0));
        assert!(!trusted_ime_peer(Some(1201),1));
    }
}


#[cfg(test)]
mod ime_guest_lifecycle_tests {
    use super::{ImeGuestLifecycle,Ordering};
    #[test]
    fn requires_exactly_three_authenticated_socket_lifecycles() {
        let tracker=ImeGuestLifecycle::default();
        assert!(!tracker.all_three_disconnected(1,2));
        tracker.trusted_disconnects.store(1,Ordering::Release);
        assert!(!tracker.all_three_disconnected(1,2));
        tracker.ordinary_disconnects.store(1,Ordering::Release);
        assert!(!tracker.all_three_disconnected(1,2));
        tracker.ordinary_disconnects.store(2,Ordering::Release);
        assert!(tracker.all_three_disconnected(1,2));
        // A different client count or a reconnect fails closed.
        assert!(!tracker.all_three_disconnected(2,2));
        assert!(!tracker.all_three_disconnected(1,3));
        tracker.trusted_disconnects.store(2,Ordering::Release);
        assert!(!tracker.all_three_disconnected(1,2));
    }
}


use smithay::xwayland::{X11Surface,X11Wm,XWayland,XWaylandEvent,XwmHandler,
    xwm::{XwmId,Reorder,ResizeEdge,X11Window}};
use smithay::wayland::xwayland_shell::{XWaylandShellHandler,XWaylandShellState};

fn start_native_xwayland(display:&DisplayHandle,loop_handle:calloop::LoopHandle<'static,BridgeState>)
    ->Result<(),Box<dyn Error>> {
    use std::process::Stdio;
    let wm_handle=loop_handle.clone();
    // Only the disposable test requests protocol tracing from its child.
    // Normal diagnostics must not dump a user's XWayland traffic.
    let wire_trace=(std::env::var("MELANIA_NATIVE_XWAYLAND_WIRE_TEST").as_deref()
        ==Ok("YES_DISPOSABLE_QEMU")).then_some(("WAYLAND_DEBUG","client"));
    let (server,client)=XWayland::spawn(display,None,
        wire_trace,false,Stdio::null(),Stdio::inherit(),|_|{})?;
    loop_handle.insert_source(server,move |event,_,state|{
        match event {
            XWaylandEvent::Ready{x11_socket,display_number}=>{
                if !state.lifecycle.seat_active() || state.native_presentation_guard.permanently_revoked() {return;}
                match X11Wm::start_wm(wm_handle.clone(),x11_socket,client.clone()) {
                    Ok(wm)=>{
                        state.native_xwm=Some(wm);
                        state.native_x11_clipboard_loop=Some(wm_handle.clone());
                        state.sync_native_wayland_clipboard();
                        println!("MELANIA_NATIVE_XWAYLAND_READY DISPLAY=:{display_number}");
                    },
                    Err(error)=>eprintln!("native XWayland WM startup failed: {error}"),
                }
            },
            XWaylandEvent::Error=>eprintln!("native XWayland server startup failed"),
        }
    }).map_err(|error|error.error)?;
    Ok(())
}

#[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
struct PackagedX11Startup {
    result:std::rc::Rc<std::cell::Cell<Option<bool>>>,
    since:Instant,
    event_loop:calloop::LoopHandle<'static,BridgeState>,
    server_source:calloop::RegistrationToken,
    _authority:melania_native::native_x11_authority::LocalXAuthority,
}

#[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
impl Drop for PackagedX11Startup {
    fn drop(&mut self) {
        // A disabled Ready source still holds its callback and the server.
        // Remove it explicitly to break the callback's loop reference.
        self.event_loop.remove(self.server_source);
    }
}

#[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
fn start_packaged_xwayland(display:&DisplayHandle,
    loop_handle:calloop::LoopHandle<'static,BridgeState>, epoch:PresentationToken)
    ->Result<PackagedX11Startup,Box<dyn Error>> {
    use melania_native::native_x11_authority::LocalXAuthority;
    use std::{os::unix::fs::MetadataExt, path::Path, process::Stdio};
    // Only the fixed distribution binary in trusted, non-writable directories.
    let binary=Path::new("/usr/bin/Xwayland");
    for path in [Path::new("/"),Path::new("/usr"),Path::new("/usr/bin"),binary] {
        let attr=fs::symlink_metadata(path)?;
        if attr.uid()!=0 || attr.mode()&0o022!=0 ||
            if path==binary {!attr.is_file() || attr.mode()&0o111==0 || attr.mode()&0o6000!=0}
            else {!attr.is_dir()} {
            return Err("untrusted distribution XWayland binary".into());
        }
    }
    let runtime=PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("missing verified runtime for XWayland")?);
    // Private preview display; no scanning or connection to an existing server.
    const PREVIEW_DISPLAY:u16=317;
    let authority=LocalXAuthority::prepare(&runtime,PREVIEW_DISPLAY)?;
    let argument=authority.local_server_args();
    let (server,client)=XWayland::spawn_local_authenticated(display,u32::from(PREVIEW_DISPLAY),
        std::iter::empty::<(&str,&str)>(),Stdio::null(),Stdio::inherit(),|_|{},
        binary,Path::new(argument[3]))?;
    let result=std::rc::Rc::new(std::cell::Cell::new(None));
    let completion=result.clone();
    let wm_handle=loop_handle.clone();
    let server_source=loop_handle.insert_source(server,move |event,_,state|{
        let XWaylandEvent::Ready{x11_socket,display_number}=event else {
            completion.set(Some(false));
            return;
        };
        if state.native_clipboard_epoch()!=Some(epoch) || state.gpu_watch.revoked() ||
            display_number!=u32::from(PREVIEW_DISPLAY) || state.native_xwm.is_some() {
            completion.set(Some(false));
            return;
        }
        match X11Wm::start_wm(wm_handle.clone(),x11_socket,client.clone()) {
            Ok(wm)=>{
                state.native_xwm=Some(wm);
                state.native_x11_clipboard_loop=Some(wm_handle.clone());
                state.sync_native_wayland_clipboard();
                completion.set(Some(true));
                println!("MELANIA_PACKAGED_X11_READY=true");
            }
            Err(_)=>completion.set(Some(false)),
        }
    }).map_err(|error|error.error)?;
    Ok(PackagedX11Startup{result,since:Instant::now(),event_loop:loop_handle,server_source,_authority:authority})
}

#[derive(Clone,Copy,Debug,Eq,PartialEq)]
struct X11ClipboardOffer {
    epoch:PresentationToken,
    revision:u64,
}

fn x11_clipboard_mimes(mimes:Vec<String>)->Vec<String> {
    // At most two canonical strings, no URI lists or binary formats.
    ["text/plain;charset=utf-8","text/plain"].into_iter()
        .filter(|allowed|mimes.iter().any(|mime|mime.as_str()==*allowed))
        .map(str::to_owned).collect()
}

impl BridgeState {
    fn native_clipboard_epoch(&self)->Option<PresentationToken> {
        self.native_presentation_guard.ticket(self.lifecycle.seat_active() &&
            !self.lock_input.input_blocked() && !self.installed_withdrawal_parked && self.gpu_watch.connector_reprobe_pending().is_none())
    }

    fn native_x11_clipboard_focused(&self,xwm:XwmId)->bool {
        if self.native_clipboard_epoch().is_none() || self.native_x11_clipboard_loop.is_none() ||
            !self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {return false;}
        self.seat.get_keyboard().and_then(|key|key.current_focus()).is_some_and(|focus|
            matches!(&focus,NativeKeyboardTarget::X11{role,..} if focus.alive() &&
                self.native_x11_admitted(role) && self.known_window_surfaces.id_of(role)
                    .is_some_and(|id|self.direct_gpu_layout.is_visible(id)==Some(true))))
    }

    fn sync_native_wayland_clipboard(&mut self) {
        let epoch=self.native_clipboard_epoch();
        let mimes=self.native_wayland_clipboard.as_ref()
            .filter(|(owner,_)|epoch==Some(*owner)).map(|(_,mimes)|mimes.clone());
        let ready=mimes.is_some();
        if let Some(wm)=self.native_xwm.as_mut() {
            match wm.new_selection(SelectionTarget::Clipboard,mimes) {
                Ok(()) if ready=>println!("MELANIA_NATIVE_WAYLAND_PLAIN_CLIPBOARD_OFFER_READY=true"),
                Ok(())=>{},
                Err(error)=>eprintln!("native Wayland clipboard announcement failed: {error}"),
            }
        }
    }

    fn clear_native_x11_clipboard(&mut self) {
        if let Some((offer,_))=self.native_x11_clipboard_offer.take() {
            let ours=current_data_device_selection_userdata(&self.seat)
                .is_some_and(|current|*current==offer);
            if ours {clear_data_device_selection(&self.display_handle,&self.seat);}
        }
    }

    fn release_unsampled_x11_buffer(&mut self,buffer:wl_buffer::WlBuffer) {
        if !self.direct_gpu_clients.contains_resource(&buffer) &&
            !self.native_x11_initial_buffers.iter().any(|(_,held,_,_)|held==&buffer) {
            self.client_dmabuf_imports.retain(|(known,_)|known!=&buffer);
            if buffer.is_alive() {buffer.release();}
        }
    }

    fn drop_native_x11_initial_buffer(&mut self,surface:&WlSurface) {
        if let Some(index)=self.native_x11_initial_buffers.iter().position(|(role,_,_,_)|role==surface) {
            let (_,buffer,_,_)=self.native_x11_initial_buffers.remove(index);
            self.release_unsampled_x11_buffer(buffer);
        }
    }

    fn drain_native_x11_initial_buffers(&mut self) {
        for (_,buffer,_,_) in std::mem::take(&mut self.native_x11_initial_buffers) {
            self.release_unsampled_x11_buffer(buffer);
        }
    }

    fn hold_native_x11_initial_buffer(&mut self,surface:&WlSurface,buffer:wl_buffer::WlBuffer) {
        use smithay::wayland::{compositor::get_role,xwayland_shell::XWAYLAND_SHELL_ROLE};
        let Some(epoch)=self.native_clipboard_epoch().filter(|_|self.persistent_gpu_resize() &&
            self.native_x11_clipboard_loop.is_some() && get_role(surface)==Some(XWAYLAND_SHELL_ROLE))
        else {self.release_unsampled_x11_buffer(buffer);return;};
        if self.direct_gpu_clients.contains_resource(&buffer) ||
            self.native_x11_initial_buffers.iter().any(|(_,held,_,_)|held==&buffer) {return;}
        self.drop_native_x11_initial_buffer(surface);
        let size=if let Ok(dma)=smithay::wayland::dmabuf::get_dmabuf(&buffer) {
            if !self.client_dmabuf_epochs.admits(&buffer.id(),Some(epoch)) {
                self.release_unsampled_x11_buffer(buffer);
                return;
            }
            let size=dma.size();
            Some((size.w,size.h))
        } else {
            with_buffer_contents(&buffer,|_,_,meta|(meta.width,meta.height)).ok()
        };
        if self.native_x11_initial_buffers.len()>=16 ||
            !size.is_some_and(|(w,h)|melania_native::window_placement::retained_gpu_geometry(1,w,h).is_some()) {
            self.release_unsampled_x11_buffer(buffer);
            return;
        }
        self.native_x11_initial_buffers.push((surface.clone(),buffer,epoch,Instant::now()));
        println!("MELANIA_NATIVE_XWAYLAND_ROOT_BUFFER_AWAITING_ASSOCIATION=true");
    }

    fn replay_native_x11_initial_buffers(&mut self) {
        let mut i=0;
        while i<self.native_x11_initial_buffers.len() {
            let (role,buffer,epoch,received)=&self.native_x11_initial_buffers[i];
            let fresh=role.is_alive() && buffer.is_alive() && self.native_clipboard_epoch()==Some(*epoch) &&
                received.elapsed()<Duration::from_secs(3);
            let associated=fresh && self.native_x11_admitted(role);
            if fresh && !associated {i+=1;continue;}
            let (role,buffer,_,_)=self.native_x11_initial_buffers.remove(i);
            if associated {
                println!("MELANIA_NATIVE_XWAYLAND_ASSOCIATED_BUFFER_REPLAY=true");
                self.queue_native_x11_direct_buffer(&role,buffer);
            } else {
                self.release_unsampled_x11_buffer(buffer);
            }
        }
    }

    fn queue_native_x11_direct_buffer(&mut self,surface:&WlSurface,buffer:wl_buffer::WlBuffer) {
        if !self.native_x11_admitted(surface) || self.native_clipboard_epoch().is_none() {
            self.release_unsampled_x11_buffer(buffer);
            return;
        }
        if self.direct_gpu_clients.contains_resource(&buffer) {return;}
        let epoch=self.native_clipboard_epoch();
        let is_dma=smithay::wayland::dmabuf::get_dmabuf(&buffer).is_ok();
        if is_dma && self.verified_shm_outputs.as_ref()
            .is_some_and(|known|known.legacy_physical_scale.is_none()) {
            self.release_unsampled_x11_buffer(buffer);
            return;
        }
        let source=if let Ok(dma)=smithay::wayland::dmabuf::get_dmabuf(&buffer) {
            let size=dma.size();
            if !self.client_dmabuf_epochs.admits(&buffer.id(),epoch) ||
                !self.persistent_gpu_resize_accepts(surface,size.w,size.h) ||
                melania_native::window_placement::retained_gpu_geometry(1,size.w,size.h).is_none() {
                self.release_unsampled_x11_buffer(buffer);
                return;
            }
            if !self.client_dmabuf_imports.iter().any(|(known,_)|known==&buffer) {
                if self.client_dmabuf_imports.len()>=melania_native::native_client_dmabuf::MAX_CLIENT_IMPORTS {
                    self.release_unsampled_x11_buffer(buffer);
                    return;
                }
                let imported=self.client_dmabuf_renderer.as_mut().and_then(|renderer|
                    melania_native::native_client_dmabuf::import_client_dmabuf(renderer,dma).ok());
                let Some(texture)=imported else {self.release_unsampled_x11_buffer(buffer);return;};
                self.client_dmabuf_imports.push((buffer.clone(),texture));
            }
            None
        } else {
            let copied=with_buffer_contents(&buffer,|ptr,len,meta|
                melania_native::owned_shm::copy_retained_gpu_client_shm(ptr,len,meta));
            let Ok(Ok(source))=copied else {
                eprintln!("MELANIA_NATIVE_XWAYLAND_ROOT_BUFFER_UNSUPPORTED=true");
                self.release_unsampled_x11_buffer(buffer);
                return;
            };
            if self.multihead_fractional.is_some() {
                let one_to_one=with_states(surface,|states|{
                    let viewport=*states.cached_state.get::<ViewportCachedState>().current();
                    let mut attrs=states.cached_state.get::<SurfaceAttributes>();
                    let attrs=attrs.current();
                    attrs.buffer_scale==1 && attrs.buffer_transform==wl_output::Transform::Normal &&
                        viewport.src.is_none() && viewport.dst.is_none()
                });
                if !one_to_one {
                    self.continuous_submission_failure.record("mixed native XWayland requires a one-to-one SHM source before output scaling".into());
                    self.release_unsampled_x11_buffer(buffer);
                    return;
                }
            }
            let (w,h)=source.dimensions();
            if !self.persistent_gpu_resize_accepts(surface,w,h) ||
                melania_native::window_placement::retained_gpu_geometry(1,w,h).is_none() {
                self.release_unsampled_x11_buffer(buffer);
                return;
            }
            Some(source)
        };
        match self.direct_gpu_clients.stage(surface.clone(),buffer.clone()) {
            GpuQueueAdmission::Queued(replaced)=>{
                if self.qemu_x11_sleep_replay {
                    // Xwayland can attach a black map-time SHM buffer before
                    // GTK paints. Keep dispatching until a matching paint is
                    // accepted and all queues/real KMS receipts have drained.
                    self.qemu_x11_sleep_painted=source.as_ref()
                        .is_some_and(qemu_x11_sleep_identity::original_gtk_paint);
                    println!("MELANIA_NATIVE_X11_PRESLEEP_SHM_HAS_GTK_PAINT={}",self.qemu_x11_sleep_painted);
                }
                if let Some(old)=replaced {
                    self.direct_gpu_shm_waiting.retain(|(known,_,_)|known!=&old);
                    self.release_unsampled_x11_buffer(old);
                }
                if let Some(source)=source {self.direct_gpu_shm_waiting.push((buffer,source,None));}
                println!("MELANIA_NATIVE_XWAYLAND_GPU_BUFFER_QUEUED={} root=true",if is_dma {"dmabuf"} else {"shm"});
                if let Err(error)=self.submit_continuous_frame() {
                    self.continuous_submission_failure.record(error.to_string());
                }
            }
            GpuQueueAdmission::Busy=>{},
            GpuQueueAdmission::Full(rejected)=>self.release_unsampled_x11_buffer(rejected),
        }
    }

    fn native_x11_admitted(&self,surface:&WlSurface)->bool {
        self.native_xwm.is_some() && self.persistent_gpu_resize() &&
            self.lifecycle.seat_active() && !self.native_presentation_guard.permanently_revoked() &&
            self.native_x11_roles.iter().any(|(role,x11)|
                role==surface && x11.alive() && x11.is_mapped() && !x11.is_override_redirect())
    }

    fn native_gpu_root(&self,surface:&WlSurface)->bool {
        self.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface) ||
            self.native_x11_admitted(surface)
    }

    fn associate_native_x11(&mut self,x11:X11Surface,surface:Option<WlSurface>) {
        if !self.persistent_gpu_resize() || !self.lifecycle.seat_active() ||
            self.native_presentation_guard.permanently_revoked() ||
            !x11.alive() || !x11.is_mapped() || x11.is_override_redirect() {return;}
        let Some(surface)=surface.or_else(||x11.wl_surface()) else{return;};
        if self.native_x11_roles.iter().any(|(role,window)|role==&surface || window==&x11) {return;}
        if self.native_x11_roles.len()>=16 {let _=x11.set_mapped(false);return;}
        self.native_x11_roles.push((surface,x11));
        println!("MELANIA_NATIVE_XWAYLAND_ROOT_ASSOCIATED=true");
    }

    fn remove_native_x11(&mut self,x11:&X11Surface) {
        if let Some(index)=self.native_x11_roles.iter().position(|(_,window)|window==x11) {
            let (surface,_)=self.native_x11_roles.remove(index);
            self.retire_native_window(surface);
        }
    }
}

impl XWaylandShellHandler for BridgeState {
    fn xwayland_shell_state(&mut self)->&mut XWaylandShellState {
        self.native_xwayland_shell.as_mut().expect("native XWayland opt-in")
    }
    fn surface_associated(&mut self,_:XwmId,surface:WlSurface,x11:X11Surface) {
        self.associate_native_x11(x11,Some(surface));
    }
}
smithay::delegate_xwayland_shell!(BridgeState);
impl XwmHandler for BridgeState {
    fn xwm_state(&mut self,_:XwmId)->&mut X11Wm {
        self.native_xwm.as_mut().expect("active native XWM")
    }
    fn new_window(&mut self,_:XwmId,_:X11Surface) {}
    fn new_override_redirect_window(&mut self,_:XwmId,_:X11Surface) {}
    fn map_window_request(&mut self,_:XwmId,window:X11Surface) {
        if self.lifecycle.seat_active() && !self.native_presentation_guard.permanently_revoked() &&
            window.set_mapped(true).is_ok() {self.associate_native_x11(window,None);}
    }
    fn map_window_notify(&mut self,_:XwmId,window:X11Surface) {
        self.associate_native_x11(window,None);
    }
    fn mapped_override_redirect_window(&mut self,_:XwmId,_:X11Surface) {}
    fn unmapped_window(&mut self,_:XwmId,window:X11Surface) {self.remove_native_x11(&window);}
    fn destroyed_window(&mut self,_:XwmId,window:X11Surface) {self.remove_native_x11(&window);}
    fn configure_request(&mut self,_:XwmId,window:X11Surface,
        _x:Option<i32>,_y:Option<i32>,w:Option<u32>,h:Option<u32>,_:Option<Reorder>) {
        if window.is_override_redirect() || self.native_x11_resize.as_ref().is_some_and(|(role,_,_)|
            window.wl_surface().as_ref()==Some(role)) {return;}
        let mut geo=window.geometry();
        if let Some(w)=w {geo.size.w=w.clamp(1,1268) as i32;}
        if let Some(h)=h {geo.size.h=h.clamp(1,788) as i32;}
        let _=window.configure(geo);
    }
    fn configure_notify(&mut self,_:XwmId,_:X11Surface,_:Rectangle<i32,Logical>,_:Option<X11Window>) {}
    fn maximize_request(&mut self,xwm:XwmId,window:X11Surface) {
        if let Some(slot)=self.native_x11_slot(xwm,&window) {
            self.request_gpu_managed_geometry(slot,Some(EdgeDrop::Maximize));
        }
    }
    fn unmaximize_request(&mut self,xwm:XwmId,window:X11Surface) {
        if let Some(slot)=self.native_x11_slot(xwm,&window) {
            self.request_gpu_managed_geometry(slot,None);
        }
    }
    fn minimize_request(&mut self,xwm:XwmId,window:X11Surface) {
        if let Some(slot)=self.native_x11_slot(xwm,&window) {
            self.direct_gpu_selected=Some(slot);
            self.request_gpu_visibility(slot,false);
        }
    }
    fn unminimize_request(&mut self,xwm:XwmId,window:X11Surface) {
        if let Some(slot)=self.native_x11_slot(xwm,&window) {
            self.request_gpu_visibility(slot,true);
        }
    }
    fn resize_request(&mut self,xwm:XwmId,window:X11Surface,button:u32,edge:ResizeEdge) {
        let direction=match edge {
            ResizeEdge::Top=>ResizeDirection::Top,ResizeEdge::Bottom=>ResizeDirection::Bottom,
            ResizeEdge::Left=>ResizeDirection::Left,ResizeEdge::Right=>ResizeDirection::Right,
            ResizeEdge::TopLeft=>ResizeDirection::TopLeft,ResizeEdge::TopRight=>ResizeDirection::TopRight,
            ResizeEdge::BottomLeft=>ResizeDirection::BottomLeft,ResizeEdge::BottomRight=>ResizeDirection::BottomRight,
            _=>return,
        };
        self.begin_native_x11_grab(xwm,window,button,InteractionKind::Resize(direction));
    }
    fn move_request(&mut self,xwm:XwmId,window:X11Surface,button:u32) {
        self.begin_native_x11_grab(xwm,window,button,InteractionKind::Move);
    }
    fn allow_selection_access(&mut self,xwm:XwmId,ty:SelectionTarget)->bool {
        ty==SelectionTarget::Clipboard && self.native_x11_clipboard_focused(xwm) &&
            self.native_wayland_clipboard.as_ref()
                .is_some_and(|(owner,_)|self.native_clipboard_epoch()==Some(*owner))
    }
    fn send_selection(&mut self,xwm:XwmId,ty:SelectionTarget,mime:String,fd:OwnedFd) {
        if !self.allow_selection_access(xwm,ty) ||
            !self.native_wayland_clipboard.as_ref().is_some_and(|(_,mimes)|mimes.contains(&mime)) {return;}
        if let Err(error)=request_data_device_client_selection(&self.seat,mime,fd) {
            eprintln!("native Wayland clipboard transfer failed: {error}");
        }
    }
    fn new_selection(&mut self,xwm:XwmId,ty:SelectionTarget,mimes:Vec<String>) {
        if ty!=SelectionTarget::Clipboard ||
            !self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {return;}
        // A new X owner invalidates the previous proxy even if the new
        // owner lacks keyboard focus. Never read a changed X selection
        // through a previously issued Wayland offer.
        self.clear_native_x11_clipboard();
        if !self.native_x11_clipboard_focused(xwm) {return;}
        let mimes=x11_clipboard_mimes(mimes);
        if mimes.is_empty() {return;}
        let Some(epoch)=self.native_clipboard_epoch() else {return;};
        let Some(revision)=self.native_x11_clipboard_revision.checked_add(1) else {return;};
        self.native_x11_clipboard_revision=revision;
        self.native_wayland_clipboard=None;
        let offer=X11ClipboardOffer{epoch,revision};
        self.native_x11_clipboard_offer=Some((offer,mimes.clone()));
        set_data_device_selection(&self.display_handle,&self.seat,mimes,offer);
        println!("MELANIA_NATIVE_X11_PLAIN_CLIPBOARD_OFFER_READY=true");
    }
    fn cleared_selection(&mut self,xwm:XwmId,ty:SelectionTarget) {
        if ty==SelectionTarget::Clipboard &&
            self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {
            self.clear_native_x11_clipboard();
        }
    }
    fn disconnected(&mut self,xwm:XwmId) {
        if !self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {return;}
        self.clear_native_x11_clipboard();
        self.drain_native_x11_initial_buffers();
        // Keep WM state present until Smithay's event callback unwinds.
        self.native_x11_clipboard_loop=None;
        let roles=std::mem::take(&mut self.native_x11_roles);
        for (surface,_) in roles {self.retire_native_window(surface);}
        eprintln!("MELANIA_NATIVE_XWAYLAND_DISCONNECTED");
    }
}
impl BridgeState {
    fn native_x11_slot(&self,xwm:XwmId,window:&X11Surface)->Option<u64> {
        if !self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) {return None;}
        let surface=window.wl_surface()?;
        if !self.native_x11_admitted(&surface) {return None;}
        self.known_window_surfaces.id_of(&surface)
    }
    fn begin_native_x11_grab(&mut self,xwm:XwmId,window:X11Surface,button:u32,kind:InteractionKind) {
        if button!=1 || !self.native_xwm.as_ref().is_some_and(|wm|wm.id()==xwm) ||
            !self.pointer_buttons_held.contains(&0x110) ||
            self.window_interaction.active_key().is_some() ||
            self.continuous_inflight.is_some() || self.direct_gpu_pending.is_some() ||
            self.gpu_resize_pending.is_some() || self.native_x11_resize.is_some() {return;}
        let Some(surface)=window.wl_surface() else{return;};
        if !self.native_x11_admitted(&surface) || self.focused.as_ref()!=Some(&surface) ||
            self.gpu_forwarded_left.as_ref()!=Some(&surface) ||
            !self.last_xdg_press.as_ref().is_some_and(|(role,_)|role==&surface) {return;}
        let Some(slot)=self.known_window_surfaces.id_of(&surface) else{return;};
        if self.direct_gpu_layout.is_visible(slot)!=Some(true) ||
            self.gpu_restore_rects.contains_key(&slot) ||
            self.native_x11_mode_pending.is_some() || self.native_x11_mode_inflight.is_some() {return;}
        let Some(rect)=self.direct_gpu_layout.geometry(slot) else{return;};
        self.last_xdg_press=None;
        if self.window_interaction.begin(slot,WindowRect{x:rect.x,y:rect.y,
            width:rect.width,height:rect.height},self.pointer_position.x,
            self.pointer_position.y,kind) {
            self.direct_gpu_selected=Some(slot);
            println!("MELANIA_NATIVE_X11_GRAB_GRANTED={slot} kind={kind:?}");
        }
    }
}

#[cfg(test)]
mod native_x11_clipboard_tests {
    use super::*;
    #[test]
    fn native_proxy_only_exports_unique_plain_text_mime_types() {
        let input=["text/uri-list","text/plain","image/png","text/plain",
            "text/plain;charset=utf-8","text/plain;charset=UTF-16"];
        let mimes=x11_clipboard_mimes(input.into_iter().map(str::to_owned).collect());
        assert_eq!(mimes,["text/plain;charset=utf-8","text/plain"]);
        assert!(x11_clipboard_mimes(vec!["application/octet-stream".to_owned()]).is_empty());
    }
}
