"""Stage the installed-preview-only XWayland QEMU source probe; never use for releases."""
import sys
import textwrap
from pathlib import Path

root = Path(sys.argv[1])
fixture = Path(__file__).with_name("verified-fixture.yml").read_text()
authority = textwrap.dedent(fixture.split("<<'RUST'\n", 1)[1].split("\n          RUST", 1)[0])
authority = authority.split("\nfn main()", 1)[0]
authority = authority.replace("ffi::OsStr, ", "ffi::OsStr, ").replace("unix::{ffi::OsStrExt, fs::{", "unix::{fs::{")
assert "impl Drop for StagedAuthority" in authority
bridge = root / "melania-native/src/wayland_bridge.rs"
text = bridge.read_text()

def replace_once(old, new):
    global text
    if text.count(old) != 1:
        raise SystemExit("Unexpected exact native bridge anchor")
    text = text.replace(old, new, 1)

replace_once('    if std::env::var("MELANIA_NATIVE_XWAYLAND").as_deref()==Ok("YES_QEMU_VM") {',
    '''    // This source substitution is only for the disposable package build.
    // The verified package admission deliberately keeps rejecting test env.
    if installed_renderer {
        let trusted=package.ok_or("installed XWayland probe requires the verified shell")?;
        trusted.check_renderer_seat(&seat_name)?;
        let epoch=state.native_clipboard_epoch().filter(|_| state.persistent_gpu_resize() &&
            !state.gpu_watch.revoked()).ok_or("installed XWayland requires the live renderer epoch")?;
        state.native_xwayland_shell=Some(XWaylandShellState::new::<BridgeState>(&handle));
        installed_xwayland_probe::start(&handle,events.handle(),epoch)?;
    }
    if std::env::var("MELANIA_NATIVE_XWAYLAND").as_deref()==Ok("YES_QEMU_VM") {''')
replace_once('(state.native_xwayland_shell.is_some() && !qemu_x11_sleep_identity)',
             '(!installed_renderer && state.native_xwayland_shell.is_some() && !qemu_x11_sleep_identity)')
replace_once('wire_trace,false,Stdio::null(),Stdio::inherit(),|_|{})?;',
             'wire_trace,["-nolisten","tcp"],false,Stdio::null(),Stdio::inherit(),|_|{})?;')
# The normal renderer must acknowledge an X11-owned buffer only after the
# verified KMS receipt; do not allow it to inflate the Wayland app count.
replace_once('''                if self.installed_renderer_transport {
                    println!("MELANIA_NATIVE_INSTALLED_SHM_KMS_ACK_TICKET={} {} {}",
                        planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                }''','''                if self.installed_renderer_transport {
                    let x11=self.native_x11_roles.iter().any(|(surface,_)|surface==&completed.key);
                    let live_x11=self.native_x11_roles.iter().any(|(surface,window)|
                        surface.is_alive() && window.alive() && window.is_mapped() &&
                        !window.is_override_redirect() && self.native_x11_admitted(surface) &&
                        self.known_window_surfaces.id_of(surface).is_some());
                    if x11 && is_live && live_x11 {
                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_KMS_TICKET={} {} {}",
                            planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                    } else if !x11 {
                        println!("MELANIA_NATIVE_INSTALLED_SHM_KMS_ACK_TICKET={} {} {}",
                            planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                        if is_live && live_x11 {
                            println!("MELANIA_INSTALLED_XWAYLAND_QEMU_COEXISTING_WAYLAND_TICKET={} {} {}",
                                planned.ticket.epoch,planned.ticket.sequence,planned.generation);
                        }
                    }
                }''')
# One copied-SHM X11 toplevel can participate in the installed VM
# recovery snapshot, but it never opens protected input/render authority.
replace_once('/// Pin the actual installed Wayland resources in confirmed render order.',
    '''type InstalledProbeSleepRole=(u64,WlSurface,Option<(X11Surface,u32)>);

/// Pin actual Wayland and X11 resources in confirmed render order.''')
replace_once("->Result<Vec<(u64,WlSurface)>,&'static str>{",
             "->Result<Vec<InstalledProbeSleepRole>,&'static str>{")
