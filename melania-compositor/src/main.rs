//! Melania's initial nested Wayland compositor.
//!
//! Milestone M1: listen on a dedicated Wayland socket, manage xdg-toplevels,
//! route keyboard and pointer focus, advertise wl_data_device (including DnD),
//! and render client surface trees into a host window using Smithay/winit.
//!
//! This is deliberately *not* a display manager / DRM session / full desktop.
//! The compositing and protocol APIs follow Smithay 0.7.0. Run nested only.
mod window_preview;
mod aero_blur;
#[cfg(feature="workspace-gesture-fixture")]
mod workspace_gesture_fixture;
#[cfg(feature="xwayland")]
mod xwayland_bridge;

use std::{collections::VecDeque, error::Error, ffi::{OsStr, OsString}, fs, io::{self, Write}, os::{fd::OwnedFd, unix::{fs::PermissionsExt, net::{UnixListener, UnixDatagram}}}, path::{Path, PathBuf}, process::{Child, Command}, sync::Arc, thread, time::{Duration, Instant}};

use smithay::{
    backend::{
        input::{AbsolutePositionEvent, Axis, ButtonState, Event, InputEvent, KeyboardKeyEvent, KeyState, PointerAxisEvent, PointerButtonEvent},
        renderer::{
            element::{surface::{render_elements_from_surface_tree, WaylandSurfaceRenderElement}, Element, Kind},
            gles::GlesRenderer,
            utils::{draw_render_elements, on_commit_buffer_handler},
            Color32F, Frame, Renderer,
        },
        winit::{self, WinitEvent},
    },
    delegate_compositor, delegate_data_device, delegate_layer_shell, delegate_output, delegate_seat, delegate_shm, delegate_xdg_shell,
    desktop::{layer_map_for_output, LayerSurface as DesktopLayerSurface, Space, Window, WindowSurfaceType},
    output::{Mode, Output, PhysicalProperties, Scale, Subpixel},
    input::{
        keyboard::{keysyms, FilterResult},
        pointer::{AxisFrame, ButtonEvent, CursorImageStatus, MotionEvent},
        Seat, SeatHandler, SeatState,
    },
    reexports::wayland_server::{
        backend::{ClientData, ClientId, DisconnectReason},
        protocol::{wl_buffer, wl_output::WlOutput, wl_seat, wl_surface::{self, WlSurface}},
        Client, Display, DisplayHandle, ListeningSocket, Resource,
    },
    utils::{Logical, Point, Rectangle, Serial, Transform, SERIAL_COUNTER},
    wayland::{
        buffer::BufferHandler,
        fractional_scale::{FractionalScaleManagerState,FractionalScaleHandler,with_fractional_scale},
        viewporter::ViewporterState,
        compositor::{with_surface_tree_downward, CompositorClientState, CompositorHandler,
                     CompositorState, SurfaceAttributes, TraversalAction, with_states},
        selection::{data_device::{set_data_device_focus, ClientDndGrabHandler,
                      DataDeviceHandler, DataDeviceState, ServerDndGrabHandler}, SelectionHandler},
        output::{OutputHandler, OutputManagerState},
        shell::{xdg::{PopupSurface, PositionerState, ToplevelSurface, XdgShellHandler, XdgShellState, XdgToplevelSurfaceData},
                wlr_layer::{WlrLayerShellHandler, WlrLayerShellState, LayerSurface as WlrLayerSurface, Layer as WlrLayer}},
        shm::{ShmHandler, ShmState},
    },
};
use ::winit::platform::pump_events::PumpStatus;
use wayland_protocols::xdg::shell::server::xdg_toplevel;
use melania_core::{Rect as CoreRect, interaction::{Edges, Interaction, Operation}};
use melania_shell_model::{detect_snap, snap_geometry, Geometry as ShellRect, SnapZone};
use melania_shell_model::keyboard_navigation::{adjacent_window_destination, adjacent_workspace, cycle_window_id};
use melania_shell_model::workarea::fit_initial_window;
use melania_control::{start_toggle_socket_path, Command as ControlCommand, WindowInfo, ACK, respond_error, respond_list, read_command, respond_workspace, SOCKET_ENV};
use melania_workspaces::Workspaces;

/// Valid for exactly one pointer press. Requests using old or fabricated serials
/// cannot start a compositor-controlled move or resize.
struct PressRecord { serial: Serial, surface: WlSurface }
struct ActiveInteraction { surface: WlSurface, model: Interaction }

/// Each window gets a compositor-local, monotonically increasing identifier.
/// Wayland resource IDs alone are not globally unique across clients.
struct ManagedWindow {
    id: u64,
    window: Window,
    surface: WlSurface,
    minimized: bool,
    saved_position: (i32, i32),
    /// Geometry before maximizing; necessary to restore rather than guess.
    restore_geometry: Option<CoreRect>,
    /// Keep initial placement pending until the first non-zero client buffer.
    initial_fit_pending: bool,
}

/// Removes a private control socket if Melania terminates normally.
struct SocketCleanup(PathBuf);
impl Drop for SocketCleanup {
    fn drop(&mut self) { let _ = fs::remove_file(&self.0); }
}
struct PreviewCleanup(PathBuf);
impl Drop for PreviewCleanup {
    fn drop(&mut self) { let _ = fs::remove_dir_all(&self.0); }
}



/// A socket separate from the host compositor prevents replacing its session.
#[derive(Default)]
struct ClientState {
    compositor: CompositorClientState,
}
impl ClientData for ClientState {
    fn initialized(&self, _: ClientId) {}
    fn disconnected(&self, id: ClientId, reason: DisconnectReason) {
        // Visible in isolated Wayland smoke logs when a layer-shell client is
        // disconnected due to a protocol error or an ordinary process exit.
        eprintln!("MELANIA_WAYLAND_DISCONNECTED client={id:?} reason={reason:?}");
    }
}

struct Melania {
    compositor: CompositorState,
    shell: XdgShellState,
    layer_shell: WlrLayerShellState,
    output: Output,
    output_scale:f64,
    _fractional_scale:FractionalScaleManagerState,
    _viewporter:ViewporterState,
    shm: ShmState,
    input: SeatState<Self>,
    devices: DataDeviceState,
    outputs: OutputManagerState,
    seat: Seat<Self>,
    /// Stacking, geometry, and hit testing of native Wayland windows.
    space: Space<Window>,
    display: DisplayHandle,
    last_press: Option<PressRecord>,
    interaction: Option<ActiveInteraction>,
    managed: Vec<ManagedWindow>,
    /// The GTK Start layer is a shell surface, not an xdg_toplevel window.
    start_layer: Option<WlSurface>,
    /// Preserve the last application focus while the Start search is open.
    start_has_focus: bool,
    start_previous_focus: Option<WlSurface>,
    workspaces: Workspaces,
    /// Applies the persisted Aero Snap preference on compositor startup.
    snap_windows: bool,
    /// Previous compositor-computed area, updated when layer exclusive zones
    /// or output dimensions change. No guessed fixed taskbar dimensions.
    last_usable_area: Option<ShellRect>,
    next_window_id: u64,
    active_window: Option<u64>,
    exit_requested: bool,
    /// True when client commits, input or mapped geometry may change pixels.
    visual_dirty: bool,
    #[cfg(feature="xwayland")]
    xwayland_shell: smithay::wayland::xwayland_shell::XWaylandShellState,
    #[cfg(feature="xwayland")]
    xwm: Option<smithay::xwayland::X11Wm>,
    #[cfg(feature="xwayland")]
    x11_display: Option<u32>,
    #[cfg(feature="xwayland")]
    x11_loop: Option<calloop::LoopHandle<'static,Melania>>,
    #[cfg(feature="xwayland")]
    x11_clipboard_mimes: Vec<String>,
    #[cfg(feature="xwayland")]
    x11_left_button_held: bool,
}

fn window_root_surface(window:&Window)->Option<WlSurface> {
    if let Some(top)=window.toplevel() {return Some(top.wl_surface().clone());}
    #[cfg(feature="xwayland")]
    if let Some(x11)=window.x11_surface() {return x11.wl_surface();}
    None
}

/// Startup-only override in Wayland's 120ths. Do not silently clamp a
/// malformed preference or advertise a scale the renderer won't use.
fn parse_nested_scale(value:Option<&str>)->Result<f64,&'static str> {
    let Some(value)=value else{return Ok(1.0);};
    let units=value.parse::<u32>().map_err(|_|"invalid MELANIA_NESTED_SCALE_120")?;
    if !(120..=480).contains(&units) {return Err("nested scale must be 120..=480");}
    Ok(f64::from(units)/120.0)
}
fn physical_origin(x:i32,y:i32,scale:f64)->(i32,i32) {
    ((f64::from(x)*scale).round() as i32,(f64::from(y)*scale).round() as i32)
}

impl FractionalScaleHandler for Melania {
    fn new_fractional_scale(&mut self,surface:WlSurface) {
        with_states(&surface,|states|with_fractional_scale(states,|data|
            data.set_preferred_scale(self.output_scale)));
    }
}
smithay::delegate_fractional_scale!(Melania);
smithay::delegate_viewporter!(Melania);

