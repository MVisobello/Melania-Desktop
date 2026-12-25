//! Experimental *seat/hotplug event-loop* test — NOT a native compositor.
//! Must be invoked explicitly in a dedicated TTY or VM; never from a login
//! manager and never as an automatic fallback from the nested compositor.
use std::{env, error::Error, fs, os::unix::fs::{FileTypeExt,MetadataExt}, path::Path, time::Duration};
use smithay::{
    backend::{
        drm::{DrmDevice, DrmDeviceFd},
        session::{libseat::LibSeatSession, Session, Event as SessionEvent},
        libinput::{LibinputInputBackend, LibinputSessionInterface},
        input::{Device as InputDevice, InputEvent},
        udev::{UdevBackend, UdevEvent},
    },
    reexports::{rustix::fs::OFlags, input::{self as libinput, DeviceCapability, Libinput}},
    utils::DeviceFd,
};
use melania_native::NativeLifecycle;
use drm::control::Device as ControlDevice;
mod wayland_bridge;
mod seat_drm_lease;
use seat_drm_lease::OwnedSeatCard;
mod native_client_frame;
// The validated DRM/KMS presenter is compiled into this same executable for
// the explicit one-process QEMU checkpoint, without exposing host login.
#[path="bin/qemu-rust-kms-continuous.rs"]
mod qemu_continuous_receiver;

mod installed_launch_console;
mod installed_shell_paths;

const BLOCKED: i32 = 78;
fn blocked(why:&str)->! {
    eprintln!("NATIVE_STAGE1_BLOCKED: {why}");
    std::process::exit(BLOCKED);
}

/// Refuse a spoofed or shared XDG runtime directory BEFORE opening libseat,
/// libinput, or a DRM FD. The directory must be a real directory (not a
/// symlink), owned by the running process UID and inaccessible to other users.
/// This is a prerequisite for secure Wayland socket creation, NOT a complete
/// login/session-manager implementation.
fn validate_private_runtime_dir(runtime:&Path)->Result<(),String> {
    let metadata=fs::symlink_metadata(runtime)
        .map_err(|e|format!("XDG runtime directory cannot be inspected: {e}"))?;
    if !metadata.file_type().is_dir() {
        return Err("XDG runtime directory is not a real directory (symlinks refused)".into());
    }
    // /proc/self is kernel-owned and reports the effective credentials of
    // the process; unlike USER/UID environment variables it cannot be spoofed.
    let process=fs::metadata("/proc/self")
        .map_err(|e|format!("Cannot inspect process credentials: {e}"))?;
    if metadata.uid()!=process.uid() {
        return Err("XDG runtime directory is owned by another UID".into());
    }
    if metadata.mode() & 0o077 != 0 {
        return Err("XDG runtime directory is accessible to group/other users".into());
    }
    Ok(())
}

#[cfg(test)]
mod runtime_security_tests {
    use super::*;
    use std::os::unix::fs::{symlink,PermissionsExt};
    #[test]
    fn runtime_rejects_world_accessible_directory_and_symlink() {
        let base=std::env::temp_dir().join(format!(
            "melania-native-runtime-{}-{:?}",std::process::id(),std::thread::current().id()
        ));
        fs::create_dir(&base).unwrap();
        fs::set_permissions(&base,fs::Permissions::from_mode(0o700)).unwrap();
        assert!(validate_private_runtime_dir(&base).is_ok());
        fs::set_permissions(&base,fs::Permissions::from_mode(0o755)).unwrap();
        assert!(validate_private_runtime_dir(&base).is_err());
        fs::set_permissions(&base,fs::Permissions::from_mode(0o700)).unwrap();
        let link=base.with_extension("symlink");
        symlink(&base,&link).unwrap();
        assert!(validate_private_runtime_dir(&link).is_err());
        fs::remove_file(&link).unwrap();
        fs::remove_dir(&base).unwrap();
    }
}

fn assert_dedicated_console() {
    if env::var("MELANIA_EXPERIMENTAL_SEAT").as_deref()!=Ok("1") {
        blocked("Explicit MELANIA_EXPERIMENTAL_SEAT=1 required");
    }
    if env::var_os("DISPLAY").is_some() || env::var_os("WAYLAND_DISPLAY").is_some() {
        blocked("Refusing to acquire a libseat session inside an existing desktop");
    }
    // A real Linux VT is required, not SSH, /dev/null or a pseudo-terminal.
    let fd0=fs::read_link("/proc/self/fd/0")
        .unwrap_or_else(|_|blocked("Cannot inspect controlling console"));
    let Some(name)=fd0.file_name().and_then(|x|x.to_str()) else {
        blocked("Controlling console is not a Linux VT");
    };
    let valid=name.strip_prefix("tty").is_some_and(|n|
        !n.is_empty() && n.chars().all(|c|c.is_ascii_digit()));
    if !valid || fd0.parent()!=Some(Path::new("/dev")) {
        blocked("Only a dedicated /dev/ttyN console is permitted");
    }
    let runtime=env::var("XDG_RUNTIME_DIR")
        .unwrap_or_else(|_|blocked("XDG_RUNTIME_DIR missing"));
    validate_private_runtime_dir(Path::new(&runtime))
        .unwrap_or_else(|error|blocked(&error));
    let exists_drm=fs::read_dir("/dev/dri")
        .ok().is_some_and(|entries| entries
            .filter_map(Result::ok)
            .any(|entry|entry.file_name().to_string_lossy().starts_with("card")
                && entry.file_type().is_ok_and(|t|t.is_char_device())));
    if !exists_drm {
        blocked("No DRM card available; use the --capabilities probe first");
    }
}

/// Only a QEMU virtual machine may exercise the atomic KMS TEST_ONLY path.
/// DMI is checked before any libseat or DRM device is opened. A caller-set
/// environment variable by itself cannot bypass this hardware gate.
fn assert_qemu_test_guest() {
    if env::var("MELANIA_KMS_TEST_ONLY").as_deref()!=Ok("YES_QEMU_VM") {
        blocked("MELANIA_KMS_TEST_ONLY=YES_QEMU_VM required");
    }
    let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    let qemu=["QEMU","Bochs","KVM"].iter().any(|name|
        vendor.contains(name) || model.contains(name));
    if !qemu {
        blocked("Atomic KMS test is restricted to a QEMU/KVM virtual machine");
    }
}

fn print_capabilities() {
    println!("Melania native stage1 backend (Smithay 0.7)");
    println!("Compiled: libseat session, udev hotplug, DRM/GBM and libinput libraries");
    println!("Present: session pause/resume registry and live GPU discovery");
    println!("Not implemented: KMS output manager, GBM renderer, libinput event routing, VT lifecycle");
    println!("NATIVE_SESSION_READY=false");
}

/// Register a device discovered by libinput. Only category and stable sysname
/// are tracked; keycodes, typed text and pointer positions are never stored.
fn register_input_device(
    state:&mut NativeLifecycle,
    device:libinput::Device,
) {
    let id=InputDevice::id(&device);
    let caps=melania_native::input_registry::InputCapabilities {
        keyboard:device.has_capability(DeviceCapability::Keyboard),
        pointer:device.has_capability(DeviceCapability::Pointer),
        touch:device.has_capability(DeviceCapability::Touch),
    };
    if caps.any() {
        let _=state.input_registry_mut().device_added(id,caps);
    }
}

