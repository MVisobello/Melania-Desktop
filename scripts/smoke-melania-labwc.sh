#!/usr/bin/env bash
# Real Wayland shell smoke under a disposable Xvfb-hosted labwc.
# This is a NESTED integration test, not proof of bare-metal DRM/VT login.
set -euo pipefail
CHECKOUT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd -P)"
ROOT="$CHECKOUT"
REPORTS="$CHECKOUT/reports"
installed=0
case "${1:-}" in
  "") [[ $# -eq 0 ]] || exit 2 ;;
  --installed-preview)
    [[ $# -eq 1 ]] || exit 2
    installed=1
    ROOT=/usr/lib/melania-desktop-preview
    [[ -x /usr/bin/melania-desktop-preview && -f "$ROOT/COMMIT" ]] ||
      { echo "MELANIA_LABWC_SMOKE_BLOCKED=package_missing" >&2; exit 3; }
    [[ "$(dpkg-query -W -f='${Status}' melania-desktop-preview)" == "install ok installed" ]] ||
      { echo "MELANIA_LABWC_SMOKE_BLOCKED=package_not_installed" >&2; exit 3; }
    [[ "$(cat "$ROOT/COMMIT")" == "$(git -C "$CHECKOUT" rev-parse HEAD)" ]] ||
      { echo "MELANIA_LABWC_SMOKE_BLOCKED=package_commit_mismatch" >&2; exit 3; }
    ;;
  *) exit 2 ;;
esac
cd "$ROOT"
for tool in labwc wlrctl Xvfb dbus-run-session python3 scrot xterm xdotool xdg-user-dir; do
  command -v "$tool" >/dev/null || { echo "MELANIA_LABWC_SMOKE_BLOCKED=missing_$tool" >&2; exit 3; }
done
for bin in melania-panel melania-desktop-surface melania-files melania-settings melania-notifyd melania-sessionctl melania-autostart melania-inputctl melania-session-supervisor; do
  [[ -x "$ROOT/target/debug/$bin" ]] ||
    { echo "MELANIA_LABWC_SMOKE_BLOCKED=missing_$bin" >&2; exit 3; }
done
export MELANIA_BIN_DIR="$ROOT/target/debug"
if (( installed )); then
  # The installed tree belongs to dpkg; no staging or checkout binary fallback.
  launch=(/usr/bin/melania-desktop-preview)
else
  bash "$ROOT/scripts/melania-labwc-session" --stage >/dev/null
  launch=(bash "$ROOT/scripts/melania-labwc-session" --nested-test)
fi
python3 "$ROOT/scripts/stage-melania-labwc-session.py" --bin "$MELANIA_BIN_DIR" --verify
portal="$ROOT/target/melania-labwc-session/share/xdg-desktop-portal/melania-portals.conf"
[[ -f "$portal" ]] || { echo "MELANIA_LABWC_SMOKE_FAIL=portal_config_not_staged" >&2; exit 1; }
grep -q "^org.freedesktop.impl.portal.ScreenCast=wlr$" "$portal"
grep -q "^org.freedesktop.impl.portal.Screenshot=wlr$" "$portal"


temp="$(mktemp -d -t melania-labwc-ci-XXXXXX)"
mkdir -m 700 "$temp/runtime" "$temp/config" "$temp/data"
export XDG_RUNTIME_DIR="$temp/runtime"
export XDG_CONFIG_HOME="$temp/config"
export XDG_DATA_HOME="$temp/data"
# One actual desktop icon in an isolated XDG directory, never the runner home.
mkdir -m 700 "$temp/desktop"
printf 'XDG_DESKTOP_DIR="%s"\n' "$temp/desktop" >"$XDG_CONFIG_HOME/user-dirs.dirs"
printf 'melania desktop placement fixture\n' >"$temp/desktop/placement-probe.txt"
printf 'second placement fixture\n' >"$temp/desktop/second-probe.txt"
[[ "$(xdg-user-dir DESKTOP)" == "$temp/desktop" ]]
export MELANIA_LABWC_SMOKE_OPEN_FILES=1
export MELANIA_SMOKE_OPEN_START=1
export MELANIA_SMOKE_OUTSIDE_CLICK=1
export WLR_BACKENDS=x11
export LIBGL_ALWAYS_SOFTWARE=1
export GALLIUM_DRIVER=llvmpipe
export GSK_RENDERER=cairo
pid=''
xvfb_pid=''
socket_path=''
cleanup() {
  if [[ -n "$socket_path" && -S "$socket_path" ]]; then
    python3 - "$socket_path" <<'PY' || true
import socket,sys
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
    s.settimeout(.4)
    s.connect(sys.argv[1])
    s.sendall(b"QUIT\n")
    s.shutdown(socket.SHUT_WR)
    s.recv(256)
PY
  fi
  if [[ -n "$pid" ]]; then
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
  fi
  if [[ -n "$xvfb_pid" ]]; then
    kill "$xvfb_pid" 2>/dev/null || true
    wait "$xvfb_pid" 2>/dev/null || true
  fi
  mkdir -p "$REPORTS"
  cp "$temp/session.log" "$REPORTS/melania-labwc-session.log" 2>/dev/null || true
  rm -rf "$temp"
}
trap cleanup EXIT

# Share one disposable Xvfb display with the real nested labwc process
# and scrot; xvfb-run otherwise hides DISPLAY in its own subprocess.
Xvfb -displayfd 3 -screen 0 1280x800x24 -nolisten tcp \
  3>"$temp/display-number" >"$temp/xvfb.log" 2>&1 &
xvfb_pid=$!
display_ready=0
for _ in {1..80}; do
  if [[ -s "$temp/display-number" ]]; then
    display_ready=1
    break
  fi
  kill -0 "$xvfb_pid" 2>/dev/null || break
  sleep .1
done
if (( ! display_ready )); then
  cat "$temp/xvfb.log" >&2 || true
  echo "MELANIA_LABWC_SMOKE_FAIL=isolated_Xvfb_not_ready" >&2
  exit 1
fi
export DISPLAY=":$(cat "$temp/display-number")"
# Emulate launching from Cinnamon: the caller has a genuine existing
# session bus. Keep its address in the private CI directory for comparison.
dbus-run-session -- bash -c '
  printf "%s\n" "$DBUS_SESSION_BUS_ADDRESS" > "$1"
  shift
  exec "$@"
' melania-host-bus "$temp/host-bus" "${launch[@]}" \
  >"$temp/session.log" 2>&1 &
pid=$!

for _ in {1..140}; do
  if ! kill -0 "$pid" 2>/dev/null; then
    cat "$temp/session.log" >&2
    echo "MELANIA_LABWC_SMOKE_FAIL=session_exited_early" >&2
    exit 1
  fi
  socket_path="$(find "$temp/runtime" -maxdepth 1 -type s \
    -name 'melania-labwc-*.sock' ! -name '*.start.sock' -print -quit)"
  [[ -z "$socket_path" ]] || break
  sleep .1
done
[[ -n "$socket_path" ]] || {
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=missing_private_panel_adapter" >&2
  exit 1
}
# The adapter binds before the supervisor starts both GTK layers.
# Waiting only for the socket is not evidence of an initialized shell.
shell_ready=0
for _ in {1..110}; do
  if grep -q 'MELANIA_LABWC_SHELL_STARTED=true' "$temp/session.log"; then
    shell_ready=1
    break
  fi
  kill -0 "$pid" 2>/dev/null || break
  sleep .1
done
if (( ! shell_ready )); then
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=no_shell_processes" >&2
  exit 1
fi
echo "MELANIA_LABWC_REAL_WAYLAND_SHELL_PROCESSES=true"

window_seen=0
for _ in {1..85}; do
  if python3 - "$socket_path" <<'PY'
import socket,sys
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
    s.settimeout(.7)
    s.connect(sys.argv[1])
    s.sendall(b"LIST\n")
    s.shutdown(socket.SHUT_WR)
    data=bytearray()
    while b"END\n" not in data:
        block=s.recv(4096)
        if not block: break
        data.extend(block)
    raw=data.decode("ascii")
    assert raw.startswith("OK\n"),raw
    assert raw.endswith("END\n"),raw
    assert "WINDOW\t" in raw,raw
    assert "org.melaniadesktop.Files" in raw or "melania-files" in raw.lower(),raw
PY
  then
    window_seen=1
    break
  fi
  kill -0 "$pid" 2>/dev/null || break
  sleep .15
done
if (( ! window_seen )); then
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=no_real_Wayland_Files_window_in_taskbar" >&2
  exit 1
fi
echo "MELANIA_LABWC_REAL_WAYLAND_TOPLEVEL_IN_TASKBAR=true"

hotkey_path="${socket_path%.sock}.start.sock"
start_ready=0
for _ in {1..35}; do
  [[ -S "$hotkey_path" ]] && { start_ready=1; break; }
  sleep .1
done
(( start_ready )) || { echo "MELANIA_LABWC_SMOKE_FAIL=no_Start_hotkey_listener" >&2; exit 1; }
# This CI run explicitly starts the panel with MELANIA_SMOKE_OPEN_START=1.
# The first real datagram therefore CLOSES an already-open Start. Verify a
# second datagram reopens it instead of incorrectly expecting open=true after
# just one toggle. The log must demonstrate both real transitions.
MELANIA_CONTROL_SOCKET="$socket_path" \
  python3 "$ROOT/scripts/melania-labwc-control.py" --toggle-start
for _ in {1..50}; do
  if grep -q 'MELANIA_START_IPC toggled open=false' "$temp/session.log"; then break; fi
  sleep .1
done
if ! grep -q 'MELANIA_START_IPC toggled open=false' "$temp/session.log"; then
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=Start_did_not_close" >&2
  exit 1
fi
MELANIA_CONTROL_SOCKET="$socket_path" \
  python3 "$ROOT/scripts/melania-labwc-control.py" --toggle-start
for _ in {1..50}; do
  if grep -q 'MELANIA_START_IPC toggled open=true' "$temp/session.log"; then break; fi
  sleep .1
done
if ! grep -q 'MELANIA_START_IPC toggled open=true' "$temp/session.log"; then
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=Start_did_not_reopen" >&2
  exit 1
fi
echo "MELANIA_LABWC_REAL_START_TOGGLE=true"

# Real pixels captured from Xvfb hosting the actual nested labwc/Wayland
# session, after the GTK Start overlay and Melania Files have been mapped.
mkdir -p "$REPORTS"
screenshot="$REPORTS/melania-labwc-live-session.png"
rm -f "$screenshot"
sleep .35
scrot "$screenshot"
python3 - "$screenshot" <<'PYSHOT'
from PIL import Image
from pathlib import Path
import sys
path=Path(sys.argv[1])
assert path.is_file() and path.stat().st_size>3000
image=Image.open(path).convert("RGB")
assert image.width>=1024 and image.height>=720, image.size
sample=image.resize((256,160))
assert len(sample.getcolors(256*160) or [])>80, "display is blank or nearly monochrome"
print("MELANIA_LABWC_REAL_SESSION_SCREENSHOT=" + str(path))
print("MELANIA_LABWC_REAL_PIXELS_VERIFIED=true")
# On the fixed 1280x800 Xvfb display, Start's first rows occupy these
# known areas. Require actual high-contrast COLOR pixels, not an empty white
# symbolic glyph drawn over the nearly white Windows 7-style Start column.
def colorful_pixels(box):
    count=0
    for r,g,b in image.crop(box).getdata():
        if max(r,g,b)>125 and max(r,g,b)-min(r,g,b)>46:
            count+=1
    return count

files_pixels=colorful_pixels((39,201,77,240))
settings_pixels=colorful_pixels((39,239,77,275))
assert files_pixels>=18, ("Melania Files Start icon invisible",files_pixels)
assert settings_pixels>=18, ("Melania Settings Start icon invisible",settings_pixels)
# The live Files taskbar icon must no longer be a near-black glyph.
running_pixels=colorful_pixels((145,720,187,760))
assert running_pixels>=15, ("Running Files taskbar icon too dark",running_pixels)
print(f"MELANIA_LABWC_START_FILES_ICON_COLOR_PIXELS={files_pixels}")
print(f"MELANIA_LABWC_START_SETTINGS_ICON_COLOR_PIXELS={settings_pixels}")
print(f"MELANIA_LABWC_RUNNING_ICON_COLOR_PIXELS={running_pixels}")
print("MELANIA_LABWC_ICON_VISIBILITY_PASS=true")
PYSHOT

# Simulate a transient crash of ONLY the panel started by this isolated
# Melania supervisor. The compositor, desktop and user applications must
# survive; the Rust supervisor must recover the panel without reboot/logout.
panel_pid="$(sed -n 's/^MELANIA_LABWC_SERVICE_STARTED=panel pid=//p' "$temp/session.log" | head -n 1)"
[[ "$panel_pid" =~ ^[0-9]+$ && "$panel_pid" -gt 1 &&
   -r "/proc/$panel_pid/comm" &&
   "$(cat "/proc/$panel_pid/comm")" == "melania-panel" ]] ||
  { echo "MELANIA_LABWC_SMOKE_FAIL=panel_crash_target_invalid" >&2; exit 1; }
if (( installed )); then
  [[ "$(readlink -f "/proc/$panel_pid/exe")" == "$ROOT/target/debug/melania-panel" ]] ||
    { echo "MELANIA_LABWC_SMOKE_FAIL=not_installed_panel" >&2; exit 1; }
  [[ -x "$ROOT/target/debug/melania-notifyctl" ]] ||
    { echo "MELANIA_LABWC_SMOKE_FAIL=missing_installed_notification_client" >&2; exit 1; }
fi
# Check the actual running GTK panel, not just an environment mock or
# the fact that dbus-run-session was invoked. Do not print bus addresses.
python3 - "$panel_pid" "$temp/host-bus" <<'PYBUS'
from pathlib import Path
import sys
pid=int(sys.argv[1])
host=Path(sys.argv[2]).read_bytes().strip()
env=dict(item.split(b"=",1) for item in
         Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
         if b"=" in item)
guest=env.get(b"DBUS_SESSION_BUS_ADDRESS",b"")
assert host and guest and host!=guest, "Melania panel inherited the host D-Bus"
assert env.get(b"MELANIA_NESTED_SESSION")==b"1", "panel not in nested session"
print("MELANIA_LABWC_REAL_PRIVATE_DBUS_PASS=true")
PYBUS
# A genuine pointer click on empty wallpaper must dismiss Start and
# minimize, not destroy, the real Files window. Do not send a fake close IPC.
python3 - "$panel_pid" "$temp/session.log" "$temp" <<'PYDESKTOP'
from pathlib import Path
import os, subprocess, sys, time
pid, log, temporary = sys.argv[1:]
env = dict(item.split(b"=", 1) for item in
           Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
           if b"=" in item)
guest = {os.fsdecode(k): os.fsdecode(v) for k,v in env.items()}
def find(state):
    result = subprocess.run(["wlrctl","toplevel","find",f"state:{state}"],
                            env=guest,timeout=2,capture_output=True)
    return result.returncode == 0
assert find("unminimized"), "no visible normal window before click"
# The host Xvfb is 1280x800 but labwc 0.7.1 can use a 1024x768
# nested output. The top strip at (900,30) is visible wallpaper on both.
subprocess.run(["xdotool","mousemove","900","30","click","1"],check=True,timeout=3)
deadline=time.monotonic()+8
while True:
    dismissed="MELANIA_OUTSIDE_CLICK_DISMISSED previously_open=true now_open=false" in Path(log).read_text(errors="replace")
    if dismissed and find("minimized") and not find("unminimized"):
        break
    assert time.monotonic()<deadline, "desktop click did not dismiss and minimize"
    time.sleep(.15)
print("MELANIA_LABWC_REAL_DESKTOP_CLICK_PASS=true",flush=True)
subprocess.run(["xdotool","mousemove","900","30","click","3"],check=True,timeout=3)
deadline=time.monotonic()+5
while "MELANIA_DESKTOP_CONTEXT_OPEN=true" not in Path(log).read_text(errors="replace"):
    assert time.monotonic()<deadline, "real right click did not open desktop menu"
    time.sleep(.15)
print("MELANIA_LABWC_REAL_DESKTOP_CONTEXT_PASS=true",flush=True)
# Dismiss the desktop menu on a different exposed background position.
subprocess.run(["xdotool","mousemove","600","30","click","1"],check=True,timeout=3)
# Real pointer drag from the first isolated icon to exposed desktop.
# The resulting persisted coordinates must change; no filesystem copy allowed.
fixture=Path(temporary)/"desktop"
subprocess.run(["xdotool","mousemove","65","65","mousedown","1","sleep","0.2",
                "mousemove","100","90","sleep","0.2","mousemove","740","200",
                "sleep","0.4","mouseup","1"],check=True,timeout=4)
deadline=time.monotonic()+6
while True:
    paths=list((Path(temporary)/"config").rglob("desktop-icon-positions"))
    if paths:
        entries=paths[0].read_text().splitlines()
        expected="placement-probe.txt".encode().hex()
        row=next((line.split() for line in entries if line.startswith(expected+" ")),None)
        if row and 560<int(row[1])<760 and 60<int(row[2])<240:
            break
    assert time.monotonic()<deadline, "desktop icon drag did not persist its new coordinates"
    time.sleep(.15)
assert sorted(p.name for p in fixture.iterdir())==["placement-probe.txt","second-probe.txt"],"desktop rearrangement copied or removed files"
assert (fixture/"placement-probe.txt").read_text()=="melania desktop placement fixture\n"
print("MELANIA_LABWC_REAL_ICON_PLACEMENT_PASS=true",flush=True)
def positions():
    return {bytes.fromhex(n).decode():(int(x),int(y)) for n,x,y in
            (line.split() for line in paths[0].read_text().splitlines())}
before=positions()
# Select both actual icons, then drag the second one. The two icons must
# move by exactly the same nonzero vector, preserving their relative offset.
first=before["placement-probe.txt"]
second=before["second-probe.txt"]
# Read the actual allocated GTK centers, not a guessed Fixed position:
# child_position includes the layout transform and does not equal a hitbox.
deadline=time.monotonic()+5
while True:
    centers={}
    for line in Path(log).read_text().splitlines():
        if line.startswith("MELANIA_ICON_CENTER "):
            _,name,x,y=line.split()
            centers[name]=(int(x),int(y))
    if len(centers)==2: break
    assert time.monotonic()<deadline, "missing actual icon hitboxes"
    time.sleep(.1)
fx,fy=centers["placement-probe.txt"]
sx,sy=centers["second-probe.txt"]
subprocess.run(["xdotool","mousemove",str(fx),str(fy),"click","1",
                "keydown","Control_L","mousemove",str(sx),str(sy),"click","1",
                "keyup","Control_L","sleep","0.85",
                "mousedown","1","sleep","0.2","mousemove",str(sx+25),str(sy+25),
                "sleep","0.2","mousemove",str(sx+100),str(sy+150),
                "sleep","0.4","mouseup","1"],check=True,timeout=5)
deadline=time.monotonic()+6
while True:
    after=positions()
    vectors=[tuple(a-b for a,b in zip(after[name],before[name])) for name in before]
    if len(vectors)==2 and vectors[0]==vectors[1] and vectors[0]!=(0,0):
        break
    assert time.monotonic()<deadline, f"multi-icon drag did not preserve relative arrangement: before={before!r}, after={after!r}, vectors={vectors!r}"
    time.sleep(.15)
assert sorted(p.name for p in fixture.iterdir())==["placement-probe.txt","second-probe.txt"]
assert (fixture/"second-probe.txt").read_text()=="second placement fixture\n"
print("MELANIA_LABWC_REAL_GROUP_PLACEMENT_PASS=true",flush=True)
# Restore the same surviving Wayland window for the remaining close tests.
subprocess.run(["wlrctl","toplevel","focus","state:minimized"],env=guest,check=True,timeout=3)
deadline=time.monotonic()+5
while not find("unminimized"):
    assert time.monotonic()<deadline, "minimized application could not be restored"
    time.sleep(.15)
print("MELANIA_LABWC_REAL_DESKTOP_RESTORE_PASS=true",flush=True)
PYDESKTOP
# Remote command-line request must open the requested folder in an existing
# Files process, instead of rejecting argv or reusing its original home path.
python3 - "$panel_pid" "$socket_path" "$temp" <<'PYFOLDERS'
from pathlib import Path
import os, socket, subprocess, sys, time
pid, control, temporary = sys.argv[1:]
raw=Path(f"/proc/{pid}/environ").read_bytes()
env={os.fsdecode(k):os.fsdecode(v) for k,v in
     (item.split(b"=",1) for item in raw.split(b"\0") if b"=" in item)}
folder=Path(temporary)/"Melania-Start-Folder-Probe"
folder.mkdir()
def request(command):
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
        conn.settimeout(1.5)
        conn.connect(control)
        conn.sendall((command+"\n").encode())
        conn.shutdown(socket.SHUT_WR)
        result=bytearray()
        while not result.endswith(b"END\n"):
            chunk=conn.recv(4096)
            if not chunk: break
            result.extend(chunk)
        assert result.startswith(b"OK\n") and result.endswith(b"END\n"),result
        return result.decode("ascii")
def ids():
    return [int(row.split("\t")[1]) for row in request("LIST").splitlines()
            if row.startswith("WINDOW\t") and folder.name in row.split("\t")[4]]
subprocess.run(["melania-files",str(folder)],env=env,check=True,timeout=8)
deadline=time.monotonic()+8
while not ids():
    assert time.monotonic()<deadline,"requested folder did not map"
    time.sleep(.15)
assert len(ids())==1
request(f"CLOSE {ids()[0]}")
deadline=time.monotonic()+5
while ids():
    assert time.monotonic()<deadline,"folder probe did not close"
    time.sleep(.15)
print("MELANIA_LABWC_REAL_START_FOLDER_PASS=true",flush=True)
PYFOLDERS
# Prove a real X11 client is on the guest display, listed through the same
# taskbar IPC as Wayland clients, and actually disappears after CLOSE.
python3 - "$panel_pid" "$socket_path" "$DISPLAY" <<'PYX11'
from pathlib import Path
import os, re, socket, subprocess, sys, time
pid, control, host = sys.argv[1:]
env = dict(item.split(b"=", 1) for item in
           Path(f"/proc/{pid}/environ").read_bytes().split(b"\0")
           if b"=" in item)
guest = os.fsdecode(env.get(b"DISPLAY", b""))
assert re.fullmatch(r":[0-9]+(?:\.0)?", guest), "no local session XWayland display"
assert guest.split(".")[0] != host.split(".")[0], "host X11 display leaked"
assert env.get(b"GDK_BACKEND") == b"wayland,x11", "GTK fallback not enabled"
assert b"WAYLAND_DISPLAY" in env, "missing guest Wayland display"
client_env = {os.fsdecode(k): os.fsdecode(v) for k,v in env.items()}
title = f"Melania-X11-Probe-{os.getpid()}"
def request(command):
    with socket.socket(socket.AF_UNIX, socket.SOCK_STREAM) as conn:
        conn.settimeout(1.5)
        conn.connect(control)
        conn.sendall((command+"\n").encode("ascii"))
        conn.shutdown(socket.SHUT_WR)
        response=bytearray()
        while not response.endswith(b"END\n"):
            chunk=conn.recv(4096)
            if not chunk: break
            response.extend(chunk)
            assert len(response)<=128*1024,"oversized taskbar reply"
        assert response.startswith(b"OK\n") and response.endswith(b"END\n"), response
        return response.decode("ascii")
def probe_ids():
    result=[]
    for row in request("LIST").splitlines():
        fields=row.split("\t")
        if len(fields)==6 and fields[0]=="WINDOW" and fields[4]==title:
            result.append(int(fields[1]))
    return result
assert not probe_ids(), "unexpected pre-existing probe window"
client=subprocess.Popen(["xterm","-title",title,"-name","melania-x11-probe","-e","sleep","60"],
                        env=client_env,stdout=subprocess.DEVNULL,stderr=subprocess.DEVNULL)
try:
    deadline=time.monotonic()+12
    while True:
        ids=probe_ids()
        if ids: break
        assert client.poll() is None, "X11 client exited before mapping"
        assert time.monotonic()<deadline, "X11 window missing from Melania taskbar"
        time.sleep(.15)
    assert len(ids)==1, ids
    print("MELANIA_LABWC_REAL_XWAYLAND_TOPLEVEL_PASS=true",flush=True)
    request(f"CLOSE {ids[0]}")
    deadline=time.monotonic()+8
    while probe_ids() or client.poll() is None:
        assert time.monotonic()<deadline, "X11 client did not close"
        time.sleep(.15)
    print("MELANIA_LABWC_REAL_XWAYLAND_CLOSE_PASS=true",flush=True)
finally:
    if client.poll() is None:
        client.terminate()
        try: client.wait(timeout=2)
        except subprocess.TimeoutExpired:
            client.kill()
            client.wait(timeout=2)
PYX11
kill -TERM "$panel_pid"
recovery=0
for _ in {1..95}; do
  if grep -q '^MELANIA_LABWC_COMPONENT_RECOVERED=panel$' "$temp/session.log"; then
    recovery=1
    break
  fi
  kill -0 "$pid" 2>/dev/null || break
  sleep .1
done
(( recovery )) || { cat "$temp/session.log" >&2;
  echo "MELANIA_LABWC_SMOKE_FAIL=panel_not_recovered" >&2; exit 1; }
[[ -S "$socket_path" ]] || { echo "MELANIA_LABWC_SMOKE_FAIL=control_lost_after_panel_crash" >&2; exit 1; }
kill -0 "$pid" || { echo "MELANIA_LABWC_SMOKE_FAIL=session_exited_on_panel_crash" >&2; exit 1; }
echo "MELANIA_LABWC_REAL_PANEL_CRASH_RECOVERY_PASS=true"

# Exercise the same private taskbar protocol against an actual GTK Files
# toplevel. An OK reply alone is not proof: require the window to disappear
# from the live foreign-toplevel list, while the desktop stays up.
python3 - "$socket_path" <<'PYTASKBAR'
import socket, sys, time
path=sys.argv[1]
def request(command):
    with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as conn:
        conn.settimeout(1.5)
        conn.connect(path)
        conn.sendall((command+"\n").encode("ascii"))
        conn.shutdown(socket.SHUT_WR)
        response=bytearray()
        while not response.endswith(b"END\n"):
            chunk=conn.recv(4096)
            if not chunk:
                break
            response.extend(chunk)
            assert len(response)<=128*1024,"oversized taskbar reply"
        assert response.startswith(b"OK\n") and response.endswith(b"END\n"),response
        return response.decode("ascii")
def files_ids():
    result=[]
    for row in request("LIST").splitlines():
        fields=row.split("\t")
        if len(fields)==6 and fields[0]=="WINDOW" and fields[5].lower() in (
                "org.melaniadesktop.files","melania-files"):
            result.append(int(fields[1]))
    return result
ids=files_ids()
assert len(ids)==1,("expected exactly one real Files window",ids)
request(f"CLOSE {ids[0]}")
deadline=time.monotonic()+8
while files_ids():
    assert time.monotonic()<deadline,"real Files window did not close"
    time.sleep(.15)
print("MELANIA_LABWC_REAL_TASKBAR_CLOSE_PASS=true")
PYTASKBAR
kill -0 "$pid" || { echo "MELANIA_LABWC_SMOKE_FAIL=session_exited_on_window_close" >&2; exit 1; }

python3 - "$socket_path" <<'PY'
import socket,sys
with socket.socket(socket.AF_UNIX,socket.SOCK_STREAM) as s:
    s.settimeout(.7)
    s.connect(sys.argv[1])
    s.sendall(b"QUIT\n")
    s.shutdown(socket.SHUT_WR)
    assert s.recv(100)==b"OK\nEND\n"
PY
for _ in {1..80}; do
  if ! kill -0 "$pid" 2>/dev/null; then break; fi
  sleep .1
done
if kill -0 "$pid" 2>/dev/null; then
  echo "MELANIA_LABWC_SMOKE_FAIL=logout_did_not_terminate_session" >&2
  exit 1
fi
wait "$pid" || {
  cat "$temp/session.log" >&2
  echo "MELANIA_LABWC_SMOKE_FAIL=labwc_exit_failed" >&2
  exit 1
}
pid=''
socket_path=''
echo "MELANIA_LABWC_REAL_LOGOUT_PASS=true"
if (( installed )); then
  echo "MELANIA_LABWC_INSTALLED_PACKAGE_SESSION_PASS=true"
fi
echo "MELANIA_LABWC_REAL_NESTED_SESSION_PASS=true"
