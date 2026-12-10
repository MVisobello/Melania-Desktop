//! Stage 1 native seat/udev lifecycle for Melania Desktop.
//!
//! This is actual Smithay libseat/udev integration, deliberately separate from
//! the existing winit compositor. It does not acquire DRM framebuffers, open
//! libinput devices, switch VTs, or advertise a functioning native session.
pub mod outputs;
pub mod renderer;
pub mod scene;
pub mod multi_window_scene;
pub mod dynamic_window_scene;
pub mod damage_regions;
pub mod region_compositor;
pub mod window_placement;
pub mod retained_gpu_layout;
pub mod snap_layout;
pub mod auto_tiling;
pub mod tab_groups;
pub mod tab_tiling_plan;
pub mod tab_resize_transaction;
pub mod tab_stack_shortcuts;
pub mod auto_tiling_shortcuts;
pub mod tile_swap_shortcuts;
pub mod snap_shortcuts;
pub mod output_layout;
pub mod gtk_layer_geometry;
pub mod window_slots;
pub mod window_interaction;
pub mod native_popup_layout;
pub mod keyboard_window_cycle;
pub mod focus_follows_pointer;
pub mod async_kms_stream;
pub mod render_scheduler;
pub mod continuous_redraw;
pub mod continuous_kms_stream;
pub mod native_persistent_frame_receive;
pub mod client_commit_ledger;
pub mod owned_shm;
pub mod native_client_dmabuf;
pub mod native_acquire_fence;
pub mod native_drm_timeline;
pub mod native_explicit_acquire;
pub mod native_submission_failure;
pub mod planes;
pub mod frame_gate;
pub mod kms_test;
pub mod kms_restore;
pub mod kms_resources;
pub mod preflight_guard;
pub mod device_epoch;
pub mod rollback_audit;
pub mod framebuffer_lease;
pub mod input_registry;
pub mod native_presentation_guard;
#[allow(dead_code)]
mod paired_black_reservation;
#[allow(dead_code)]
mod tagged_drm_pair;
#[allow(dead_code)]
mod tagged_atomic_uapi;
#[allow(dead_code)]
mod tagged_drm_reader;
#[path = "../auth/supervisor.rs"]
pub mod native_wake_auth;
pub mod native_system_sleep;
mod native_protected_scanout;
mod native_wake_scanout;
pub mod native_logind_sleep;
pub mod native_sleep_dispatch;
pub mod native_frame_budget;
pub mod native_resource_recovery;
pub mod native_drm_node_identity;
pub mod native_drm_master;
pub mod native_gpu_watch;
pub mod native_output_dispatch;
pub mod native_shm_output_scene;
pub mod native_shm_multi_presenter;
pub mod native_surface_output_wire;
pub mod native_mode_preview;
pub mod native_mode_preview_ipc;
pub(crate) mod native_display_catalog;
pub mod native_atomic_output_test;
#[allow(dead_code)]
mod atomic_property_rows;
pub mod native_kms_scanout;
pub mod native_drm_flip;
pub mod native_output_topology;
pub mod native_absolute_output;
pub mod native_output_probe_plan;
pub mod native_flip_ledger;
pub mod native_frame_order;
pub mod native_gbm_scanout;
pub mod control_io;
use std::{collections::BTreeMap, path::PathBuf};
use smithay::backend::{
    session::Event as SessionEvent,
    udev::UdevEvent,
};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceChange {
    Added { id: u64, path: PathBuf },
    Changed { id: u64 },
    Removed { id: u64 },
}

/// The state machine persists across seat pause/resume and GPU hotplug.
/// No DRM rendering is ever permitted by this stage1 type.
#[derive(Debug, Default)]
pub struct NativeLifecycle {
    seat_active: bool,
    devices: BTreeMap<u64, PathBuf>,
    events: u64,
    frame_gate: frame_gate::NativeFrameGate,
    input_registry: input_registry::NativeInputRegistry,
}

impl NativeLifecycle {
    pub fn seat_active(&self) -> bool { self.seat_active }
    pub fn devices(&self) -> &BTreeMap<u64, PathBuf> { &self.devices }
    pub fn event_count(&self) -> u64 { self.events }
    pub fn frame_gate(&self)->&frame_gate::NativeFrameGate {&self.frame_gate}
    pub fn input_registry(&self)->&input_registry::NativeInputRegistry {&self.input_registry}
    pub fn input_registry_mut(&mut self)->&mut input_registry::NativeInputRegistry {&mut self.input_registry}

    pub fn on_session(&mut self, event: SessionEvent) {
        self.events = self.events.saturating_add(1);
        match event {
            SessionEvent::PauseSession => {
                // When the native renderer is implemented, this transition
                // must suspend libinput and disable all KMS output managers.
                self.seat_active = false;
                self.frame_gate.set_seat_active(false);
                self.input_registry.set_seat_active(false);
            }
            SessionEvent::ActivateSession => {
                // Resume must restore all devices before any rendering.
                self.seat_active = true;
                self.frame_gate.set_seat_active(true);
                self.input_registry.set_seat_active(true);
            }
        }
    }