fn experiment() -> Result<(),Box<dyn Error>> {
    assert_dedicated_console();

    let (session,notifier)=LibSeatSession::new()?;
    let seat_name=session.seat();
    let udev=UdevBackend::new(&seat_name)?;
    // Input can be opened ONLY through the same libseat session; no
    // direct host /dev/input access or global keyboard hooks are used.
    let mut input_context=Libinput::new_with_udev::<LibinputSessionInterface<LibSeatSession>>(
        session.clone().into()
    );
    input_context.udev_assign_seat(&seat_name)
        .map_err(|()| "Melania libinput could not assign the selected libseat/udev seat")?;
    let mut state=NativeLifecycle::default();
    if session.is_active() {
        state.on_session(SessionEvent::ActivateSession);
    }
    // libinput has already enumerated devices during udev_assign_seat.
    // Drain these queued DeviceAdded events before polling its fd; otherwise
    // a quiet keyboard/tablet may never trigger a new readiness callback.
    input_context.dispatch()?;
    for event in &mut input_context {
        if let libinput::Event::Device(libinput::event::DeviceEvent::Added(added))=event {
            let device=libinput::event::EventTrait::device(&added);
            register_input_device(&mut state,device);
        }
    }
    let input_backend=LibinputInputBackend::new(input_context.clone());
    for (device_id,path) in udev.device_list() {
        state.on_device(melania_native::DeviceChange::Added {
            id: device_id as u64,
            path: path.to_path_buf(),
        });
    }
    println!("Melania native stage1: seat={seat_name}, known GPUs={}",
        state.devices().len());
    let mut loop_events=calloop::EventLoop::<NativeLifecycle>::try_new()?;
    // Device enumeration only: input events are not yet routed to Wayland.
    // Record device classes but never store or print keys, text or pointer
    // coordinates. A seat pause invalidates every registered device.
    loop_events.handle().insert_source(input_backend,|event,_,state| {
        match event {
            InputEvent::DeviceAdded { device } => {
                register_input_device(state,device);
            }
            InputEvent::DeviceRemoved { device } => {
                state.input_registry_mut().device_removed(&InputDevice::id(&device));
            }
            // Keyboard/mouse/touch payloads are deliberately not forwarded
            // in this experiment; native Wayland seat routing is not ready.
            _ => {}
        }
    })?;
    // Register the actual Smithay libseat notifier and udev hotplug sources.
    // Nothing opens a DRM FD, creates a framebuffer, or takes over a VT.
    loop_events.handle().insert_source(notifier,
        move |event,_,state| {
            match event {
                SessionEvent::PauseSession => input_context.suspend(),
                SessionEvent::ActivateSession => {
                    if let Err(error)=input_context.resume() {
                        eprintln!("Melania libinput resume refused: {error:?}");
                        state.on_session(SessionEvent::PauseSession);
                        return;
                    }
                }
            }
            state.on_session(event);
            eprintln!("Melania libseat state: active={}",state.seat_active());
        })?;
    loop_events.handle().insert_source(udev,
        |event,_,state| {
            match &event {
                UdevEvent::Added { path, .. } =>
                    eprintln!("Melania GPU added: {}",path.display()),
                UdevEvent::Removed { .. } =>eprintln!("Melania GPU removed"),
                UdevEvent::Changed { .. } =>eprintln!("Melania GPU changed"),
            }
            state.on_udev(event);
        })?;

    // Finite and opt-in stage1 exercise: no permanent session daemon.
    for _ in 0..30 {
        loop_events.dispatch(Some(Duration::from_millis(100)),&mut state)?;
    }
    println!("Melania native stage1 closed; seen={} GPU events={}",
        state.devices().len(),state.event_count());
    let (keyboards,pointers,touch)=state.input_registry().counts();
    println!("MELANIA_NATIVE_INPUT_ENUMERATED keyboards={keyboards} pointers={pointers} touch={touch} forwarded=false");
    println!("MELANIA_NATIVE_INPUT_WAYLAND_READY=false");
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

/// Real libseat DRM descriptor acquisition/release/reopen exercise.
/// This probe never calls set_crtc, page_flip or enables Wayland presentation.
/// The QEMU-only forced cycle proves two real seatd opens, NOT a VT switch.
/// A real pause/resume requires an external VT switch and physical validation.
fn experimental_vt_reacquire() -> Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    let forced_cycle=match env::var("MELANIA_NATIVE_READONLY_CYCLE").ok().as_deref() {
        None=>false,
        Some("YES_QEMU_VM")=>{
            assert_qemu_test_guest();
            true
        }
        Some(_)=>blocked("Invalid read-only libseat cycle opt-in"),
    };
    // Optional physical dedicated-VT exercise; the forced QEMU descriptor
    // cycle must always exercise real GBM/EGL/DMA-BUF reconstruction.
    let render_gbm_each_acquire=forced_cycle ||
        match env::var("MELANIA_NATIVE_VT_GBM_ON_REACQUIRE").ok().as_deref() {
            None=>false,
            Some("1")=>true,
            Some(_)=>blocked("MELANIA_NATIVE_VT_GBM_ON_REACQUIRE must be 1"),
        };
    let physical_vt_proof=match env::var("MELANIA_NATIVE_PHYSICAL_VT_PROOF").ok().as_deref() {
        None=>false,
        Some("1") if !forced_cycle=>true,
        Some("1")=>blocked("Physical VT proof is incompatible with the forced QEMU descriptor cycle"),
        Some(_)=>blocked("MELANIA_NATIVE_PHYSICAL_VT_PROOF must be 1"),
    };
    let qemu_vt_proof=match env::var("MELANIA_NATIVE_QEMU_VT_PROOF").ok().as_deref() {
        None=>false,
        Some("YES_DISPOSABLE_QEMU") if !forced_cycle && !physical_vt_proof=>{
            assert_qemu_test_guest();
            true
        }
        Some(_)=>blocked("QEMU VT proof requires its own disposable VM opt-in"),
    };
    let live_vt_proof=physical_vt_proof || qemu_vt_proof;
    // A real VT proof in either environment MUST rebuild GBM/DMA-BUF on
    // the resumed seat's fresh descriptor. A VM never certifies hardware.
    let render_gbm_each_acquire=render_gbm_each_acquire || live_vt_proof;
    let (mut session,notifier)=LibSeatSession::new()?;
    let seat=session.seat().to_string();
    let udev=UdevBackend::new(&seat)?;
    let initial=udev.device_list()
        .map(|(id,path)|(id as u64,path.to_path_buf())).collect::<Vec<_>>();
    let mut state=NativeLifecycle::default();
    if session.is_active() {state.on_session(SessionEvent::ActivateSession);}
    for (id,path) in initial {
        state.on_device(melania_native::DeviceChange::Added{id,path});
    }
    // Physical VT proof must observe a genuine ordered libseat PauseSession
    // followed by ActivateSession; a missing/late udev notification or an
    // inactive epoch is not proof of a kernel VT roundtrip.
    let vt_transitions=std::sync::Arc::new(std::sync::atomic::AtomicU8::new(0));
    let notifier_transitions=vt_transitions.clone();
    let mut event_loop=calloop::EventLoop::<NativeLifecycle>::try_new()?;
    event_loop.handle().insert_source(notifier,move |event,_,state|{
        use std::sync::atomic::Ordering;
        match event {
            SessionEvent::PauseSession => notifier_transitions.store(1,Ordering::SeqCst),
            SessionEvent::ActivateSession => {
                if notifier_transitions.load(Ordering::SeqCst)==1 {
                    notifier_transitions.store(2,Ordering::SeqCst);
                }
            }
        }
        state.on_session(event);
    })?;
    event_loop.handle().insert_source(udev,|event,_,state|{
        state.on_udev(event);
    })?;

    // The owned FD stays inside this probe; never persist across libseat
    // pause, GPU hotplug, or another acquisition epoch.
    let mut owned:Option<(melania_native::device_epoch::DeviceEpoch,OwnedSeatCard)>=None;
    let mut opened=0u32;
    // Bind every acquisition epoch to the same real kernel character-node
    // identity, not merely the reusable /dev/dri/cardN pathname.
    let mut first_drm_node:Option<melania_native::native_drm_node_identity::DrmNodeIdentity>=None;
    // The physical VT proof must restore *every* initially active output,
    // not merely render whatever subset is still active after the switch.
    let mut baseline_output_topology:Option<melania_native::native_output_topology::NativeOutputTopology>=None;
    // Preserve every initial CRTC's *complete* kernel mode and origin, not
    // only width/height, across the genuine libseat VT handoff.
    let mut baseline_output_timings:Option<Vec<melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>>>=None;
    let mut observed_pause=false;
    let mut cycled=false;
    let mut live_resume_verified=false;
    let cycles=if forced_cycle {40} else if live_vt_proof {600} else {300};
    for _ in 0..cycles {
        event_loop.dispatch(Some(Duration::from_millis(100)),&mut state)?;
        let active=session.is_active() && state.seat_active();
        if active {
            if let Some((_,lease))=owned.as_ref() {
                lease.live_fd().map_err(|error|
                    format!("Live DRM device identity invalidated: {error}")
                )?;
            }
        }
        if let Some((epoch,_))=owned.as_ref() {
            if !active || epoch.verify(&state).is_err() {
                let unexpected_change=active;
                let (_,mut lease)=owned.take().expect("owned read-only descriptor");
                // On any libseat pause, release our actual DRM descriptor.
                // If seatd refuses the release, abort without new opens.
                lease.release()?;
                if unexpected_change {
                    return Err("DRM GPU changed while seat remained active; refusing stale reopen".into());
                }
                observed_pause=true;
                println!("MELANIA_NATIVE_VT_READONLY_PAUSED=true");
            }
        }
        if active && owned.is_none() {
            let watch=melania_native::native_gpu_watch::NativeGpuWatch::from_discovered(
                state.devices().iter().map(|(id,path)|(*id,path.clone())),
            );
            let card_path=watch.single_primary_card()
                .map_err(|err|format!("Read-only DRM GPU selection refused: {err:?}"))?
                .to_path_buf();
            let id=*state.devices().iter()
                .find(|(_,path)|**path==card_path)
                .map(|(id,_)|id)
                .ok_or("Read-only DRM card no longer present on seat")?;
            let epoch=melania_native::device_epoch::DeviceEpoch::capture(
                &state,id,&card_path,
            ).map_err(|err|format!("Read-only DRM epoch unavailable: {err:?}"))?;
            // Actual libseat/seatd acquisition, NEVER a direct /dev/dri open.
            let lease=OwnedSeatCard::acquire(&mut session,&card_path,first_drm_node)?;
            let kernel_node=lease.identity();
            // Keep a single libseat-issued DRM FD alive while rebuilding
            // the renderer on a fresh cloned descriptor. GBM/EGL, its real
            // DMA-BUF allocations and GPU fences are dropped completely
            // BEFORE libseat closes the original FD. On ANY error, close
            // the owned seat descriptor rather than escaping via '?'.
            let acquired=(|| -> Result<(usize,Vec<melania_native::native_output_probe_plan::OutputBufferProbe>,Option<(melania_native::native_output_topology::NativeOutputTopology,Vec<melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>>)>),Box<dyn Error>> {
                let card=DrmDeviceFd::new(DeviceFd::from(lease.duplicate_live_fd()?));
                let mut verified_output_topology=None;
                let crtcs=card.resource_handles()?.crtcs().len();
                if crtcs==0 {
                    return Err("Libseat-owned DRM card has no CRTC resources".into());
                }
                let probes=if render_gbm_each_acquire {
                    // Read the actual kernel connector->encoder->CRTC->FB
                    // mapping, rather than rendering a guessed 640x480 surface.
                    // Every independently active CRTC must be renderable;
                    // one failed output rejects the entire reacquisition.
                    let (before,before_timings)=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                    let plan=melania_native::native_output_probe_plan::plan_active_output_probes(&before)?;
                    // A physical VT resume cannot be accepted if no active
                    // CRTC has produced a real output-sized GBM/DMA-BUF.
                    // Headless discovery is valid for diagnostics, not proof
                    // that a visible desktop recovered after VT activation.
                    if live_vt_proof && plan.is_empty() {
                        return Err("Physical VT resume has no active DRM output to validate".into());
                    }
                    for probe in &plan {
                        melania_native::renderer::smoke_render_gbm_output_buffers(
                            card.clone(),probe.width,probe.height,2
                        ).map_err(|error|format!(
                            "Fresh libseat DRM FD failed GBM/EGL/DMA-BUF output {:?} ({}x{}): {error}",
                            probe.crtc,probe.width,probe.height
                        ))?;
                        // A newly acquired DRM FD must also import a genuinely
                        // exported DMA-BUF through EGL, not only allocate its
                        // own GBM BOs. This runs again after actual VT resume.
                        melania_native::renderer::smoke_import_exported_dmabuf(
                            card.clone(),probe.width,probe.height
                        ).map_err(|error|format!(
                            "Fresh libseat DRM FD failed external DMA-BUF texture import on {:?} ({}x{}): {error}",
                            probe.crtc,probe.width,probe.height
                        ))?;
                    }
                    // Do not count allocations if an external modeset,
                    // hotplug or replaced original FB happened while the
                    // EGL/GBM resources were being rebuilt.
                    let (after,after_timings)=melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&card)?;
                    if before!=after || before_timings!=after_timings {
                        return Err("Active DRM route, full CRTC timing or position changed during GPU reacquisition".into());
                    }
                    if live_vt_proof {
                        verified_output_topology=Some((after,after_timings));
                    }
                    plan
                } else { Vec::new() };
                Ok((crtcs,probes,verified_output_topology))
            })();
            let (crtcs,probes,reacquired_topology)=acquired?;
            // Keep the just-rendered exact scanout epoch for one final kernel
            // readback after processing queued libseat/udev events. Unlike
            // across VT owners, a new framebuffer inside this same acquired
            // epoch is a race and must not pass the physical proof.
            let post_dispatch_snapshot=if live_vt_proof {
                reacquired_topology.clone()
            } else {None};
            // Verify that an actual post-VT restore has preserved the complete
            // original connector/encoder/CRTC set and dimensions. A new FB_ID
            // is allowed: a different VT may have used its own framebuffer.
            // Rejection closes the libseat-owned descriptor before returning.
            if let Some((topology,timings))=reacquired_topology {
                if let Some(baseline)=baseline_output_topology.as_ref() {
                    if let Err(error)=melania_native::native_output_probe_plan::verify_vt_output_restore(
                        baseline,&topology
                    ) {
                        return Err(format!("Physical VT multi-output restore refused: {error}").into());
                    }
                    let initial_timings=baseline_output_timings.as_ref()
                        .ok_or("Physical VT lacks the original output timing baseline")?;
                    if let Err(error)=melania_native::native_output_topology::verify_restored_output_timings(
                        initial_timings,&timings
                    ) {
                        return Err(format!("Physical VT CRTC scanout timing restore refused: {error}").into());
                    }
                    println!("MELANIA_NATIVE_VT_ALL_ORIGINAL_OUTPUTS_RESTORED=true count={}",topology.active.len());
                    println!("MELANIA_NATIVE_VT_FULL_CRTC_TIMINGS_RESTORED=true count={}",timings.len());
                } else {
                    baseline_output_topology=Some(topology);
                    baseline_output_timings=Some(timings);
                }
            }
            // A notifier/udev polling error must also release the actual
            // seatd-owned FD before aborting: never strand GPU ownership.
            event_loop.dispatch(Some(Duration::ZERO),&mut state)?;
            if !session.is_active() || !state.seat_active() || epoch.verify(&state).is_err() {
                return Err("Seat/GPU invalidated during real DRM reacquisition".into());
            }
            // Detect a replaced device node EVEN when udev delivered no
            // notification during GPU initialization. Refuse stale handles
            // rather than treating a matching /dev/dri path as ownership.
            lease.live_fd()?;
            // A queued libseat/udev event may invalidate the proof AFTER
            // GBM buffers were rebuilt but BEFORE the acceptance marker.
            // Re-read exact connector/encoder/CRTC/FB_ID, full mode and
            // origin from the same seat-owned DRM FD after event dispatch.
            // Every error path must release the real libseat descriptor.
            if live_vt_proof {
                let (captured_routes,captured_timings)=post_dispatch_snapshot.as_ref()
                    .ok_or("Physical VT missing post-render DRM scanout snapshot")?;
                let (final_routes,final_timings)={
                    let card=DrmDeviceFd::new(DeviceFd::from(lease.duplicate_live_fd()?));
                    melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(&card)
                        .map_err(|error|format!("Physical VT final DRM scanout readback failed: {error}"))?
                };
                if let Err(error)=melania_native::native_output_topology::verify_unchanged_scanout_epoch(
                    captured_routes,captured_timings,&final_routes,&final_timings
                ) {
                    return Err(format!("Physical VT post-dispatch output invalidated: {error}").into());
                }
                if !session.is_active() || !state.seat_active() || epoch.verify(&state).is_err() {
                    return Err("Physical VT seat or GPU invalidated during final scanout check".into());
                }
                lease.live_fd()?;
                println!("MELANIA_NATIVE_VT_POST_DISPATCH_SCANOUT_STABLE=true");
            }
            opened=opened.checked_add(1).ok_or("DRM acquisition counter overflow")?;
            first_drm_node=Some(kernel_node);
            println!("MELANIA_NATIVE_VT_DRM_FD_NODE_VERIFIED={opened} rdev={}",kernel_node.rdev());
            // A physical proof can only complete after an actual libseat
            // PauseSession was observed and a NEW seat-owned FD has passed
            // every real output-sized GPU render/sync and epoch check.
            if live_vt_proof && observed_pause && opened>=2 &&
                vt_transitions.load(std::sync::atomic::Ordering::SeqCst)==2 {
                live_resume_verified=true;
                if physical_vt_proof {
                    println!("MELANIA_NATIVE_PHYSICAL_VT_RESUME_GBM_VERIFIED=true");
                } else {
                    println!("MELANIA_NATIVE_QEMU_VT_RESUME_GBM_VERIFIED=true");
                }
            }
            println!("MELANIA_NATIVE_VT_READONLY_DRM_OPEN={} crtcs={crtcs}",opened);
            if render_gbm_each_acquire {
                println!("MELANIA_NATIVE_VT_GBM_EGL_DMA_BUF_REBUILT={opened} frames=2");
                println!("MELANIA_NATIVE_VT_DUPLICATED_DMABUF_IMPORT_VERIFIED={opened} count={}",probes.len());
                println!("MELANIA_NATIVE_VT_REAL_OUTPUTS_REBUILT={opened} count={}",probes.len());
                for probe in &probes {
                    println!("MELANIA_NATIVE_VT_REAL_OUTPUT_GBM crtc={:?} {}x{} frames=2",
                             probe.crtc,probe.width,probe.height);
                }
            }
            owned=Some((epoch,lease));
        }
        if forced_cycle && !cycled && owned.is_some() {
            // This tests a real FD close+new libseat open on VirtIO without
            // faking a PauseSession event or claiming a VT acceptance test.
            let (_,mut lease)=owned.take().expect("first DRM acquisition");
            lease.release()?;
            cycled=true;
            println!("MELANIA_NATIVE_VT_READONLY_QEMU_CYCLE=true");
        }
        if forced_cycle && cycled && opened==2 {break;}
        if live_resume_verified {break;}
    }
    if let Some((_,mut lease))=owned.take() {lease.release()?;}
    if live_vt_proof && !live_resume_verified {
        return Err("No genuine libseat VT pause and GPU-verified DRM resume within the dedicated VT test window".into());
    }
    if forced_cycle && (!cycled || opened!=2) {
        return Err("QEMU real libseat DRM descriptor reopen not observed".into());
    }
    println!("MELANIA_NATIVE_VT_READONLY_ACQUISITIONS={opened}");
    println!("MELANIA_NATIVE_VT_READONLY_ACTUAL_PAUSE_OBSERVED={observed_pause}");
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

