#!/usr/bin/env bash
# Real nested labwc compositor, one real Wayland GTK fixture, the shipped
# Melania Screenshot GTK UI, real screencopy pixels + actual crop/clipboard/save.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd -P)"
out="$ROOT/reports/screenshot-tool"
mkdir -p "$out"
tmp="$(mktemp -d)"
pid=''
cleanup(){
  if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true;fi
  cp "$tmp/session.log" "$out/session.log" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
trap 'rc=$?; echo "Screenshot integration failed at line $LINENO (rc=$rc): $BASH_COMMAND" >&2; scrot -o "$out/failure.png" 2>/dev/null || true' ERR
set -x
mkdir -m 700 "$tmp/runtime" "$tmp/config" "$tmp/data" "$tmp/home"
export HOME="$tmp/home"
export XDG_RUNTIME_DIR="$tmp/runtime" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
export MELANIA_EXTERNAL_COMPOSITOR=labwc MELANIA_NESTED_SESSION=1 XDG_SESSION_TYPE=wayland
export WLR_BACKENDS=x11 LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe GSK_RENDERER=cairo GTK_A11Y=none GDK_BACKEND=wayland
export PATH="$ROOT/target/debug:$PATH"
test -x "$ROOT/target/debug/melania-panel"
for tool in labwc grim wl-paste slurp xdotool scrot wlrctl;do command -v "$tool" >/dev/null;done
# This is a genuine GTK Wayland toplevel, not a synthesized screenshot.
cat >"$tmp/fixture.py" <<'PY'
import gi
gi.require_version("Gtk","4.0")
from gi.repository import Gtk,Gdk
app=Gtk.Application(application_id="org.melaniadesktop.ScreenshotFixture")
def build(app):
    w=Gtk.ApplicationWindow(application=app,title="Verifica cattura Melania")
    css=Gtk.CssProvider()
    css.load_from_data(b".sampleleft{background-color:#de3e38;} .sampleright{background-color:#1d9e78;}")
    Gtk.StyleContext.add_provider_for_display(Gdk.Display.get_default(),css,Gtk.STYLE_PROVIDER_PRIORITY_APPLICATION)
    row=Gtk.Box(orientation=Gtk.Orientation.HORIZONTAL,homogeneous=True)
    for cls in ["sampleleft","sampleright"]:
        box=Gtk.Box();box.add_css_class(cls);box.set_hexpand(True);box.set_vexpand(True);row.append(box)
    w.set_child(row);w.fullscreen();w.present()
app.connect("activate",build)
app.run()
PY
cat >"$tmp/start.sh" <<'START'
#!/bin/bash
set -euo pipefail
printf '%s\n' "$WAYLAND_DISPLAY" >"$SHOT_TEMP/wayland"
python3 "$SHOT_TEMP/fixture.py" &
fixture=$!
trap 'kill "$fixture" 2>/dev/null||true' EXIT
for _ in {1..100}; do
  if wlrctl toplevel list 2>/dev/null | grep -q 'Verifica cattura Melania'; then break; fi
  sleep .1
done
# The fixture is really mapped before launching the screenshot application.
wlrctl toplevel list | grep -q 'Verifica cattura Melania'
sleep .35
melania-panel --screenshot
START
chmod 700 "$tmp/start.sh"
export SHOT_TEMP="$tmp"
labwc -C "$ROOT/integration/labwc" -s "$tmp/start.sh" >"$tmp/session.log" 2>&1 &
pid=$!
for _ in {1..100};do [[ -s "$tmp/wayland" ]]&&break;sleep .1;done
test -s "$tmp/wayland";export WAYLAND_DISPLAY="$(cat "$tmp/wayland")"
for _ in {1..120};do
  if wlrctl toplevel list 2>/dev/null |grep -q 'Cattura schermo';then break;fi
  kill -0 "$pid";sleep .1
done
wlrctl toplevel list |grep -q 'Cattura schermo'
# Xvfb is a fresh, private display for this test. Focus the actual nested
# output through the visible capture UI, not the compositor PID (its X11
# window need not advertise _NET_WM_PID or support windowfocus --sync).
# Capture evidence before the first interaction, including initial focus.
sleep .5
scrot -o "$out/capture-ui-initial.png"
xdotool mousemove 280 180 click 1
sleep .2
xdotool getwindowfocus getwindowname || true
# Access the actual capture button through its visible keyboard mnemonic.
xdotool key alt+c
sleep 1.5
# Clipboard output is only populated through the real Copy Image action.
xdotool key alt+i
for _ in {1..60};do
  if timeout 1 wl-paste --type image/png >"$tmp/first.png" 2>/dev/null && [[ -s "$tmp/first.png" ]];then break;fi
  sleep .15
done
test -s "$tmp/first.png"
cp "$tmp/first.png" "$out/full.png"
scrot -o "$out/capture-ui-full.png"
# Actual monitor choice on this single virtual output, then actual
# rubber-band area selection. The complete image is captured again below
# for testing the editor crop independently.
select_source(){
  xdotool key alt+s space Home
  for ((i=0;i<$1;i++)); do xdotool key Down; done
  xdotool key Return
  sleep .2
}
select_source 1
xdotool key alt+c
sleep 1.4
xdotool key alt+i
sleep .3
timeout 3 wl-paste --type image/png >"$out/monitor.png"
python3 - "$out/monitor.png" "$out/full.png" <<'PYMON'
from PIL import Image,ImageChops
import sys
a=Image.open(sys.argv[1]).convert("RGB");b=Image.open(sys.argv[2]).convert("RGB")
assert a.size==b.size and ImageChops.difference(a,b).getbbox() is None,"single selected monitor pixels differ"
PYMON
select_source 2
xdotool key alt+c
sleep .6
# Real slurp overlay on the virtual output. Select a region of only the red
# half. The capture tool was hidden before slurp is launched.
xdotool mousemove 160 160 mousedown 1 mousemove 360 360 mouseup 1
sleep 1.5
xdotool key alt+i
sleep .3
timeout 3 wl-paste --type image/png >"$out/area.png"
python3 - "$out/area.png" <<'PYAREA'
from PIL import Image
import sys
im=Image.open(sys.argv[1]).convert("RGB")
assert 180<=im.width<=220 and 180<=im.height<=220,im.size
assert sum(abs(r-222)<=4 and abs(g-62)<=4 and abs(b-56)<=4 for r,g,b in im.getdata())>.95*im.width*im.height
PYAREA
select_source 0
xdotool key alt+c
sleep 1.4
xdotool key alt+i
sleep .3
timeout 3 wl-paste --type image/png >"$out/full.png"
scrot -o "$out/capture-ui-full.png"
# Both known real Wayland surfaces must be present in the screenshot read
# back from the compositor. This rejects empty/mock captures and the tool's UI
# accidentally obscuring most of the fixture.
python3 - "$out/full.png" "$out/capture-ui-full.png" "$tmp/drag" <<'PY'
from PIL import Image
import sys
shot=Image.open(sys.argv[1]).convert("RGB")
w,h=shot.size
assert w>=1000 and h>=650,(w,h)
def red(p):return abs(p[0]-222)<=4 and abs(p[1]-62)<=4 and abs(p[2]-56)<=4
def green(p):return abs(p[0]-29)<=4 and abs(p[1]-158)<=4 and abs(p[2]-120)<=4
pixels=list(shot.getdata())
assert sum(map(red,pixels))>w*h*.32,"actual red half missing"
assert sum(map(green,pixels))>w*h*.32,"actual green half missing"
# Locate the red rectangle in the actual GTK editor's preview rather than
# hardcode window placement or fabricate crop coordinates.
ui=Image.open(sys.argv[2]).convert("RGB")
# The fixture itself is visible outside the editor: its left half is often
# red. Find the longest horizontal RED -> GREEN run bounded by nonfixture
# pixels in the middle of the GTK editor, where the preview is rendered.
candidates=[]
for y in range(ui.height//4,ui.height*3//4):
    row=[ui.getpixel((x,y)) for x in range(ui.width)]
    x=0
    while x<len(row):
        if not red(row[x]):x+=1;continue
        start=x
        while x<len(row) and red(row[x]):x+=1
        mid=x
        for _ in range(4):
            if x>=len(row) or green(row[x]): break
            x+=1
        green_start=x
        while x<len(row) and green(row[x]):x+=1
        if start>25 and x<ui.width-25 and mid-start>65 and x-green_start>65:
            candidates.append((mid-start+x-green_start,y,start,mid))
assert candidates,"actual editor preview not found"
max_width=max(c[0] for c in candidates)
filtered=[c for c in candidates if c[0]>=max_width-6]
_,y,left,mid=filtered[len(filtered)//2]
# Stay strictly inside visible red content and away from GTK borders.
x1=left+(mid-left)//5;x2=left+3*(mid-left)//5
# Use actual rows with adjacent red and green inside the editor, not the
# full-screen fixture visible behind the window.
ys=[j for _,j,l,m in filtered if abs(l-left)<=6 and abs(m-mid)<=6]
assert len(ys)>80
lo,hi=min(ys),max(ys)
with open(sys.argv[3],"w") as f:f.write(f"{x1} {lo+30} {x2} {hi-30}\n")
PY
read -r x1 y1 x2 y2 <"$tmp/drag"
xdotool mousemove "$x1" "$y1" mousedown 1 mousemove "$x2" "$y2" mouseup 1
sleep .3
xdotool key alt+r
sleep .35
xdotool key alt+i
sleep .35
timeout 3 wl-paste --type image/png >"$out/crop.png"
scrot -o "$out/capture-ui-crop.png"
python3 - "$out/full.png" "$out/crop.png" <<'PY'
from PIL import Image
import sys
full=Image.open(sys.argv[1]);crop=Image.open(sys.argv[2]).convert("RGB")
w,h=crop.size
assert 10<w<full.width//2 and 10<h<full.height,(full.size,crop.size)
red=sum(abs(r-222)<=4 and abs(g-62)<=4 and abs(b-56)<=4 for r,g,b in crop.getdata())
assert red>w*h*.95,"crop must contain actual red pixels"
PY
# Exercise the real native chooser; use its default PNG name in this
# disposable home directory. No test-only save API or destination injection.
xdotool key alt+p
for _ in {1..80};do
  if wlrctl toplevel list 2>/dev/null | grep -q 'Salva cattura PNG';then break;fi
  sleep .1
done
wlrctl toplevel list | grep -q 'Salva cattura PNG'
scrot -o "$out/capture-ui-save-chooser.png"
# The chooser is modal with an explicit Save mnemonic. If GTK's platform
# implementation ignores that mnemonic, Return on the actual default chooser
# action also accepts the new filename, never an existing destination.
xdotool key alt+s
sleep .6
if [[ ! -s "$HOME/Cattura.png" ]];then
  wlrctl toplevel list | grep -q 'Salva cattura PNG'
  xdotool key Return
fi
for _ in {1..80};do [[ -s "$HOME/Cattura.png" ]]&&break;sleep .1;done
test -s "$HOME/Cattura.png"
cp "$HOME/Cattura.png" "$out/saved.png"
python3 - "$out/saved.png" "$out/crop.png" <<'PY'
from PIL import Image,ImageChops
import sys
a=Image.open(sys.argv[1]).convert("RGB");b=Image.open(sys.argv[2]).convert("RGB")
assert a.size==b.size and ImageChops.difference(a,b).getbbox() is None,"saved pixels must equal clipboard crop"
PY
scrot -o "$out/capture-ui-saved.png"
echo MELANIA_SCREENSHOT_REAL_PIXELS_AND_UI_PASS=true