replace_once('original_roles:&[(u64,WlSurface)],','original_roles:&[InstalledProbeSleepRole],')
replace_once('''        if let Some(index)=state.retained_shell_index(surface) {
            let role=state.retained_panel_probe[index].as_ref()
                .ok_or("installed sleep lost the retained shell binding")?;''','''        let xdg=state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface);
        let x11=state.native_x11_roles.iter().find(|(role,_)|role==surface).map(|(_,window)|window);
        let mut pinned_x11=None;
        if let Some(index)=state.retained_shell_index(surface) {
            if x11.is_some() || xdg {return Err("installed sleep shell has multiple role families");}
            let role=state.retained_panel_probe[index].as_ref()
                .ok_or("installed sleep lost the retained shell binding")?;''')
replace_once('''        } else if saved.band()!=NativeSceneBand::Toplevel || saved.layer_output().is_some() ||
            !state.xdg_shell.toplevel_surfaces().iter().any(|top|top.wl_surface()==surface) ||
            state.direct_gpu_layout.geometry(saved.id)!=Some(saved.rect) ||
            state.direct_gpu_layout.is_visible(saved.id)!=Some(saved.visible) {
            return Err("installed sleep app no longer matches its confirmed SHM placement");
        }
        Ok((saved.id,surface.clone()))''','''        } else {
            if saved.band()!=NativeSceneBand::Toplevel || saved.layer_output().is_some() ||
                state.direct_gpu_layout.geometry(saved.id)!=Some(saved.rect) ||
                state.direct_gpu_layout.is_visible(saved.id)!=Some(saved.visible) {
                return Err("installed sleep app no longer matches its confirmed SHM placement");
            }
            if let Some(window)=x11 {
                let xwm=state.native_xwm.as_ref().map(|wm|wm.id());
                if !state.installed_renderer_transport || !saved.visible || xdg ||
                    !state.direct_gpu_slots.contains(&saved.id) || state.native_x11_roles.len()!=1 ||
                    !window.alive() || !window.is_mapped() || window.is_override_redirect() ||
                    xwm.is_none() || window.xwm_id()!=xwm || window.wl_surface().as_ref()!=Some(surface) ||
                    !surface.client().is_some_and(|c|
                        c.get_data::<smithay::xwayland::XWaylandClientData>().is_some()) {
                    return Err("installed sleep lost the mapped X11 resource");
                }
                pinned_x11=Some((window.clone(),window.window_id()));
            } else if !xdg {
                return Err("installed sleep app has no original XDG or X11 role");
            }
        }
        Ok((saved.id,surface.clone(),pinned_x11))''')
replace_once('''                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_RETAINED_SHM_ROLES={}",roles.len());''',
             '''                    if roles.iter().filter(|(_,_,x11)|x11.is_some()).count()!=1 || roles.len()!=4 {
                        return Err("installed X11 sleep probe requires exact panel/desktop/X11/XDG cohort".into());
                    }
                    println!("MELANIA_INSTALLED_XWAYLAND_QEMU_S3_ORIGINAL_ROLE_PINNED=true");
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_RETAINED_SHM_ROLES={}",roles.len());''')
replace_once('''roles.iter().any(|(slot,surface)|surface==role &&''',
             '''roles.iter().any(|(slot,surface,_)|surface==role &&''')
replace_once('''                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true");''',
             '''                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_S3_ORIGINAL_ROLE_RESTORED=true");
                        println!("MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true");''')
# Locate the S3 stall without changing lease, lock, input, or timing policy.
replace_once('''    run_with_profile(Some(check),Some(&package))
}''','''    let result=run_with_profile(Some(check),Some(&package));
    if let Err(ref error)=result {
        eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PROBE_STOP={error}");
    }
    result
}''')
replace_once('''                Msg(SleepDispatch::Preparing(preparation))=>{
                    let mut pending=pending.borrow_mut();''','''                Msg(SleepDispatch::Preparing(preparation))=>{
                    eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=prepare_received locked={}",
                        state.lock_input.input_blocked());
                    let mut pending=pending.borrow_mut();''')
replace_once('''                    revoke_wayland_input_for_lost_seat(state);
                    sleep_input_context.suspend();
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_OLD_EPOCH_REVOKED=true");''',
             '''                    eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=retire_command accepted={}",retire.is_ok());
                    revoke_wayland_input_for_lost_seat(state);
                    eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=client_input_revoked");
                    sleep_input_context.suspend();
                    println!("MELANIA_NATIVE_INSTALLED_SLEEP_OLD_EPOCH_REVOKED=true");''')
