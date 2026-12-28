#!/usr/bin/env bash
# Read-only capability proof using the real isolated labwc preset, actual
# Wayland GTK toplevels and the production control adapter. No physical input,
# no synthetic gesture, no new compositor action or session setting.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
if [[ "${1:-}" != "--private-bus" ]]; then
  [[ $# -eq 0 ]] || exit 2
  exec dbus-run-session -- bash "$0" --private-bus
fi
[[ $# -eq 1 && -n "${DBUS_SESSION_BUS_ADDRESS:-}" && "$(id -u)" != 0 ]] || exit 2
for tool in labwc wlrctl wayland-info Xvfb python3 dbus-run-session; do
  command -v "$tool" >/dev/null || { echo "Missing test dependency: $tool" >&2; exit 3; }
done
mkdir -p "$ROOT/reports/workspace-labwc-capabilities"
report="$ROOT/reports/workspace-labwc-capabilities"
temp="$(mktemp -d -t melania-workspace-capability-XXXXXX)"
mkdir -m 700 "$temp/runtime" "$temp/config" "$temp/data" "$temp/cache" "$temp/home"
export XDG_RUNTIME_DIR="$temp/runtime" XDG_CONFIG_HOME="$temp/config"
export XDG_DATA_HOME="$temp/data" XDG_CACHE_HOME="$temp/cache" HOME="$temp/home"
export WLR_BACKENDS=x11 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe
export WLR_RENDERER_ALLOW_SOFTWARE=1 GDK_BACKEND=wayland
unset WAYLAND_DISPLAY DISPLAY LABWC_PID MELANIA_CONTROL_SOCKET
labwc_pid='' xvfb_pid='' adapter_pid='' client_pid=''
cleanup() {
  set +e
  for pid in "$client_pid" "$adapter_pid" "$labwc_pid" "$xvfb_pid"; do
    if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null; wait "$pid" 2>/dev/null; fi
  done
  for file in labwc.log client.log adapter.log xvfb.log; do
    [[ ! -f "$temp/$file" ]] || cp "$temp/$file" "$report/$file"
  done
  rm -rf "$temp"
}
trap cleanup EXIT

# This is the repository's exact nested/default preset, not a modified
# multi-workspace configuration. Labwc defaults to a single workspace.
python3 - "$ROOT/integration/labwc/rc.xml" <<'PY'
import sys, xml.etree.ElementTree as ET
root=ET.parse(sys.argv[1]).getroot()
assert root.find("desktops") is None, "Default preset now declares desktops; update the capability test"
PY
labwc --version 2>&1 | tee "$report/version.txt"
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp 3>"$temp/display" >"$temp/xvfb.log" 2>&1 &
xvfb_pid=$!
for _ in {1..100}; do
  [[ ! -s "$temp/display" ]] || break
  kill -0 "$xvfb_pid"
  sleep .1
done
[[ -s "$temp/display" ]]
export DISPLAY=":$(cat "$temp/display")"
# -C isolates the existing repository preset; there is no user session
# takeover, modification of real login, or daemon reading /dev/input.
labwc -C "$ROOT/integration/labwc" >"$temp/labwc.log" 2>&1 &
labwc_pid=$!
wayland_socket=''
for _ in {1..110}; do
  wayland_socket="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'wayland-*' -print -quit)"
  [[ -z "$wayland_socket" ]] || break
  kill -0 "$labwc_pid"
  sleep .1
done
[[ -n "$wayland_socket" && -S "$wayland_socket" ]]
export WAYLAND_DISPLAY="$(basename "$wayland_socket")"
unset DISPLAY
# This is actual Wayland registry evidence. A public pointer-gesture
# protocol is not a compositor-global workspace keybinding.
timeout 10 wayland-info >"$report/wayland-info.txt"
python3 - "$report/version.txt" "$report/wayland-info.txt" <<'PY' | tee "$report/protocols.txt"
import re,sys
version=open(sys.argv[1]).read()
registry=open(sys.argv[2]).read()
m=re.search(r"\b(\d+)\.(\d+)\.(\d+)\b",version)
assert m, "Could not determine actual Labwc version"
release=tuple(map(int,m.groups()))
workspace="ext_workspace_manager_v1" in registry
gestures="zwp_pointer_gestures_v1" in registry
assert "zwlr_foreign_toplevel_manager_v1" in registry, "Real production IPC backend not advertised"
if release < (0,8,3):
    assert not workspace, "Legacy backend unexpectedly advertises workspace management; re-evaluate documented boundary"
print("MELANIA_LABWC_VERSION="+ ".".join(map(str,release)))
print("MELANIA_LABWC_EXT_WORKSPACE_GLOBAL="+str(workspace).lower())
print("MELANIA_LABWC_POINTER_GESTURES_CLIENT_GLOBAL="+str(gestures).lower())
print("MELANIA_LABWC_DEFAULT_PRESET_WORKSPACE_COUNT=1")
print("MELANIA_LABWC_PHYSICAL_GESTURES_TESTED=false")
PY

cat >"$temp/clients.py" <<'PY'
import gi
gi.require_version("Gtk","4.0")
from gi.repository import Gtk, Gio, Gdk
app=Gtk.Application(application_id="org.melaniadesktop.WorkspaceProbe",flags=Gio.ApplicationFlags.NON_UNIQUE)
def activate(app):
    assert isinstance(Gdk.Display.get_default(), Gdk.Display)
    for name in ("Workspace Probe A","Workspace Probe B"):
        w=Gtk.ApplicationWindow(application=app,title=name)
        w.set_default_size(360,220)
        w.set_child(Gtk.Label(label=name))
        w.present()
app.connect("activate",activate)
app.run([])
PY
# System python carries the runner's distro GI bindings.
# GDK_BACKEND=wayland and absence of DISPLAY rule out X11 fallback.
/usr/bin/python3 "$temp/clients.py" >"$temp/client.log" 2>&1 &
client_pid=$!
socket_path="$XDG_RUNTIME_DIR/melania-workspace-capability.sock"
export LABWC_PID="$labwc_pid"
python3 "$ROOT/scripts/melania-labwc-control.py" --serve "$socket_path" >"$temp/adapter.log" 2>&1 &
adapter_pid=$!
for _ in {1..120}; do
  [[ ! -S "$socket_path" ]] || break
  kill -0 "$adapter_pid"
  sleep .1
done
[[ -S "$socket_path" ]]
python3 - "$socket_path" <<'PY' | tee "$report/ipc-proof.txt"
import socket, stat, subprocess, sys, time, urllib.parse
from pathlib import Path
ipc=Path(sys.argv[1])
assert stat.S_IMODE(ipc.stat().st_mode)==0o600
def request(command):
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
        s.settimeout(1.5)
        s.connect(str(ipc))
        s.sendall((command+"\n").encode("ascii"))
        s.shutdown(socket.SHUT_WR)
        result=bytearray()
        while True:
            chunk=s.recv(4096)
            if not chunk: break
            result.extend(chunk)
        return result.decode("ascii")
def windows():
    data=request("LIST")
    assert data.startswith("OK\n") and data.endswith("END\n"),data
    observed={}
    for line in data.splitlines():
        if line.startswith("WINDOW\t"):
            _,wid,_,_,title,app=line.split("\t")
            observed[urllib.parse.unquote(title)]=(wid,urllib.parse.unquote(app))
    return observed
def wait(predicate, label):
    end=time.monotonic()+12
    while time.monotonic()<end:
        try:
            v=predicate()
            if v:return v
        except (OSError,AssertionError,subprocess.TimeoutExpired,subprocess.CalledProcessError):
            pass
        time.sleep(.15)
    raise AssertionError(label)
def active(title):
    result=subprocess.run(["wlrctl","toplevel","list","state:active"],
                          capture_output=True,text=True,timeout=2,check=True)
    return title in result.stdout
names={"Workspace Probe A","Workspace Probe B"}
def both_windows():
    result=windows()
    return result if names <= result.keys() else None
initial=wait(both_windows,"Two actual Wayland GTK windows never appeared")
print("MELANIA_LABWC_REAL_NATIVE_TOPLEVELS="+str(len(names)),flush=True)
a,b=(initial[name][0] for name in sorted(names))
wait(lambda:request("ACTIVATE "+a)=="OK\nEND\n","Real focus action rejected")
wait(lambda:active("Workspace Probe A"),"Real selected toplevel did not gain focus")
assert request("STATUS")=="OK\nWORKSPACE\t1\nEND\n"
assert request("WORKSPACE 1")=="OK\nEND\n"
for command in ("WORKSPACE 2","WORKSPACE 4","SEND "+a+" 2","GESTURE BEGIN","GESTURE END","GESTURE CANCEL"):
    reply=request(command)
    assert reply.startswith("ERR\t") and reply.endswith("END\n"),(command,reply)
    assert request("STATUS")=="OK\nWORKSPACE\t1\nEND\n"
    print("MELANIA_LABWC_UNSUPPORTED_REQUEST_REJECTED="+command,flush=True)
# No claimed gesture delivery: unsupported control requests do not change
# active workspace or toplevel identity; actual focus/list still works.
after=wait(both_windows,"Real GTK windows vanished after rejection")
assert all(after[name]==initial[name] for name in names)
assert active("Workspace Probe A")
wait(lambda:request("ACTIVATE "+b)=="OK\nEND\n","Real focus action rejected after unsupported workspace request")
wait(lambda:active("Workspace Probe B"),"Real focus action not responsive after rejected commands")
print("MELANIA_LABWC_REAL_IPC_FOCUS_AND_WINDOW_STATE_UNCHANGED=true")
print("MELANIA_LABWC_WORKSPACE_CAPABILITY_PROOF=PASS")
PY