impl BufferHandler for Melania {
    fn buffer_destroyed(&mut self, _: &wl_buffer::WlBuffer) {}
}
impl CompositorHandler for Melania {
    fn compositor_state(&mut self) -> &mut CompositorState { &mut self.compositor }
    fn client_compositor_state<'a>(&self, client: &'a Client) -> &'a CompositorClientState {
        #[cfg(feature="xwayland")]
        if let Some(data)=client.get_data::<smithay::xwayland::XWaylandClientData>() {
            return &data.compositor_state;
        }
        &client.get_data::<ClientState>().expect("known client").compositor
    }
    fn new_surface(&mut self,surface:&WlSurface) {
        with_states(surface,|states|with_fractional_scale(states,|data|
            data.set_preferred_scale(self.output_scale)));
    }
    fn commit(&mut self, surface: &WlSurface) {
        self.visual_dirty=true;
        on_commit_buffer_handler::<Self>(surface);
        if std::env::var_os("MELANIA_DEBUG_RENDER").is_some() &&
           self.managed.iter().any(|w| w.surface == *surface) {
            eprintln!("MELANIA_WL_COMMIT toplevel {:?}", surface.id());
        }
        for window in self.space.elements() {
            if window_root_surface(window).as_ref()==Some(surface) {
                window.on_commit();
            }
        }
        // Recompute panel anchors/exclusive zones on layer commits, not only
        // when the host window is resized. The taskbar's reserved area changes
        // when a layer surface is configured or hidden.
        layer_map_for_output(&self.output).arrange();
        self.fit_newly_mapped_window(surface);
        self.refresh_usable_area();
        if self.start_layer.as_ref()==Some(surface) {
            self.refresh_start_focus();
        }
    }
}
impl ShmHandler for Melania {
    fn shm_state(&self) -> &ShmState { &self.shm }
}
impl XdgShellHandler for Melania {
    fn xdg_shell_state(&mut self) -> &mut XdgShellState { &mut self.shell }
    fn new_toplevel(&mut self, top: ToplevelSurface) {
        self.visual_dirty=true;
        let step = (self.space.elements().count() as i32 % 7) * 34;
        let window = Window::new_wayland_window(top.clone());
        self.space.map_element(window.clone(), (45 + step, 45 + step), true);
        let id = self.next_window_id;
        self.next_window_id = self.next_window_id.saturating_add(1);
        self.workspaces.register(id).expect("monotonic window id");
        self.managed.push(ManagedWindow {
            id, window, surface: top.wl_surface().clone(),
            minimized: false, saved_position: (45 + step, 45 + step),
            restore_geometry: None,
            initial_fit_pending: true,
        });
        // Clients only map after the initial xdg configure round-trip.
        top.send_configure();
    }
    fn new_popup(&mut self, popup: PopupSurface, _: PositionerState) {
        let _ = popup.send_configure();
    }
    fn move_request(&mut self, top: ToplevelSurface, _: wl_seat::WlSeat, serial: Serial) {
        self.begin_interaction(&top, serial, Operation::Move);
    }
    fn resize_request(&mut self, top: ToplevelSurface, _: wl_seat::WlSeat,
                      serial: Serial, edges: xdg_toplevel::ResizeEdge) {
        if let Some(edges) = Edges::from_xdg(edges as u32) {
            self.begin_interaction(&top, serial, Operation::Resize(edges));
        }
    }
    fn maximize_request(&mut self, top: ToplevelSurface) {
        self.set_maximized(&top, true);
    }
    fn unmaximize_request(&mut self, top: ToplevelSurface) {
        self.set_maximized(&top, false);
    }
    fn minimize_request(&mut self, top: ToplevelSurface) {
        if let Some(id)=self.managed.iter()
            .find(|w|w.surface==*top.wl_surface()).map(|w|w.id) {
            let _ = self.control(ControlCommand::Minimize(id));
        }
    }
    fn toplevel_destroyed(&mut self, top: ToplevelSurface) {
        self.visual_dirty=true;
        if self.interaction.as_ref().is_some_and(|g| g.surface == *top.wl_surface()) {
            self.interaction = None;
        }
        let window = self.space.elements().find(|w| w.toplevel() == Some(&top)).cloned();
        if let Some(window) = window { self.space.unmap_elem(&window); }
        if let Some(index) = self.managed.iter().position(|w| w.surface == *top.wl_surface()) {
            let id = self.managed.remove(index).id;
            self.workspaces.forget(id);
            self.refocus_after_departure(id, top.wl_surface());
        }
    }
    fn grab(&mut self, _: PopupSurface, _: wl_seat::WlSeat, _: Serial) {}
    fn reposition_request(&mut self, popup: PopupSurface, _: PositionerState, token: u32) {
        popup.send_repositioned(token);
    }
}
// A GTK 4 taskbar is not an xdg_toplevel: it needs wlr-layer-shell.
// Layers are managed separately from ordinary windows. A newly mapped panel
// must receive its initial configure before it can attach a buffer.
impl WlrLayerShellHandler for Melania {
    fn shell_state(&mut self) -> &mut WlrLayerShellState { &mut self.layer_shell }
    fn new_layer_surface(&mut self, surface: WlrLayerSurface,
        _: Option<WlOutput>, _: WlrLayer, namespace: String) {
        self.visual_dirty=true;
        if namespace=="melania-start" {
            self.start_layer=Some(surface.wl_surface().clone());
        }
        let layer = DesktopLayerSurface::new(surface.clone(), namespace);
        if let Err(error) = layer_map_for_output(&self.output).map_layer(&layer) {
            eprintln!("Melania layer map: {error:?}");
            surface.send_close();
            return;
        }
        layer_map_for_output(&self.output).arrange();
        self.refresh_usable_area();
        surface.send_configure();
    }
    fn layer_destroyed(&mut self, surface: WlrLayerSurface) {
        self.visual_dirty=true;
        let mapped = layer_map_for_output(&self.output).layers()
            .find(|l| l.wl_surface() == surface.wl_surface()).cloned();
        if let Some(mapped) = mapped { layer_map_for_output(&self.output).unmap_layer(&mapped); }
        if self.start_layer.as_ref()==Some(surface.wl_surface()) {
            // GTK destroys the layer role when Start hides. Restore keyboard
            // focus while its wl_surface is STILL valid, before discarding
            // the cached Start ID. A dangling focus here disconnects the
            // panel and makes the next Super toggle fail.
            let keyboard=self.seat.get_keyboard().expect("keyboard");
            if keyboard.current_focus().as_ref()==self.start_layer.as_ref() {
                let previous=self.start_previous_focus.take().filter(|candidate|
                    self.managed.iter().any(|w|w.surface==*candidate && !w.minimized
                        && self.workspaces.is_visible(w.id)));
                keyboard.set_focus(self,previous,SERIAL_COUNTER.next_serial());
            }
            self.start_has_focus=false;
            self.start_previous_focus=None;
            self.start_layer=None;
        }
        layer_map_for_output(&self.output).arrange();
        self.refresh_usable_area();
    }
}
impl SeatHandler for Melania {
    type KeyboardFocus = WlSurface;
    type PointerFocus = WlSurface;
    type TouchFocus = WlSurface;
    fn seat_state(&mut self) -> &mut SeatState<Self> { &mut self.input }
    fn focus_changed(&mut self, seat: &Seat<Self>, focus: Option<&WlSurface>) {
        #[cfg(feature="xwayland")]
        self.sync_x11_focus(focus);
        // Necessary for clipboard and wl_data_device DnD focus negotiation.
        let client = focus.and_then(|surface| self.seat_client(surface));
        set_data_device_focus(&self.display, seat, client);
        // Remember the real keyboard-focused toplevel, not a taskbar
        // selection or a temporary shell/popup focus.
        if let Some(id) = focus.and_then(|surface| self.managed.iter()
            .find(|w| w.surface == *surface && !w.minimized
                && self.workspaces.is_visible(w.id)).map(|w| w.id)) {
            self.workspaces.remember_focus(id);
        }
    }
    fn cursor_image(&mut self, _: &Seat<Self>, _: CursorImageStatus) {}
}
impl Melania {
    /// Forget input state for a window that has been unmapped or destroyed.
    /// If it owned keyboard focus, focus the topmost surviving mapped toplevel,
    /// never a minimized window or one on another workspace.
    /// Do not steal focus from Start, a popup, or another surface.
    fn refocus_after_departure(&mut self, id: u64, departed: &WlSurface) {
        self.workspaces.forget_focus(id);
        if self.last_press.as_ref().is_some_and(|press| press.surface == *departed) {
            self.last_press = None;
        }
        if self.start_previous_focus.as_ref() == Some(departed) {
            self.start_previous_focus = None;
        }
        if self.active_window == Some(id) {
            self.active_window = None;
        }
        let keyboard = self.seat.get_keyboard().expect("keyboard");
        if keyboard.current_focus().as_ref() != Some(departed) {
            return;
        }
        // Space::elements() is back-to-front, just as in the render loop.
        let next = self.space.elements().rev().find_map(|element| {
            let surface = window_root_surface(element)?;
            self.managed.iter()
                .find(|window| window.surface == surface && !window.minimized
                    && self.workspaces.is_visible(window.id))
                .map(|window| (window.id, window.surface.clone()))
        });
        self.active_window = next.as_ref().map(|(next_id, _)| *next_id);
        keyboard.set_focus(self, next.map(|(_, surface)| surface), SERIAL_COUNTER.next_serial());
    }

    /// On an actual mapped overlay, take keyboard focus so typing after
    /// pressing Super lands straight in the Start search. Restore the
    /// previously focused application when the GTK layer disappears.
    fn refresh_start_focus(&mut self) {
        let visible={
            let layers=layer_map_for_output(&self.output);
            self.start_layer.as_ref().is_some_and(|surface| {
                layers.layers_on(WlrLayer::Overlay).any(|layer| {
                    if layer.wl_surface()!=surface {return false;}
                    layers.layer_geometry(layer).is_some_and(|geometry| {
                        // The Start window stays *mapped* off-screen when hidden
                        // to avoid GTK/Smithay's layer-role-destruction bug.
                        // Treat its negative margin as hidden so keyboard focus
                        // returns to the last application while it is concealed.
                        if geometry.loc.x+geometry.size.w<=0 ||
                           geometry.loc.y+geometry.size.h<=0 {return false;}
                        let center=(geometry.size.w as f64/2.0,geometry.size.h as f64/2.0);
                        layer.surface_under(center,WindowSurfaceType::ALL).is_some()
                    })
                })
            })
        };
        let keyboard=self.seat.get_keyboard().expect("keyboard");
        if visible && !self.start_has_focus {
            self.start_previous_focus=keyboard.current_focus().filter(|surface|
                self.managed.iter().any(|w|w.surface==*surface && !w.minimized
                    && self.workspaces.is_visible(w.id)));
            if let Some(surface)=self.start_layer.clone() {
                keyboard.set_focus(self,Some(surface),SERIAL_COUNTER.next_serial());
                self.start_has_focus=true;
            }
        } else if !visible && self.start_has_focus {
            // Do not steal focus back from a window the user has clicked.
            if keyboard.current_focus().as_ref()==self.start_layer.as_ref() {
                let previous=self.start_previous_focus.take().filter(|surface|
                    self.managed.iter().any(|w|w.surface==*surface && !w.minimized
                    && self.workspaces.is_visible(w.id)));
                keyboard.set_focus(self,previous,SERIAL_COUNTER.next_serial());
            }
            self.start_has_focus=false;
            self.start_previous_focus=None;
        }
    }
    fn usable_area(&self) -> ShellRect {
        let area = layer_map_for_output(&self.output).non_exclusive_zone();
        ShellRect::new(area.loc.x,area.loc.y,
            area.size.w.max(1) as u32,area.size.h.max(1) as u32)
    }

