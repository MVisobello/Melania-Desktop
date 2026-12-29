"""Standalone labwc-backed Melania session: launcher, protocol and safety tests.

No compositor, seat device, display manager or /usr/share file is touched.
"""
from contextlib import redirect_stderr
import importlib.util
from io import StringIO
import os
import subprocess
from pathlib import Path
import socket
import tempfile
import threading
from types import SimpleNamespace
import unittest
from unittest.mock import patch
import xml.etree.ElementTree as ET

ROOT=Path(__file__).resolve().parents[1]
SESSION=(ROOT/"scripts/melania-labwc-session").read_text()
SUPERVISOR=(ROOT/"scripts/melania-labwc-supervisor").read_text()
RUST_SUPERVISOR=(ROOT/"melania-services/src/supervisor.rs").read_text()
HOTKEY=(ROOT/"scripts/melania-labwc-hotkey").read_text()

def load(path, name):
    spec=importlib.util.spec_from_file_location(name,ROOT/path)
    mod=importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod

bridge=load("scripts/melania-labwc-control.py","labwc_control")
stage=load("scripts/stage-melania-labwc-session.py","labwc_stage")

class StubRunner:
    def __init__(self, listing):
        self.listing=listing
        self.calls=[]
    def __call__(self,args,**kw):
        self.calls.append(args)
        if args[:3]==["wlrctl","toplevel","list"]:
            return SimpleNamespace(returncode=0,stdout=self.listing)
        return SimpleNamespace(returncode=0,stdout="")