/// Stage2: a deliberate, short-lived DRM capability inspection. libseat owns
/// the device open; KMS connectors are NOT reset, mode-set or rendered into.
fn experimental_drm(render_offscreen: bool, output_sized: bool) -> Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    let (mut session,notifier)=LibSeatSession::new()?;
    let udev=UdevBackend::new(session.seat())?;
    let mut scanned=0usize;
    let mut initialized=0usize;
    let mut rendered_offscreen=0usize;
    for (_,path) in udev.device_list() {
        scanned+=1;
        let descriptor=match session.open(
            path,
            OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        ) {
            Ok(fd)=>fd,
            Err(error)=>{
                eprintln!("Melania DRM: unable to open {} via libseat: {error}",path.display());
                continue;
            },
        };
        // Keep the original libseat-issued device descriptor registered
        // until every DRM/GBM/EGL clone has been dropped. A bare close(2)
        // on DrmDeviceFd does NOT notify seatd/libseat of device release.
        // This scope also covers the early invalid-output-plan path.
        let probe=(|| -> Result<(),Box<dyn Error>> {
        let fd=DrmDeviceFd::new(DeviceFd::from(descriptor.try_clone()?));
        // false preserves existing connector state: no automatic blanking
        // while inspecting available CRTC scanout controllers.
        match DrmDevice::new(fd,false) {
            Ok((device,_events))=>{
                initialized+=1;
                println!("Melania DRM {}: atomic={} CRTCs={}",
                    path.display(),device.is_atomic(),device.crtcs().len());
                // A usable physical output requires a stable, kernel-read
                // connector -> encoder -> CRTC -> original FB_ID route, not
                // merely an EDID mode. The double read detects topology
                // changes during the snapshot. It never modesets or claims
                // a display. Mirrors/shared CRTCs fail closed until explicit
                // per-output KMS ownership is implemented.
                let active_output_plan=match
                    melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(
                        device.device_fd()
                    ) {
                    Ok((topology,timings))=>{
                        println!("MELANIA_NATIVE_ACTIVE_DRM_ROUTES={} (READ_ONLY)",
                                 topology.active.len());
                        for route in &topology.active {
                            println!("MELANIA_NATIVE_ACTIVE_DRM_ROUTE connector={:?} crtc={:?} original_fb={:?} size={}x{} (NOT MODIFIED)",
                                     route.connector,route.crtc,route.original_fb,
                                     route.width,route.height);
                            if let Some(mode)=timings.iter().find(|mode|mode.crtc==route.crtc)
                                .and_then(|timing|melania_native::outputs::exact_mode_key(&timing.mode)) {
                                println!("MELANIA_NATIVE_ACTIVE_DRM_EXACT_MODE connector={} size={}x{} refresh_millihz={} (READ_ONLY)",
                                         u32::from(route.connector),mode.width,mode.height,mode.refresh_millihz);
                            }
                        }
                        match melania_native::native_output_probe_plan::plan_active_output_probes(&topology) {
                            Ok(probes)=>{
                                // The layout is a compositor-owned proposal,
                                // not the GETCRTC framebuffer offsets. Read
                                // actual connector IDs and mode dimensions
                                // into separate full-repaint queues.
                                match melania_native::native_output_probe_plan::
                                    plan_extended_output_damage(&topology) {
                                    Ok(damage)=>{
                                        for rect in damage.layout().outputs() {
                                            println!("MELANIA_NATIVE_EXTENDED_LAYOUT_PROPOSAL connector={} x={} y={} {}x{} pending_full={}",
                                                rect.id,rect.x,rect.y,rect.width,rect.height,
                                                damage.pending(rect.id).is_some_and(|frame|frame.full));
                                        }
                                        println!("MELANIA_NATIVE_EXTENDED_LAYOUT_APPLIED=false");
                                        Some((topology,timings,probes))
                                    },
                                    Err(error)=>{
                                        eprintln!("MELANIA_NATIVE_EXTENDED_LAYOUT_REFUSED: {error}");
                                        None
                                    },
                                }
                            },
                            Err(error)=>{
                                eprintln!("MELANIA_NATIVE_ACTIVE_DRM_PROBE_PLAN_REFUSED: {error}");
                                None
                            },
                        }
                    },
                    Err(error)=>{
                        eprintln!("MELANIA_NATIVE_ACTIVE_DRM_ROUTE_UNVERIFIED: {error}");
                        None
                    },
                };
                // Output-sized allocation must cover EVERY active CRTC
                // independently, using the actual kernel scanout dimensions,
                // or none of them count as a successful multi-output probe.
                if output_sized && active_output_plan.is_none() {
                    eprintln!("Melania native output-sized probe refused unstable or unrenderable physical DRM topology");
                    return Ok(());
                }
                // Inspect only: never call set_crtc, reset_state or surface
                // creation. No mode is applied by this probe.
                let mut probe_mode=None;
                // Prefer the mode that the kernel is ALREADY scanning out.
                // VirtIO may advertise 5120x2160 EDID modes while the live
                // CRTC runs at 1280x800. Never let an oversized advertised
                // mode bypass the GBM allocator budget or trigger modeset.
                let active_size=if output_sized {
                    device.device_fd().resource_handles().ok().and_then(|resources|
                        resources.crtcs().iter().find_map(|&crtc|
                            device.device_fd().get_crtc(crtc).ok()
                                .and_then(|info| info.mode().map(|mode| mode.size()))
                        )
                    )
                } else {None};
                match melania_native::outputs::inspect_connectors(device.device_fd()) {
                    Ok(connectors) => {
                        println!("Melania DRM connectors on {}: {}",path.display(),connectors.len());
                        for conn in connectors {
                            if output_sized && conn.connected {
                                // Align the selection and the renderer's
                                // dimension limits; budget alone would accept
                                // an EDID width over the 4096 GPU safety cap.
                                let supported=conn.advertised_modes.iter().filter(|mode|
                                    melania_native::renderer::validate_gbm_output_dimensions(
                                        mode.width,mode.height,2
                                    ).is_ok()
                                ).cloned().collect::<Vec<_>>();
                                let active_candidates=supported.iter().filter(|mode|
                                    active_size.is_some_and(|(width,height)|
                                        mode.width==u32::from(width) &&
                                        mode.height==u32::from(height))
                                ).cloned().collect::<Vec<_>>();
                                let candidates=if active_candidates.is_empty() {
                                    &supported
                                } else {&active_candidates};
                                let candidate=melania_native::outputs::recommended_mode_for_budget(
                                    candidates,2,96*1024*1024
                                );
                                if let Some(mode)=candidate {
                                    let score=|m:&melania_native::outputs::DisplayMode|(
                                        u64::from(m.width)*u64::from(m.height),m.refresh_hz
                                    );
                                    if probe_mode.as_ref().is_none_or(|old|score(&mode)>score(old)) {
                                        probe_mode=Some(mode);
                                    }
                                }
                            }
                            let suggested=conn.recommendation.as_ref()
                                .map(|m|format!("{}x{}@{}Hz",m.width,m.height,m.refresh_hz))
                                .unwrap_or_else(||"none".into());
                            println!("Melania connector {}: connected={} modes={} candidate={} (NOT applied)",
                                conn.name,conn.connected,conn.advertised_modes.len(),suggested);
                            // The older integer-Hz recommendation remains
                            // diagnostic only; keep independent exact tables
                            // for any future mode request/TEST_ONLY operation.
                            let keys=conn.exact_modes.iter().map(|mode|mode.key)
                                .collect::<std::collections::BTreeSet<_>>();
                            for key in keys {
                                let unique=conn.select_exact_mode(key).is_ok();
                                println!("MELANIA_NATIVE_ADVERTISED_DRM_EXACT_MODE connector={} size={}x{} refresh_millihz={} unique_timing={} (READ_ONLY)",
                                         conn.name,key.width,key.height,key.refresh_millihz,unique);
                            }
                        }
                    }
                    Err(error)=>eprintln!("Melania DRM inventory {}: {error}",path.display()),
                }
                // Determine whether a one-to-one connector/CRTC assignment is
                // even possible before considering any GBM or KMS output.
                // This only reads drm-rs encoder compatibility bitmasks.
                match melania_native::outputs::inspect_output_routes(device.device_fd()) {
                    Ok(routes)=>{
                        let plan=melania_native::outputs::plan_crtc_routes(&routes);
                        println!("Melania DRM viable CRTC routes: {}/{} (NOT activated)",plan.len(),routes.len());
                        for (connector,crtc) in plan {
                            println!("Melania route {connector} => CRTC {crtc} (NOT applied)");
                        }
                    }
                    Err(error)=>eprintln!("Melania DRM routes {}: {error}",path.display()),
                }
                // Stage 7: a CRTC route is useful only if a primary plane
                // advertises the same FourCC + modifier as the offscreen test.
                // This inspection makes no KMS changes or plane claims.
                for plane in melania_native::planes::inspect_primary_planes(&device) {
                    println!("Melania KMS primary {}: planes={} formats={} ABGR8888+LINEAR={} (NO scanout)",
                        plane.crtc,plane.primary_plane_count,plane.supported_format_count,
                        plane.offscreen_abgr_linear_compatible);
                }
                // Stage 5: initialize a real GBM/EGL/GLES context from the
                // same libseat-managed DRM descriptor, then drop it. This is
                // capability detection only: no KMS surface or modesetting.
                match melania_native::renderer::inspect_gbm_egl(device.device_fd().clone()) {
                    Ok(capabilities)=>{
                        println!("Melania GPU renderer: GBM={} EGL/GLES ready, DMA-BUF render formats={} (NO scanout)",
                            capabilities.gbm_backend,capabilities.dmabuf_render_formats);
                    }
                    Err(error)=>eprintln!("Melania GPU renderer unavailable {}: {error}",path.display()),
                }
                if render_offscreen {
                    // Only real EGL/GBM DMA-BUF rendering. Both probes are
                    // bounded and cannot submit a KMS page flip or modeset.
                    // In output-sized mode, use a connected EDID candidate;
                    // no hard-coded fallback resolution may mask a GPU error.
                    let rendered=if output_sized {
                        // The EDID recommendation above is diagnostic only.
                        // Render and synchronize two real GBM/GLES frames for
                        // every connector's active kernel mode. A partial
                        // success cannot claim full physical GPU coverage.
                        let (before_routes,before_timings,plan)=active_output_plan.as_ref()
                            .expect("output-sized DRM route plan validated above");
                        let all:Result<(),String>=plan.iter().try_for_each(|probe|{
                            melania_native::renderer::smoke_render_gbm_output_buffers(
                                device.device_fd().clone(),probe.width,probe.height,2
                            )?;
                            println!("MELANIA_NATIVE_GBM_OUTPUT_SIZED_SYNCHRONIZED={}x{}x2",
                                     probe.width,probe.height);
                            println!("MELANIA_NATIVE_GBM_ACTIVE_CRTC_PROBED={:?}",
                                     probe.crtc);
                            Ok(())
                        });
                        // Re-read the actual kernel routes and complete CRTC mode
                        // after every GPU fence has completed. A hotplug or
                        // modeset during allocation must invalidate the aggregate
                        // result, even if all old output buffers rendered.
                        all.and_then(|()|{
                            let (after_routes,after_timings)=
                                melania_native::native_output_topology::inspect_stable_active_outputs_with_timings(
                                    device.device_fd()
                                )?;
                            melania_native::native_output_topology::verify_unchanged_scanout_epoch(
                                before_routes,before_timings,&after_routes,&after_timings
                            )?;
                            println!("MELANIA_NATIVE_GBM_OUTPUT_EPOCH_REVALIDATED=true");
                            println!("MELANIA_NATIVE_GBM_ALL_ACTIVE_OUTPUTS_SYNCHRONIZED={}",
                                     plan.len());
                            Ok(())
                        })
                    } else {
                        melania_native::renderer::smoke_render_gbm_offscreen(
                            device.device_fd().clone()
                        )
                    };
                    match rendered {
                        Ok(())=>{
                            rendered_offscreen+=1;
                            println!("Melania native offscreen GLES frames: OK (NOT displayed)");
                        },
                        Err(error)=>eprintln!("Melania native offscreen GLES frames: {error}"),
                    }
                }
                // DRM/EGL/GBM clones are dropped on exit from this scope.
            }
            Err(error)=>{
                eprintln!("Melania DRM: unable to initialize {}: {error}",path.display());
            }
        }
        Ok(())
        })();
        // Every successful libseat.open MUST have an explicit libseat.close,
        // including failed initialization, invalid output plans, GPU render
        // failures and clone errors. Report close failure, never continue to
        // another card with a potentially unretired seatd device token.
        let released=session.close(descriptor);
        released?;
        println!("MELANIA_NATIVE_STAGE2_LIBSEAT_DRM_CLOSED=true");
        probe?;
    }
    drop(notifier);
    println!("Melania native stage2: scanned={scanned}, initialized={initialized}");
    println!("NATIVE_SESSION_READY=false");
    // Offscreen is an explicit rendering test: never return success unless
    // at least one GPU actually rendered and synchronized a frame.
    if render_offscreen && rendered_offscreen==0 {
        return Err("No GPU produced an offscreen frame".into());
    }
    Ok(())
}