    /// Apply the real layer-shell exclusive zone to maximized windows.
    /// Never adjust normal windows after the user has placed them manually.
    fn refresh_usable_area(&mut self) {
        let area = self.usable_area();
        if self.last_usable_area == Some(area) { return; }
        self.visual_dirty=true;
        self.last_usable_area = Some(area);
        for w in &self.managed {
            if w.restore_geometry.is_none() { continue; }
            let Some(top) = w.window.toplevel() else { continue; };
            if self.workspaces.is_visible(w.id) && !w.minimized {
                self.space.map_element(w.window.clone(),(area.x,area.y),false);
            }
            top.with_pending_state(|state| {
                state.size=Some((area.width as i32,area.height as i32).into());
                state.states.set(xdg_toplevel::State::Maximized);
            });
            top.send_pending_configure();
        }
    }

    /// Use the first real client geometry; fit its origin to the layer-shell
    /// work area, and request resize only for an oversized initial buffer.
    /// Existing user moves/resizes are never overridden after that.
    fn fit_newly_mapped_window(&mut self, surface: &WlSurface) {
        let Some(index)=self.managed.iter()
            .position(|w|w.surface==*surface && w.initial_fit_pending) else {return;};
        let window=self.managed[index].window.clone();
        let size=window.geometry().size;
        if size.w<=0 || size.h<=0 {return;}
        let original=self.space.element_location(&window)
            .map(|p|(p.x,p.y)).unwrap_or(self.managed[index].saved_position);
        let original=ShellRect::new(original.0,original.1,size.w as u32,size.h as u32);
        let area=self.usable_area();
        let Some(placement)=fit_initial_window(area,original) else {return;};
        self.managed[index].initial_fit_pending=false;
        self.managed[index].saved_position=(placement.x,placement.y);
        self.space.map_element(window.clone(),(placement.x,placement.y),false);
        if placement.needs_resize {
            if let Some(top)=window.toplevel() {
                top.with_pending_state(|state| {
                    state.size=Some((placement.requested_width as i32,
                        placement.requested_height as i32).into());
                });
                top.send_pending_configure();
            }
        }
    }

    /// Honour xdg_toplevel maximize/unmaximize requests. This is independent
    /// of the taskbar IPC and respects the exclusive zone occupied by panels.
    fn set_maximized(&mut self, top:&ToplevelSurface, enabled:bool) {
        let Some(w)=self.managed.iter_mut().find(|w|w.surface==*top.wl_surface()) else {
            top.send_configure(); return;
        };
        if enabled {
            let usable=layer_map_for_output(&self.output).non_exclusive_zone();
            if w.restore_geometry.is_none() {
                if let Some(origin)=self.space.element_location(&w.window) {
                    let size=w.window.geometry().size;
                    w.restore_geometry=Some(CoreRect {
                        x:origin.x,y:origin.y,
                        width:size.w.max(1) as u32,height:size.h.max(1) as u32,
                    });
                }
            }
            self.space.map_element(w.window.clone(), (usable.loc.x,usable.loc.y), false);
            top.with_pending_state(|state| {
                state.size=Some((usable.size.w.max(1),usable.size.h.max(1)).into());
                state.states.set(xdg_toplevel::State::Maximized);
            });
        } else {
            if let Some(rect)=w.restore_geometry.take() {
                self.space.map_element(w.window.clone(), (rect.x,rect.y), false);
                top.with_pending_state(|state| {
                    state.size=Some((rect.width as i32,rect.height as i32).into());
                });
            }
            top.with_pending_state(|state|state.states.unset(xdg_toplevel::State::Maximized));
        }
        top.send_pending_configure();
    }

    fn begin_interaction(&mut self, top: &ToplevelSurface, serial: Serial, op: Operation) {
        // Check the implicit pointer press serial and the owner of the surface.
        let Some(press) = self.last_press.take() else { return; };
        if press.serial != serial || press.surface != *top.wl_surface() { return; }
        let Some(window) = self.space.elements()
            .find(|w| w.toplevel() == Some(top)).cloned() else { return; };
        let Some(position) = self.space.element_location(&window) else { return; };
        let size = window.geometry().size;
        let rect = CoreRect {
            x: position.x, y: position.y,
            width: size.w.max(1) as u32, height: size.h.max(1) as u32,
        };
        let location = self.seat.get_pointer().expect("pointer").current_location();
        let model = Interaction::new(rect, (location.x, location.y), op);
        if matches!(op, Operation::Resize(_)) {
            top.with_pending_state(|s| { s.states.set(xdg_toplevel::State::Resizing); });
            top.send_pending_configure();
        }
        self.interaction = Some(ActiveInteraction { surface: top.wl_surface().clone(), model });
    }
    fn update_interaction(&mut self, location: Point<f64, Logical>) {
        let Some(active) = self.interaction.as_ref() else { return; };
        self.visual_dirty=true;
        let rect = active.model.updated((location.x, location.y));
        let operation = active.model.operation;
        let surface = active.surface.clone();
        let window = self.space.elements().find(|w|
            window_root_surface(w).as_ref()==Some(&surface)).cloned();
        let Some(window) = window else { self.interaction = None; return; };
        #[cfg(feature="xwayland")]
        if let Some(x11)=window.x11_surface() {
            if !self.x11_left_button_held {
                self.interaction=None;
                return;
            }
            let geo=Rectangle::from_loc_and_size(
                (rect.x.clamp(-16384,16384),rect.y.clamp(-16384,16384)),
                (rect.width.clamp(1,8192) as i32,rect.height.clamp(1,8192) as i32));
            if let Err(error)=x11.configure(geo) {
                eprintln!("Melania X11 interactive configure: {error}");
                self.interaction=None;
            }
            // ConfigureNotify updates the real X11 position. Do not move
            // the scene to geometry the X server has not accepted yet.
            return;
        }
        self.space.map_element(window.clone(), (rect.x, rect.y), false);
        if matches!(operation, Operation::Resize(_)) {
            if let Some(top) = window.toplevel() {
                top.with_pending_state(|s| {
                    s.size = Some((rect.width as i32, rect.height as i32).into());
                });
                top.send_pending_configure();
            }
        }
    }
    fn finish_interaction(&mut self) {
        if let Some(active) = self.interaction.take() {
            if let Some(top) = self.shell.toplevel_surfaces().into_iter().find(|t| *t.wl_surface() == active.surface) {
                // Aero Snap only applies to a completed *window move*.
                // File DnD is owned by wl_data_device and is never interpreted
                // as moving a toplevel window.
                if self.snap_windows && matches!(active.model.operation, Operation::Move) {
                    if let Some(mode) = self.output.current_mode() {
                        let usable = layer_map_for_output(&self.output).non_exclusive_zone();
                        let area = ShellRect::new(usable.loc.x, usable.loc.y,
                            usable.size.w.max(1) as u32,usable.size.h.max(1) as u32);
                        let full = ShellRect::new(0, 0,
                            (f64::from(mode.size.w)/self.output_scale).round().max(1.0) as u32,
                            (f64::from(mode.size.h)/self.output_scale).round().max(1.0) as u32);
                        let position = self.seat.get_pointer().expect("pointer").current_location();
                        if let Some(zone) = detect_snap(position.x as i32,position.y as i32,full,18) {
                            let target = snap_geometry(zone,area);
                            let snapped_window = self.space.elements()
                                .find(|w|w.toplevel().is_some_and(|t| t.wl_surface()==top.wl_surface())).cloned();
                            if let Some(window) = snapped_window {
                                // A top-edge Snap is a real maximization.
                                // Keep its prior rectangle for restore and
                                // for live work-area changes after panel resize.
                                if let Some(managed)=self.managed.iter_mut().find(|w| {
                                    w.surface == *top.wl_surface()
                                }) {
                                    if zone == SnapZone::Top {
                                        if managed.restore_geometry.is_none() {
                                            managed.restore_geometry=Some(active.model.original);
                                        }
                                    } else {
                                        managed.restore_geometry=None;
                                    }
                                }
                                self.space.map_element(window, (target.x,target.y), false);
                                top.with_pending_state(|s| {
                                    s.size=Some((target.width as i32,target.height as i32).into());
                                    if zone == SnapZone::Top {s.states.set(xdg_toplevel::State::Maximized);}
                                    else {s.states.unset(xdg_toplevel::State::Maximized);}
                                });
                            }
                        }
                    }
                }
                top.with_pending_state(|s| { s.states.unset(xdg_toplevel::State::Resizing); });
                top.send_pending_configure();
            }
        }
        self.last_press = None;
    }
    fn seat_client(&self, surface: &WlSurface) -> Option<Client> {
        self.display.get_client(surface.id()).ok()
    }