class LabwcStandaloneSession(unittest.TestCase):
    def test_real_window_listing_uses_exact_melania_ipc_framing(self):
        stub=StubRunner("org.melaniadesktop.Files: Documenti\nfirefox: Home: Firefox\n")
        server=bridge.Bridge(stub)
        reply=server.dispatch(b"LIST\n").decode()
        self.assertTrue(reply.startswith("OK\nWINDOW\t"))
        self.assertTrue(reply.endswith("END\n"))
        self.assertIn("Documenti\torg.melaniadesktop.Files\n",reply)
        self.assertIn("Home%3A Firefox\tfirefox\n",reply)
        self.assertIn("\t0\t0\t",reply)
        self.assertNotIn("os.system",SESSION+SUPERVISOR)
        self.assertEqual(server.dispatch(b"STATUS\n"),b"OK\nWORKSPACE\t1\nEND\n")
        self.assertEqual(server.dispatch(b"WORKSPACE 1\n"),b"OK\nEND\n")

    def test_window_actions_recheck_real_compositor_toplevel(self):
        stub=StubRunner("firefox: Scheda privata\n")
        ipc=bridge.Bridge(stub)
        rows=ipc.snapshot()
        wid=rows[0][0]
        self.assertEqual(ipc.dispatch(f"ACTIVATE {wid}\n".encode()),b"OK\nEND\n")
        self.assertEqual(stub.calls[-1],["wlrctl","toplevel","focus",
                                         "app_id:firefox","title:Scheda privata"])
        self.assertEqual(ipc.dispatch(f"MINIMIZE {wid}\n".encode()),b"OK\nEND\n")
        self.assertEqual(stub.calls[-1][2],"minimize")
        self.assertTrue(ipc.dispatch(b"PREVIEW 1\n").startswith(b"ERR\t"))

    def test_ambiguous_window_titles_and_ipc_injection_fail_closed(self):
        stub=StubRunner("firefox: Same\nfirefox: Same\n")
        ipc=bridge.Bridge(stub)
        wid=ipc.snapshot()[0][0]
        self.assertTrue(ipc.dispatch(f"CLOSE {wid}\n".encode()).startswith(b"ERR\t"))
        self.assertTrue(ipc.dispatch(b"CLOSE 1\nQUIT\n").startswith(b"ERR\t"))
        self.assertTrue(ipc.dispatch(b"QUIT").startswith(b"ERR\t"))
        self.assertTrue(ipc.dispatch(b"ACTIVATE -1\n").startswith(b"ERR\t"))
        with patch.dict(os.environ,{"LABWC_PID":"invalid"}):
            self.assertTrue(ipc.dispatch(b"QUIT\n").startswith(b"ERR\t"))
        self.assertEqual(len(stub.calls),2)

    def test_duplicate_group_membership_change_invalidates_old_window_ids(self):
        stub=StubRunner("firefox: Same\nfirefox: Same\nterminal: Stable\n")
        ipc=bridge.Bridge(stub)
        first=ipc.snapshot()
        old_ids=[wid for wid, app, _ in first if app=="firefox"]
        stable=first[-1][0]
        stub.listing="firefox: Same\nterminal: Stable\n"
        for wid in old_ids:
            self.assertTrue(ipc.dispatch(f"CLOSE {wid}\n".encode()).startswith(b"ERR\t"))
        self.assertFalse(any(call[2]=="close" for call in stub.calls))
        new=ipc.snapshot(refresh=True)
        self.assertNotIn(new[0][0],old_ids)
        self.assertEqual(new[-1][0],stable)
        self.assertEqual(ipc.dispatch(f"ACTIVATE {new[0][0]}\n".encode()),b"OK\nEND\n")
        stub.listing="firefox: Same\nfirefox: Same\nterminal: Stable\n"
        self.assertTrue(ipc.dispatch(f"CLOSE {new[0][0]}\n".encode()).startswith(b"ERR\t"))
        self.assertFalse(any(call[2]=="close" for call in stub.calls))

    def test_overflow_listing_cannot_hide_a_duplicate_action_target(self):
        stub=StubRunner("firefox: Same\n")
        ipc=bridge.Bridge(stub)
        wid=ipc.snapshot()[0][0]
        stub.listing=("firefox: Same\n"+
                      "".join(f"app{i}: Window\n" for i in range(bridge.MAX_WINDOWS-1))+
                      "firefox: Same\n")
        self.assertTrue(ipc.dispatch(f"CLOSE {wid}\n".encode()).startswith(b"ERR\t"))
        self.assertFalse(any(call[2]=="close" for call in stub.calls))
        with self.assertRaises(RuntimeError):
            ipc.snapshot(refresh=True)

    def test_snapshot_failure_diagnostics_are_bounded_and_do_not_leak_titles(self):
        def runner(args, **kw):
            nonlocal calls
            calls += 1
            if calls <= 3:
                raise subprocess.TimeoutExpired(args, kw["timeout"],
                                                output="Private tab")
            if calls == 4:
                return SimpleNamespace(returncode=7, stdout="Private tab",
                                       stderr="Private diagnostic")
            raise FileNotFoundError(2, "Private helper path")
        calls = 0
        ipc = bridge.Bridge(runner)
        output = StringIO()
        with redirect_stderr(output):
            for now in (100, 101, 111, 112, 113):
                with patch.object(bridge.time, "monotonic", return_value=now):
                    self.assertTrue(ipc.dispatch(b"LIST\n").startswith(b"ERR\t"))
        self.assertEqual(output.getvalue().splitlines(), [
            "MELANIA_LABWC_TOPLEVEL_LIST_FAILURE=timeout",
            "MELANIA_LABWC_TOPLEVEL_LIST_FAILURE=timeout",
            "MELANIA_LABWC_TOPLEVEL_LIST_FAILURE=exit code=7",
            "MELANIA_LABWC_TOPLEVEL_LIST_FAILURE=spawn code=2",
        ])

    def test_delayed_live_listing_has_time_without_reusing_stale_actions(self):
        current = ["firefox: Live\n"]
        calls = []
        now = [100.0]
        def runner(args, **kw):
            calls.append(args[2])
            if args[2] == "list":
                self.assertGreater(kw["timeout"], 0.30)
                now[0] += 0.30
                return SimpleNamespace(returncode=0, stdout=current[0])
            self.fail("A window action must not reuse a stale listing")
        ipc = bridge.Bridge(runner)
        with patch.object(bridge.time, "monotonic", side_effect=lambda: now[0]):
            self.assertIn(b"Live", ipc.dispatch(b"LIST\n"))
            wid = ipc.rows[0][0]
            current[0] = ""
            self.assertTrue(ipc.dispatch(f"CLOSE {wid}\n".encode()).startswith(b"ERR\t"))
        self.assertEqual(calls, ["list", "list"])

    def test_snapshot_and_action_share_one_deadline(self):
        now = [100.0]
        spent = [0.0]
        def runner(args, **kw):
            if args[2] == "list":
                now[0] += spent[0]
                return SimpleNamespace(returncode=0, stdout="firefox: Live\n")
            self.assertEqual(args[2], "close")
            self.assertAlmostEqual(kw["timeout"], bridge.REQUEST_BUDGET - spent[0])
            return SimpleNamespace(returncode=0, stdout="")
        ipc = bridge.Bridge(runner)
        with patch.object(bridge.time, "monotonic", side_effect=lambda: now[0]):
            wid = ipc.snapshot()[0][0]
            spent[0] = 0.50
            self.assertEqual(ipc.dispatch(f"CLOSE {wid}\n".encode()), b"OK\nEND\n")
            spent[0] = 0.71
            self.assertTrue(ipc.dispatch(f"CLOSE {wid}\n".encode()).startswith(b"ERR\t"))

    def test_snapshot_lock_contention_fails_without_executing_helper(self):
        stub = StubRunner("firefox: Live\n")
        ipc = bridge.Bridge(stub)
        with ipc.lock:
            self.assertTrue(ipc.dispatch(b"LIST\n").startswith(b"ERR\t"))
        self.assertEqual(stub.calls, [])

    def test_unicode_escape_matches_rust_wire_protocol(self):
        self.assertEqual(bridge.escape("Caffè ☕ 100%"),
                         "Caff%C3%A8 %E2%98%95 100%25")
        self.assertEqual(bridge.parse_list("nonsense\nfirefox: Test\n"),
                         [("firefox","Test")])
        with tempfile.TemporaryDirectory() as folder:
            private=Path(folder)
            self.assertTrue(bridge.is_private_runtime(private))
            private.chmod(0o755)
            self.assertFalse(bridge.is_private_runtime(private))

    def test_real_private_unix_socket_accepts_only_bounded_messages(self):
        with tempfile.TemporaryDirectory() as folder:
            path=Path(folder)/"ipc.sock"
            srv=bridge.Server(str(path),bridge.Handler)
            srv.bridge=bridge.Bridge(StubRunner("firefox: Start\n"))
            t=threading.Thread(target=srv.serve_forever,daemon=True)
            t.start()
            try:
                with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as client:
                    client.connect(str(path))
                    client.sendall(b"LIST\n")
                    client.shutdown(socket.SHUT_WR)
                    data=client.recv(4096)
                self.assertIn(b"firefox",data)
                with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as client:
                    client.connect(str(path))
                    client.sendall(b"QUIT\nJUNK\n")
                    client.shutdown(socket.SHUT_WR)
                    data=client.recv(4096)
                self.assertTrue(data.startswith(b"ERR\t"))
            finally:
                srv.shutdown();srv.server_close();t.join(timeout=2)

    def test_stage_only_writes_inside_given_temporary_folder(self):
        with tempfile.TemporaryDirectory() as temp:
            origin=stage.STAGE
            stage.STAGE=Path(temp)/"staging"
            try:
                created=stage.stage(Path(temp)/"bin")
                self.assertEqual(len(created),4)
                portal=created[3].read_text()
                self.assertIn("[preferred]\n",portal)
                self.assertIn("default=gtk\n",portal)
                self.assertIn("org.freedesktop.impl.portal.ScreenCast=wlr",portal)
                self.assertIn("org.freedesktop.impl.portal.Screenshot=wlr",portal)
                entry=created[0].read_text()
                self.assertIn("Name=Melania Desktop (Labwc)",entry)
                self.assertIn(" --run\n",entry)
                self.assertIn("DesktopNames=Melania",entry)
                self.assertNotIn("Exec=labwc",entry)
                self.assertNotIn("/usr/share/wayland-sessions",str(created[0]))
                self.assertIn("Melania Files",created[1].read_text())
                self.assertIn("Impostazioni Melania",created[2].read_text())
            finally:
                stage.STAGE=origin

    def test_read_only_stage_verification_rejects_stale_build_and_portals(self):
        with tempfile.TemporaryDirectory() as temp:
            origin=stage.STAGE
            stage.STAGE=Path(temp)/"staging"
            try:
                first=Path(temp)/"release"
                second=Path(temp)/"debug"
                created=stage.stage(first)
                snapshot={path:path.read_bytes() for path in created}
                self.assertEqual(stage.verify_stage(first),created)
                with self.assertRaisesRegex(ValueError,"non aggiornato"):
                    stage.verify_stage(second)
                self.assertEqual({path:path.read_bytes() for path in created},snapshot)
                created[3].write_text("[preferred]\ndefault=unexpected\n")
                with self.assertRaisesRegex(ValueError,"non aggiornato"):
                    stage.verify_stage(first)
                self.assertIn("unexpected",created[3].read_text())
                stage.stage(second)
                self.assertEqual(stage.verify_stage(second),created)
                original=created[1].read_bytes()
                outside=Path(temp)/"outside"
                outside.write_bytes(original)
                created[1].unlink()
                created[1].symlink_to(outside)
                with self.assertRaisesRegex(ValueError,"Collegamento"):
                    stage.verify_stage(second)
                self.assertEqual(outside.read_bytes(),original)
            finally:
                stage.STAGE=origin

    def test_stage_rejects_redirected_destinations_before_any_write(self):
        with tempfile.TemporaryDirectory() as temp:
            origin=stage.STAGE
            stage.STAGE=Path(temp)/"staging"
            try:
                binaries=Path(temp)/"bin"
                outside=Path(temp)/"outside"
                outside.mkdir()
                victim=outside/"victim"
                victim.write_text("unchanged")
                paths=list(stage.entries(binaries))
                paths[1].parent.mkdir(parents=True)
                paths[1].symlink_to(victim)
                with self.assertRaises(ValueError):
                    stage.stage(binaries)
                self.assertFalse(paths[0].exists())
                self.assertEqual(victim.read_text(),"unchanged")
                paths[1].unlink()
                paths[1].parent.rmdir()
                paths[1].parent.symlink_to(outside,target_is_directory=True)
                with self.assertRaises(ValueError):
                    stage.stage(binaries)
                self.assertFalse(paths[0].exists())
                self.assertEqual(list(outside.iterdir()),[victim])
            finally:
                stage.STAGE=origin

    def test_stage_replaces_hardlink_without_modifying_external_inode(self):
        with tempfile.TemporaryDirectory() as temp:
            origin=stage.STAGE
            stage.STAGE=Path(temp)/"staging"
            try:
                binaries=Path(temp)/"bin"
                victim=Path(temp)/"victim"
                victim.write_text("unchanged")
                paths=list(stage.entries(binaries))
                paths[1].parent.mkdir(parents=True)
                os.link(victim,paths[1])
                stage.stage(binaries)
                self.assertEqual(victim.read_text(),"unchanged")
                self.assertNotEqual(victim.stat().st_ino,paths[1].stat().st_ino)
                self.assertEqual(stage.verify_stage(binaries),paths)
            finally:
                stage.STAGE=origin

    def test_source_stage_generates_complete_themes_and_reuses_exact_artwork(self):
        # Exercise the actual generator in a private temporary directory, not
        # a fake GTK icon name whose absence would cause the host fallback.
        with tempfile.TemporaryDirectory() as temp:
            with patch.object(stage, "STAGE", Path(temp) / "staging"):
                with self.assertRaisesRegex(ValueError, "icone Melania mancante"):
                    stage.icon_data_directory()
                first = stage.icon_data_directory(prepare=True)
                self.assertEqual(first.name, stage.icon_source_digest())
                icons = first / "icons"
                self.assertTrue((icons / "Melania-Fluent-Light/places/scalable/folder.svg").is_file())
                self.assertEqual((icons / "Melania-Fluent-Light/places/scalable/folder-desktop.svg").read_bytes(),
                                 (ROOT / "branding/icons/approved/folder-desktop.svg").read_bytes())
                self.assertEqual((icons / "Melania-Fluent-Light/places/scalable/folder-archive.svg").read_bytes(),
                                 (ROOT / "branding/icons/approved/folder-archive.svg").read_bytes())
                with patch.object(stage.subprocess, "run", side_effect=AssertionError("cache rebuilt")):
                    self.assertEqual(stage.icon_data_directory(prepare=True), first)
                    self.assertEqual(stage.icon_data_directory(), first)
                with patch.object(stage, "icon_source_digest", return_value="0" * 64):
                    # Changed vector artwork must never silently use stale icons.
                    with self.assertRaisesRegex(ValueError, "icone Melania mancante"):
                        stage.icon_data_directory()
                (icons / "Melania-Fluent-Light/places/scalable/folder.svg").unlink()
                with self.assertRaisesRegex(ValueError, "Icona Melania mancante"):
                    stage.icon_data_directory()

    def test_installed_preview_reuses_its_packaged_theme_without_generation(self):
        with tempfile.TemporaryDirectory() as temp:
            package = Path(temp) / "package"
            package.mkdir()
            destination = package / "dist/melania-fluent-icons"
            subprocess.run(["python3", str(ROOT / stage.ICON_GENERATOR), "--output", str(destination)],
                           check=True, stdout=subprocess.DEVNULL)
            with patch.object(stage, "ROOT", package), patch.object(stage, "STAGE", package / "target/stage"):
                with patch.object(stage.subprocess, "run", side_effect=AssertionError("package regenerated")):
                    self.assertEqual(stage.icon_data_directory(), package)
                    self.assertEqual(stage.icon_data_directory(prepare=True), package)
                self.assertFalse(stage.STAGE.exists())

    def test_icon_staging_refuses_symlinked_version_root_without_writing(self):
        with tempfile.TemporaryDirectory() as temp:
            root = Path(temp)
            outside = root / "outside"
            outside.mkdir()
            with patch.object(stage, "STAGE", root / "staging"):
                stage.STAGE.mkdir()
                (stage.STAGE / "icon-bundles").symlink_to(outside, target_is_directory=True)
                with self.assertRaisesRegex(ValueError, "Directory non sicura"):
                    stage.icon_data_directory(prepare=True)
                self.assertEqual(list(outside.iterdir()), [])

    def test_launcher_sets_resolved_icon_bundle_for_all_melania_processes(self):
        self.assertIn('--icon-data-dir)', SESSION)
        self.assertIn('export MELANIA_BUNDLE_DATA_DIR="$icon_data"', SESSION)
        self.assertLess(SESSION.index('export MELANIA_BUNDLE_DATA_DIR="$icon_data"'),
                        SESSION.index('exec labwc -C'))

    def test_no_automatic_host_install_or_cinnamon_replacement(self):
        self.assertIn("--nested-test",SESSION)
        self.assertIn("--run",SESSION)
        self.assertIn("--stage",SESSION)
        self.assertIn("runtime_check()",SESSION)
        self.assertIn('XDG_CURRENT_DESKTOP="Melania:labwc"',SESSION)
        self.assertIn('exec labwc -C "$ROOT/integration/labwc"',SESSION)
        self.assertNotIn("sudo install",SESSION)
        self.assertNotIn("apt install",SUPERVISOR)
        self.assertIn('exec "$BIN/melania-session-supervisor"',SUPERVISOR)
        self.assertIn('MELANIA_LABWC_RESTART_SCHEDULED=',RUST_SUPERVISOR)
        self.assertIn('MELANIA_LABWC_SHELL_FAILURE=',RUST_SUPERVISOR)
        self.assertIn('process_group(0)',RUST_SUPERVISOR)
        self.assertIn('Policy::FailClosed',RUST_SUPERVISOR)
        self.assertNotIn('pkill',SUPERVISOR+RUST_SUPERVISOR)
        self.assertIn("TOGGLE_START",HOTKEY+Path(ROOT/"scripts/melania-labwc-control.py").read_text())

    def test_real_wayland_crash_and_logout_smoke_script_is_syntactically_valid(self):
        smoke=ROOT/"scripts/smoke-melania-labwc.sh"
        check=subprocess.run(["bash","-n",str(smoke)],
                             capture_output=True,text=True,timeout=10)
        self.assertEqual(check.returncode,0,check.stderr)
        source=smoke.read_text()
        self.assertIn("MELANIA_LABWC_REAL_PANEL_CRASH_RECOVERY_PASS=true",source)
        self.assertIn("MELANIA_LABWC_REAL_LOGOUT_PASS=true",source)
        self.assertIn("MELANIA_LABWC_REAL_PRIVATE_DBUS_PASS=true",source)
        self.assertIn('Path(f"/proc/{pid}/environ").read_bytes()',source)
        self.assertIn("host and guest and host!=guest",source)
        ci=(ROOT/".github/workflows/linux-verify.yml").read_text()
        self.assertIn("grep -q '^MELANIA_LABWC_REAL_PRIVATE_DBUS_PASS=true$'",ci)
        self.assertIn('request(f"CLOSE {ids[0]}")',source)
        self.assertIn("while files_ids():",source)
        self.assertIn("MELANIA_LABWC_REAL_TASKBAR_CLOSE_PASS=true",source)
        self.assertIn("grep -q '^MELANIA_LABWC_REAL_TASKBAR_CLOSE_PASS=true$'",ci)

    def test_xwayland_is_guest_scoped_and_real_client_is_required(self):
        self.assertIn('export MELANIA_HOST_X11_DISPLAY="${DISPLAY:-}"',SESSION)
        self.assertIn('"${DISPLAY:-}" == "$MELANIA_HOST_X11_DISPLAY"',SUPERVISOR)
        self.assertIn('unset DISPLAY',SUPERVISOR)
        self.assertIn('export GDK_BACKEND=wayland,x11',SUPERVISOR)
        self.assertIn('activation_vars+=(DISPLAY)',SUPERVISOR)
        smoke=(ROOT/"scripts/smoke-melania-labwc.sh").read_text()
        self.assertIn('guest.split(".")[0] != host.split(".")[0]',smoke)
        self.assertIn('subprocess.Popen(["xterm","-title",title',smoke)
        self.assertIn('while probe_ids() != [] or client.poll() is None:',smoke)
        x11=smoke.split("<<'PYX11'\n",1)[1].split("\nPYX11",1)[0]
        self.assertIn('if snapshot is None: return None',x11)
        self.assertIn('assert probe_ids() == []',x11)
        self.assertEqual(x11.count('request(f"CLOSE '),1)
        ci=(ROOT/".github/workflows/linux-verify.yml").read_text()
        for proof in ("MELANIA_LABWC_REAL_XWAYLAND_TOPLEVEL_PASS=true",
                      "MELANIA_LABWC_REAL_XWAYLAND_CLOSE_PASS=true"):
            self.assertIn(proof,smoke)
            self.assertIn("grep -q '^"+proof+"$'",ci)

    def test_installed_preview_uses_exact_dpkg_payload_and_real_launcher(self):
        smoke=(ROOT/"scripts/smoke-melania-labwc.sh").read_text()
        self.assertIn("ROOT=/usr/lib/melania-desktop-preview",smoke)
        self.assertIn("launch=(/usr/bin/melania-desktop-preview)",smoke)
        self.assertIn("package_commit_mismatch",smoke)
        self.assertIn('readlink -f "/proc/$panel_pid/exe"',smoke)
        self.assertIn("MELANIA_LABWC_INSTALLED_PACKAGE_SESSION_PASS=true",smoke)
        package=(ROOT/"scripts/package-labwc-deb.py").read_text()
        self.assertIn('"melania-notifyctl"',package)
        self.assertIn("labwc, wlrctl, xwayland",package)
        ci=(ROOT/".github/workflows/labwc-deb-preview.yml").read_text()
        self.assertIn("bash scripts/smoke-melania-labwc.sh --installed-preview",ci)
        self.assertIn("MELANIA_LABWC_INSTALLED_PACKAGE_SESSION_PASS=true",ci)
        self.assertIn("MELANIA_LABWC_REAL_XWAYLAND_CLOSE_PASS=true",ci)
        self.assertLess(ci.index("sudo apt-get install -y \"$deb\""),
                        ci.index("bash scripts/smoke-melania-labwc.sh --installed-preview"))
        self.assertLess(ci.index("bash scripts/smoke-melania-labwc.sh --installed-preview"),
                        ci.index("\n          sudo apt-get remove -y melania-desktop-preview"))

    def test_classic_context_and_remote_folder_contracts(self):
        desktop=(ROOT/"melania-desktop-surface/src/main.rs").read_text()
        files=(ROOT/"melania-files/src/main.rs").read_text()
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        self.assertIn("ApplicationFlags::HANDLES_COMMAND_LINE",files)
        self.assertIn("create_files_window(app,Some(requested))",files)
        self.assertIn('("Scrivania","DESKTOP","user-desktop")',panel)
        for label in ("Visualizza","Ordina per","Aggiorna","Incolla","Nuovo",
                      "Impostazioni schermo","Personalizza"):
            self.assertIn(label,desktop)
        self.assertIn("MELANIA_DESKTOP_CONTEXT_OPEN=true",desktop)
        self.assertIn("overlay.add_overlay(&context)",desktop)
        self.assertIn("create_new(true)",desktop)

    def test_desktop_click_dismisses_all_shell_overlays_without_closing_apps(self):
        desktop=(ROOT/"melania-desktop-surface/src/main.rs").read_text()
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        smoke=(ROOT/"scripts/smoke-melania-labwc.sh").read_text()
        self.assertIn('socket.send_to(b"CLOSE_OVERLAYS",&panel)',desktop)
        self.assertIn('widget.has_css_class("melania-desktop-icon")',desktop)
        self.assertIn('["2s","wlrctl","toplevel","minimize","state:unminimized"]',desktop)
        dismiss=panel.split('b"CLOSE_OVERLAYS" =>',1)[1].split('Ok(_)',1)[0]
        self.assertIn("hide_start_surface(&open)",dismiss)
        for name in ("quick","notifications","calendar"):
            self.assertIn(f"hide_popup_surface(&{name})",dismiss)
        self.assertIn('["xdotool","mousemove","900","30","click","1"]',smoke)
        self.assertIn('find("minimized") and not find("unminimized")',smoke)
        for path in (".github/workflows/mint22-labwc-deb.yml",
                     ".github/workflows/labwc-deb-preview.yml",
                     ".github/workflows/linux-verify.yml"):
            ci=(ROOT/path).read_text()
            self.assertIn("MELANIA_LABWC_REAL_DESKTOP_CLICK_PASS=true",ci)
            self.assertIn("MELANIA_LABWC_REAL_DESKTOP_RESTORE_PASS=true",ci)

    def test_precompiled_labwc_artifact_covers_launcher_binaries_and_assets(self):
        ci=(ROOT/".github/workflows/linux-verify.yml").read_text()
        prepare=ci.split("Prepare complete precompiled labwc checkout binaries",1)[1]
        prepare=prepare.split("name: melania-labwc-binaries-ubuntu26.04-x86_64",1)[0]
        names=SESSION.split("for name in melania-panel ",1)[1].split("; do",1)[0]
        for name in ("melania-panel "+names).split():
            self.assertIn(name,prepare)
        self.assertIn("sha256sum melania-* COMMIT > SHA256SUMS",prepare)
        self.assertIn("git rev-parse HEAD",prepare)
        for relative in ("melania-config/src/lib.rs",
                         "melania-desktop-surface/src/main.rs"):
            self.assertIn('var_os("MELANIA_ROOT")',(ROOT/relative).read_text())
        panel=(ROOT/"melania-panel/src/main.rs").read_text()
        self.assertIn("melania_config::bundled_icon_paths()",panel)
        self.assertIn('include_bytes!("../../branding/icons/approved/melania-start.svg")',panel)
    
    def test_labwc_shortcuts_and_isolated_config_are_well_formed(self):
        xml=ET.parse(ROOT/"integration/labwc/rc.xml").getroot()
        self.assertEqual(xml.tag,"labwc_config")
        shortcuts={k.attrib["key"]:k for k in xml.findall(".//keybind")}
        for name in ("W-space","W-e","W-i","W-Return","A-F4","A-Tab"):
            self.assertIn(name,shortcuts)
        self.assertEqual(shortcuts["W-space"].find(".//command").text,
                         "melania-labwc-hotkey")
        self.assertIn('MELANIA_NESTED_SESSION=1',SESSION)
        self.assertIn("MELANIA_ALLOW_HOST_POWER_ACTIONS=1",SESSION)
        self.assertIn('MELANIA_CONTROL_SOCKET="$XDG_RUNTIME_DIR/melania-labwc-$$.sock"',SESSION)