/// Two real GPU-rendered framebuffer scanouts through the QEMU CRTC.
/// The production login path remains blocked; original device ownership
/// stays with libseat until the kernel mode and connector are restored.
fn experimental_gbm_kms_scanout() -> Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    assert_qemu_test_guest();
    if env::var("MELANIA_NATIVE_VM_GBM_KMS").as_deref()
        !=Ok("YES_DISPOSABLE_QEMU") {
        blocked("explicit MELANIA_NATIVE_VM_GBM_KMS=YES_DISPOSABLE_QEMU required");
    }
    let (mut session,notifier)=LibSeatSession::new()?;
    if !session.is_active() {
        return Err("QEMU GPU scanout requires an active libseat session".into());
    }
    let card_path=Path::new("/dev/dri/card0");
    let fd=session.open(
        card_path,
        OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
    )?;
    // The scanout probe must not trust the pathname alone: require the
    // actual libseat-issued FD to be this kernel DRM primary card before
    // any GBM allocation or KMS modeset can be attempted.
    let original_node=match melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
        card_path,&fd,None
    ) {
        Ok(node)=>node,
        Err(error)=>{
            session.close(fd)?;
            return Err(error.into());
        }
    };
    // The native GPU/KMS probe must finish (and restore the CRTC)
    // before the original libseat device is released.
    let cloned=fd.try_clone()?;
    // This separate opt-in exercises twenty-four real GPU/KMS presentations
    // without enabling native host login or altering the two-frame smoke.
    let stress=env::var("MELANIA_NATIVE_VM_GBM_STRESS").ok();
    let blackout=env::var("MELANIA_NATIVE_VM_GBM_LOCK_BLACKOUT").ok();
    let outcome=match (stress.as_deref(),blackout.as_deref()) {
        (None,None)=>melania_native::native_gbm_scanout::qemu_two_gpu_frames(cloned),
        (Some("YES_DISPOSABLE_QEMU"),None)=>
            melania_native::native_gbm_scanout::qemu_stress_gpu_frames(cloned,24),
        (None,Some("YES_DISPOSABLE_QEMU"))=>
            melania_native::native_gbm_scanout::qemu_lock_blackout_proof(cloned),
        _=>Err("invalid or conflicting QEMU GBM probe opt-in".into()),
    };
    // Even a successful real KMS presentation must not be accepted if the
    // node was removed/replaced while the scanout/rollback routine ran.
    // Do not let this check skip the existing rollback: the KMS routine
    // has already returned before this second identity inspection.
    let still_same=melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
        card_path,&fd,Some(original_node)
    );
    let released=session.close(fd);
    drop(notifier);
    println!("MELANIA_NATIVE_GBM_KMS_LIBSEAT_RELEASED={}",released.is_ok());
    released?;
    outcome?;
    still_same?;
    println!("MELANIA_NATIVE_GBM_KMS_DRM_FD_IDENTITY_VERIFIED=true");
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