    /// True hit testing uses Smithay's scene geometry and client input regions.
    /// This is required for an accurate drag target when crossing windows.
    fn surface_at(&self, position: Point<f64, Logical>) -> Option<(WlSurface, Point<f64, Logical>)> {
        let layers = layer_map_for_output(&self.output);
        // Top and Overlay are above application windows. These must be hit-tested
        // first so taskbar, menu and quick settings can actually be clicked.
        for kind in [WlrLayer::Overlay, WlrLayer::Top] {
            if let Some(layer) = layers.layer_under(kind, position) {
                if let Some(geo) = layers.layer_geometry(layer) {
                    if let Some((surface, point)) = layer.surface_under(position - geo.loc.to_f64(), WindowSurfaceType::ALL) {
                        return Some((surface, (point + geo.loc).to_f64()));
                    }
                }
            }
        }
        let normal = self.space.element_under(position).and_then(|(window, origin)| {
            window.surface_under(position - origin.to_f64(), WindowSurfaceType::ALL)
                .map(|(surface, point)| (surface, (point + origin).to_f64()))
        });
        if normal.is_some() { return normal; }
        // Background and Bottom layers must remain below ordinary windows.
        for kind in [WlrLayer::Bottom, WlrLayer::Background] {
            if let Some(layer) = layers.layer_under(kind, position) {
                if let Some(geo) = layers.layer_geometry(layer) {
                    if let Some((surface, point)) = layer.surface_under(position - geo.loc.to_f64(), WindowSurfaceType::ALL) {
                        return Some((surface, (point + geo.loc).to_f64()));
                    }
                }
            }
        }
        None
    }
}
impl Melania {
    /// Switch only compositor window mappings; preserve minimized state and
    /// desktop surface across workspaces. Never treat a workspace switch as
    /// a client-side drag/copy/move operation.
    fn switch_workspace(&mut self, target:u8) -> Result<(), &'static str> {
        let changed = self.workspaces.switch(target).map_err(|_|"Spazio di lavoro non valido")?;
        if !changed { return Ok(()); }
        self.visual_dirty=true;
        self.interaction=None;
        self.last_press=None;
        for w in &mut self.managed {
            if self.workspaces.is_visible(w.id) && !w.minimized {
                self.space.map_element(w.window.clone(), w.saved_position, true);
            } else {
                if let Some(position)=self.space.element_location(&w.window) {
                    w.saved_position=(position.x,position.y);
                }
                self.space.unmap_elem(&w.window);
            }
        }
        let remembered = self.workspaces.remembered_focus().and_then(|id|
            self.managed.iter().find(|w| w.id == id && !w.minimized
                && self.workspaces.is_visible(id))
                .map(|w| (id, w.surface.clone(), w.window.clone())));
        // If the previous focus is gone, select a surviving mapped window.
        // Never select a hidden/minimized client or the desktop layer.
        let next = remembered.or_else(|| self.space.elements().rev().find_map(|element| {
            let surface = window_root_surface(element)?;
            self.managed.iter().find(|w| w.surface == surface && !w.minimized
                && self.workspaces.is_visible(w.id))
                .map(|w| (w.id, w.surface.clone(), w.window.clone()))
        }));
        let keyboard = self.seat.get_keyboard().expect("keyboard");
        let keep_start = self.start_has_focus && self.start_layer.is_some()
            && keyboard.current_focus().as_ref() == self.start_layer.as_ref();
        self.active_window = next.as_ref().map(|(id, _, _)| *id);
        if let Some((_, _, window)) = next.as_ref() {
            self.space.raise_element(window, true);
        }
        let focus = next.map(|(_, surface, _)| surface);
        if keep_start {
            // Start owns the keyboard until it closes; then restore focus
            // on the new workspace, not a client hidden by the switch.
            self.start_previous_focus = focus;
        } else {
            keyboard.set_focus(self, focus, SERIAL_COUNTER.next_serial());
        }
        Ok(())
    }
    fn send_to_workspace(&mut self,id:u64,destination:u8)->Result<(), &'static str> {
        let index=self.managed.iter().position(|w|w.id==id).ok_or("Finestra non trovata")?;
        let changed = self.workspaces.send(id,destination).map_err(|_|"Spazio di lavoro non valido")?;
        if !changed { return Ok(()); }
        self.visual_dirty=true;
        let w=&mut self.managed[index];
        if self.workspaces.is_visible(id) && !w.minimized {
            self.space.map_element(w.window.clone(),w.saved_position,true);
        } else {
            if let Some(position)=self.space.element_location(&w.window) {
                w.saved_position=(position.x,position.y);
            }
            self.space.unmap_elem(&w.window);
            if self.active_window==Some(id) {
                self.active_window=None;
                self.seat.get_keyboard().expect("keyboard").set_focus(self,None,SERIAL_COUNTER.next_serial());
            }
        }
        Ok(())
    }

    /// Ctrl+Alt+Shift+Left/Right moves the genuinely focused visible
    /// toplevel, switches to its destination, and restores its keyboard
    /// focus. Never move a stale taskbar selection, Start, or a hidden
    /// client; never interrupt an authenticated move/resize grab.
    fn move_focused_to_adjacent_workspace(&mut self, backwards: bool) {
        if self.interaction.is_some() { return; }
        let Some(id) = self.active_window else { return; };
        let keyboard = self.seat.get_keyboard().expect("keyboard");
        let focus = keyboard.current_focus();
        let focused_visible = self.managed.iter().any(|w| w.id == id
            && !w.minimized && self.workspaces.is_visible(id)
            && focus.as_ref() == Some(&w.surface));
        let Some(dest) = adjacent_window_destination(self.workspaces.current(),
            self.workspaces.count(), backwards, focused_visible) else { return; };
        if self.send_to_workspace(id, dest).is_err() { return; }
        // send and switch use the same validated workspace count, so the
        // destination remains valid for this synchronous compositor event.
        if self.switch_workspace(dest).is_ok() {
            let _ = self.control(ControlCommand::Activate(id));
        }
    }

    /// Live xdg_toplevel title and application ID, safely encoded by melania-control.
    fn window_snapshot(&self) -> Vec<WindowInfo> {
        // Bound list size: a malicious client can supply arbitrarily long titles.
        // Keep the response comfortably under melania-control::MAX_RESPONSE.
        self.managed.iter().take(96).map(|w| {
            let (title, app_id) = with_states(&w.surface, |states| {
                states.data_map.get::<XdgToplevelSurfaceData>()
                    .map(|data| {
                        let data = data.lock().unwrap();
                        (data.title.clone(), data.app_id.clone())
                    })
                    .unwrap_or((None, None))
            });
            #[cfg(feature="xwayland")]
            let (title,app_id)=w.window.x11_surface()
                .map(|x11|(Some(x11.title()),Some(x11.class())))
                .unwrap_or((title,app_id));
            WindowInfo {
                id: w.id,
                title: title.filter(|s| !s.is_empty()).unwrap_or_else(||format!("Finestra {}",w.id)).chars().take(96).collect(),
                app_id: app_id.unwrap_or_else(||"applicazione-wayland".into()).chars().take(96).collect(),
                active: self.active_window == Some(w.id),
                minimized: w.minimized,
            }
        }).collect()
    }

    /// Alt+Tab cycles only visible, non-minimized toplevels on this workspace.
    /// Uses the existing Activate IPC implementation: focus and stacking
    /// remain owned by the compositor, never inferred from the taskbar.
    fn cycle_visible_window(&mut self, backwards: bool) {
        let visible: Vec<u64> = self.managed.iter()
            .filter(|w| self.workspaces.is_visible(w.id) && !w.minimized)
            .map(|w| w.id).collect();
        if let Some(id) = cycle_window_id(&visible, self.active_window, backwards) {
            let _ = self.control(ControlCommand::Activate(id));
        }
    }

    /// Only the compositor may focus, minimize, or close client toplevels.
    fn control(&mut self, command: ControlCommand) -> String {
        if command == ControlCommand::List {return respond_list(&self.window_snapshot());}
        if command == ControlCommand::Status {return respond_workspace(self.workspaces.current());}
        if let ControlCommand::Workspace(n)=command {
            return match self.switch_workspace(n) {Ok(())=>ACK.into(),Err(e)=>respond_error(e)};
        }
        if let ControlCommand::Send(id,n)=command {
            return match self.send_to_workspace(id,n) {Ok(())=>ACK.into(),Err(e)=>respond_error(e)};
        }
        if command == ControlCommand::Quit {
            self.exit_requested=true;
            return ACK.into();
        }
        let id = match command {
            ControlCommand::Activate(id) | ControlCommand::Minimize(id) | ControlCommand::Close(id) => id,
            ControlCommand::List | ControlCommand::Status | ControlCommand::Workspace(_) | ControlCommand::Send(_,_) | ControlCommand::Preview(_) | ControlCommand::Quit => unreachable!(),
        };
        let Some(index) = self.managed.iter().position(|w| w.id == id) else {
            return respond_error("Finestra non trovata");
        };
        match command {
            ControlCommand::Activate(_) => {
                if let Some(dest)=self.workspaces.workspace_of(id) {
                    if dest!=self.workspaces.current() { let _=self.switch_workspace(dest); }
                }
                let w = &mut self.managed[index];
                if w.minimized {
                    self.space.map_element(w.window.clone(), w.saved_position, true);
                    w.minimized = false;
                }
                self.space.raise_element(&w.window, true);
                let surface = w.surface.clone();
                let serial = SERIAL_COUNTER.next_serial();
                self.seat.get_keyboard().expect("keyboard").set_focus(self, Some(surface), serial);
                self.active_window = Some(id);
            }
            ControlCommand::Minimize(_) => {
                if !self.managed[index].minimized {
                    let surface = self.managed[index].surface.clone();
                    {
                        let w = &mut self.managed[index];
                        if let Some(position) = self.space.element_location(&w.window) {
                            w.saved_position = (position.x, position.y);
                        }
                        self.space.unmap_elem(&w.window);
                        w.minimized = true;
                    }
                    self.refocus_after_departure(id, &surface);
                }
            }
            ControlCommand::Close(_) => {
                if let Some(top) = self.managed[index].window.toplevel() { top.send_close(); }
                #[cfg(feature="xwayland")]
                if let Some(x11)=self.managed[index].window.x11_surface() {
                    if let Err(error)=x11.close() {eprintln!("Melania X11 close: {error}");}
                }
            }
            ControlCommand::List | ControlCommand::Status | ControlCommand::Workspace(_) | ControlCommand::Send(_,_) | ControlCommand::Preview(_) | ControlCommand::Quit => unreachable!(),
        }
        ACK.into()
    }
}

impl OutputHandler for Melania {}
delegate_output!(Melania);

impl SelectionHandler for Melania {
    type SelectionUserData = ();
    #[cfg(feature="xwayland")]
    fn new_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,
        source:Option<smithay::wayland::selection::SelectionSource>,_:Seat<Self>) {
        self.publish_wayland_clipboard(ty,source);
    }
    #[cfg(feature="xwayland")]
    fn send_selection(&mut self,ty:smithay::wayland::selection::SelectionTarget,
        mime_type:String,fd:OwnedFd,_:Seat<Self>,_:&()) {
        self.read_x11_clipboard(ty,mime_type,fd);
    }
}
impl DataDeviceHandler for Melania {
    fn data_device_state(&self) -> &DataDeviceState { &self.devices }
}
impl ClientDndGrabHandler for Melania {}
impl ServerDndGrabHandler for Melania {
    fn send(&mut self, _: String, _: OwnedFd, _: Seat<Self>) {}
}