replace_once('''            if installed_resume_notice.get() && !installed_wake_protected && session.is_active() {
                installed_resume_notice.set(false);''','''            if installed_resume_notice.get() && !installed_wake_protected && session.is_active() {
                eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=resume_with_active_seat");
                installed_resume_notice.set(false);''')
replace_once('''                installed_sleep_roles=installed_sleep_scene.as_ref()
                    .map(|snapshot|installed_sleep_live_shm_roles(&state,snapshot)).transpose()?;''',
             '''                eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=retired_renderer_confirmed_scene");
                installed_sleep_roles=installed_sleep_scene.as_ref()
                    .map(|snapshot|installed_sleep_live_shm_roles(&state,snapshot)).transpose()?;''')
replace_once('''    state.native_x11_clipboard_offer=None;
    state.native_wayland_clipboard=None;
    state.drain_native_x11_initial_buffers();
    state.sync_native_wayland_clipboard();
    set_data_device_focus(&state.display_handle,&state.seat,None);''',
             '''    state.native_x11_clipboard_offer=None;
    state.native_wayland_clipboard=None;
    state.drain_native_x11_initial_buffers();
    if state.installed_renderer_transport && state.native_xwm.is_some() {
        eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=clipboard_revocation_started");
    }
    state.sync_native_wayland_clipboard();
    if state.installed_renderer_transport && state.native_xwm.is_some() {
        eprintln!("MELANIA_INSTALLED_XWAYLAND_S3_PHASE=clipboard_revocation_finished");
    }
    set_data_device_focus(&state.display_handle,&state.seat,None);''')
replace_once('''            Some(source)
        };
        match self.direct_gpu_clients.stage(surface.clone(),buffer.clone()) {''','''            if self.installed_renderer_transport && source.dimensions()==(320,192) {
                for (bgr,phase) in [([101u8,155,22],"PAINT"),([50u8,129,218],"CLICK")] {
                    if [(60usize,60usize),(160,96),(260,130)].into_iter().all(|(x,y)|
                        source.bytes().get(4*(y*320+x)..4*(y*320+x)+3)==Some(&bgr[..])) {
                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_{phase}_PIXELS_MATCH=true");
                    }
                }
            }
            Some(source)
        };
        match self.direct_gpu_clients.stage(surface.clone(),buffer.clone()) {''')