/// Real multi-CRTC GPU probe, never used by the default/native login path.
/// Pump libseat and udev throughout the short-lived experiment; once any
/// loss occurs this epoch is permanently revoked, even if libseat resumes.
fn experimental_multi_output_gbm_kms_scanout()->Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    assert_qemu_test_guest();
    if env::var("MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS").as_deref()!=Ok("YES_DISPOSABLE_QEMU") {
        blocked("explicit MELANIA_NATIVE_VM_MULTI_OUTPUT_KMS=YES_DISPOSABLE_QEMU required");
    }
    let bootstrap_secondary=match env::var("MELANIA_NATIVE_VM_BOOTSTRAP_SECONDARY").as_deref() {
        Err(env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU")=>true,
        _=>return Err("invalid virtual-secondary fixture opt-in".into()),
    };
    let cycles=match env::var("MELANIA_NATIVE_VM_MULTI_OUTPUT_REACQUIRE").as_deref() {
        Err(env::VarError::NotPresent)=>1,
        Ok("YES_DISPOSABLE_QEMU")=>2,
        _=>return Err("invalid multi-output reacquire opt-in".into()),
    };
    let observe_disconnect=match env::var("MELANIA_NATIVE_VM_OBSERVE_VIRTUAL_DISCONNECT").as_deref() {
        Err(env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if !bootstrap_secondary && cycles==1=>true,
        _=>return Err("invalid or conflicting virtual disconnect observer opt-in".into()),
    };
    let observe_active_disconnect=match env::var("MELANIA_NATIVE_VM_OBSERVE_ACTIVE_DISCONNECT").as_deref() {
        Err(env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if bootstrap_secondary && cycles==1 && !observe_disconnect=>true,
        _=>return Err("invalid or conflicting active virtual disconnect observer opt-in".into()),
    };
    let retain_across_disconnect=match env::var("MELANIA_NATIVE_VM_REPLAY_ACTIVE_DISCONNECT_SCENE").as_deref() {
        Err(env::VarError::NotPresent)=>false,
        Ok("YES_DISPOSABLE_QEMU") if observe_active_disconnect=>true,
        _=>return Err("active disconnect scene replay requires the isolated observer".into()),
    };
    let mut retained_scene=melania_native::retained_gpu_layout::RecoverableLogicalScene::default();
    let mut original_node=None;
    let mut original_topology=None;
    let mut wire=None;
    qemu_multi_output_lease_phase(bootstrap_secondary,cycles,observe_disconnect,
        observe_active_disconnect,retain_across_disconnect,false,&mut retained_scene,&mut original_node,&mut original_topology,&mut wire)?;
    if retain_across_disconnect {
        use std::{io::Write,time::Instant};
        // The helper has returned: the old libseat session, event loop and
        // all KMS/EGL objects have been dropped. Only owned scene data and
        // read-only identity/baseline records cross the discontinuity.
        let saved=retained_scene.clone();
        if saved.windows().len()!=2 {return Err("missing owned retained scene at active disconnect".into());}
        println!("MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_HELD roles=2 pid={}",std::process::id());
        std::io::stdout().flush()?;
        let status=Path::new("/sys/class/drm/card0-Virtual-2/status");
        if fs::read_to_string(status)?.trim()!="disconnected" {
            return Err("survivor scanout requires the secondary to stay disconnected".into());
        }
        // Keep the protected desktop scene intact for the returned layout.
        // The intermediate layout is a separately staged copy sharing the
        // exact owned pixel allocations, not newly generated content.
        let mut on_survivor=saved.clone();
        qemu_multi_output_lease_phase(false,1,false,false,false,true,&mut on_survivor,
            &mut original_node,&mut original_topology,&mut wire)?;
        if fs::read_to_string(status)?.trim()!="disconnected" ||
            on_survivor.get(1).zip(saved.get(1)).is_none_or(|(moved,old)|
                moved.rect==old.rect || !std::ptr::eq(moved.pixels(),old.pixels())) {
            return Err("retained window did not move while secondary was disconnected".into());
        }
        println!("MELANIA_NATIVE_HOTPLUG_SURVIVOR_LEASE_CLOSED=true");
        std::io::stdout().flush()?;
        let deadline=Instant::now()+Duration::from_secs(8);
        while fs::read_to_string(status)?.trim()!="connected" {
            if Instant::now()>=deadline {return Err("virtual connector did not return after lease close".into());}
            std::thread::sleep(Duration::from_millis(25));
        }
        qemu_multi_output_lease_phase(true,1,false,false,false,false,&mut retained_scene,
            &mut original_node,&mut original_topology,&mut wire)?;
        if wire.as_ref().is_none_or(|connection|!connection.restored()) {
            return Err("no live Wayland membership and redraw recovery after virtual reconnect".into());
        }
        if saved.windows().len()!=retained_scene.windows().len() ||
            saved.windows().iter().zip(retained_scene.windows()).any(|(before,after)|
                before.id!=after.id || before.rect!=after.rect || before.visible!=after.visible ||
                if before.id==1 {before.pixels()==after.pixels()} else {!std::ptr::eq(before.pixels(),after.pixels())}) {
            return Err("hotplug lost the unchanged role or did not retain the new client frame".into());
        }
        println!("MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_SCENE_REPLAYED roles=2 pid={}",std::process::id());
    }
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

type QemuMultiOutputBaseline=(
    melania_native::native_output_topology::NativeOutputTopology,
    Vec<melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
);

fn qemu_multi_output_lease_phase(
    bootstrap_secondary:bool,cycles:usize,observe_disconnect:bool,observe_active_disconnect:bool,
    retain_across_disconnect:bool,survivor_only:bool,retained_scene:&mut melania_native::retained_gpu_layout::RecoverableLogicalScene,
    original_node:&mut Option<melania_native::native_drm_node_identity::DrmNodeIdentity>,
    original_topology:&mut Option<QemuMultiOutputBaseline>,
    wire:&mut Option<melania_native::native_surface_output_wire::QemuHotplugWire>,
)->Result<(),Box<dyn Error>> {
    let wire=std::cell::RefCell::new(wire);
    let (mut session,notifier)=LibSeatSession::new()?;
    let udev=UdevBackend::new(session.seat())?;
    let watch=melania_native::native_gpu_watch::NativeGpuWatch::from_discovered(
        udev.device_list().map(|(id,path)|(id as u64,path.to_path_buf())));
    let path=watch.single_primary_card().map_err(|error|
        format!("multi-output primary DRM discovery: {error:?}"))?.to_path_buf();
    if retain_across_disconnect && path!=Path::new("/dev/dri/card0") {
        return Err("active replay observer is restricted to the disposable card0 fixture".into());
    }
    let mut valid=session.is_active();
    let mut events=calloop::EventLoop::<bool>::try_new()?;
    events.handle().insert_source(notifier,|event,_,valid|{
        if matches!(event,SessionEvent::PauseSession) {*valid=false;}
    })?;
    events.handle().insert_source(udev,|_event,_,valid|*valid=false)?;
    events.dispatch(Some(Duration::ZERO),&mut valid)?;
    if !valid || !session.is_active() {
        return Err("multi-output probe requires active stable libseat epoch".into());
    }
    for cycle in 1..=cycles {
        events.dispatch(Some(Duration::ZERO),&mut valid)?;
        if !valid || !session.is_active() {
            return Err("multi-output acquisition revoked before fresh DRM open".into());
        }
        let fd=session.open(&path,OFlags::RDWR|OFlags::CLOEXEC|OFlags::NOCTTY|OFlags::NONBLOCK)?;
        let work=(||->Result<(),Box<dyn Error>> {
            let node=melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                &path,&fd,*original_node)?;
            *original_node=Some(node);
            // Capture the kernel baseline from this freshly acquired FD;
            // do not carry a framebuffer, event router or GBM object over
            // from the previous acquisition.
            let card=DrmDeviceFd::new(DeviceFd::from(fd.try_clone()?));
            let (routes,timings)=melania_native::native_output_topology::
                inspect_stable_active_outputs_with_timings(&card)?;
            if let Some((before,before_timings))=original_topology.as_ref() {
                melania_native::native_output_topology::verify_unchanged_scanout_epoch(
                    before,before_timings,&routes,&timings)?;
            } else {
                *original_topology=Some((routes.clone(),timings.clone()));
            }
            if observe_disconnect {
                use drm::control::connector::{Interface,State};
                use std::{io::Write,os::fd::AsFd};
                let primary=routes.single_active()?;
                let handles=card.resource_handles()?;
                if handles.connectors().len()!=2 ||
                   card.get_connector(primary.connector,false)?.interface()!=Interface::Virtual {
                    return Err("disconnect observer requires exactly two virtual heads".into());
                }
                let secondary=*handles.connectors().iter().find(|h|**h!=primary.connector)
                    .ok_or("disconnect observer missing Virtual-2")?;
                let initial=card.get_connector(secondary,false)?;
                if initial.interface()!=Interface::Virtual || initial.interface_id()!=2 ||
                   initial.state()!=State::Connected || initial.current_encoder().is_some() {
                    return Err("disconnect observer requires connected, inactive Virtual-2".into());
                }
                melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
                println!("MELANIA_NATIVE_VIRTUAL_DISCONNECT_ARMED connector={}",u32::from(secondary));
                std::io::stdout().flush()?;
                let deadline=std::time::Instant::now()+Duration::from_secs(8);
                loop {
                    events.dispatch(Some(Duration::from_millis(50)),&mut valid)?;
                    if !session.is_active() {
                        return Err("virtual disconnect observer lost libseat".into());
                    }
                    melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                        &path,&fd,Some(node))?;
                    // Read-only, even if the global event guard has revoked
                    // this lease. No presentation, modeset or retry in-place.
                    let changed=card.get_connector(secondary,false)?;
                    if changed.interface()!=Interface::Virtual || changed.interface_id()!=2 ||
                       changed.current_encoder().is_some() {
                        return Err("virtual disconnect observer saw foreign or active route".into());
                    }
                    if changed.state()==State::Disconnected {
                        let (after,after_timings)=melania_native::native_output_topology::
                            inspect_stable_active_outputs_with_timings(&card)?;
                        melania_native::native_output_topology::verify_unchanged_scanout_epoch(
                            &routes,&timings,&after,&after_timings)?;
                        if card.get_connector(secondary,false)?.state()!=State::Disconnected {
                            return Err("virtual disconnect state changed during readback".into());
                        }
                        println!("MELANIA_NATIVE_VIRTUAL_DISCONNECT_OBSERVED connector={} primary={}",
                            u32::from(secondary),u32::from(primary.connector));
                        return Ok(());
                    }
                    if std::time::Instant::now()>=deadline {
                        return Err("DRM did not report virtual connector disconnected".into());
                    }
                }
            }
            let mut guard=||{
                events.dispatch(Some(Duration::ZERO),&mut valid).map_err(|error|error.to_string())?;
                if !valid || !session.is_active() {
                    valid=false;
                    return Err("multi-output libseat/udev epoch revoked".into());
                }
                if let Err(error)=melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                    &path,&fd,Some(node)) {
                    valid=false;
                    return Err(error.to_string());
                }
                Ok(())
            };
            // Clone the Smithay owner, not its raw FD into a new owner:
            // dropping an independent wrapper can call DROP_MASTER on
            // this same DRM file and prevent the fixture's final detach.
            let mut previous_generation=0;
            let mut seed=|outputs:&[melania_native::output_scale::ScaledOutput],modes:&melania_native::outputs::ActiveOutputModes|{
                if !retain_across_disconnect {return Ok(None);}
                let mut wire=wire.borrow_mut();
                if wire.is_some() {return Err("duplicate Wayland hotplug client".into());}
                let (client,pixels)=melania_native::native_surface_output_wire::QemuHotplugWire::start(outputs,modes)
                    .map_err(|error|error.to_string())?;
                **wire=Some(client);
                Ok(Some(pixels))
            };
            let mut presented=|frame:melania_native::native_gbm_scanout::QemuPresentedOutputScene<'_>| {
                let route=frame.assignment(1,None).ok_or("missing presented window")?;
                let (head,scale)=route.preferred.ok_or("presented window has no output")?;
                let active=frame.layout.outputs().len();
                if frame.generation!=previous_generation+1 ||
                    (frame.withdrawn.is_some() && (active!=1 ||
                        frame.withdrawn.is_some_and(|id|route.entered.contains(&id)))) ||
                    (active==1 && route.entered!=[head]) {
                    return Err("invalid compositor handoff after verified KMS receipt".into());
                }
                previous_generation=frame.generation;
                println!("MELANIA_NATIVE_CONFIRMED_OUTPUT_SCENE generation={} outputs={active} head={head} scale120={}",
                    frame.generation,scale.numerator());
                if let Some(client)=wire.borrow_mut().as_mut() {
                    return client.presented(frame);
                }
                Ok(None)
            };
            let verify_client_redraw=wire.borrow().is_some() && !retain_across_disconnect && !survivor_only;
            let mut render=|guard:&mut dyn FnMut()->Result<(),String>|
                melania_native::native_gbm_scanout::qemu_multi_output_gpu_frames(
                    card.clone(),retained_scene,guard,&mut presented,&mut seed,verify_client_redraw);
            if bootstrap_secondary {
                melania_native::native_atomic_output_test::with_qemu_secondary_output(
                    &card,&mut guard,observe_active_disconnect,retain_across_disconnect,render)?;
                if observe_active_disconnect {
                    return Ok(());
                }
            } else if survivor_only {
                melania_native::native_gbm_scanout::qemu_surviving_output_gpu_frame(
                    card.clone(),retained_scene,&mut guard,&mut presented)?;
            } else {
                render(&mut guard)?;
            }
            events.dispatch(Some(Duration::ZERO),&mut valid)?;
            if !valid || !session.is_active() {
                return Err("multi-output seat lost after GPU rollback".into());
            }
            let (restored,restored_timings)=melania_native::native_output_topology::
                inspect_stable_active_outputs_with_timings(&card)?;
            melania_native::native_output_topology::verify_unchanged_scanout_epoch(
                &routes,&timings,&restored,&restored_timings)?;
            melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                &path,&fd,Some(node))?;
            Ok(())
        })();
        // Always release the original libseat-owned descriptor, even
        // after a failed allocation, scanout, or baseline verification.
        let released=session.close(fd);
        println!("MELANIA_NATIVE_MULTI_OUTPUT_LIBSEAT_RELEASED={}",released.is_ok());
        released?;
        work?;
        if observe_active_disconnect {
            println!("MELANIA_NATIVE_ACTIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true");
            return Ok(());
        }
        if observe_disconnect {
            println!("MELANIA_NATIVE_VIRTUAL_DISCONNECT_LEASE_CLOSED=true");
            return Ok(());
        }
        println!("MELANIA_NATIVE_MULTI_OUTPUT_ACQUISITION_VERIFIED={cycle}");
    }
    if cycles==2 {
        // This is a real FD/GBM recreation test, NOT a VT pause or resume.
        println!("MELANIA_NATIVE_MULTI_OUTPUT_QEMU_REACQUIRE_PASS=true");
        println!("MELANIA_NATIVE_MULTI_OUTPUT_ACTUAL_VT_RESUME_VERIFIED=false");
    }
    Ok(())
}