delegate_compositor!(Melania);
delegate_layer_shell!(Melania);
delegate_shm!(Melania);
delegate_xdg_shell!(Melania);
delegate_seat!(Melania);
delegate_data_device!(Melania);

/// Frame callbacks allow clients to animate without busy-looping themselves.
fn frame_done(surface: &WlSurface, elapsed_ms: u32) {
    with_surface_tree_downward(
        surface, (),
        |_, _, &()| TraversalAction::DoChildren(()),
        |_, attributes, &()| {
            for callback in attributes.cached_state.get::<SurfaceAttributes>()
                .current().frame_callbacks.drain(..) {
                callback.done(elapsed_ms);
            }
        },
        |_, _, &()| true,
    );
}

/// Children inherit this log as well. Formatting straight to stderr can
/// interleave a timestamp or program name with another process's record.
fn emit_startup_record(record:String) {
    let _=std::io::Write::write_all(&mut std::io::stderr().lock(),record.as_bytes());
}

/// Launch clients in the private nested session only, never the host.
fn spawn_nested_client(program: OsString, socket: &OsStr, control_path: &Path) -> io::Result<(OsString, Child)> {
    let child = Command::new(&program).env("WAYLAND_DISPLAY", socket)
        .env(SOCKET_ENV, control_path)
        .env("XDG_SESSION_TYPE", "wayland")
        .env("XDG_CURRENT_DESKTOP", "Melania")
        .env("MELANIA_NESTED_SESSION", "1")
        .env("GDK_BACKEND", "wayland").spawn()?;
    // Format the entire marker before writing: GTK clients share this log,
    // so fragmented formatting writes can interleave with Wayland diagnostics.
    emit_startup_record(format!("MELANIA_CLIENT_STARTED program={} pid={}\n",
        program.to_string_lossy(), child.id()));
    Ok((program, child))
}

/// Translate Winit wheel detents (v120) into Wayland pixel scrolling while
/// retaining v120 precision for clients that support discrete axis events.
/// Winit's trackpad events already carry pixel deltas; do not rescale them.
fn scroll_axis_delta(pixels:Option<f64>,steps_v120:Option<f64>)->Option<(f64,Option<i32>)> {
    let v120=steps_v120.filter(|v|v.is_finite());
    let distance=pixels.filter(|v|v.is_finite())
        .or_else(||v120.map(|v|v*15.0/120.0))?;
    if !distance.is_finite() || distance==0.0 {return None;}
    let discrete=v120.and_then(|v|{
        let count=v.round();
        (count!=0.0 && count>=i32::MIN as f64 && count<=i32::MAX as f64)
            .then_some(count as i32)
    });
    Some((distance,discrete))
}

/// Cap full-frame nested redraws to the advertised 60 Hz output. Unlike an
/// uncapped busy loop, this leaves CPU/GPU time for GTK clients on llvmpipe.
/// When rendering itself exceeds the budget, never add extra latency.
fn frame_idle_budget(frame_elapsed: Duration) -> Duration {
    Duration::from_nanos(16_666_667).saturating_sub(frame_elapsed)
}

/// A conservative two-second recovery repaint handles nonstandard clients
/// which bypass normal damage/commit notifications. On usual GTK sessions
/// every surface commit or input redraws immediately.
fn should_render_scene(dirty:bool,ipc_pending:bool,since_present:Duration)->bool {
    dirty || ipc_pending || since_present>=Duration::from_secs(2)
}