support = '''
pub(super) fn start(display:&super::DisplayHandle,
    loop_handle:calloop::LoopHandle<'static,super::BridgeState>,
    epoch:super::PresentationToken)->Result<(),Box<dyn std::error::Error>> {
    use super::{X11Wm,XWayland,XWaylandEvent};
    use std::process::Stdio;
    let runtime=PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").ok_or_else(refuse)?);
    let credential=std::sync::Arc::new(StagedAuthority::prepare(&runtime,317)?);
    let (server,client)=XWayland::spawn(display,Some(317u32),std::iter::empty::<(&str,&str)>(),
        credential.local_server_args(),false,Stdio::null(),Stdio::inherit(),|_|{})?;
    let wm_handle=loop_handle.clone();
    loop_handle.insert_source(server,move |event,_,state|{
        if let XWaylandEvent::Ready{x11_socket,display_number}=event {
            if state.native_clipboard_epoch()!=Some(epoch) || state.gpu_watch.revoked() ||
                !state.persistent_gpu_resize() || display_number!=317 {
                eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_READY_REJECTED=true");
                return;
            }
            if let Ok(wm)=X11Wm::start_wm(wm_handle.clone(),x11_socket,client.clone()) {
                state.native_xwm=Some(wm);
                state.native_x11_clipboard_loop=Some(wm_handle.clone());
                state.sync_native_wayland_clipboard();
                if state.native_clipboard_epoch()!=Some(epoch) || state.gpu_watch.revoked() {
                    return;
                }
                println!("MELANIA_INSTALLED_XWAYLAND_QEMU_WM_READY=true");
                // Panel and desktop own the first two slots. A mapped client
                // may not claim one until both protected shell receipts finish.
                use calloop::timer::{Timer,TimeoutAction};
                let opened=std::time::Instant::now();
                let (trigger,paint)=std::sync::mpsc::sync_channel::<()>(1);
                let mut paint=Some(paint);
                let credential=std::sync::Arc::clone(&credential);
                if wm_handle.insert_source(Timer::from_duration(std::time::Duration::from_millis(25)),
                    move |_,_,state|{
                        if state.native_clipboard_epoch()!=Some(epoch) || state.gpu_watch.revoked() ||
                            !state.persistent_gpu_resize() || opened.elapsed()>std::time::Duration::from_secs(30) {
                            eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_START_REFUSED=true");
                            return TimeoutAction::Drop;
                        }
                        if !(state.native_shell_bootstrap_painted && state.native_desktop_bootstrap_painted) {
                            return TimeoutAction::ToDuration(std::time::Duration::from_millis(25));
                        }
                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_SHELL_READY_FOR_WINDOW=true");
                        let mut child=Command::new("/usr/bin/timeout");
                        child.args(["--kill-after=1s","4s","/usr/bin/xdpyinfo"])
                            .env_clear().env("LC_ALL","C").stdin(Stdio::null())
                            .stdout(Stdio::null()).stderr(Stdio::null());
                        let mut window=Command::new("/usr/bin/timeout");
                        let witness="/usr/lib/melania-desktop-preview/target/debug/melania-x11-paint-probe";
                        if !std::fs::symlink_metadata(witness).is_ok_and(|m|
                            m.is_file() && m.uid()==0 && m.mode() & 0o777==0o755) {
                            eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_PAINT_WITNESS_REJECTED=true");
                            return TimeoutAction::Drop;
                        }
                        window.args(["--kill-after=1s","150s",witness])
                            .env_clear().env("LC_ALL","C").stdin(Stdio::piped())
                            .stdout(Stdio::inherit()).stderr(Stdio::inherit());
                        if credential.configure_child(display_number,&mut child).is_ok() &&
                            credential.configure_child(display_number,&mut window).is_ok() {
                            if let Some(paint)=paint.take() {
                                let _=std::thread::Builder::new().name("melania-qemu-x11-paint-client".into()).spawn(move || {
                                    use std::io::Write;
                                    if child.status().is_ok_and(|status|status.success()) {
                                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_AUTH_CLIENT_PASS=true");
                                        if let Ok(mut app)=window.spawn() {
                                            if let Some(mut input)=app.stdin.take() {
                                                if paint.recv_timeout(std::time::Duration::from_secs(125)).is_ok() {
                                                    let _=input.write_all(b"R");
                                                }
                                                let _=app.wait();
                                                drop(input);
                                            }
                                        }
                                    }
                                });
                            }
                        }
                        TimeoutAction::Drop
                    }).is_err() {
                    eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_TIMER_FAILED=true");
                }

                let wait=std::time::Instant::now();
                if wm_handle.insert_source(Timer::from_duration(std::time::Duration::from_millis(100)),
                    move |_,_,state|{
                        if wait.elapsed()>std::time::Duration::from_secs(125) {
                            eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_REDRAW_DEADLINE=true");
                            return TimeoutAction::Drop;
                        }
                        let normal=state.native_clipboard_epoch().is_some_and(|fresh|fresh!=epoch) &&
                            state.installed_lock.is_some() && !state.gpu_watch.revoked() &&
                            state.native_x11_roles.iter().any(|(surface,_)|state.native_x11_admitted(surface));
                        if !normal {
                            return TimeoutAction::ToDuration(std::time::Duration::from_millis(100));
                        }
                        println!("MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_REQUESTED=true");
                        if trigger.try_send(()).is_err() {
                            eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_REDRAW_CHANNEL_FAILED=true");
                        }
                        TimeoutAction::Drop
                    }).is_err() {
                    eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_REDRAW_TIMER_FAILED=true");
                }
            }
        }
    }).map_err(|error| error.error)?;
    Ok(())
}
'''
text += "\n// Disposable probe only; never included in a release checkout.\nmod installed_xwayland_probe {\n" + authority + support + "\n}\n"
bridge.write_text(text)

import json
manifest = root / "melania-native/Cargo.toml"
original = manifest.read_text()
old = 'smithay = { version = "0.7.0",'
assert original.count(old) == 1
manifest.write_text(original.replace(old, 'smithay = { path = ' + json.dumps(sys.argv[2]) + ',', 1))