/// Standalone real modeset/timeout, with the same fail-closed dedicated
/// QEMU and libseat gates as the other native GPU diagnostics.
fn experimental_qemu_mode_preview()->Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    assert_qemu_test_guest();
    if env::var("MELANIA_NATIVE_VM_MODE_PREVIEW").as_deref()!=Ok("YES_DISPOSABLE_QEMU") {
        blocked("explicit MELANIA_NATIVE_VM_MODE_PREVIEW=YES_DISPOSABLE_QEMU required");
    }
    // Signals are solely a bounded guest test transport. No signal-based
    // Settings endpoint is installed or exposed by the Wayland session.
    let controls=match env::var("MELANIA_NATIVE_VM_MODE_PREVIEW_CONTROL").as_deref() {
        Err(env::VarError::NotPresent)=>None,
        Ok("YES_DISPOSABLE_QEMU")=>Some(melania_native::native_gbm_scanout::QemuPreviewControls::register()?),
        _=>return Err("invalid isolated QEMU preview control opt-in".into()),
    };
    let mut preview_socket=match env::var("MELANIA_NATIVE_VM_MODE_PREVIEW_IPC").as_deref() {
        Err(env::VarError::NotPresent)=>None,
        Ok("YES_DISPOSABLE_QEMU") if controls.is_none()=>
            Some(melania_native::native_mode_preview_ipc::QemuPreviewSocket::open()?),
        _=>return Err("invalid or conflicting isolated QEMU preview IPC opt-in".into()),
    };
    let (mut session,notifier)=LibSeatSession::new()?;
    let udev=UdevBackend::new(session.seat())?;
    let watch=melania_native::native_gpu_watch::NativeGpuWatch::from_discovered(
        udev.device_list().map(|(id,path)|(id as u64,path.to_path_buf())));
    let path=watch.single_primary_card().map_err(|error|
        format!("mode preview primary DRM discovery: {error:?}"))?.to_path_buf();
    let mut valid=session.is_active();
    let mut events=calloop::EventLoop::<bool>::try_new()?;
    events.handle().insert_source(notifier,|event,_,valid|{
        if matches!(event,SessionEvent::PauseSession) {*valid=false;}
    })?;
    events.handle().insert_source(udev,|_event,_,valid|*valid=false)?;
    events.dispatch(Some(Duration::ZERO),&mut valid)?;
    if !valid || !session.is_active() {
        return Err("mode preview requires an active stable libseat epoch".into());
    }
    let fd=session.open(&path,OFlags::RDWR|OFlags::CLOEXEC|OFlags::NOCTTY|OFlags::NONBLOCK)?;
    let result=(||->Result<(),Box<dyn Error>> {
        let node=melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(&path,&fd,None)?;
        melania_native::native_gbm_scanout::qemu_timed_mode_preview(fd.try_clone()?,controls.as_ref(),preview_socket.as_mut(),||{
            events.dispatch(Some(Duration::ZERO),&mut valid).map_err(|error|error.to_string())?;
            if !valid || !session.is_active() {
                valid=false;
                return Err("mode preview libseat/udev epoch revoked".into());
            }
            if let Err(error)=melania_native::native_drm_node_identity::verify_libseat_drm_primary_card(
                &path,&fd,Some(node)) {
                valid=false;
                return Err(error.to_string());
            }
            Ok(())
        })
    })();
    session.close(fd)?;
    result?;
    println!("NATIVE_SESSION_READY=false");
    Ok(())
}

/// One short-lived atomic TEST_ONLY and offscreen GLES frame on QEMU/vkms.
/// No frame is submitted to a scanout plane, even if all checks pass.
fn experimental_kms_test() -> Result<(),Box<dyn Error>> {
    assert_dedicated_console();
    assert_qemu_test_guest();
    let (mut session,notifier)=LibSeatSession::new()?;
    let udev=UdevBackend::new(session.seat())?;
    // Seed the same lifecycle state machine used by the stage1 experiment.
    // Capture the initial card identities BEFORE moving udev into calloop.
    let devices=udev.device_list().map(|(id,path)|
        (id as u64,path.to_path_buf())).collect::<Vec<_>>();
    let mut state=NativeLifecycle::default();
    if session.is_active() {
        state.on_session(SessionEvent::ActivateSession);
    }
    for (id,path) in &devices {
        state.on_device(melania_native::DeviceChange::Added {
            id:*id,path:path.clone(),
        });
    }
    let mut event_loop=calloop::EventLoop::<NativeLifecycle>::try_new()?;
    event_loop.handle().insert_source(notifier,|event,_,state| {
        state.on_session(event);
        eprintln!("Melania QEMU libseat event: active={}",state.seat_active());
    })?;
    event_loop.handle().insert_source(udev,|event,_,state| {
        match &event {
            UdevEvent::Added { path, .. } =>
                eprintln!("Melania QEMU DRM hotplug: {}",path.display()),
            UdevEvent::Removed { .. } =>
                eprintln!("Melania QEMU DRM removal: invalidating preflight"),
            UdevEvent::Changed { .. } =>
                eprintln!("Melania QEMU DRM change: invalidating preflight"),
        }
        state.on_udev(event);
    })?;
    let mut completed=false;
    for (id,path) in devices {
        // Process queued session/device events before opening the DRM card.
        event_loop.dispatch(Some(Duration::ZERO),&mut state)?;
        if !session.is_active() || !state.seat_active() {
            return Err("QEMU preflight aborted: inactive libseat session".into());
        }
        let epoch=match melania_native::device_epoch::DeviceEpoch::capture(&state,id,&path) {
            Ok(epoch)=>epoch,
            Err(error)=>{
                eprintln!("Melania QEMU card {} unavailable: {error:?}",path.display());
                continue;
            }
        };
        let descriptor=match session.open(
            &path,OFlags::RDWR | OFlags::CLOEXEC | OFlags::NOCTTY | OFlags::NONBLOCK,
        ) {
            Ok(fd)=>fd,
            Err(error)=>{eprintln!("Melania KMS VM device {}: {error}",path.display());continue;}
        };
        // The seatd-owned original stays registered while a cloned DRM FD
        // performs TEST_ONLY. Always close the original through libseat after
        // destroying all temporary kernel/GPU handles, including failures.
        let tested=(|| -> Result<bool,Box<dyn Error>> {
        let fd=DrmDeviceFd::new(DeviceFd::from(descriptor.try_clone()?));
        // Probe the actual libseat-owned kernel timeline functionality
        // without advertising a protocol or altering the baseline CRTC.
        let timeline_probe=melania_native::native_drm_timeline::probe_kernel_timelines(&fd)?;
        println!("MELANIA_NATIVE_DRM_SYNCOBJ_PROBE={}",match timeline_probe {
            melania_native::native_drm_timeline::TimelineProbe::Unsupported=>"unsupported",
            melania_native::native_drm_timeline::TimelineProbe::TimelineOnly=>"timeline_only",
            melania_native::native_drm_timeline::TimelineProbe::TimelineAndEventfd=>"timeline_and_eventfd_verified",
        });
        let (mut device,_drm_events)=match DrmDevice::new(fd,false) {
            Ok(result)=>result,
            Err(error)=>{
                eprintln!("Melania KMS VM init {}: {error}",path.display());
                return Ok(false);
            }
        };
        let mut invalidated=false;
        let result=melania_native::kms_test::prepare_and_render_test_only(&mut device,|| {
            // Non-blocking drain of pending real libseat and udev events,
            // before/after GPU work. An ioctl may itself still block; the
            // separate QEMU script's watchdog remains mandatory.
            if let Err(error)=event_loop.dispatch(Some(Duration::ZERO),&mut state) {
                invalidated=true;
                return Err(format!("QEMU session event dispatch failed: {error}"));
            }
            if !session.is_active() || epoch.verify(&state).is_err() {
                invalidated=true;
                return Err("QEMU preflight invalidated by seat pause or GPU hotplug".into());
            }
            Ok(true)
        });
        match result {
            Ok(report)=>{
                // TEST_ONLY may run with all CRTCs disabled by Smithay.
                // Compare the full read-only atomic baseline, which also
                // represents disconnected/disabled outputs, not the
                // active-scanout-only inventory required for real flips.
                let before=melania_native::kms_restore::capture_read_only(device.device_fd())?;
                let before_resources=melania_native::kms_resources::capture_read_only(
                    device.device_fd(),&before)?;
                melania_native::native_gbm_scanout::verify_recovered_scene_offscreen(
                    device.device_fd().clone(),|| {
                        event_loop.dispatch(Some(Duration::ZERO),&mut state)
                            .map_err(|error|error.to_string())?;
                        if !session.is_active() || epoch.verify(&state).is_err() {
                            return Err("QEMU recovery proof invalidated by seat or GPU change".into());
                        }
                        Ok(())
                    })?;
                melania_native::native_gbm_scanout::verify_gpu_recovery_backing_offscreen(
                    device.device_fd().clone(),|| {
                        event_loop.dispatch(Some(Duration::ZERO),&mut state)
                            .map_err(|error|error.to_string())?;
                        if !session.is_active() || epoch.verify(&state).is_err() {
                            return Err("QEMU DMA-BUF recovery proof invalidated by seat or GPU change".into());
                        }
                        Ok(())
                    })?;
                melania_native::native_gbm_scanout::verify_mixed_dpi_seam_offscreen(
                    device.device_fd().clone(),|| {
                        event_loop.dispatch(Some(Duration::ZERO),&mut state)
                            .map_err(|error|error.to_string())?;
                        if !session.is_active() || epoch.verify(&state).is_err() {
                            return Err("QEMU mixed DPI proof invalidated by seat or GPU change".into());
                        }
                        Ok(())
                    })?;
                let after=melania_native::kms_restore::capture_read_only(device.device_fd())?;
                let after_resources=melania_native::kms_resources::capture_read_only(
                    device.device_fd(),&after)?;
                if !after.unchanged_since(&before) ||
                    !after_resources.unchanged_since(&before_resources) {
                    return Err("offscreen EGL recovery changed the atomic KMS baseline".into());
                }
                println!("MELANIA_NATIVE_RECOVERED_SCENE_SCANOUT_UNCHANGED=true");
                println!("Melania QEMU atomic TEST_ONLY passed: {} {}x{}, offscreen={} crtc_readable={} baseline_unchanged={} resource_blobs={} borrowed_fbs={} resources_unchanged={} restore_ready={} visible={} rollback_blockers={}",
                    report.connector,report.width,report.height,
                    report.buffer_rendered,report.crtc_state_readable,
                    report.baseline_unchanged,report.copied_blob_count,
                    report.borrowed_framebuffer_count,report.resources_unchanged,
                    report.restoration_implemented,report.visible_frame_submitted,
                    report.rollback_blockers);
                Ok(true)
            }
            Err(error)=>{
                if invalidated {
                    return Err(format!("QEMU preflight aborted without scanout: {error}").into());
                }
                eprintln!("Melania KMS VM preflight {}: {error}",path.display());
                Ok(false)
            }
        }
        })();
        // Releasing through libseat is mandatory even if the test returned
        // an error. The cloned DrmDevice/GBM resources have gone out of scope.
        session.close(descriptor)?;
        println!("MELANIA_NATIVE_KMS_TEST_LIBSEAT_DRM_CLOSED=true");
        if tested? {completed=true;break;}
    }
    println!("NATIVE_SESSION_READY=false");
    if !completed {
        return Err("No QEMU DRM device passed atomic TEST_ONLY plus offscreen frame".into());
    }
    Ok(())
}

type LoginSnapshot=melania_native::native_logind_session::NativeLoginSnapshot;

fn bounded_login_query<T: Send+'static>(
    query:impl FnOnce()->Option<T>+Send+'static,
)->Option<T> {
    let (tx,rx)=std::sync::mpsc::sync_channel(1);
    // Bound a stalled broker, including the initial connection setup.
    std::thread::spawn(move || {let _=tx.send(query());});
    rx.recv_timeout(std::time::Duration::from_secs(5)).ok().flatten()
}

fn read_native_login()->Option<LoginSnapshot> {
    bounded_login_query(||futures_lite::future::block_on(LoginSnapshot::read_current()).ok())
}

fn inspect_native_login() {
    // This command exits on timeout without starting seat or rendering.
    let Some(login)=read_native_login() else {
        eprintln!("MELANIA_NATIVE_LOGIN_OBSERVATION_REFUSED=true");
        std::process::exit(78);
    };
    let identity=login.identity();
    println!("MELANIA_NATIVE_LOGIN_OBSERVATION={} uid={} seat={} vt={}",
        identity.session_id(), identity.uid(), identity.seat(), identity.vt());
}

