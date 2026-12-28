#!/usr/bin/env bash
# Synthetic relative swipe samples into an explicitly fixture-only build.
# The two coloured windows are actual GTK/Wayland clients. Assertions compare
# real compositor pixels and shell focus/status; no physical input is claimed.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"
BIN="$ROOT/target/debug"
OUT="$ROOT/reports/workspace-gesture-preview"
mkdir -p "$OUT"
tmp="$(mktemp -d)"
compositor='' a='' b=''
cleanup(){
    for pid in "$a" "$b" "$compositor";do
        if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null || true;wait "$pid" 2>/dev/null || true;fi
    done
    cat "$OUT/compositor.log" 2>/dev/null || true
    rm -rf "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/runtime" XDG_CONFIG_HOME="$tmp/config"
export XDG_DATA_HOME="$tmp/data" XDG_STATE_HOME="$tmp/state"
mkdir -m 700 -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
printf 'workspace_count=4\n' >"$XDG_CONFIG_HOME/melania/settings.conf"
export GDK_BACKEND=wayland MELANIA_WORKSPACE_GESTURE_FIXTURE=YES_DISPOSABLE_XVFB
export MELANIA_NESTED_SCALE_120=120
"$BIN/melania-compositor" >"$OUT/compositor.log" 2>&1 & compositor=$!
for _ in $(seq 1 120);do
    kill -0 "$compositor"
    WAYLAND_DISPLAY="$(sed -n 's/^Melania nested Wayland ready: WAYLAND_DISPLAY=//p' "$OUT/compositor.log" |head -n1)"
    [[ -n "$WAYLAND_DISPLAY" && -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY" ]] && break
    sleep .15
done
export WAYLAND_DISPLAY
test -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
MELANIA_CONTROL_SOCKET="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*-control.sock' -print -quit)"
export MELANIA_CONTROL_SOCKET
test -S "$MELANIA_CONTROL_SOCKET"
fixture="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*-workspace-gesture-fixture.sock' -print -quit)"
test -S "$fixture"
test "$(stat -c '%a' "$fixture")" = 600
cat > "$tmp/window.py" <<'PY'
import gi,sys
gi.require_version("Gtk","4.0")
from gi.repository import Gtk,Gdk
letter,color=sys.argv[1:]
app=Gtk.Application(application_id=f"org.melaniadesktop.GestureProof{letter}")
def activate(app):
    window=Gtk.ApplicationWindow(application=app,title=f"Workspace Proof {letter}")
    window.set_decorated(False)
    window.set_default_size(1120,620)
    css=Gtk.CssProvider()
    css.load_from_data(f".proof {{background-color: {color};}}".encode())
    Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(),css,Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    box=Gtk.Box()
    box.add_css_class("proof")
    window.set_child(box)
    window.present()
app.connect("activate",activate)
app.run([])
PY
window_id(){
    local letter="$1" id=""
    for _ in $(seq 1 80);do
        id="$("$BIN/melania-winctl" list |awk -F '\t' -v title="Workspace Proof $letter" 'index($4,title){print $1;exit}')"
        [[ "$id" =~ ^[0-9]+$ ]] && break
        sleep .15
    done
    [[ "$id" =~ ^[0-9]+$ ]]
    printf '%s\n' "$id"
}
workspace(){
    "$BIN/melania-winctl" status |grep -Fqx "Spazio attivo: $1"
}
focused(){
    "$BIN/melania-winctl" list |awk -F '\t' -v id="$1" '$1==id && $2=="attiva"{found=1} END{exit !found}'
}
capture(){
    sleep .45
    scrot -z -o "$OUT/$1.png"
}
send(){
    python3 - "$fixture" "$*" <<'PY'
import socket,sys
with socket.socket(socket.AF_UNIX,socket.SOCK_DGRAM) as sock:
    sock.sendto(sys.argv[2].encode(),sys.argv[1])
PY
}
workspace 1
/usr/bin/python3 "$tmp/window.py" A '#ee1925' >"$OUT/red.log" 2>&1 & a=$!
aid="$(window_id A)"
"$BIN/melania-winctl" activate "$aid"
capture before-red
"$BIN/melania-winctl" workspace 2
workspace 2
/usr/bin/python3 "$tmp/window.py" B '#1934ee' >"$OUT/blue.log" 2>&1 & b=$!
bid="$(window_id B)"
"$BIN/melania-winctl" activate "$bid"
capture before-blue
"$BIN/melania-winctl" workspace 1
workspace 1
focused "$aid"
# Config <fingers> actual <fingers> travel threshold reverse reduce_motion.
send BEGIN 3 3 400 0.35 0 0
send DELTA -100 0
capture quarter
workspace 1
focused "$aid"
send DELTA -100 0
capture half
workspace 1
focused "$aid"
send CANCEL
capture cancelled
workspace 1
focused "$aid"
send BEGIN 3 3 400 0.35 0 0
send DELTA -80 0
send END
capture below-threshold
workspace 1
focused "$aid"
send BEGIN 3 3 400 0.35 0 0
send DELTA -200 0
send END
capture committed
workspace 2
focused "$bid"
# Reduced motion and configurable four-finger recognition leave the current
# pixels stationary during a successful reverse-direction workspace gesture.
send BEGIN 4 3 400 0.35 1 1
send DELTA -200 0
send END
capture wrong-fingers
workspace 2
focused "$bid"
send BEGIN 4 4 400 0.35 1 1
send DELTA -200 0
capture reduced-motion
workspace 2
focused "$bid"
send END
capture reduced-committed
workspace 1
focused "$aid"
python3 - "$OUT" <<'PY'
from pathlib import Path
from PIL import Image
import sys
root=Path(sys.argv[1])
def extent(name,color):
    im=Image.open(root/(name+".png")).convert("RGB")
    assert im.size==(1280,800),im.size
    points=[]
    for y in range(240,440,4):
        for x in range(0,1280,2):
            r,g,b=im.getpixel((x,y))
            if (r>180 and r>g*3 and r>b*3) if color=="red" else (b>180 and b>r*3 and b>g*3):
                points.append(x)
    return (len(points),min(points),max(points)) if points else (0,-1,-1)
def none(name,color):
    v=extent(name,color)
    assert v[0]==0,(name,color,v)
def similar(name,reference,color):
    a=extent(name,color);b=extent(reference,color)
    assert abs(a[1]-b[1])<=4 and abs(a[2]-b[2])<=4,(name,color,a,b)
a=extent("before-red","red");b=extent("before-blue","blue")
assert a[0]>10000 and b[0]>10000,(a,b)
none("before-red","blue");none("before-blue","red")
# A quarter of 1280 px is 320; a half is 640. Check both actual moving
# edges, not just colours somewhere in the screenshot.
for name,shift in [("quarter",320),("half",640)]:
    red=extent(name,"red");blue=extent(name,"blue")
    assert red[0]>500 and blue[0]>500,(name,red,blue)
    assert abs(red[2]-(a[2]-shift))<=6,(name,red,a,shift)
    assert abs(blue[1]-(b[1]+1280-shift))<=6,(name,blue,b,shift)
for name in ["cancelled","below-threshold","reduced-committed"]:
    similar(name,"before-red","red");none(name,"blue")
for name in ["committed","wrong-fingers","reduced-motion"]:
    similar(name,"before-blue","blue");none(name,"red")
print("MELANIA_WORKSPACE_SYNTHETIC_RENDERER_PIXELS=PASS")
PY