fn main() -> Result<(), Box<dyn Error>> {
    let mut display = Display::<Melania>::new()?;
    let mut handle = display.handle();
    let mut seats = SeatState::new();
    let mut seat = seats.new_wl_seat(&handle, "melania-seat0");
    seat.add_keyboard(Default::default(), 250, 40)?;
    seat.add_pointer();
    let (mut backend, mut host) = winit::init::<GlesRenderer>()?;
    let output = Output::new("Melania Nested Output".into(), PhysicalProperties {
        size: (0, 0).into(), subpixel: Subpixel::Unknown,
        make: "Melania".into(), model: "Nested Display".into(),
    });
    let _output_global = output.create_global::<Melania>(&handle);
    let initial_mode = Mode { size: backend.window_size(), refresh: 60_000 };
    let output_scale=match std::env::var("MELANIA_NESTED_SCALE_120") {
        Ok(value)=>parse_nested_scale(Some(&value))?,
        Err(std::env::VarError::NotPresent)=>match melania_config::load_nested_scale120() {
            Ok(units)=>f64::from(units)/120.0,
            Err(error)=>{
                eprintln!("Melania nested output scale preference ignored: {error}");
                1.0
            }
        },
        Err(error)=>return Err(error.into()),
    };
    println!("MELANIA_NESTED_OUTPUT_SCALE_120={}",(output_scale*120.0).round() as u32);
    output.change_current_state(Some(initial_mode), Some(Transform::Flipped180), Some(Scale::Fractional(output_scale)),
                                Some((0, 0).into()));
    output.set_preferred(initial_mode);
    // Preference changes take effect after restarting the nested session.
    // This avoids silently remapping a user's currently open windows.
    let preferences = melania_config::load().unwrap_or_default();
    let mut state = Melania {
        compositor: CompositorState::new::<Melania>(&handle),
        shell: XdgShellState::new::<Melania>(&handle),
        layer_shell: WlrLayerShellState::new::<Melania>(&handle),
        output: output.clone(),
        output_scale,
        _fractional_scale:FractionalScaleManagerState::new::<Melania>(&handle),
        _viewporter:ViewporterState::new::<Melania>(&handle),
        shm: ShmState::new::<Melania>(&handle, vec![]),
        input: seats,
        devices: DataDeviceState::new::<Melania>(&handle),
        outputs: OutputManagerState::new_with_xdg_output::<Melania>(&handle),
        seat,
        space: Space::default(),
        display: handle.clone(),
        last_press: None,
        interaction: None,
        managed: Vec::new(),
        start_layer: None,
        start_has_focus: false,
        start_previous_focus: None,
        workspaces: Workspaces::new(preferences.workspace_count),
        snap_windows: preferences.snap_windows,
        last_usable_area: None,
        next_window_id: 1,
        active_window: None,
        exit_requested: false,
        visual_dirty: true,
        #[cfg(feature="xwayland")]
        xwayland_shell: smithay::wayland::xwayland_shell::XWaylandShellState::new::<Melania>(&handle),
        #[cfg(feature="xwayland")]
        xwm: None,
        #[cfg(feature="xwayland")]
        x11_display: None,
        #[cfg(feature="xwayland")]
        x11_loop: None,
        #[cfg(feature="xwayland")]
        x11_clipboard_mimes: Vec::new(),
        #[cfg(feature="xwayland")]
        x11_left_button_held: false,
    };
    #[cfg(feature="xwayland")]
    let mut x11_events=xwayland_bridge::start(&handle)?;
    state.space.map_output(&output, (0, 0));
    let listener = ListeningSocket::bind_auto("melania", 1..=32)?;
    let socket: OsString = listener.socket_name().expect("named socket").to_owned();
    // This socket is separate from the Wayland protocol socket. It serves
    // trusted user-session clients (panel/CLI) and is not exposed system-wide.
    let runtime = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR")
        .ok_or("XDG_RUNTIME_DIR is required to create the private control socket")?);
    let control_path = runtime.join(format!("melania-{}-control.sock", std::process::id()));
    let control_listener = UnixListener::bind(&control_path)?;
    fs::set_permissions(&control_path, fs::Permissions::from_mode(0o600))?;
    control_listener.set_nonblocking(true)?;
    let _control_cleanup = SocketCleanup(control_path.clone());
    #[cfg(feature="workspace-gesture-fixture")]
    let mut gesture_fixture=workspace_gesture_fixture::Fixture::open(&runtime)?;
    // Capture buffers live in a 0700 directory in the private user runtime.
    let preview_dir = runtime.join(format!("melania-{}-preview",std::process::id()));
    let previews_enabled=fs::create_dir(&preview_dir).and_then(|_| {
        fs::set_permissions(&preview_dir,fs::Permissions::from_mode(0o700))
    }).is_ok();
    let _preview_cleanup=previews_enabled.then(||PreviewCleanup(preview_dir.clone()));
    let mut preview_seq: u64=0;
    println!("Melania nested Wayland ready: WAYLAND_DISPLAY={}", socket.to_string_lossy());
    println!("Melania taskbar control socket: {}", control_path.display());
    let begin = Instant::now();
    // Opt-in instrumentation for nested software-rendering CI diagnostics.
    let debug_render = std::env::var_os("MELANIA_DEBUG_RENDER").is_some();
    let mut last_render_report = Instant::now();
    let mut aero_backdrop:Option<aero_blur::Backdrop>=None;
    let mut aero_failed=false;let mut aero_reported=false;
    let profile_frames = std::env::var_os("MELANIA_PROFILE_COMPOSITOR").is_some();
    let mut sample_started = Instant::now();
    let mut sampled_frames = 0u64;
    let mut sampled_busy_us = 0u128;
    let mut sampled_redraws = 0u64;
    let mut sampled_skips = 0u64;
    let mut last_present = Instant::now();

    // Launch the shell first: desktop background and taskbar get the first
    // real Wayland frame before expensive application GTK windows are spawned.
    // A reduced/standalone --command invocation retains immediate launch.
    let mut children: Vec<(OsString, Child)> = Vec::new();
    let mut applications:VecDeque<OsString> = VecDeque::new();
    let mut commands = Vec::new();
    let mut arguments = std::env::args_os().skip(1);
    while let Some(flag) = arguments.next() {
        if flag != "--command" {
            return Err(format!("Unknown option {:?}; use --command /path/to/program", flag).into());
        }
        commands.push(arguments.next().ok_or("--command requires a program")?);
    }
    let is_client = |program: &OsString, name: &str| ->
        bool {Path::new(program).file_name()==Some(OsStr::new(name))};
    let stage_shell = commands.iter().any(|p|is_client(p,"melania-desktop-surface"))
        && commands.iter().any(|p|is_client(p,"melania-panel"));
    if stage_shell {
        // Explicit order even when caller passes --command flags differently.
        for name in ["melania-desktop-surface","melania-panel"] {
            for program in commands.iter().filter(|p|is_client(p,name)) {
                children.push(spawn_nested_client(program.clone(),&socket,&control_path)?);
            }
        }
        applications.extend(commands.into_iter().filter(|p|!is_client(p,"melania-desktop-surface")
            && !is_client(p,"melania-panel")));
    } else {
        for program in commands {
            children.push(spawn_nested_client(program,&socket,&control_path)?);
        }
    }
    let mut shell_frame_painted = false;
    let mut next_application_start:Option<Instant>=None;
    let startup_begin = Instant::now();
    // A lone Super press/release toggles Start; using Super with any other key
    // must not toggle it (e.g. Super+E continues opening Melania Files).
    let mut super_pressed_alone=false;
    loop {
        let frame_started=Instant::now();
        let status = host.dispatch_new_events(|event| match event {
            WinitEvent::Resized { size, .. } => {
                #[cfg(feature="workspace-gesture-fixture")]
                if let Some(fixture)=gesture_fixture.as_mut(){fixture.cancel();}
                state.visual_dirty=true;
                output.change_current_state(Some(Mode { size, refresh: 60_000 }), None, None, None);
                layer_map_for_output(&output).arrange();
                state.refresh_usable_area();
            }
            WinitEvent::Input(input) => {
                // Real Winit input may not be routed against translated pixels.
                // The isolated synthetic preview always cancels before normal
                // application hit-testing, delivery, grabs or shortcuts.
                #[cfg(feature="workspace-gesture-fixture")]
                if let Some(fixture)=gesture_fixture.as_mut(){fixture.cancel();}
                state.visual_dirty=true;
                match input {
                InputEvent::Keyboard { event, .. } => {
                    let serial = SERIAL_COUNTER.next_serial();
                    let keyboard = state.seat.get_keyboard().expect("keyboard");
                    let key_state = event.state();
                    let mut open_files = false;
                    let mut toggle_start = false;
                    // If the popup appeared through Super, focus its search
                    // before the next character can be forwarded.
                    state.refresh_start_focus();
                    keyboard.input::<(), _>(&mut state, event.key_code(), key_state, serial,
                        event.time_msec(), |data, modifiers, keysym| {
                            let symbol = keysym.modified_sym();
                            let pressed = key_state == KeyState::Pressed;
                            let super_key=symbol==keysyms::KEY_Super_L.into()
                                || symbol==keysyms::KEY_Super_R.into();
                            if super_key {
                                if pressed {
                                    super_pressed_alone=!modifiers.ctrl && !modifiers.alt;
                                } else {
                                    if super_pressed_alone {toggle_start=true;}
                                    super_pressed_alone=false;
                                }
                                return FilterResult::Intercept(());
                            }
                            if pressed && super_pressed_alone {
                                // Any combination including Super is not a
                                // standalone Start toggle.
                                super_pressed_alone=false;
                            }
                            // Avoid overriding a client's Ctrl+Tab or AltGr
                            // input; only explicitly reserved combinations.
                            if modifiers.alt && !modifiers.ctrl && !modifiers.logo &&
                                (symbol == keysyms::KEY_Tab.into() || symbol == keysyms::KEY_ISO_Left_Tab.into()) {
                                if pressed {
                                    data.cycle_visible_window(modifiers.shift ||
                                        symbol == keysyms::KEY_ISO_Left_Tab.into());
                                }
                                return FilterResult::Intercept(());
                            }
                            if modifiers.ctrl && modifiers.alt && !modifiers.logo &&
                                (symbol == keysyms::KEY_Left.into() || symbol == keysyms::KEY_Right.into()) {
                                if pressed {
                                    let backwards = symbol == keysyms::KEY_Left.into();
                                    if modifiers.shift {
                                        data.move_focused_to_adjacent_workspace(backwards);
                                    } else if let Some(next) = adjacent_workspace(
                                        data.workspaces.current(), data.workspaces.count(), backwards) {
                                        let _ = data.switch_workspace(next);
                                    }
                                }
                                return FilterResult::Intercept(());
                            }
                            if modifiers.logo && !modifiers.ctrl && !modifiers.alt &&
                                (symbol == keysyms::KEY_e.into() || symbol == keysyms::KEY_E.into()) {
                                if pressed {open_files = true;}
                                return FilterResult::Intercept(());
                            }
                            FilterResult::Forward
                        });
                    if toggle_start {
                        // Only a private, PID-qualified Unix socket; never
                        // send keystrokes to the parent/host desktop.
                        let destination=start_toggle_socket_path(&control_path);
                        match UnixDatagram::unbound()
                            .and_then(|socket|socket.send_to(b"TOGGLE_START",&destination)) {
                            Ok(_) => (),
                            Err(error)=>eprintln!("Melania Super shortcut: {error}"),
                        }
                    }
                    if open_files {
                        // A fixed, known program; no shell or interpolated input.
                        // Launch only inside the nested Melania Wayland session.
                        if let Err(e)=Command::new("melania-files")
                            .env("WAYLAND_DISPLAY", &socket)
                            .env(SOCKET_ENV, &control_path)
                            .env("XDG_SESSION_TYPE", "wayland")
                            .env("XDG_CURRENT_DESKTOP", "Melania")
            .env("MELANIA_NESTED_SESSION", "1")
                            .env("GDK_BACKEND", "wayland").spawn() {
                            eprintln!("Melania shortcut Super+E: {e}");
                        }
                    }
                }
                InputEvent::PointerMotionAbsolute { event, .. } => {
                    let physical = event.position_transformed((backend.window_size().w, backend.window_size().h).into());
                    let point=Point::from((physical.x/state.output_scale,physical.y/state.output_scale));
                    state.update_interaction(point);
                    let under = if state.interaction.is_some() { None } else { state.surface_at(point) };
                    let pointer = state.seat.get_pointer().expect("pointer");
                    pointer.motion(&mut state, under, &MotionEvent {
                        location: point,
                        serial: SERIAL_COUNTER.next_serial(), time: event.time_msec(),
                    });
                    pointer.frame(&mut state);
                }
                InputEvent::PointerAxis { event, .. } => {
                    // Winit generates a real axis event for mouse wheels and
                    // touchpads. Without forwarding it via wl_pointer, GTK
                    // ScrolledWindow (Start, Files, Settings) only responds
                    // to dragging the scrollbar.
                    let mut frame=AxisFrame::new(event.time_msec()).source(event.source());
                    let mut scroll_changed=false;
                    for axis in [Axis::Horizontal,Axis::Vertical] {
                        let pixels=event.amount(axis);
                        let steps_v120=event.amount_v120(axis);
                        if let Some((distance,v120))=scroll_axis_delta(pixels,steps_v120) {
                            frame=frame.value(axis,distance);
                            if let Some(v120)=v120 { frame=frame.v120(axis,v120); }
                            frame=frame.relative_direction(axis,event.relative_direction(axis));
                            scroll_changed=true;
                        }
                    }
                    if scroll_changed {
                        let pointer=state.seat.get_pointer().expect("pointer");
                        pointer.axis(&mut state,frame);
                        pointer.frame(&mut state);
                    }
                }
                InputEvent::PointerButton { event, .. } => {
                    let pointer = state.seat.get_pointer().expect("pointer");
                    let serial = SERIAL_COUNTER.next_serial();
                    #[cfg(feature="xwayland")]
                    if event.button_code()==0x110 {
                        state.x11_left_button_held=event.state()==ButtonState::Pressed;
                    }
                    if event.state() == ButtonState::Pressed && !pointer.is_grabbed() {
                        // The serial must originate from the same surface the
                        // client subsequently requests to move/resize.
                        let target=state.surface_at(pointer.current_location());
                        // A click on a popup, panel or desktop background must
                        // NEVER authorize an xdg_toplevel move below that layer.
                        state.last_press = if event.button_code()==0x110 {
                            target.as_ref().and_then(|(surface, _)| {
                                state.managed.iter().find(|w|w.surface==*surface && !w.minimized &&
                                    state.workspaces.is_visible(w.id))
                                    .map(|_| PressRecord {serial,surface:surface.clone()})
                            })
                        } else {None};
                        if let Some((surface, _)) = target {
                            if let Some(w) = state.managed.iter().find(|w| w.surface == surface) {
                                state.active_window = Some(w.id);
                            }
                            state.seat.get_keyboard().expect("keyboard")
                                .set_focus(&mut state, Some(surface), serial);
                        }
                        let layer_intercepts = {
                            let map=layer_map_for_output(&output);
                            map.layer_under(WlrLayer::Overlay,pointer.current_location()).is_some()
                                || map.layer_under(WlrLayer::Top,pointer.current_location()).is_some()
                        };
                        if !layer_intercepts {
                            // Clicking a normal window or the desktop dismisses all
                            // transient Panel overlays. Use the existing private
                            // socket rather than unmapping GTK layer-shell surfaces:
                            // unmapping can invalidate Smithay's retained layer role.
                            let destination=start_toggle_socket_path(&control_path);
                            if let Err(error)=UnixDatagram::unbound()
                                .and_then(|socket|socket.send_to(b"CLOSE_OVERLAYS",&destination)) {
                                if error.kind()!=std::io::ErrorKind::NotFound {
                                    eprintln!("Melania dismiss overlays: {error}");
                                }
                            }
                            if let Some((window, _)) = state.space.element_under(pointer.current_location()) {
                                let window = window.clone();
                                state.space.raise_element(&window, true);
                            }
                        }
                    }
                    pointer.button(&mut state, &ButtonEvent {
                        button: event.button_code(), state: event.state(), serial, time: event.time_msec(),
                    });
                    pointer.frame(&mut state);
                    if event.state() == ButtonState::Released && event.button_code()==0x110 {
                        state.finish_interaction();
                    }
                }
                _ => {}
                }
            },
            _ => {}
        });
        if matches!(status, PumpStatus::Exit(_)) { break; }
        // Handle LIST/STATUS without GPU work: the panel polls these while
        // idle. Only actual offscreen PREVIEW requests need an EGL context.
        let mut pending_previews=Vec::new();
        for _ in 0..8 {
            match control_listener.accept() {
                Ok((mut client,_))=>{
                    let _=client.set_read_timeout(Some(Duration::from_millis(40)));
                    let _=client.set_write_timeout(Some(Duration::from_millis(120)));
                    match read_command(&mut client) {
                        Ok(Some(ControlCommand::Preview(id)))=>{
                            #[cfg(feature="workspace-gesture-fixture")]
                            if let Some(fixture)=gesture_fixture.as_mut(){state.visual_dirty|=fixture.cancel();}
                            pending_previews.push((client,id));
                        },
                        Ok(Some(command))=>{
                            if !matches!(command,ControlCommand::List|ControlCommand::Status) {
                                #[cfg(feature="workspace-gesture-fixture")]
                                if let Some(fixture)=gesture_fixture.as_mut(){fixture.cancel();}
                                state.visual_dirty=true;
                            }
                            let response=state.control(command);
                            let _=client.write_all(response.as_bytes());
                        },
                        Ok(None)=>{
                            let _=client.write_all(respond_error("Comando IPC incompleto o non valido").as_bytes());
                        },
                        Err(error)=>{
                            let _=client.write_all(respond_error(&format!("Lettura IPC fallita: {error}")).as_bytes());
                        },
                    }
                },
                Err(error) if error.kind()==std::io::ErrorKind::WouldBlock=>break,
                Err(error)=>{eprintln!("Melania control accept: {error}");break;},
            }
        }
        #[cfg(feature="workspace-gesture-fixture")]
        if let Some(fixture)=gesture_fixture.as_mut(){
            let can_begin=state.interaction.is_none() && state.last_press.is_none() &&
                !state.start_has_focus && !state.seat.get_pointer().expect("pointer").is_grabbed() &&
                pending_previews.is_empty() && !state.exit_requested;
            if !can_begin{state.visual_dirty|=fixture.cancel();}
            let (changed,destination)=fixture.poll(state.workspaces.current(),state.workspaces.count(),can_begin);
            state.visual_dirty|=changed;
            if let Some(target)=destination.filter(|_|can_begin){
                // No workspace assignment or focus changes during motion;
                // release uses the already tested real switch policy.
                let _=state.switch_workspace(target);
            }
        }
        #[cfg(feature="workspace-gesture-fixture")]
        let gesture_preview=gesture_fixture.as_ref().and_then(|fixture|fixture.preview(state.workspaces.current()));
        #[cfg(not(feature="workspace-gesture-fixture"))]
        let gesture_preview:Option<melania_workspaces::gesture::Preview>=None;
        let render_needed = should_render_scene(state.visual_dirty,
            !pending_previews.is_empty(),last_present.elapsed());
        let size = backend.window_size();
        let damage = Rectangle::from_size(size);
        let gesture_offsets=gesture_preview.and_then(|preview|preview.offsets(size.w));
        let mut scaled_window_rendered=false;
        if render_needed {
            state.visual_dirty=false;
            last_present=Instant::now();
            if profile_frames {sampled_redraws+=1;}
            let (renderer, mut framebuffer) = backend.bind()?;
            let mut elements: Vec<WaylandSurfaceRenderElement<GlesRenderer>> = Vec::new();
            let mut aero_regions=Vec::new();
            let aero_enabled=gesture_offsets.is_none() && !aero_failed && aero_blur::enabled(&preferences,size);
            // Smithay draw_render_elements consumes FRONT-TO-BACK elements:
            // top/overlay first, then toplevels, then bottom/background.
            // The previous reversed stack allowed the full-screen wallpaper
            // to occlude every application, despite valid Wayland windows.
            {
                let map = layer_map_for_output(&output);
                for kind in [WlrLayer::Overlay,WlrLayer::Top] {
                    for layer in map.layers_on(kind) {
                        if let Some(geo)=map.layer_geometry(layer) {
                            let start=elements.len();
                            elements.extend(render_elements_from_surface_tree(renderer,layer.wl_surface(),
                                physical_origin(geo.loc.x,geo.loc.y,output_scale),output_scale,1.0,Kind::Unspecified));
                            if aero_enabled && matches!(layer.namespace(),"melania-panel"|"melania-start"|"melania-quick"|"melania-notifications"|"melania-calendar"){
                                aero_regions.extend(elements[start..].iter().filter_map(|element|
                                    element.geometry(output_scale.into()).intersection(damage)));
                            }
                        }
                    }
                }
            }
            let top_render_elements = elements.len();
            // Only own visible layer geometry is included; retained concealed
            // surfaces are clipped out by the output intersection.
            let source_dx=gesture_offsets.map(|offsets|offsets.0).unwrap_or(0);
            elements.extend(state.space.elements().rev().filter_map(|window| {
                let origin=state.space.element_location(window)?;
                Some((window_root_surface(window)?,origin))
            }).flat_map(|(surface,origin)| {
                let (x,y)=physical_origin(origin.x,origin.y,output_scale);
                render_elements_from_surface_tree(renderer,&surface,(x.saturating_add(source_dx),y),output_scale,1.0,Kind::Unspecified)
            }));
            let gesture_source_end=elements.len();
            if let (Some(preview),Some((_,target_dx)))=(gesture_preview,gesture_offsets){
                // Adjacent workspace's existing surface trees, not snapshots
                // or artificial windows. Keep them unmapped and unfocused.
                for window in state.managed.iter().rev().filter(|window|
                    !window.minimized && window.surface.is_alive() &&
                    state.workspaces.workspace_of(window.id)==Some(preview.to)){
                    let (x,y)=physical_origin(window.saved_position.0,window.saved_position.1,output_scale);
                    elements.extend(render_elements_from_surface_tree(renderer,&window.surface,
                        (x.saturating_add(target_dx),y),output_scale,1.0,Kind::Unspecified));
                }
            }
            let xdg_render_elements = elements.len() - top_render_elements;
            scaled_window_rendered=output_scale>1.0 && xdg_render_elements>0;
            {
                let map=layer_map_for_output(&output);
                for kind in [WlrLayer::Bottom,WlrLayer::Background] {
                    for layer in map.layers_on(kind) {
                        if let Some(geo)=map.layer_geometry(layer) {
                            elements.extend(render_elements_from_surface_tree(renderer,layer.wl_surface(),
                                physical_origin(geo.loc.x,geo.loc.y,output_scale),output_scale,1.0,Kind::Unspecified));
                        }
                    }
                }
            }
            let background_render_elements =
                elements.len().saturating_sub(top_render_elements+xdg_render_elements);
            // Must be genuine Wayland render elements, not merely connected
            // processes or an empty mapped layer. Capture this before xdg apps.
            let shell_drawn_this_frame = stage_shell && !shell_frame_painted &&
                top_render_elements > 0 && background_render_elements > 0;
            if debug_render && last_render_report.elapsed() >= Duration::from_secs(1) {
                // Child processes share the diagnostic destination. Keep
                // each short profiling record in a single write.
                let line=format!("MELANIA_RENDER windows={} layers={} elements={} xdg={} top={} size={}x{}\n",
                          state.space.elements().count(),
                          layer_map_for_output(&output).layers().count(),
                          elements.len(), xdg_render_elements, top_render_elements, size.w, size.h);
                let _=io::stderr().lock().write_all(line.as_bytes());
                last_render_report = Instant::now();
            }
            // Experimental path is opt-in and limited to nested shell glass.
            // Sample only the scene below the shell, never its text or buttons.
            let mut blur_ready=false;
            if !aero_regions.is_empty() {
                let capture=(|| {
                    if aero_backdrop.as_ref().is_none_or(|b|b.size()!=size){
                        aero_backdrop=Some(aero_blur::Backdrop::new(renderer,size)?);
                    }
                    aero_backdrop.as_mut().unwrap().capture(renderer,&elements[top_render_elements..],output_scale)
                })();
                match capture{
                    Ok(())=>blur_ready=true,
                    Err(error)=>{eprintln!("MELANIA_AERO_BLUR_FALLBACK={error}");aero_failed=true;aero_backdrop=None;}
                }
            }else if !aero_blur::enabled(&preferences,size){aero_backdrop=None;}
            let mut frame = renderer.render(&mut framebuffer, size, Transform::Flipped180)?;
            frame.clear(Color32F::new(0.035, 0.08, 0.18, 1.0), &[damage])?;
            if let Some((source_dx,target_dx))=gesture_offsets {
                // Each translated viewport is clipped independently. Windows
                // extending beyond their own workspace cannot bleed into the
                // adjacent one. The desktop background and panel stay fixed;
                // normal drawing/blur are untouched outside this fixture.
                let xdg_end=top_render_elements+xdg_render_elements;
                draw_render_elements(&mut frame,output_scale,&elements[xdg_end..],&[damage])?;
                for (offset,start,end) in [(source_dx,top_render_elements,gesture_source_end),
                                           (target_dx,gesture_source_end,xdg_end)] {
                    let left=offset.max(0).min(size.w);
                    let right=offset.saturating_add(size.w).max(0).min(size.w);
                    if right>left {
                        let clip=Rectangle::from_loc_and_size((left,0),(right-left,size.h));
                        draw_render_elements(&mut frame,output_scale,&elements[start..end],&[clip])?;
                    }
                }
                draw_render_elements(&mut frame,output_scale,&elements[..top_render_elements],&[damage])?;
            }else if blur_ready{
                draw_render_elements(&mut frame,output_scale,&elements[top_render_elements..],&[damage])?;
                match aero_backdrop.as_ref().unwrap().paint(&mut frame,&aero_regions,preferences.blur_strength){
                    Ok(())=>{
                        draw_render_elements(&mut frame,output_scale,&elements[..top_render_elements],&[damage])?;
                        if !aero_reported{eprintln!("MELANIA_AERO_BLUR_GPU_PASS_RENDERED=true");aero_reported=true;}
                    }
                    Err(error)=>{
                        eprintln!("MELANIA_AERO_BLUR_FALLBACK={error}");aero_failed=true;
                        frame.clear(Color32F::new(0.035, 0.08, 0.18, 1.0), &[damage])?;
                        draw_render_elements(&mut frame,output_scale,&elements,&[damage])?;
                    }
                }
            }else{draw_render_elements(&mut frame, output_scale, &elements, &[damage])?;}
            frame.finish()?;
            if shell_drawn_this_frame {
                shell_frame_painted = true;
                emit_startup_record(format!("MELANIA_BOOT_SHELL_FRAME_MS={} background={} panel={}\n",
                    startup_begin.elapsed().as_millis(),
                    background_render_elements,top_render_elements));
            }
            // Per-window offscreen capture. Never read composed desktop pixels.
            let mut captures_this_frame=0u8;
            for (mut client,id) in pending_previews {
                        let response={
                                if !previews_enabled || captures_this_frame>=2 {
                                    respond_error("Anteprima temporaneamente non disponibile")
                                } else if let Some(window)=state.managed.iter().find(|w|w.id==id) {
                                    if window.minimized {
                                        respond_error("Finestra minimizzata")
                                    } else {
                                        let size=window.window.geometry().size;
                                        let surface=window.surface.clone();
                                        preview_seq=preview_seq.saturating_add(1);
                                        let destination=preview_dir.join(format!("{id}-{preview_seq}.bmp"));
                                        captures_this_frame+=1;
                                        match window_preview::capture_window(renderer,&surface,size.w,size.h,&destination) {
                                            Ok(()) => {
                                                // Keep several recent snapshots per ID:
                                                // GTK may still be opening the previous
                                                // file when another hover capture completes.
                                                let prefix=format!("{id}-");
                                                if let Ok(entries)=fs::read_dir(&preview_dir) {
                                                    let mut versions:Vec<(u64,PathBuf)>=entries
                                                        .flatten().take(256).filter_map(|entry| {
                                                            let path=entry.path();
                                                            let name=path.file_name()?.to_str()?;
                                                            let seq=name.strip_prefix(&prefix)?
                                                                .strip_suffix(".bmp")?.parse().ok()?;
                                                            Some((seq,path))
                                                        }).collect();
                                                    versions.sort_by_key(|(seq,_)|*seq);
                                                    let stale=versions.len().saturating_sub(4);
                                                    for (_,path) in versions.into_iter().take(stale) {
                                                        let _=fs::remove_file(path);
                                                    }
                                                }
                                                melania_control::respond_preview_path(&destination)
                                            }
                                            Err(e) => {
                                                let _=fs::remove_file(&destination);
                                                eprintln!("Melania thumbnail: {e}");
                                                respond_error("Cattura anteprima non riuscita")
                                            }
                                        }
                                    }
                                } else {respond_error("Finestra non trovata")}
                        };
                        let _=client.write_all(response.as_bytes());
            }
            // The offscreen EGL readback changes the current GL target.
            // Re-establish the host window framebuffer before the winit
            // backend swaps buffers, or its next EGL surface can be lost.
            if captures_this_frame > 0 {
                let restore = renderer.render(&mut framebuffer,size,Transform::Flipped180)?;
                restore.finish()?;
            }
        } else if profile_frames {
            sampled_skips+=1;
        }
        // A newly rendered frame must be accepted by the host swap before
        // callbacks for that render can be sent. Idle pacing remains
        // independent of swaps. This is nested, not a physical KMS ACK.
        if render_needed {
            backend.submit(Some(&[damage]))?;
            if debug_render && scaled_window_rendered {
                eprintln!("MELANIA_NESTED_SCALED_WINDOW_SUBMITTED scale={}",
                    (output_scale*120.0).round() as u32);
            }
        }
        // Frame callbacks must still advance while a scene is unchanged:
        // clients can use them to schedule their next animated buffer.
        for top in state.shell.toplevel_surfaces() {
            frame_done(top.wl_surface(), begin.elapsed().as_millis() as u32);
        }
        #[cfg(feature="xwayland")]
        for window in state.space.elements() {
            if let Some(surface)=window.x11_surface().and_then(|x11|x11.wl_surface()) {
                frame_done(&surface,begin.elapsed().as_millis() as u32);
            }
        }
        for layer in layer_map_for_output(&output).layers() {
            frame_done(layer.wl_surface(), begin.elapsed().as_millis() as u32);
        }
        while let Some(stream) = listener.accept()? {
            handle.insert_client(stream, Arc::new(ClientState::default()))?;
        }

        if state.exit_requested { break; }
        display.dispatch_clients(&mut state)?;
        #[cfg(feature="xwayland")]
        if let Some(events)=x11_events.as_mut() {
            events.dispatch(Some(Duration::ZERO),&mut state)?;
        }
        state.refresh_start_focus();
        display.flush_clients()?;
        // Like Cinnamon's session phases, release ordinary applications only
        // after the panel/desktop phase. Spread cold GTK process startup over
        // successive frames instead of competing for one llvmpipe CPU burst.
        if !applications.is_empty() &&
            (shell_frame_painted || startup_begin.elapsed()>=Duration::from_secs(6)) {
            if next_application_start.is_none() {
                let fallback=!shell_frame_painted;
                emit_startup_record(format!("MELANIA_BOOT_APPLICATIONS_RELEASED_MS={} fallback={fallback}\n",
                    startup_begin.elapsed().as_millis()));
                next_application_start=Some(Instant::now());
            }
            if next_application_start.is_some_and(|at|Instant::now()>=at) {
                let program=applications.pop_front().expect("nonempty startup queue");
                emit_startup_record(format!("MELANIA_BOOT_APP_STARTED_MS={} program={}\n",
                    startup_begin.elapsed().as_millis(),program.to_string_lossy()));
                children.push(spawn_nested_client(program,&socket,&control_path)?);
                next_application_start=Some(Instant::now()+Duration::from_millis(180));
            }
        }
        // A GTK client can quit after a Vulkan/EGL initialization failure.
        // Log *which* application exited; a Wayland ConnectionClosed event
        // alone is not enough to distinguish panel from Files or Settings.
        children.retain_mut(|(program, child)| match child.try_wait() {
            Ok(None) => true,
            Ok(Some(status)) => {
                eprintln!("MELANIA_CLIENT_EXIT program={} pid={} status={}",
                    program.to_string_lossy(), child.id(), status);
                false
            }
            Err(error) => {
                eprintln!("MELANIA_CLIENT_WAIT_FAILED program={} pid={} error={}",
                    program.to_string_lossy(), child.id(), error);
                false
            }
        });
        state.space.refresh();
        let busy=frame_started.elapsed();
        if profile_frames {
            sampled_frames+=1;
            sampled_busy_us+=busy.as_micros();
        }
        let budget=frame_idle_budget(busy);
        if !budget.is_zero() {thread::sleep(budget);}
        if profile_frames && sample_started.elapsed()>=Duration::from_secs(2) {
            let elapsed=sample_started.elapsed().as_secs_f64();
            let average=sampled_busy_us as f64/sampled_frames.max(1) as f64/1000.0;
            eprintln!("MELANIA_COMPOSITOR_FPS={:.1} busy_ms_avg={:.2} samples={} redraws={} idle_skipped={}",
                sampled_redraws as f64/elapsed,average,sampled_frames,
                sampled_redraws,sampled_skips);
            sampled_frames=0;
            sampled_busy_us=0;
            sampled_redraws=0;
            sampled_skips=0;
            sample_started=Instant::now();
        }
    }
    // Child clients belong to the nested compositor, not the host session.
    // Do not leave stray panel/files/settings processes after QUIT.
    for (_, mut child) in children {
        let _=child.kill();
        let _=child.wait();
    }
    Ok(())
}