class NestedBusIsolation(unittest.TestCase):
    @unittest.skipIf(os.geteuid()==0,"session launcher refuses root")
    def test_nested_preview_never_inherits_host_bus(self):
        with tempfile.TemporaryDirectory() as temp:
            root=Path(temp)
            tools=root/"tools"
            tools.mkdir()
            runtime=root/"runtime"
            runtime.mkdir(mode=0o700)
            binaries=root/"bin"
            binaries.mkdir()
            def executable(path,source):
                path.write_text("#!/bin/sh\n"+source+"\n")
                path.chmod(0o755)
            for name in ("melania-panel","melania-desktop-surface","melania-files",
                         "melania-settings","melania-notifyd","melania-sessionctl",
                         "melania-autostart","melania-inputctl","melania-session-supervisor"):
                executable(binaries/name,"exit 0")
            for name in ("wlrctl","ldd"):
                executable(tools/name,"exit 0")
            executable(tools/"labwc","echo UNEXPECTED_COMPOSITOR_START; exit 99")
            executable(tools/"dbus-run-session",
                       'printf "NEW_PRIVATE_BUS:%s\\n" "$@"')
            env=dict(os.environ,PATH=str(tools)+":"+os.environ["PATH"],
                     XDG_RUNTIME_DIR=str(runtime),DISPLAY=":99",WAYLAND_DISPLAY="",
                     MELANIA_BIN_DIR=str(binaries),MELANIA_LAYER_LIB_DIR="",
                     DBUS_SESSION_BUS_ADDRESS="unix:path=/host-session-bus")
            launch=["bash",str(ROOT/"scripts/melania-labwc-session")]
            started=subprocess.run(launch+["--nested-test"],env=env,
                                   capture_output=True,text=True,timeout=10)
            self.assertEqual(started.returncode,0,started.stderr)
            self.assertIn("NEW_PRIVATE_BUS:--nested-in-bus",started.stdout)
            self.assertNotIn("UNEXPECTED_COMPOSITOR_START",started.stdout)
            env.pop("DBUS_SESSION_BUS_ADDRESS")
            blocked=subprocess.run(launch+["--nested-in-bus"],env=env,
                                   capture_output=True,text=True,timeout=10)
            self.assertEqual(blocked.returncode,78,blocked.stderr)
            self.assertIn("bus D-Bus della sessione non disponibile",blocked.stderr)
            self.assertNotIn("NEW_PRIVATE_BUS",blocked.stdout)


if __name__=="__main__":
    unittest.main()

