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
                        window.args(["--kill-after=1s","55s","/usr/bin/xmessage","-name","melania-installed-x11",
                            "-geometry","320x192+120+130","-bg","#264c80","-fg","#ffffff",
                            "-buttons","Close:0","Melania native X11"])
                            .env_clear().env("LC_ALL","C").stdin(Stdio::null())
                            .stdout(Stdio::null()).stderr(Stdio::null());
                        if credential.configure_child(display_number,&mut child).is_ok() &&
                            credential.configure_child(display_number,&mut window).is_ok() {
                            let _=std::thread::Builder::new().name("melania-qemu-x11-auth-client".into()).spawn(move || {
                                if child.status().is_ok_and(|status|status.success()) {
                                    println!("MELANIA_INSTALLED_XWAYLAND_QEMU_AUTH_CLIENT_PASS=true");
                                    let _=window.status();
                                }
                            });
                        }
                        TimeoutAction::Drop
                    }).is_err() {
                    eprintln!("MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_TIMER_FAILED=true");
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