#[cfg(test)]
mod frame_pacing_tests {
    use super::{frame_idle_budget,should_render_scene,scroll_axis_delta};
    use std::time::Duration;

    #[test]
    fn wheel_detents_forward_vertical_and_horizontal_delta() {
        assert_eq!(scroll_axis_delta(None,Some(120.0)),Some((15.0,Some(120))));
        assert_eq!(scroll_axis_delta(None,Some(-120.0)),Some((-15.0,Some(-120))));
        assert_eq!(scroll_axis_delta(None,Some(60.0)),Some((7.5,Some(60))));
    }

    #[test]
    fn touchpad_pixels_are_not_multiplied_as_wheel_detents() {
        assert_eq!(scroll_axis_delta(Some(-12.5),None),Some((-12.5,None)));
        assert_eq!(scroll_axis_delta(Some(0.0),None),None);
        assert_eq!(scroll_axis_delta(None,Some(0.0)),None);
    }

    #[test]
    fn axis_sample_rejects_non_finite_untrusted_input() {
        assert_eq!(scroll_axis_delta(Some(f64::NAN),None),None);
        assert_eq!(scroll_axis_delta(None,Some(f64::INFINITY)),None);
        assert_eq!(scroll_axis_delta(Some(f64::INFINITY),Some(120.0)),Some((15.0,Some(120))));
    }