fn inspect_native_shell_bus() {
    // Read-only and bounded, with no seat, DRM, client launch, or service
    // activation. Ignore caller-supplied session and D-Bus variables.
    let bound=bounded_login_query(||futures_lite::future::block_on(async {
        let login=LoginSnapshot::read_current().await.ok()?;
        melania_native::native_user_bus::NativeUserBus::read_for_login(&login).await.ok()?;
        Some(())
    }));
    if bound.is_none() {
        eprintln!("MELANIA_NATIVE_USER_BUS_BOUND=false");
        std::process::exit(78);
    }
    println!("MELANIA_NATIVE_USER_BUS_BOUND=true");
}

/// Verified read-only authority for a future, explicitly selected physical
/// session. Private fields prevent an ordinary CLI/VM fixture from minting
/// it. This is not a DRM lease, authentication receipt or frame proof.
/// A future launcher must still obtain and prove actual device ownership.
#[cfg(feature="installed-session-preview")]
struct PhysicalPreviewAdmission {
    login: std::sync::Arc<LoginSnapshot>,
    permit: melania_native::physical_preview_permit::PhysicalPreviewPermit,
}

#[cfg(feature="installed-session-preview")]
impl PhysicalPreviewAdmission {
    fn check_environment()->Result<(),Box<dyn std::error::Error>> {
        if unsafe {libc::getuid()}==0 || unsafe {libc::getuid()}!=unsafe {libc::geteuid()} ||
            env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") {
            return Err("physical preview requires non-root authenticated logind scope".into());
        }
        let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor")?;
        let model=fs::read_to_string("/sys/class/dmi/id/product_name")?;
        if vendor.trim().is_empty() || model.trim().is_empty() ||
            ["qemu","bochs","kvm","vmware","virtualbox","xen","hyper-v","virtual machine"]
                .iter().any(|name|vendor.to_ascii_lowercase().contains(name)||model.to_ascii_lowercase().contains(name)) {
            return Err("physical admission observation does not accept a recognized VM".into());
        }
        if env::vars_os().any(|(name,_)|{
            let name=name.as_encoded_bytes();
            name.starts_with(b"MELANIA_NATIVE_") || name.starts_with(b"MELANIA_QEMU_") ||
                name==b"DISPLAY" || name==b"WAYLAND_DISPLAY"
        }) {
            return Err("physical admission refuses diagnostic or nested environment".into());
        }
        Ok(())
    }

    fn check_login(login:&std::sync::Arc<LoginSnapshot>,acquired_seat:Option<&str>)
        ->Result<(),Box<dyn std::error::Error>> {
        let identity=login.identity();
        let active=fs::read_to_string("/sys/class/tty/tty0/active")?;
        installed_launch_console::verify_active_console(identity.seat(),identity.vt(),acquired_seat,&active)?;
        let current=login.clone();
        bounded_login_query(move||futures_lite::future::block_on(current.check_current()).ok())
            .ok_or("physical login no longer active")?;
        let active=fs::read_to_string("/sys/class/tty/tty0/active")?;
        installed_launch_console::verify_active_console(identity.seat(),identity.vt(),acquired_seat,&active)?;
        Ok(())
    }

    /// The current process and exact root-owned package, not its arguments,
    /// supply identity. No seat or renderer is created here.
    fn observe()->Result<Self,Box<dyn std::error::Error>> {
        Self::check_environment()?;
        let login=std::sync::Arc::new(read_native_login()
            .ok_or("no authenticated active physical login")?);
        Self::check_login(&login,None)?;
        let identity=login.identity();
        let permit=melania_native::physical_preview_permit::PhysicalPreviewPermit::
            read_for_verified_installed_login(identity.uid(),identity.seat(),identity.session_id(),identity.vt())?;
        let authority=Self{login,permit};
        authority.recheck(None)?;
        Ok(authority)
    }

    /// The same authenticated login and permit must survive every
    /// acquisition boundary, including the actual seat reported by libseat.
    /// No diagnostic marker grants permission past this verification.
    fn recheck(&self,acquired_seat:Option<&str>)->Result<(),Box<dyn std::error::Error>> {
        Self::check_environment()?;
        Self::check_login(&self.login,acquired_seat)?;
        self.permit.recheck_verified_installed_login()?;
        if !melania_native::session_lock::InstalledSessionLockController::policy_ready() {
            return Err("physical preview PAM protection support not installed".into());
        }
        let paths=installed_shell_paths::resolve_installed_shell()?;
        if paths.private_library.is_none() {
            return Err("physical preview private layer-shell library not installed".into());
        }
        let current=self.login.clone();
        bounded_login_query(move||futures_lite::future::block_on(async {
            melania_native::native_user_bus::NativeUserBus::read_for_login(&current).await.ok()?;
            Some(())
        })).ok_or("physical preview user bus not verified")?;
        Self::check_login(&self.login,acquired_seat)?;
        self.permit.recheck_verified_installed_login()?;
        Ok(())
    }
}

/// Capture a physical renderer's exact ORIGINAL kernel console cohort.
/// This capability is never supplied by a VM marker, path or caller
/// string. It only accepts an already-acquired libseat OwnedSeatCard
/// with the same seat as the authenticated login. No KMS write occurs.
/// The eventual renderer must still prove its newly presented fronts.
#[cfg(feature="installed-session-preview")]
#[allow(dead_code)]
struct PhysicalRendererBaseline {
    identity:melania_native::native_drm_node_identity::DrmNodeIdentity,
    driver:String,
    route:melania_native::native_output_topology::NativeOutputTopology,
    timings:Vec<melania_native::native_output_topology::ActiveOutputTiming<drm::control::Mode>>,
}

#[cfg(feature="installed-session-preview")]
fn physical_scanout_driver(name:&str)->bool {
    let lowercase=name.to_ascii_lowercase();
    !lowercase.is_empty() && lowercase.len()<=64 &&
        lowercase.bytes().all(|c|c.is_ascii_alphanumeric() || c==b'_' || c==b'-') &&
        !matches!(lowercase.as_str(),"vkms"|"virtio_gpu"|"virtio-gpu"|"qxl"|
            "vmwgfx"|"bochs"|"bochs-drm"|"vboxvideo"|"hyperv_drm"|
            "simpledrm"|"vgem"|"udl"|"evdi")
}

#[cfg(feature="installed-session-preview")]
#[allow(dead_code)]
impl PhysicalRendererBaseline {
    fn capture(authority:&PhysicalPreviewAdmission,owner:&OwnedSeatCard)
        ->Result<Self,Box<dyn Error>> {
        use std::os::fd::AsFd;
        use melania_native::native_output_topology::{
            inspect_stable_active_outputs_with_timings,observe_startup_outputs,
            verify_unchanged_scanout_epoch};
        authority.recheck(Some(&owner.acquired_seat()))?;
        let identity=owner.identity();
        let card=DrmDeviceFd::new(DeviceFd::from(owner.duplicate_live_fd()?));
        melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
        let driver=drm::Device::get_driver(&card)?;
        let name=driver.name().to_str().filter(|name|physical_scanout_driver(name))
            .ok_or("physical preview refuses virtual, framebuffer-only or unsupported DRM driver")?
            .to_owned();
        let (route,timings)=inspect_stable_active_outputs_with_timings(&card)?;
        let observed=observe_startup_outputs(&route,&timings,
            |mode|melania_native::outputs::exact_mode_key(&mode))?;
        if observed.is_empty() {
            return Err("physical preview needs a stable actual active console cohort".into());
        }
        // Reobserve the same immutable login, explicit permit, actual
        // live descriptor and routes after the bounded authority check.
        authority.recheck(Some(&owner.acquired_seat()))?;
        owner.live_fd()?;
        melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
        let (after,timing_after)=inspect_stable_active_outputs_with_timings(&card)?;
        verify_unchanged_scanout_epoch(&route,&timings,&after,&timing_after)?;
        melania_native::native_drm_master::verify_drm_master(card.as_fd())?;
        Ok(Self{identity,driver:name,route,timings})
    }

    /// The original console snapshot only authorizes the immediate
    /// start boundary; after the first real modeset use its own new
    /// frame receipts rather than pretending the console is unchanged.
    fn recheck_before_start(&self,authority:&PhysicalPreviewAdmission,
        owner:&OwnedSeatCard)->Result<(),Box<dyn Error>> {
        use melania_native::native_output_topology::verify_unchanged_scanout_epoch;
        if self.identity!=owner.identity() {
            return Err("physical renderer replaced the original seat descriptor".into());
        }
        let current=Self::capture(authority,owner)?;
        if self.identity!=current.identity || self.driver!=current.driver {
            return Err("physical renderer changed the original GPU authority".into());
        }
        verify_unchanged_scanout_epoch(&self.route,&self.timings,&current.route,&current.timings)?;
        Ok(())
    }
}

#[cfg(all(test,feature="installed-session-preview"))]
#[test]
fn physical_scanout_driver_rejects_virtual_and_nonrendering_names() {
    for name in ["virtio_gpu","VKMS","qxl","vmwgfx","bochs-drm","vboxvideo",
        "hyperv_drm","simpledrm","vgem","udl","evdi","","fake path","a/driver"] {
        assert!(!physical_scanout_driver(name));
    }
    for name in ["i915","xe","amdgpu","nouveau","nvidia-drm","msm","panfrost"] {
        assert!(physical_scanout_driver(name));
    }
}

/// Read-only prospective physical admission; no renderer, libseat, DRM,
/// PAM verification, client or display-manager session is started.
#[cfg(feature="installed-session-preview")]
fn inspect_physical_preview_admission()->Result<(),Box<dyn std::error::Error>> {
    let _authority=PhysicalPreviewAdmission::observe()?;
    println!("MELANIA_NATIVE_PHYSICAL_ADMISSION_OBSERVED=true");
    Ok(())
}

/// Explicit physical preflight for the eventual unified hardware trial.
/// Acquire only the verified local seat card, read the ORIGINAL active
/// DRM topology twice, then release it. Never allocate a BO, set a
/// mode, start libinput, advertise Wayland, or register a login session.
#[cfg(feature="installed-session-preview")]
fn inspect_physical_renderer_baseline()->Result<(),Box<dyn Error>> {
    let authority=PhysicalPreviewAdmission::observe()?;
    let identity=authority.login.identity();
    let tty=installed_launch_console::checked_tty(identity.vt())?;
    if fs::read_link("/proc/self/fd/0")?!=Path::new("/dev").join(tty) {
        return Err("physical renderer preflight must run on its dedicated inherited local VT".into());
    }
    let (mut session,notifier)=LibSeatSession::new()?;
    let seat=session.seat();
    authority.recheck(Some(&seat))?;
    let udev=UdevBackend::new(&seat)?;
    let watch=melania_native::native_gpu_watch::NativeGpuWatch::from_discovered(
        udev.device_list().map(|(id,path)|(id as u64,path.to_path_buf())));
    let candidate=watch.single_primary_card()
        .map_err(|error|format!("physical primary card selection refused: {error:?}"))?.to_path_buf();
    if watch.revoked() {
        return Err("physical preflight received an inconsistent seat device baseline".into());
    }
    let mut events=calloop::EventLoop::<bool>::try_new()?;
    events.handle().insert_source(notifier,|event,_,changed|{
        if matches!(event,SessionEvent::PauseSession) {*changed=true;}
    })?;
    events.handle().insert_source(udev,|_event,_,changed|{*changed=true;})?;
    let mut changed=false;
    events.dispatch(Some(Duration::ZERO),&mut changed)?;
    if changed || !session.is_active() {
        return Err("physical preflight seat or topology changed before acquisition".into());
    }
    let mut owner=OwnedSeatCard::acquire(&mut session,&candidate,None)?;
    let observed=(||->Result<PhysicalRendererBaseline,Box<dyn Error>>{
        let baseline=PhysicalRendererBaseline::capture(&authority,&owner)?;
        events.dispatch(Some(Duration::ZERO),&mut changed)?;
        if changed || !session.is_active() {
            return Err("physical preflight seat or topology changed during observation".into());
        }
        baseline.recheck_before_start(&authority,&owner)?;
        events.dispatch(Some(Duration::ZERO),&mut changed)?;
        if changed || !session.is_active() {
            return Err("physical preflight seat or topology changed before release".into());
        }
        Ok(baseline)
    })();
    // Always release the original libseat descriptor before producing
    // a result. A failed cleanup cannot count as a successful preflight.
    let released=owner.release();
    released?;
    let baseline=observed?;
    let outputs=melania_native::native_output_topology::observe_startup_outputs(
        &baseline.route,&baseline.timings,|mode|melania_native::outputs::exact_mode_key(&mode))?;
    println!("MELANIA_NATIVE_PHYSICAL_RENDERER_BASELINE_OBSERVED=true driver={} outputs={}",baseline.driver,outputs.len());
    for output in outputs {
        println!("MELANIA_NATIVE_PHYSICAL_RENDERER_OUTPUT connector={} crtc={} width={} height={} refresh_millihz={}",
            u32::from(output.route.connector),u32::from(output.route.crtc),
            output.key.width,output.key.height,output.key.refresh_millihz);
    }
    println!("MELANIA_NATIVE_PHYSICAL_RENDERER_BASELINE_RELEASED=true");
    Ok(())
}