    pub fn on_device(&mut self, event: DeviceChange) {
        self.events = self.events.saturating_add(1);
        // Any GPU hotplug/change invalidates the pending render candidate.
        self.frame_gate.invalidate();
        match event {
            DeviceChange::Added { id, path } => {self.devices.insert(id, path);}
            DeviceChange::Changed { .. } => {
                // A change requires a fresh DRM connector reprobe in stage2.
                // We deliberately do not attempt KMS calls here.
            }
            DeviceChange::Removed { id } => {self.devices.remove(&id);}
        }
    }

    pub fn on_udev(&mut self, event: UdevEvent) {
        let change=match event {
            UdevEvent::Added { device_id, path } => DeviceChange::Added {
                id: device_id as u64, path,
            },
            UdevEvent::Changed { device_id } => DeviceChange::Changed {
                id: device_id as u64,
            },
            UdevEvent::Removed { device_id } => DeviceChange::Removed {
                id: device_id as u64,
            },
        };
        self.on_device(change);
    }

    pub fn can_present_kms(&self) -> bool {
        // Renderer, session FD ownership and pause/resume are not wired yet.
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_session_starts_disabled_and_never_claims_kms() {
        let state=NativeLifecycle::default();
        assert!(!state.seat_active());
        assert!(!state.can_present_kms());
        assert!(state.devices().is_empty());
    }
    #[test]
    fn pause_resume_is_explicit_and_remains_safe() {
        let mut state=NativeLifecycle::default();
        state.on_session(SessionEvent::ActivateSession);
        assert!(state.seat_active());
        assert!(!state.can_present_kms());
        state.on_session(SessionEvent::PauseSession);
        assert!(!state.seat_active());
        assert!(!state.can_present_kms());
        state.on_session(SessionEvent::ActivateSession);
        assert!(state.seat_active());
        assert_eq!(state.event_count(),3);
        assert!(!state.can_present_kms());
    }
    #[test]
    fn gpu_hotplug_add_changed_remove_and_replace() {
        let mut state=NativeLifecycle::default();
        state.on_device(DeviceChange::Added{id:1,path:"/dev/dri/card0".into()});
        state.on_device(DeviceChange::Added{id:2,path:"/dev/dri/card1".into()});
        state.on_device(DeviceChange::Changed{id:1});
        assert_eq!(state.devices().len(),2);
        state.on_device(DeviceChange::Added{id:1,path:"/dev/dri/card2".into()});
        assert_eq!(state.devices().get(&1),Some(&PathBuf::from("/dev/dri/card2")));
        state.on_device(DeviceChange::Removed{id:2});
        assert_eq!(state.devices().len(),1);
        assert_eq!(state.event_count(),5);
        assert!(!state.can_present_kms());
    }
    #[test]
    fn lifecycle_discards_gpu_candidates_on_seat_pause_and_hotplug() {
        let mut state=NativeLifecycle::default();
        state.on_session(SessionEvent::ActivateSession);
        assert!(state.frame_gate().seat_active());
        let initial_generation=state.frame_gate().generation();
        state.on_device(DeviceChange::Changed{id:3});
        assert!(state.frame_gate().generation()>initial_generation);
        state.on_session(SessionEvent::PauseSession);
        assert!(!state.frame_gate().seat_active());
        assert!(!state.frame_gate().actual_kms_submission_enabled());
    }
    #[test]
    fn removed_gpu_does_not_reappear_on_resume() {
        let mut state=NativeLifecycle::default();
        state.on_device(DeviceChange::Added{id:5,path:"/dev/dri/card5".into()});
        state.on_session(SessionEvent::PauseSession);
        state.on_device(DeviceChange::Removed{id:5});
        state.on_session(SessionEvent::ActivateSession);
        assert!(state.devices().is_empty());
        assert!(!state.can_present_kms());
    }
}
pub mod output_pointer;
pub mod output_scale;
pub mod output_hotplug;
pub mod session_prerequisites;
pub mod vt_handoff;
pub mod session_lock;
pub mod kms_watchdog;
pub mod managed_window;
pub mod layer_surface_layout;

mod terminal_teardown_hold;

mod terminal_parked_mailbox;

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
mod terminal_tagged_worker;

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
mod terminal_tagged_root_records;

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
mod terminal_installed_lock_protocol;

#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
mod terminal_installed_pam_frame;
#[cfg(all(feature="diagnostic-tagged-drm",target_os="linux",target_arch="x86_64",target_pointer_width="64"))]
pub mod terminal_protected_keyboard;