    #[test]
    fn full_speed_nested_frame_is_paced_to_sixty_hertz() {
        assert!(frame_idle_budget(Duration::ZERO) >= Duration::from_millis(16));
        assert!(frame_idle_budget(Duration::from_millis(8)) <= Duration::from_millis(9));
    }

    #[test]
    fn overloaded_software_frame_never_waits_more() {
        assert_eq!(frame_idle_budget(Duration::from_millis(20)),Duration::ZERO);
    }

    #[test]
    fn idle_scene_does_not_bind_egl_or_swap_until_recovery() {
        assert!(!should_render_scene(false,false,Duration::from_millis(500)));
        assert!(!should_render_scene(false,false,Duration::from_millis(1999)));
        assert!(should_render_scene(false,false,Duration::from_secs(2)));
    }

    #[test]
    fn commits_and_private_preview_requests_force_immediate_render() {
        assert!(should_render_scene(true,false,Duration::ZERO));
        assert!(should_render_scene(false,true,Duration::ZERO));
    }
}

#[cfg(test)]
mod nested_scale_tests {
    use super::*;
    #[test]
    fn scale_validation_and_pixel_origins() {
        assert_eq!(parse_nested_scale(None),Ok(1.0));
        assert_eq!(parse_nested_scale(Some("150")),Ok(1.25));
        assert_eq!(parse_nested_scale(Some("180")),Ok(1.5));
        assert_eq!(physical_origin(20,-12,1.5),(30,-18));
        assert!(parse_nested_scale(Some("119")).is_err());
        assert!(parse_nested_scale(Some("481")).is_err());
        assert!(parse_nested_scale(Some("invalid")).is_err());
    }
}