fn verified_installed_seat()->Result<(),Box<dyn std::error::Error>> {
    // Only the explicit installed VM lane calls this. Keep the current
    // diagnostics and normal launch refusal as separate entry points.
    let login=std::sync::Arc::new(read_native_login()
        .ok_or("no authenticated active local login for the installed compositor PID")?);
    let check_console=|acquired_seat:Option<&str>|->Result<(),Box<dyn std::error::Error>> {
        let identity=login.identity();
        let tty=installed_launch_console::checked_tty(identity.vt())?;
        // Keep the disposable fixture's stricter inherited-console check.
        let fd=std::fs::read_link("/proc/self/fd/0")?;
        if fd!=Path::new("/dev").join(&tty) {
            return Err("installed compositor login has no matching inherited VT".into());
        }
        let active=std::fs::read_to_string("/sys/class/tty/tty0/active")?;
        installed_launch_console::verify_active_console(identity.seat(),identity.vt(),acquired_seat,&active)?;
        Ok(())
    };
    check_console(None)?;
    let check=|seat:&str|->Result<(),Box<dyn std::error::Error>> {
        check_console(Some(seat))?;
        let current=login.clone();
        let shell_start=matches!(env::var("MELANIA_NATIVE_QEMU_RETAINED_PANEL").as_deref(),
            Ok("INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU"|"INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU"));
        bounded_login_query(move ||futures_lite::future::block_on(async {
            current.check_current().await.ok()?;
            if shell_start {
                melania_native::native_user_bus::NativeUserBus::read_for_login(&current).await.ok()?;
            }
            Some(())
        })).ok_or("installed compositor login or required user bus changed before startup")?;
        check_console(Some(seat))
    };
    wayland_bridge::run_for_installed_login(&check)
}

/// Exercise the real packaged profile in a disposable installed guest,
/// without diagnostic compositor environment, magic console stdin or
/// a synthetic UID. The stock executable has no such entry.
#[cfg(feature="installed-session-preview")]
fn run_installed_session_preview(xwayland:bool,display_preview:bool,mixed_scale_fixture:bool)->Result<(),Box<dyn std::error::Error>> {
    let vendor=fs::read_to_string("/sys/class/dmi/id/sys_vendor").unwrap_or_default();
    let model=fs::read_to_string("/sys/class/dmi/id/product_name").unwrap_or_default();
    if !["QEMU","Bochs","KVM"].iter().any(|name|vendor.contains(name)||model.contains(name)) {
        return Err("packaged session validation only runs in an isolated VM".into());
    }
    if unsafe {libc::getuid()}==0 || unsafe {libc::getuid()}!=unsafe {libc::geteuid()} ||
        env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") {
        return Err("packaged session validation requires a non-root active logind seat".into());
    }
    let login=std::sync::Arc::new(read_native_login()
        .ok_or("no authenticated active login for this packaged session")?);
    let verify=|acquired_seat:Option<&str>|->Result<(),Box<dyn std::error::Error>> {
        let identity=login.identity();
        let active=fs::read_to_string("/sys/class/tty/tty0/active")?;
        installed_launch_console::verify_active_console(
            identity.seat(),identity.vt(),acquired_seat,&active)?;
        let current=login.clone();
        bounded_login_query(move || futures_lite::future::block_on(
            current.check_current()).ok())
            .ok_or("packaged logind session ceased to be active")?;
        let active=fs::read_to_string("/sys/class/tty/tty0/active")?;
        installed_launch_console::verify_active_console(
            identity.seat(),identity.vt(),acquired_seat,&active)?;
        Ok(())
    };
    verify(None)?;
    wayland_bridge::run_for_verified_package(&|seat|verify(Some(seat)),login.clone(),xwayland,display_preview,mixed_scale_fixture)
}

/// Only a separately compiled, explicitly permitted candidate may reach
/// the physical renderer. Ordinary native/VM and Labwc binaries keep
/// their old entry points; no display-manager registration is performed.
#[cfg(feature="physical-session-candidate")]
fn run_physical_session_candidate()->Result<(),Box<dyn Error>> {
    if !cfg!(melania_staged_xwayland) {
        return Err("physical candidate requires the staged native XWayland build".into());
    }
    let authority=PhysicalPreviewAdmission::observe()?;
    let identity=authority.login.identity();
    let tty=installed_launch_console::checked_tty(identity.vt())?;
    if fs::read_link("/proc/self/fd/0")?!=Path::new("/dev").join(tty) {
        return Err("physical candidate requires its own authenticated inherited local VT".into());
    }
    authority.recheck(None)?;
    println!("MELANIA_NATIVE_PHYSICAL_CANDIDATE_ADMISSION_VERIFIED=true");
    wayland_bridge::run_for_verified_physical_package(&authority,true)?;
    println!("MELANIA_NATIVE_PHYSICAL_CANDIDATE_RETIRED=true");
    Ok(())
}

fn main() {
    match env::args().skip(1).collect::<Vec<_>>().as_slice() {
        [flag] if flag=="--capabilities" =>print_capabilities(),
        [flag] if flag=="--inspect-native-login" =>inspect_native_login(),
        [flag] if flag=="--inspect-native-shell-bus" =>inspect_native_shell_bus(),
        #[cfg(feature="physical-session-candidate")]
        [flag] if flag=="--packaged-session-physical-candidate" =>{
            if run_physical_session_candidate().is_err() {
                eprintln!("MELANIA_NATIVE_PHYSICAL_CANDIDATE_REFUSED=true");
                std::process::exit(78);
            }
        }
        #[cfg(feature="installed-session-preview")]
        [flag] if flag=="--inspect-native-physical-renderer" =>{
            if inspect_physical_renderer_baseline().is_err() {
                eprintln!("MELANIA_NATIVE_PHYSICAL_RENDERER_BASELINE_OBSERVED=false");
                std::process::exit(78);
            }
        }
        #[cfg(feature="installed-session-preview")]
        [flag] if flag=="--inspect-native-physical-admission" =>{
            if inspect_physical_preview_admission().is_err() {
                eprintln!("MELANIA_NATIVE_PHYSICAL_ADMISSION_OBSERVED=false");
                std::process::exit(78);
            }
        }
        [flag] if flag=="--experimental-seat" =>{
            if let Err(error)=experiment(){
                eprintln!("Melania native stage1: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-vt-reacquire" =>{
            if let Err(error)=experimental_vt_reacquire() {
                eprintln!("Melania read-only libseat DRM reacquisition: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-drm" =>{
            if let Err(error)=experimental_drm(false,false){
                eprintln!("Melania native stage2: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-offscreen" =>{
            if let Err(error)=experimental_drm(true,false){
                eprintln!("Melania native stage6 offscreen: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-qemu-mode-preview" =>{
            if let Err(error)=experimental_qemu_mode_preview() {
                eprintln!("Melania VM mode preview: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-multi-output-gbm-kms" =>{
            if let Err(error)=experimental_multi_output_gbm_kms_scanout() {
                eprintln!("Melania VM multi-output scanout: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-gbm-kms-scanout" =>{
            if let Err(error)=experimental_gbm_kms_scanout() {
                eprintln!("Melania VM GPU scanout: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-gbm-output" =>{
            if let Err(error)=experimental_drm(true,true){
                eprintln!("Melania native output-sized GPU test: {error}");
                std::process::exit(1);
            }
        }
        #[cfg(feature="installed-session-preview")]
        [flag] if flag=="--packaged-session" =>{
            if let Err(error)=run_installed_session_preview(false,false,false) {
                eprintln!("Melania packaged session validation: {error}");
                std::process::exit(1);
            }
        }
        #[cfg(feature="installed-session-preview")]
        [flag] if flag=="--packaged-session-mixed-scale-preview"=>{
            if let Err(error)=run_installed_session_preview(false,true,true) {
                eprintln!("Melania packaged mixed scale validation: {error}");
                std::process::exit(1);
            }
        }
        #[cfg(feature="installed-session-preview")]
        [flag] if flag=="--packaged-session-generic-display-preview"=>{
            if let Err(error)=run_installed_session_preview(false,true,false) {
                eprintln!("Melania packaged ordinary display validation: {error}");
                std::process::exit(1);
            }
        }
        #[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
        [flag] if flag=="--packaged-session-generic-display-xwayland-preview"=>{
            if let Err(error)=run_installed_session_preview(true,true,false) {
                eprintln!("Melania packaged ordinary display XWayland validation: {error}");
                std::process::exit(1);
            }
        }
        #[cfg(all(feature="installed-session-preview",melania_staged_xwayland))]
        [flag] if flag=="--packaged-session-xwayland-preview"=>{
            if let Err(error)=run_installed_session_preview(true,false,false) {
                eprintln!("Melania packaged XWayland preview: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-installed-seat" =>{
            assert_dedicated_console();
            assert_qemu_test_guest();
            if env::var("MELANIA_NATIVE_WAYLAND_EXPERIMENT").as_deref()!=Ok("YES_QEMU_VM") {
                blocked("MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM required");
            }
            if env::var("LIBSEAT_BACKEND").as_deref()!=Ok("logind") {
                blocked("Installed QEMU session requires the logind libseat backend");
            }
            if let Err(error)=verified_installed_seat() {
                eprintln!("Melania installed QEMU seat: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-wayland-seat" =>{
            assert_dedicated_console();
            assert_qemu_test_guest();
            if env::var("MELANIA_NATIVE_WAYLAND_EXPERIMENT").as_deref()!=Ok("YES_QEMU_VM") {
                blocked("MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM required");
            }
            if let Err(error)=wayland_bridge::run(){
                eprintln!("Melania QEMU Wayland input bridge: {error}");
                std::process::exit(1);
            }
        }
        [flag] if flag=="--experimental-kms-test" =>{
            if let Err(error)=experimental_kms_test(){
                eprintln!("Melania native stage9 QEMU KMS TEST_ONLY: {error}");
                std::process::exit(1);
            }
        }
        _ =>{
            eprintln!("Usage: melania-native --capabilities | --inspect-native-login | --inspect-native-shell-bus | --experimental-seat | --experimental-vt-reacquire | --experimental-drm | --experimental-offscreen | --experimental-gbm-output | --experimental-gbm-kms-scanout | --experimental-multi-output-gbm-kms | --experimental-kms-test");
            std::process::exit(2);
        }
    }
}
