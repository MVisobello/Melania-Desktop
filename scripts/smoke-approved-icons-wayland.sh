#!/usr/bin/env bash
# Real GTK icon resolution and real compositor pixels, inside an isolated Xvfb session.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
export MELANIA_ROOT="$ROOT"
BIN="$ROOT/target/debug"
export PATH="$BIN:$PATH"
mkdir -p "$ROOT/reports/approved-icons"
out="$ROOT/reports/approved-icons"
tmp="$(mktemp -d)"
pid=''
backdrop_pid=''
cleanup() {
  if [[ -n "$backdrop_pid" ]]; then kill "$backdrop_pid" 2>/dev/null || true; wait "$backdrop_pid" 2>/dev/null || true; fi
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/runtime" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data" XDG_STATE_HOME="$tmp/state"
export GDK_BACKEND=wayland MELANIA_SMOKE_APPROVED_ICONS=1 MELANIA_SMOKE_FILES_LISTING=1 MELANIA_SMOKE_START_SEARCH=1 MELANIA_SMOKE_AERO_INTENSITY=1 MELANIA_SMOKE_TASKBAR_PREVIEW=1 MELANIA_SMOKE_FILES_VIEW=1 MELANIA_SMOKE_FOLDER_HOVER=1 MELANIA_SMOKE_DRAWER=1 MELANIA_SMOKE_FILES_GRID=1 MELANIA_SMOKE_FILES_TOOLBAR=1 MELANIA_SMOKE_FOLDER_MEMORY=1 MELANIA_SMOKE_FILES_ZIP=1 MELANIA_SMOKE_FILES_GROUPS=1 MELANIA_SMOKE_FILES_RECENT=1 MELANIA_SMOKE_FILES_CONFLICTS=1 MELANIA_SMOKE_FILES_HISTORY=1 MELANIA_SMOKE_START_FILE_INDEX=1
mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
mkdir -p "$HOME/Desktop" "$HOME/Archivio" "$HOME/Progetti" "$HOME/Download" "$HOME/Immagini" "$HOME/Documenti" "$HOME/Musica"
printf 'XDG_DESKTOP_DIR="$HOME/Desktop"\n' > "$XDG_CONFIG_HOME/user-dirs.dirs"
printf 'icon_theme=Melania-Fluent-Light\naero_glass=true\n' > "$XDG_CONFIG_HOME/melania/settings.conf"
printf 'Materiale dimostrativo\n' > "$HOME/Note.txt"
printf 'Traccia dimostrativa\n' > "$HOME/Musica/Traccia.txt"
printf '%%PDF-1.4 fixture\n' > "$HOME/Musica/Preventivo.pdf"
printf 'toolbar-fixture\n' > "$HOME/Documenti/Toolbar.txt"
mkdir -p "$tmp/toolbar-bin"
cat > "$tmp/toolbar-bin/x-terminal-emulator" <<'TERMINAL_FIXTURE'
#!/bin/sh
pwd > "$MELANIA_SMOKE_TERMINAL_RECORD"
TERMINAL_FIXTURE
chmod 700 "$tmp/toolbar-bin/x-terminal-emulator"
export MELANIA_SMOKE_TERMINAL_RECORD="$tmp/terminal-working-directory"
export PATH="$tmp/toolbar-bin:$PATH"

# Real image fixtures in the hovered folder; no external photos or fake preview.
python3 - "$HOME/Immagini" <<'PYHOVER'
from PIL import Image,ImageDraw
from pathlib import Path
import sys
folder=Path(sys.argv[1])
for i in range(12):
    im=Image.new("RGB",(112,84),"#1291d8")
    d=ImageDraw.Draw(im)
    d.rectangle((15,18,70,70),fill="#f3a322")
    d.rectangle((70,10,106,64),fill="#d64152")
    im.save(folder/f"Foto-{i:02}.png")
PYHOVER

# An actual installed desktop entry that records its launch, plus a competing
# description-only match. Neither fixture starts a network app or touches host files.
mkdir -p "$XDG_DATA_HOME/applications"
printf '#!/bin/sh\nprintf "launched\\n" > "%s"\n' "$tmp/search-launched" > "$tmp/search-launch"
chmod 700 "$tmp/search-launch"
cat > "$XDG_DATA_HOME/applications/melania-search-probe.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Zeta Melania Search Probe
Comment=Disposable local search verification
Exec=$tmp/search-launch
Icon=utilities-terminal
Categories=Utility;
EOF
cat > "$XDG_DATA_HOME/applications/melania-search-decoy.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Zebra Decoy
Comment=Zeta Melania Search Probe
Exec=/bin/false
Icon=utilities-terminal
Categories=Utility;
EOF
log="$out/approved-icons.log"
"$BIN/melania-compositor" --command "$BIN/melania-desktop-surface" --command "$BIN/melania-panel" --command "$BIN/melania-files" >"$log" 2>&1 &
pid=$!
found=0
for _ in $(seq 1 240); do
  kill -0 "$pid" || { cat "$log"; exit 1; }
  if grep -Fqx 'MELANIA_PANEL_ICON_THEME_SELECTED=Melania-Fluent-Light' "$log" &&
     grep -Fqx 'MELANIA_APPROVED_START_LOOKUP=LunaA' "$log" &&
     grep -Fqx 'MELANIA_APPROVED_START_CATEGORIES=distinct' "$log" &&
     grep -Fqx 'MELANIA_APPROVED_START_FAVORITES=gold-star' "$log" &&
     grep -Fqx 'MELANIA_APPROVED_FOLDER_LOOKUP=folder-desktop' "$log" &&
     grep -Fqx 'MELANIA_APPROVED_FOLDER_LOOKUP=folder-archive' "$log" &&
     grep -Fqx 'MELANIA_FILES_TOOLBAR_GLYPHS=21' "$log" &&
     grep -Fqx 'MELANIA_FILES_SIDEBAR_COLOR_ICONS=10' "$log" &&
     grep -Fqx 'MELANIA_DESKTOP_TRASH first=true files=0' "$log" &&
     grep -q '^MELANIA_FILES_LISTING_READY count=[1-9]' "$log"; then found=1; break; fi
  sleep .15
done
[[ "$found" == 1 ]] || { cat "$log"; exit 1; }
MELANIA_CONTROL_SOCKET="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*control.sock' -print -quit)"
export MELANIA_CONTROL_SOCKET
test -S "$MELANIA_CONTROL_SOCKET"
for app in Firefox Chrome Edge Htop CMake; do
  grep -Fqx "MELANIA_APPROVED_APP_ICON=$app" "$log" || { cat "$log"; exit 1; }
done
files=''
for _ in $(seq 1 100); do
  files="$("$BIN/melania-winctl" list | awk -F '\t' '/Melania Files/ {print $1;exit}')"
  [[ "$files" =~ ^[0-9]+$ ]] && break
  sleep .1
done
[[ "$files" =~ ^[0-9]+$ ]]
# Map a real separate GTK window with a high-chroma geometric background.
# This is a controlled test fixture, not a redrawn screenshot or fake UI.
python3 - "$tmp/aero-backdrop.png" <<'PYBACKDROP'
from PIL import Image,ImageDraw
import sys
im=Image.new("RGB",(1280,800))
d=ImageDraw.Draw(im)
colors=["#E04747","#25BAF0"]
for x in range(0,1280,80):
    d.rectangle((x,0,x+79,799),fill=colors[(x//80)%2])
im.save(sys.argv[1])
PYBACKDROP
cat > "$tmp/aero-backdrop.py" <<'PYBACKDROP'
import gi,sys
gi.require_version("Gtk","4.0")
from gi.repository import Gtk
path=sys.argv[1]
app=Gtk.Application(application_id="org.melaniadesktop.AeroBackdropTest")
def activate(app):
    window=Gtk.ApplicationWindow(application=app,title="Aero Backdrop Test")
    window.set_decorated(False)
    picture=Gtk.Picture.new_for_filename(path)
    picture.set_content_fit(Gtk.ContentFit.FILL)
    window.set_child(picture)
    window.set_default_size(1280,800)
    window.maximize()
    window.present()
app.connect("activate",activate)
app.run([])
PYBACKDROP
WAYLAND_DISPLAY="$(sed -n 's/^Melania nested Wayland ready: WAYLAND_DISPLAY=//p' "$log" | head -n1)"
export WAYLAND_DISPLAY
test -S "$XDG_RUNTIME_DIR/$WAYLAND_DISPLAY"
/usr/bin/python3 "$tmp/aero-backdrop.py" "$tmp/aero-backdrop.png" >> "$log" 2>&1 &
backdrop_pid=$!
backdrop=''
for _ in $(seq 1 100); do
  backdrop="$("$BIN/melania-winctl" list | awk -F '\t' '/Aero Backdrop Test/ {print $1;exit}')"
  [[ "$backdrop" =~ ^[0-9]+$ ]] && break
  sleep .15
done
[[ "$backdrop" =~ ^[0-9]+$ ]] || { cat "$log"; exit 1; }
"$BIN/melania-winctl" activate "$backdrop"
sleep 1
scrot -z -o "$out/melania-aero-backdrop-reale.png"
"$BIN/melania-winctl" activate "$files"
sleep 2
# Real open-window Aero intensity changes. Screenshot both ends and the
# opaque high-contrast fallback, using the same persisted preference as Settings.
printf '\nblur_strength=0\nhigh_contrast=false\n' >> "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-low' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-low' "$log" || { cat "$log"; exit 1; }
sleep .8
scrot -z -o "$out/melania-aero-quasi-opaco.png"
sed -i 's/^blur_strength=0$/blur_strength=100/' "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-max' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-max' "$log" || { cat "$log"; exit 1; }
sleep .8
scrot -z -o "$out/melania-aero-trasparente.png"
sed -i 's/^high_contrast=false$/high_contrast=true/' "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_GLASS_LIVE=none' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FILES_GLASS_LIVE=none' "$log" || { cat "$log"; exit 1; }
sleep .8
scrot -z -o "$out/melania-aero-alto-contrasto.png"
sed -i -e 's/^blur_strength=100$/blur_strength=70/' -e 's/^high_contrast=true$/high_contrast=false/' "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-high' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FILES_GLASS_LIVE=glass-high' "$log" || { cat "$log"; exit 1; }
sleep .8
scrot -z -o "$out/melania-aero-vetro-predefinito-con-sfondo.png"
"$BIN/melania-winctl" close "$backdrop"
wait "$backdrop_pid" || true
backdrop_pid=''
"$BIN/melania-winctl" activate "$files"
sleep 1
scrot -z -o "$out/melania-luna-a-archive-copper-files.png"
# Exercise the real menu and keyboard shortcuts in Files, not fake view markers.
HOST_WINDOW="$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null | head -n1 || true)"
if [[ -z "$HOST_WINDOW" ]]; then
  HOST_WINDOW="$(xdotool search --onlyvisible --name . 2>/dev/null | head -n1 || true)"
fi
[[ -n "$HOST_WINDOW" ]]
xdotool windowfocus --sync "$HOST_WINDOW"
read -r view_x view_y < <(awk '$1=="MELANIA_TOOLBAR_GEOMETRY" && $2=="view" {x=$3;y=$4} END {print x,y}' "$log")
[[ "$view_x" =~ ^[0-9]+$ && "$view_y" =~ ^[0-9]+$ ]]
xdotool mousemove "$((view_x+59))" "$((view_y+57))" click 1
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_VIEW_MENU_VISIBLE' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_FILES_VIEW_MENU_VISIBLE' "$log" || { cat "$log"; exit 1; }
sleep .5
scrot -z -o "$out/melania-files-menu-visualizzazione.png"
# Exercise an actual click on the visible inline radio, not just shortcuts.
xdotool mousemove 240 235 click 1
for _ in $(seq 1 100); do
  grep -Eq '^MELANIA_FILES_VIEW_RENDERED mode=small-icons count=[1-9][0-9]*$' "$log" && break
  sleep .15
done
grep -Eq '^MELANIA_FILES_VIEW_RENDERED mode=small-icons count=[1-9][0-9]*$' "$log" || { scrot -z -o "$out/melania-files-menu-click-failure.png"; cat "$log"; exit 1; }
grep -Fqx 'files_view_mode=small-icons' "$XDG_CONFIG_HOME/melania/settings.conf"
sleep .6
scrot -z -o "$out/melania-files-view-small-icons.png"
echo 'MELANIA_FILES_VIEW_MENU_CLICK=PASS' | tee -a "$log"
# Translate the genuine GTK allocation of each tile into the isolated
# window's host coordinates. Compact grids wrap differently as width varies.
current_mode=small-icons
current_count=8
grid_mouse(){
  local mode="$1" count="$2" index="$3" box x y
  shift 3
  for _ in $(seq 1 50); do
    box="$(awk -v m="mode=$mode" -v c="count=$count" -v i="$index" '
      $1=="MELANIA_GRID_GEOMETRY" && $2==m && $3==c {split(substr($4,7),a,",");v=a[i]} END{print v}' "$log")"
    [[ "$box" =~ ^[0-9]+:[0-9]+:[0-9]+:[0-9]+$ ]] && break
    sleep .1
  done
  [[ "$box" =~ ^[0-9]+:[0-9]+:[0-9]+:[0-9]+$ ]] || { cat "$log"; return 1; }
  IFS=: read -r x y _ _ <<< "$box"
  xdotool mousemove "$((x+59))" "$((y+57))" "$@"
}

choose_view() {
  local digit="$1" mode="$2" before now
  before="$(grep -Ec "^MELANIA_FILES_VIEW_RENDERED mode=$mode count=[1-9][0-9]*$" "$log" || true)"
  xdotool windowfocus --sync "$HOST_WINDOW"
  grid_mouse "$current_mode" "$current_count" 1 click 1
  xdotool key --clearmodifiers "ctrl+$digit"
  for _ in $(seq 1 100); do
    now="$(grep -Ec "^MELANIA_FILES_VIEW_RENDERED mode=$mode count=[1-9][0-9]*$" "$log" || true)"
    [[ "$now" -gt "$before" ]] && break
    sleep .15
  done
  [[ "$now" -gt "$before" ]] || { cat "$log"; exit 1; }
  grep -Fqx "files_view_mode=$mode" "$XDG_CONFIG_HOME/melania/settings.conf"
  sleep .6
  scrot -z -o "$out/melania-files-view-$mode.png"
  current_mode="$mode"
}
choose_view 2 medium-icons
choose_view 3 large-icons
# Hover the actual Immagini folder in the compact large icon grid. The
# fixture scan and 3 real thumbnails must finish before the captured pixels.
xdotool mousemove 640 195
sleep .15
grid_mouse large-icons 8 5
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FOLDER_HOVER_READY count=12 shown=3 thumbnails=3' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FOLDER_HOVER_READY count=12 shown=3 thumbnails=3' "$log" || { scrot -z -o "$out/melania-folder-hover-failure.png"; cat "$log"; exit 1; }
sleep .5
scrot -z -o "$out/melania-files-anteprima-cartella.png"
xdotool mousemove 640 195
for _ in $(seq 1 30); do
  grep -Fqx 'MELANIA_FOLDER_HOVER_HIDDEN' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_FOLDER_HOVER_HIDDEN' "$log" || { cat "$log"; exit 1; }
sleep .3
scrot -z -o "$out/melania-files-anteprima-cartella-chiusa.png"
echo 'MELANIA_FOLDER_HOVER_REAL=PASS' | tee -a "$log"

# Opening another real tab must use the persisted last view; close it again.
xdotool windowfocus --sync "$HOST_WINDOW"
  grid_mouse "$current_mode" "$current_count" 1 click 1
xdotool key --clearmodifiers ctrl+t
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_VIEW_INITIAL=large-icons' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_FILES_VIEW_INITIAL=large-icons' "$log" || { cat "$log"; exit 1; }
xdotool key --clearmodifiers ctrl+w
sleep .8
choose_view 4 list
choose_view 5 details
echo 'MELANIA_FILES_VIEW_REAL=PASS' | tee -a "$log"
# Exercise actual keyboard collection across TWO folders, then copy and move
# through the real drawer buttons and confirmed destination dialogs.
choose_view 1 small-icons
grid_mouse small-icons 8 8 click 1
xdotool key --clearmodifiers ctrl+shift+d
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_DRAWER_VISIBLE count=1' "$log" && break
  sleep .12
done
grep -Fqx 'MELANIA_DRAWER_VISIBLE count=1' "$log" || { scrot -z -o "$out/melania-drawer-collect-failure.png"; cat "$log"; exit 1; }
test -f "$HOME/Note.txt"
# Also exercise a genuine same-surface GDK FileList drop onto the drawer.
# Duplicates remain one reference, and the original stays on disk.
grid_mouse small-icons 8 8
xdotool mousedown 1
sleep .15
xdotool mousemove_relative -- 18 18
sleep .20
xdotool mousemove 650 550
sleep .4
xdotool mousemove 650 620
sleep .8
xdotool mouseup 1
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_DRAWER_DROP_ACCEPTED count=1' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_DRAWER_DROP_ACCEPTED count=1' "$log" || { scrot -z -o "$out/melania-drawer-drop-failure.png"; cat "$log"; exit 1; }
sleep .5
test -f "$HOME/Note.txt"
test "$(grep '^MELANIA_DRAWER_VISIBLE count=' "$log" | tail -1)" = 'MELANIA_DRAWER_VISIBLE count=1'
# Open a second real tab; the first collected reference must survive it.
xdotool key --clearmodifiers ctrl+t
sleep .8
# Navigate using the real editable location in the new tab. Do not rely
# on click coordinates for a Places label when the second tab gains focus.
xdotool windowfocus --sync "$HOST_WINDOW"
grid_mouse small-icons 8 1 click 1
xdotool key --clearmodifiers ctrl+l
xdotool type --clearmodifiers "$HOME/Musica"
xdotool key --clearmodifiers Return
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=small-icons count=2' "$log" && break
  sleep .12
done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=small-icons count=2' "$log" || { scrot -z -o "$out/melania-drawer-navigation-failure.png"; cat "$log"; exit 1; }
sleep .5
current_count=2
grid_mouse small-icons 2 1 click 1
xdotool keydown shift
grid_mouse small-icons 2 2 click 1
xdotool keyup shift
xdotool key --clearmodifiers ctrl+shift+d
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_DRAWER_VISIBLE count=3' "$log" && break
  sleep .12
done
grep -Fqx 'MELANIA_DRAWER_VISIBLE count=3' "$log" || { scrot -z -o "$out/melania-drawer-collect-second-failure.png"; cat "$log"; exit 1; }
test -f "$HOME/Musica/Traccia.txt"
sleep .5
scrot -z -o "$out/melania-files-cassetto-temporaneo.png"
drawer_click() {
  local name="$1" x y
  read -r x y < <(awk -v key="$name" '$1=="MELANIA_DRAWER_GEOMETRY" && $2==key {x=$3;y=$4} END {print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  xdotool mousemove "$((x+59))" "$((y+57))"
  sleep .25
  xdotool mousedown 1
  sleep .10
  xdotool mouseup 1
}
drawer_confirm() {
  local moving="$1" destination="$2" marker count
  marker="MELANIA_DRAWER_DESTINATION_DIALOG move=$moving"
  for _ in $(seq 1 100); do grep -Fqx "$marker" "$log" && break; sleep .1; done
  grep -Fqx "$marker" "$log" || { scrot -z -o "$out/melania-drawer-dialog-failure.png"; cat "$log"; exit 1; }
  # Nested compositor maps a modal but may not give host X11/Wayland
  # keyboard focus automatically. Select the actual toplevel, click its
  # visible destination field, then confirm using its actual button.
  local dialog_id dialog_title
  if [[ "$moving" == true ]]; then dialog_title='Sposta elementi del cassetto'; else dialog_title='Copia elementi del cassetto'; fi
  dialog_id=''
  for _ in $(seq 1 50); do
    dialog_id="$("$BIN/melania-winctl" list | awk -F '\t' -v title="$dialog_title" 'index($0,title) {print $1;exit}')"
    [[ "$dialog_id" =~ ^[0-9]+$ ]] && break
    sleep .1
  done
  [[ "$dialog_id" =~ ^[0-9]+$ ]]
  "$BIN/melania-winctl" activate "$dialog_id"
  xdotool windowfocus --sync "$HOST_WINDOW"
  sleep .4
  xdotool mousemove 300 192 click 1
  xdotool key --clearmodifiers ctrl+a
  xdotool type --clearmodifiers "$destination"
  sleep .2
  scrot -z -o "$out/melania-drawer-destination-$moving.png"
  xdotool mousemove 552 267 click 1
  for _ in $(seq 1 100); do
    grep -Fqx "MELANIA_DRAWER_TRANSFER move=$moving success=true" "$log" && break
    sleep .12
  done
  grep -Fqx "MELANIA_DRAWER_TRANSFER move=$moving success=true" "$log" || { scrot -z -o "$out/melania-drawer-transfer-failure.png"; cat "$log"; exit 1; }
}
drawer_click copy
drawer_confirm false "$HOME/Documenti"
cmp "$HOME/Note.txt" "$HOME/Documenti/Note.txt"
cmp "$HOME/Musica/Traccia.txt" "$HOME/Documenti/Traccia.txt"
cmp "$HOME/Musica/Preventivo.pdf" "$HOME/Documenti/Preventivo.pdf"
# Copy keeps the collected references and originals. Move then removes only
# successfully relocated references; the earlier copies remain intact.
sleep .5
drawer_click move
drawer_confirm true "$HOME/Archivio"
test ! -e "$HOME/Note.txt" && test ! -e "$HOME/Musica/Traccia.txt" && test ! -e "$HOME/Musica/Preventivo.pdf"
cmp "$HOME/Documenti/Note.txt" "$HOME/Archivio/Note.txt"
cmp "$HOME/Documenti/Traccia.txt" "$HOME/Archivio/Traccia.txt"
cmp "$HOME/Documenti/Preventivo.pdf" "$HOME/Archivio/Preventivo.pdf"
test "$(grep '^MELANIA_DRAWER_VISIBLE count=' "$log" | tail -1)" = 'MELANIA_DRAWER_VISIBLE count=0'
sleep .5
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
drawer_click close
for _ in $(seq 1 50); do
  grep -Fqx 'MELANIA_DRAWER_CLOSED' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_DRAWER_CLOSED' "$log" || { scrot -z -o "$out/melania-drawer-close-failure.png"; cat "$log"; exit 1; }
grep -Fqx 'MELANIA_DRAWER_HIDDEN' "$log"
sleep .3
scrot -z -o "$out/melania-files-cassetto-chiuso.png"
xdotool key --clearmodifiers ctrl+w
sleep .5
# Restore original fixture shape and view for the independent following
# taskbar/start/desktop smoke. Only disposable files are involved.
cp "$HOME/Archivio/Note.txt" "$HOME/Note.txt"
current_count=8
xdotool windowfocus --sync "$HOST_WINDOW"
sleep .8
choose_view 5 details
echo 'MELANIA_DRAWER_REAL=PASS' | tee -a "$log"
# Direct toolbar actions: real GTK geometry and selection-sensitive controls.
toolbar_click(){
  local name="$1" x y
  read -r x y < <(awk -v key="$name" '$1=="MELANIA_TOOLBAR_GEOMETRY" && $2==key {x=$3;y=$4} END {print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  xdotool mousemove "$((x+59))" "$((y+57))" click 1
}
# Refresh regenerates the currently rendered directory without changing path.
before="$(grep -Fc 'MELANIA_FILES_VIEW_RENDERED mode=details count=8' "$log")"
toolbar_click refresh
for _ in $(seq 1 100); do
  [[ "$(grep -Fc 'MELANIA_FILES_VIEW_RENDERED mode=details count=8' "$log")" -gt "$before" ]] && break
  sleep .1
done
[[ "$(grep -Fc 'MELANIA_FILES_VIEW_RENDERED mode=details count=8' "$log")" -gt "$before" ]]
grep -Fqx 'MELANIA_TOOLBAR_SELECTION count=0 actions=false' "$log"
sleep .4
scrot -z -o "$out/melania-files-toolbar-no-selection.png"
# The real command must launch the configured executable in the correct
# working directory, not interpolate or execute any filename.
toolbar_click terminal
for _ in $(seq 1 100); do [[ -s "$MELANIA_SMOKE_TERMINAL_RECORD" ]] && break; sleep .1; done
test "$(cat "$MELANIA_SMOKE_TERMINAL_RECORD")" = "$HOME"
# Real Properties opens the actual properties window for the visible
# selected Archivio folder. Assert a NEW selection event, not an earlier one.
before_selection="$(grep -Fc 'MELANIA_TOOLBAR_SELECTION count=1 actions=true' "$log")"
grid_mouse details 8 1 click 1
[[ "$(grep -Fc 'MELANIA_TOOLBAR_SELECTION count=1 actions=true' "$log")" -gt "$before_selection" ]]
sleep .3
scrot -z -o "$out/melania-files-toolbar-expanded.png"
toolbar_click properties
properties_id=''
for _ in $(seq 1 100); do
  properties_id="$("$BIN/melania-winctl" list | awk -F '\t' '/Proprietà — Melania Files/ {print $1;exit}')"
  [[ "$properties_id" =~ ^[0-9]+$ ]] && break
  sleep .1
done
[[ "$properties_id" =~ ^[0-9]+$ ]]
sleep .3
scrot -z -o "$out/melania-files-toolbar-properties.png"
"$BIN/melania-winctl" close "$properties_id"
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
# Explicitly navigate via address bar, then Cut/Paste rather than keyboard
# shortcuts. The test only touches its disposable source and destination.
xdotool mousemove 410 134 click 1
xdotool key --clearmodifiers ctrl+a
xdotool type --clearmodifiers "$HOME/Documenti"
xdotool key --clearmodifiers Return
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=4' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=4' "$log" || { scrot -z -o "$out/melania-toolbar-navigation-failure.png"; cat "$log"; exit 1; }
sleep .4
grid_mouse details 4 3 click 1
toolbar_click cut
test -f "$HOME/Documenti/Toolbar.txt"
xdotool mousemove 410 134 click 1
xdotool key --clearmodifiers ctrl+a
xdotool type --clearmodifiers "$HOME/Download"
xdotool key --clearmodifiers Return
sleep .8
toolbar_click paste
for _ in $(seq 1 100); do [[ -f "$HOME/Download/Toolbar.txt" ]] && break; sleep .1; done
test ! -e "$HOME/Documenti/Toolbar.txt"
test "$(cat "$HOME/Download/Toolbar.txt")" = toolbar-fixture
# Trash is actually recoverable, not permanent deletion.
grid_mouse details 1 1 click 1
toolbar_click trash
for _ in $(seq 1 100); do [[ ! -e "$HOME/Download/Toolbar.txt" ]] && break; sleep .1; done
test ! -e "$HOME/Download/Toolbar.txt"
test "$(cat "$XDG_DATA_HOME/Trash/files/Toolbar.txt")" = toolbar-fixture
echo 'MELANIA_TOOLBAR_DIRECT_REAL=PASS' | tee -a "$log"
xdotool mousemove 410 134 click 1
xdotool key --clearmodifiers ctrl+a
xdotool type --clearmodifiers "$HOME"
xdotool key --clearmodifiers Return
sleep .8
# Per-directory preferences: two disposable directories with different views,
# sort and scroll. Verify real GTK interactions and on-disk bounded state.
memory_a="$HOME/Documenti/Memoria-A"; memory_b="$HOME/Documenti/Memoria-B"
mkdir -p "$memory_a" "$memory_b"
for n in $(seq -w 1 96); do printf 'fixture\n' > "$memory_a/Elemento-$n.txt"; done
for n in $(seq -w 1 12); do printf 'fixture\n' > "$memory_b/Altro-$n.txt"; done
go_location(){
  xdotool windowfocus --sync "$HOST_WINDOW"
  xdotool mousemove 410 134 click 1
  xdotool key --clearmodifiers ctrl+a
  xdotool type --clearmodifiers "$1"
  xdotool key --clearmodifiers Return
}
go_location "$memory_a"
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=96' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=96' "$log" || { scrot -z -o "$out/melania-folder-memory-a-failure.png"; cat "$log"; exit 1; }
sleep .5
# Name header click reverses the order, then real Ctrl+2 chooses medium.
xdotool mousemove 350 238 click 1
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FOLDER_SETTINGS_SAVED view=details sort=0 reverse=true' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FOLDER_SETTINGS_SAVED view=details sort=0 reverse=true' "$log"
sleep .5
grid_mouse details 96 1 click 1
xdotool key --clearmodifiers ctrl+2
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=medium-icons count=96' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=medium-icons count=96' "$log"
sleep .6
xdotool mousemove 610 450 click --repeat 6 5
# GTK wheel inertia can continue after the initial one-second wait. Use a
# settled adjustment and let the 300 ms disk writer catch up before reading.
sleep 3
state_file="$XDG_STATE_HOME/melania/files-folder-views.v1"
# Decode only the authorized sandbox fixture directory's persisted record.
saved_scroll="$(python3 - "$state_file" "$memory_a" <<'PYMEMORY'
from pathlib import Path
import os,sys
p=Path(sys.argv[1])
key=os.fsencode(sys.argv[2]).hex()
for line in p.read_text().splitlines():
    fields=line.split("\t")
    if len(fields)==5 and fields[0]==key:
        assert fields[1:4]==['medium-icons','0','1'],fields[1:]
        n=int(fields[4]);assert n>0,fields[1:]
        print(n);break
else: raise AssertionError("directory state missing")
PYMEMORY
)"
[[ "$saved_scroll" =~ ^[1-9][0-9]*$ ]]
last_scroll="$(sed -n 's/^MELANIA_FOLDER_SCROLL_REMEMBERED view=medium-icons value=//p' "$log" | tail -1)"
[[ "$last_scroll" == "$saved_scroll" ]] || { echo "Folder scroll disk=$saved_scroll UI=$last_scroll"; cat "$log"; exit 1; }
echo "MELANIA_FOLDER_MEMORY_EXPECTED_SCROLL=$saved_scroll" | tee -a "$log"
scrot -z -o "$out/melania-files-folder-memory-a.png"
go_location "$memory_b"
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=medium-icons count=12' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=medium-icons count=12' "$log"
sleep .4
grid_mouse medium-icons 12 1 click 1
xdotool key --clearmodifiers ctrl+1
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=small-icons count=12' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=small-icons count=12' "$log"
sleep .6
scrot -z -o "$out/melania-files-folder-memory-b.png"
go_location "$memory_a"
for _ in $(seq 1 100); do
  grep -Fqx "MELANIA_FOLDER_STATE_APPLIED view=medium-icons sort=0 reverse=true scroll=$saved_scroll" "$log" &&
  grep -Fqx "MELANIA_FOLDER_SCROLL_RESTORED view=medium-icons value=$saved_scroll" "$log" && break
  sleep .1
done
grep -Fqx "MELANIA_FOLDER_STATE_APPLIED view=medium-icons sort=0 reverse=true scroll=$saved_scroll" "$log" || { scrot -z -o "$out/melania-folder-memory-restore-failure.png"; cat "$log"; exit 1; }
grep -Fqx "MELANIA_FOLDER_SCROLL_RESTORED view=medium-icons value=$saved_scroll" "$log"
sleep .4
scrot -z -o "$out/melania-files-folder-memory-restored.png"
echo 'MELANIA_FOLDER_MEMORY_REAL=PASS' | tee -a "$log"
# A real ZIP fixture, browsed by double-click and extracted/compressed through
# actual visible controls, never an executed member or an existing overwrite.
zip_fixture="$HOME/Documenti/ZIP-Prova"
mkdir -p "$zip_fixture"
printf 'file originale per compressione\n' > "$zip_fixture/Originale.txt"
python3 - "$zip_fixture/Prova.zip" <<'PYZIP'
import sys,zipfile
with zipfile.ZipFile(sys.argv[1],"w",compression=zipfile.ZIP_DEFLATED) as z:
    z.writestr("Cartella/Nota.txt","contenuto ZIP verificato\n")
    z.writestr("Leggimi.txt","altro file\n")
PYZIP
go_location "$zip_fixture"
sleep .6
# New folder inherits global medium mode; switch to Details deliberately.
xdotool key --clearmodifiers ctrl+5
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=2' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=2' "$log"
sleep .5
grid_mouse details 2 2 click --repeat 2 --delay 100 1
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_ZIP_TAB_RENDER depth=0 count=2' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_ZIP_TAB_RENDER depth=0 count=2' "$log" || { scrot -z -o "$out/melania-zip-open-failure.png"; cat "$log"; exit 1; }
sleep .5
scrot -z -o "$out/melania-files-zip-root.png"
zip_click(){
  local name="$1" x y
  read -r x y < <(awk -v key="$name" '$1=="MELANIA_ZIP_CONTROL" && $2==key {x=$3;y=$4} END {print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  shift
  xdotool mousemove "$((x+59))" "$((y+57))" "$@"
}
zip_click row0 click --repeat 2 --delay 100 1
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_ZIP_TAB_RENDER depth=1 count=1' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_ZIP_TAB_RENDER depth=1 count=1' "$log"
sleep .4
scrot -z -o "$out/melania-files-zip-cartella.png"
zip_confirm(){
  local mode="$1" title="$2" marker="$3" destination="${4:-}" dialog_id="" before
  before="$(grep -Fc "$marker" "$log" || true)"
  for _ in $(seq 1 100); do grep -Fqx "MELANIA_ZIP_DIALOG_READY compression=$mode" "$log" && break; sleep .1; done
  grep -Fqx "MELANIA_ZIP_DIALOG_READY compression=$mode" "$log"
  for _ in $(seq 1 50); do
    dialog_id="$("$BIN/melania-winctl" list | awk -F '\t' -v title="$title" 'index($4,title) {print $1;exit}')"
    [[ "$dialog_id" =~ ^[0-9]+$ ]] && break
    sleep .1
  done
  [[ "$dialog_id" =~ ^[0-9]+$ ]]
  "$BIN/melania-winctl" activate "$dialog_id"
  xdotool windowfocus --sync "$HOST_WINDOW"
  sleep .4
  scrot -z -o "$out/melania-files-zip-dialog-$mode.png"
  # The entry was focused by the real modal; choose the explicit new
  # destination or accept the default, independently checked on disk.
  if [[ -n "$destination" ]]; then
    xdotool key --clearmodifiers ctrl+a
    xdotool type --clearmodifiers "$destination"
  fi
  xdotool key --clearmodifiers Return
  for _ in $(seq 1 100); do [[ "$(grep -Fc "$marker" "$log" || true)" -gt "$before" ]] && break; sleep .1; done
  [[ "$(grep -Fc "$marker" "$log" || true)" -gt "$before" ]] || { scrot -z -o "$out/melania-files-zip-operation-failure-$mode.png"; cat "$log"; exit 1; }
}
# The child row is selected by the real double-click; extract only that
# file to a separate disposable directory, not into the original archive.
zip_click selected click 1
zip_confirm false 'Estrai da ZIP' 'MELANIA_ZIP_EXTRACT_REAL=PASS' "$HOME/Documenti/ZIP-Selezione"
test "$(cat "$HOME/Documenti/ZIP-Selezione/Cartella/Nota.txt")" = 'contenuto ZIP verificato'
test ! -e "$HOME/Documenti/ZIP-Selezione/Leggimi.txt"
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
zip_click up click 1
sleep .4
zip_click all click 1
zip_confirm false 'Estrai da ZIP' 'MELANIA_ZIP_EXTRACT_REAL=PASS'
test "$(cat "$zip_fixture/Prova-estratto/Cartella/Nota.txt")" = 'contenuto ZIP verificato'
test "$(cat "$zip_fixture/Prova-estratto/Leggimi.txt")" = 'altro file'
test -f "$zip_fixture/Prova.zip"
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
xdotool key --clearmodifiers ctrl+w
sleep .7
# Folder watcher may have seen the new extraction while its tab was hidden.
toolbar_click refresh
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=3' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=3' "$log"
sleep .4
# Folder-first ordering: extracted directory, Originale.txt, Prova.zip.
grid_mouse details 3 2 click 1
toolbar_click compress
zip_confirm true 'Comprimi in ZIP' 'MELANIA_ZIP_COMPRESS_REAL=PASS'
python3 - "$zip_fixture" <<'PYZIPCHECK'
from pathlib import Path
import sys,zipfile
root=Path(sys.argv[1])
with zipfile.ZipFile(root/"Originale.txt.zip") as z:
    assert z.namelist()==["Originale.txt"]
    assert z.read("Originale.txt")== (root/"Originale.txt").read_bytes()
    assert z.testzip() is None
PYZIPCHECK
echo 'MELANIA_ZIP_REAL=PASS' | tee -a "$log"
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
# Actual grouped view of the mixed fixture (one folder, one document,
# two archives), with the original compact view retained when unchecked.
toolbar_click refresh
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=4' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_VIEW_RENDERED mode=details count=4' "$log"
toolbar_click view
for _ in $(seq 1 50); do grep -q '^MELANIA_GROUP_TOGGLE ' "$log" && break; sleep .1; done
read -r gx gy < <(awk '$1=="MELANIA_GROUP_TOGGLE"{x=$2;y=$3} END{print x,y}' "$log")
[[ "$gx" =~ ^[0-9]+$ && "$gy" =~ ^[0-9]+$ ]]
xdotool mousemove "$((gx+59))" "$((gy+57))" click 1
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_GROUPS enabled=true groups=3 count=4' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_GROUPS enabled=true groups=3 count=4' "$log"
xdotool key Escape
sleep .3
scrot -z -o "$out/melania-files-gruppi-tipo.png"
toolbar_click view
sleep .4
read -r gx gy < <(awk '$1=="MELANIA_GROUP_TOGGLE"{x=$2;y=$3} END{print x,y}' "$log")
xdotool mousemove "$((gx+59))" "$((gy+57))" click 1
sleep .5
grep -Fqx 'MELANIA_FILES_GROUPS enabled=false groups=0 count=4' "$log"
xdotool key Escape
# A ZIP was actually opened. Recents should show that exact local file,
# not the untouched Originale.txt or the extracted files.
go_location 'melania-recent:///'
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_RECENT_RENDER count=1' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_RECENT_RENDER count=1' "$log" || { scrot -z -o "$out/melania-recent-failure.png"; cat "$log"; exit 1; }
python3 - "$XDG_STATE_HOME/melania/recent-files.v1" "$zip_fixture/Prova.zip" <<'PYRECENT'
import os,sys
from pathlib import Path
lines=Path(sys.argv[1]).read_text().splitlines()
assert lines[0]=="MELANIA_RECENT_FILES_V1"
assert len(lines)==2
assert os.fsdecode(bytes.fromhex(lines[1].split("\t")[1]))==sys.argv[2]
PYRECENT
sleep .4
scrot -z -o "$out/melania-files-recenti.png"
recent_click(){
  local name="$1" x y
  read -r x y < <(awk -v key="$name" '$1=="MELANIA_RECENT_CONTROL" && $2==key {x=$3;y=$4} END{print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  xdotool mousemove "$((x+59))" "$((y+57))" click 1
}
recent_click row0
sleep .2
recent_click forget
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_FILES_RECENT_RENDER count=0' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_FILES_RECENT_RENDER count=0' "$log"
test -f "$zip_fixture/Prova.zip"
test "$(wc -l < "$XDG_STATE_HOME/melania/recent-files.v1")" -eq 1
recent_click toggle
sleep .3
xdotool key --clearmodifiers ctrl+w
sleep .5
go_location "$zip_fixture/Prova.zip"
sleep 1
test "$(wc -l < "$XDG_STATE_HOME/melania/recent-files.v1")" -eq 1
xdotool key --clearmodifiers ctrl+w
sleep .5
echo 'MELANIA_FILES_GROUPS_RECENT_REAL=PASS' | tee -a "$log"
# Real conflict choices before COPY and CUT/PASTE. All paths are isolated
# fixtures, and the assertions compare the original/existing/new bytes.
conflict_src="$HOME/Documenti/Conflitti-Origine"
conflict_dst="$HOME/Documenti/Conflitti-Destinazione"
mkdir -p "$conflict_src" "$conflict_dst"
printf 'nuovo A' > "$conflict_src/A.txt"
printf 'nuovo B' > "$conflict_src/B.txt"
printf 'nuovo C' > "$conflict_src/C.txt"
printf 'vecchio A' > "$conflict_dst/A.txt"
printf 'vecchio B' > "$conflict_dst/B.txt"
go_location "$conflict_src"
sleep .7
xdotool key --clearmodifiers ctrl+5
sleep .5
grid_mouse details 3 1 click 1
sleep .15
xdotool keydown Shift
grid_mouse details 3 3 click 1
xdotool keyup Shift
for _ in $(seq 1 50); do
  [[ "$(grep '^MELANIA_TOOLBAR_SELECTION count=' "$log" | tail -1)" == 'MELANIA_TOOLBAR_SELECTION count=3 actions=true' ]] && break
  sleep .1
done
[[ "$(grep '^MELANIA_TOOLBAR_SELECTION count=' "$log" | tail -1)" == 'MELANIA_TOOLBAR_SELECTION count=3 actions=true' ]] ||
  { scrot -z -o "$out/melania-conflitti-selezione-failure.png"; cat "$log"; exit 1; }
toolbar_click copy
go_location "$conflict_dst"
sleep .6
toolbar_click paste
conflict_wait(){
  local count="$1" id=""
  for _ in $(seq 1 100); do
    id="$("$BIN/melania-winctl" list | awk -F '\t' 'index($4,"Conflitti di trasferimento") {print $1;exit}')"
    [[ "$id" =~ ^[0-9]+$ ]] && break
    sleep .1
  done
  [[ "$id" =~ ^[0-9]+$ ]] || { scrot -z -o "$out/melania-conflitti-apertura-failure.png"; cat "$log"; exit 1; }
  grep -Fqx "MELANIA_CONFLICT_REVIEW_READY count=$count" "$log"
  "$BIN/melania-winctl" activate "$id"
  xdotool windowfocus --sync "$HOST_WINDOW"
  sleep .5
}
conflict_click(){
  local name="$1" x y
  read -r x y < <(awk -v key="$name" '$1=="MELANIA_CONFLICT_CONTROL" && $2==key {x=$3;y=$4} END{print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  # The nested compositor places this transient modal at the same offset
  # as the verified ZIP modal. Actual GTK bounds are emitted on allocation.
  xdotool mousemove "$((x+92))" "$((y+90))" click 1
}
conflict_wait 2
test ! -e "$conflict_dst/C.txt" # no mutation before confirmation
test "$(cat "$conflict_dst/A.txt")" = 'vecchio A'
test "$(cat "$conflict_dst/B.txt")" = 'vecchio B'
scrot -z -o "$out/melania-files-conflitti.png"
conflict_click keep-0
sleep .25
conflict_click confirm
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_CONFLICT_RESULT completed=2 skipped=1 remaining=0 success=true' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_CONFLICT_RESULT completed=2 skipped=1 remaining=0 success=true' "$log" || { scrot -z -o "$out/melania-conflitti-copia-failure.png"; cat "$log"; exit 1; }
test "$(cat "$conflict_dst/A.txt")" = 'vecchio A'
test "$(cat "$conflict_dst/A (copia).txt")" = 'nuovo A'
test "$(cat "$conflict_dst/B.txt")" = 'vecchio B'
test "$(cat "$conflict_dst/C.txt")" = 'nuovo C'
test "$(cat "$conflict_src/A.txt")" = 'nuovo A'
test "$(cat "$conflict_src/B.txt")" = 'nuovo B'
test "$(cat "$conflict_src/C.txt")" = 'nuovo C'
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
go_location "$conflict_src"
sleep .7
grid_mouse details 3 2 click 1
toolbar_click cut
go_location "$conflict_dst"
sleep .6
toolbar_click paste
conflict_wait 1
test -e "$conflict_src/B.txt"
conflict_click rename-0
sleep .4
conflict_click entry-0
xdotool key --clearmodifiers ctrl+a
xdotool type --clearmodifiers 'B-rinominato.txt'
sleep .25
scrot -z -o "$out/melania-files-conflitti-rinomina.png"
conflict_click confirm
for _ in $(seq 1 100); do grep -Fqx 'MELANIA_CONFLICT_RESULT completed=1 skipped=0 remaining=0 success=true' "$log" && break; sleep .1; done
grep -Fqx 'MELANIA_CONFLICT_RESULT completed=1 skipped=0 remaining=0 success=true' "$log" || { scrot -z -o "$out/melania-conflitti-sposta-failure.png"; cat "$log"; exit 1; }
test ! -e "$conflict_src/B.txt"
test "$(cat "$conflict_dst/B-rinominato.txt")" = 'nuovo B'
test "$(cat "$conflict_dst/B.txt")" = 'vecchio B'
echo 'MELANIA_FILES_CONFLICTS_REAL=PASS' | tee -a "$log"
"$BIN/melania-winctl" activate "$files"
xdotool windowfocus --sync "$HOST_WINDOW"
# Actual Undo/Redo of the reviewed move: the previously occupied B.txt
# remains untouched. Undo moves the exact verified destination back.
history_ready(){
  local wanted="$1"
  for _ in $(seq 1 100); do
    [[ "$(grep '^MELANIA_HISTORY_CONTROLS ' "$log" | tail -1)" == "$wanted" ]] && break
    sleep .1
  done
  [[ "$(grep '^MELANIA_HISTORY_CONTROLS ' "$log" | tail -1)" == "$wanted" ]] ||
    { scrot -z -o "$out/melania-cronologia-ready-failure.png"; cat "$log"; exit 1; }
}
history_wait(){
  local direction="$1" completed="$2" remaining="$3" before="$4"
  local marker="MELANIA_HISTORY_APPLIED direction=$direction completed=$completed remaining=$remaining"
  for _ in $(seq 1 100); do [[ "$(grep -Fc "$marker" "$log" || true)" -gt "$before" ]] && break; sleep .1; done
  [[ "$(grep -Fc "$marker" "$log" || true)" -gt "$before" ]] ||
    { scrot -z -o "$out/melania-cronologia-operazione-failure.png"; cat "$log"; exit 1; }
}
history_ready 'MELANIA_HISTORY_CONTROLS undo=true redo=false busy=false'
before="$(grep -Fc 'MELANIA_HISTORY_APPLIED direction=Undo completed=1 remaining=0' "$log" || true)"
toolbar_click undo
history_wait Undo 1 0 "$before"
test "$(cat "$conflict_src/B.txt")" = 'nuovo B'
test ! -e "$conflict_dst/B-rinominato.txt"
test "$(cat "$conflict_dst/B.txt")" = 'vecchio B'
history_ready 'MELANIA_HISTORY_CONTROLS undo=true redo=true busy=false'
sleep .35
scrot -z -o "$out/melania-files-annulla-ripeti.png"
before="$(grep -Fc 'MELANIA_HISTORY_APPLIED direction=Redo completed=1 remaining=0' "$log" || true)"
toolbar_click redo
history_wait Redo 1 0 "$before"
test ! -e "$conflict_src/B.txt"
test "$(cat "$conflict_dst/B-rinominato.txt")" = 'nuovo B'
# Normal copy (not a collision) uses the same verified receipt path.
printf 'copia verificata' > "$conflict_src/X.txt"
go_location "$conflict_src"
sleep .7
# A.txt, C.txt, X.txt in ascending name order.
grid_mouse details 3 3 click 1
toolbar_click copy
go_location "$conflict_dst"
sleep .6
before_record="$(grep -Fc 'MELANIA_HISTORY_RECORDED kind=Copy count=1' "$log" || true)"
toolbar_click paste
for _ in $(seq 1 100); do [[ "$(grep -Fc 'MELANIA_HISTORY_RECORDED kind=Copy count=1' "$log" || true)" -gt "$before_record" ]] && break; sleep .1; done
[[ "$(grep -Fc 'MELANIA_HISTORY_RECORDED kind=Copy count=1' "$log" || true)" -gt "$before_record" ]]
test "$(cat "$conflict_dst/X.txt")" = 'copia verificata'
history_ready 'MELANIA_HISTORY_CONTROLS undo=true redo=false busy=false'
before="$(grep -Fc 'MELANIA_HISTORY_APPLIED direction=Undo completed=1 remaining=0' "$log" || true)"
toolbar_click undo
history_wait Undo 1 0 "$before"
test ! -e "$conflict_dst/X.txt"
test "$(cat "$conflict_src/X.txt")" = 'copia verificata'
test "$(cat "$XDG_DATA_HOME/Trash/files/X.txt")" = 'copia verificata'
history_ready 'MELANIA_HISTORY_CONTROLS undo=true redo=true busy=false'
before="$(grep -Fc 'MELANIA_HISTORY_APPLIED direction=Redo completed=1 remaining=0' "$log" || true)"
toolbar_click redo
history_wait Redo 1 0 "$before"
test "$(cat "$conflict_dst/X.txt")" = 'copia verificata'
# Edit the copy after redo: its verified identity/content differs. Undo
# must refuse the entire operation and leave the edited file intact.
printf 'modificato dopo il trasferimento' > "$conflict_dst/X.txt"
sleep .4
before="$(grep -Fc 'MELANIA_HISTORY_APPLIED direction=Undo completed=0 remaining=1' "$log" || true)"
toolbar_click undo
history_wait Undo 0 1 "$before"
test "$(cat "$conflict_dst/X.txt")" = 'modificato dopo il trasferimento'
test "$(cat "$conflict_src/X.txt")" = 'copia verificata'
scrot -z -o "$out/melania-files-annulla-protezione.png"
echo 'MELANIA_FILES_HISTORY_REAL=PASS' | tee -a "$log"
go_location "$HOME"
sleep .8



# Exercise the real hover of the running Files icon. A private window-only
# capture must arrive asynchronously, disappear on leave, and honor opt-out.
xdotool mousemove 640 400
sleep .2
xdotool mousemove 94 770
for _ in $(seq 1 100); do
  grep -Fqx "MELANIA_TASKBAR_PREVIEW_READY id=$files" "$log" && break
  sleep .15
done
grep -Fqx "MELANIA_TASKBAR_PREVIEW_READY id=$files" "$log" || { cat "$log"; exit 1; }
sleep .8
scrot -z -o "$out/melania-taskbar-anteprima-finestra.png"
xdotool mousemove 640 400
for _ in $(seq 1 100); do
  grep -Fqx "MELANIA_TASKBAR_PREVIEW_HIDDEN id=$files" "$log" && break
  sleep .1
done
grep -Fqx "MELANIA_TASKBAR_PREVIEW_HIDDEN id=$files" "$log" || { cat "$log"; exit 1; }
printf '\npreview_windows=false\n' >> "$XDG_CONFIG_HOME/melania/settings.conf"
n_preview="$(grep -Fc "MELANIA_TASKBAR_PREVIEW_READY id=$files" "$log")"
xdotool mousemove 94 770
sleep 1.3
test "$(grep -Fc "MELANIA_TASKBAR_PREVIEW_READY id=$files" "$log")" -eq "$n_preview"
xdotool mousemove 640 400
sed -i 's/^preview_windows=false$/preview_windows=true/' "$XDG_CONFIG_HOME/melania/settings.conf"
echo 'MELANIA_TASKBAR_PREVIEW_REAL=PASS' | tee -a "$log"
"$BIN/melania-winctl" minimize "$files"
sleep 1
# A fresh empty profile gets exactly one virtual system shortcut.
scrot -z -o "$out/melania-first-boot-desktop.png"
test -z "$(find "$HOME/Desktop" -mindepth 1 -maxdepth 1 -print -quit)"
xdotool mousemove 70 70 click --repeat 2 --delay 100 1
trash=''
for _ in $(seq 1 100); do
  trash="$("$BIN/melania-winctl" list | awk -F '\t' '/Cestino — Melania Files/ {print $1;exit}')"
  [[ "$trash" =~ ^[0-9]+$ ]] && break
  sleep .15
done
[[ "$trash" =~ ^[0-9]+$ ]] || { cat "$log"; "$BIN/melania-winctl" list; exit 1; }
grep -Fqx 'MELANIA_DESKTOP_TRASH_OPEN_REQUEST' "$log" || { cat "$log"; exit 1; }
grep -Fqx 'MELANIA_FILES_TRASH_WINDOW_PRESENTED' "$log" || { cat "$log"; exit 1; }
scrot -z -o "$out/melania-desktop-trash-window.png"
"$BIN/melania-winctl" close "$trash"
# Hide only the virtual shortcut through the same persistent setting used
# by the real desktop menu and Settings page. No content is modified.
printf '\ndesktop_show_trash=false\n' >> "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_DESKTOP_TRASH_VISIBLE=false' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_DESKTOP_TRASH_VISIBLE=false' "$log" || { cat "$log"; exit 1; }
sleep 1
scrot -z -o "$out/melania-first-boot-trash-hidden.png"
sed -i 's/^desktop_show_trash=false$/desktop_show_trash=true/' "$XDG_CONFIG_HOME/melania/settings.conf"
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_DESKTOP_TRASH_VISIBLE=true' "$log" && break
  sleep .15
done
grep -Fqx 'MELANIA_DESKTOP_TRASH_VISIBLE=true' "$log" || { cat "$log"; exit 1; }
# Real files added later must remain visible and never replace the first icon.
mkdir -p "$HOME/Desktop/Archivio" "$HOME/Desktop/Desktop" "$HOME/Desktop/Immagini" "$HOME/Desktop/Progetti"
for _ in $(seq 1 100); do
  if grep -Fqx 'MELANIA_DESKTOP_TRASH first=true files=4' "$log"; then break; fi
  sleep .15
done
grep -Fqx 'MELANIA_DESKTOP_TRASH first=true files=4' "$log" || { cat "$log"; exit 1; }
test "$(find "$HOME/Desktop" -mindepth 1 -maxdepth 1 -type d | wc -l)" -eq 4
sleep 1
scrot -z -o "$out/melania-luna-a-desktop.png"
# Xvfb has no window manager to assign X11 keyboard focus. Use the same
# explicit host-focus procedure as the full real desktop keyboard test.
HOST_WINDOW="$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null | head -n1 || true)"
if [[ -z "$HOST_WINDOW" ]]; then
  HOST_WINDOW="$(xdotool search --onlyvisible --name . 2>/dev/null | head -n1 || true)"
fi
[[ -n "$HOST_WINDOW" ]]
xdotool windowfocus --sync "$HOST_WINDOW"
# Actual Start button press in the taskbar on the 1280x800 isolated host.
xdotool mousemove 32 773 click 1
sleep 1
grep -Fqx 'MELANIA_APPROVED_START_LAYOUT=two-columns' "$log" || { cat "$log"; exit 1; }
scrot -z -o "$out/melania-luna-a-start.png"
# Exercise the real focused search entry after opening Start via the panel.
for _ in $(seq 1 100); do
  grep -Fqx 'MELANIA_START_SEARCH_CATALOG_READY' "$log" && break
  sleep .1
done
grep -Fqx 'MELANIA_START_SEARCH_CATALOG_READY' "$log" || { cat "$log"; exit 1; }
search() {
  local text="$1" expected="$2"
  xdotool key --clearmodifiers ctrl+a
  xdotool type --clearmodifiers --delay 35 "$text"
  for _ in $(seq 1 100); do
    grep -Eq "$expected" "$log" && return 0
    sleep .1
  done
  scrot -z -o "$out/melania-start-search-failure.png"
  cat "$log"; return 1
}
search 'firef' '^MELANIA_START_RESULTS query=firef count=[1-9][0-9]* first=Firefox'
sleep .4
scrot -z -o "$out/melania-start-search-firefox.png"
search 'risoluzione' '^MELANIA_START_RESULTS query=risoluzione count=[1-9][0-9]* first=Impostazioni · Schermo$'
search 'documenti' '^MELANIA_START_RESULTS query=documenti count=[1-9][0-9]* first=Cartella · Documenti$'
search 'nonexistentzzqq987' '^MELANIA_START_RESULTS query=nonexistentzzqq987 count=0 first=-$'
xdotool key Return
test ! -e "$tmp/search-launched"
search 'probe zeta' '^MELANIA_START_RESULTS query=probe zeta count=2 first=Zeta Melania Search Probe$'
search 'ZETA MELANIA SEARCH PROBE' '^MELANIA_START_RESULTS query=zeta melania search probe count=2 first=Zeta Melania Search Probe$'
sleep .4
scrot -z -o "$out/melania-start-search-ranked.png"
xdotool key Return
for _ in $(seq 1 100); do
  [[ -f "$tmp/search-launched" ]] && break
  sleep .1
done
grep -Fqx launched "$tmp/search-launched"
echo 'MELANIA_START_SEARCH_REAL=PASS' | tee -a "$log"
# Test the optional file-name index using explicit fixture scope only.
printf 'file di prova\n' > "$HOME/Documenti/Caffè-progetto-indice.txt"
mkdir -p "$HOME/Documenti/.segreta"
printf 'non indicizzare\n' > "$HOME/Documenti/.segreta/Nascondizefiro.txt"
printf 'fuori scope\n' > "$HOME/Download/Fuorizefiro.txt"
ln -s "$HOME/Download" "$HOME/Documenti/Collegamento"
# Register an actual local MIME handler to verify opening a selected result,
# rather than merely asserting a synthetic search event.
printf '#!/bin/sh\nprintf "%%s\\n" "$1" > "%s"\n' "$tmp/index-opened" > "$tmp/index-launch"
chmod 700 "$tmp/index-launch"
cat > "$XDG_DATA_HOME/applications/melania-index-fixture.desktop" <<EOFINDEX
[Desktop Entry]
Type=Application
Name=Melania Index Test
NoDisplay=true
Exec=$tmp/index-launch %f
MimeType=text/plain;
Terminal=false
EOFINDEX
printf '[Default Applications]\ntext/plain=melania-index-fixture.desktop;\n' > "$XDG_CONFIG_HOME/mimeapps.list"
xdotool windowfocus --sync "$HOST_WINDOW"
xdotool mousemove 32 773 click 1
sleep .5
search 'caffe-progetto-indice' '^MELANIA_START_RESULTS query=caffe-progetto-indice count=0 first=-$'
test "$(grep -Fc MELANIA_FILE_INDEX_BUILD_BEGIN "$log" || true)" -eq 0
# Open the real Settings page from the existing launcher. Toggle its actual
# GTK checkbox; verify the saved configuration, not a simulated preference.
search 'privacy' '^MELANIA_START_RESULTS query=privacy count=[1-9][0-9]* first=Impostazioni · Privacy e sicurezza$'
xdotool key Return
settings_id=''
for _ in $(seq 1 100); do
  settings_id="$("$BIN/melania-winctl" list | awk -F '\t' 'index($4,"Melania — Impostazioni"){print $1;exit}')"
  [[ "$settings_id" =~ ^[0-9]+$ ]] && break
  sleep .1
done
[[ "$settings_id" =~ ^[0-9]+$ ]] || { scrot -z -o "$out/melania-index-settings-failure.png";cat "$log";exit 1; }
"$BIN/melania-winctl" activate "$settings_id"
xdotool windowfocus --sync "$HOST_WINDOW"
sleep .7
# Position the page so the real index toggle is visible. The Settings
# content is scrollable; marker coordinates reflect current allocation.
xdotool mousemove 850 550 click --repeat 4 --delay 100 5
sleep .5
read -r ix iy < <(awk '$1=="MELANIA_SETTINGS_INDEX_CONTROL"&&$2=="enable"{x=$3;y=$4}END{print x,y}' "$log")
[[ "$ix" =~ ^[0-9]+$ && "$iy" =~ ^-?[0-9]+$ ]]
scrot -z -o "$out/melania-settings-indice-file.png"
# Settings is the only normal toplevel here; its verified frame origin
# is the usual 59,57. The marker targets the actual checkbox indicator.
xdotool mousemove "$((ix+59))" "$((iy+57))" click 1
for _ in $(seq 1 100); do grep -Fqx 'start_file_search=true' "$XDG_CONFIG_HOME/melania/settings.conf" && break;sleep .1;done
grep -Fqx 'start_file_search=true' "$XDG_CONFIG_HOME/melania/settings.conf" ||
  { scrot -z -o "$out/melania-index-enable-failure.png";cat "$log";exit 1; }
grep -Fqx 'start_file_scopes=1' "$XDG_CONFIG_HOME/melania/settings.conf"
"$BIN/melania-winctl" close "$settings_id"
sleep .7
xdotool windowfocus --sync "$HOST_WINDOW"
xdotool mousemove 32 773 click 1
sleep .5
indexed_search(){
  local query="$1" count="$2" seq=""
  search "$query" "^MELANIA_START_RESULTS query=$query count=0 first=-$"
  # Wait for the result of the final actual entry edit, not an earlier
  # partial query or stale zero result.
  seq="$(sed -n 's/^MELANIA_FILE_INDEX_REQUEST sequence=//p' "$log" | tail -1)"
  [[ "$seq" =~ ^[0-9]+$ ]]
  for _ in $(seq 1 125); do
    grep -Eq "^MELANIA_FILE_INDEX_RESULTS sequence=$seq count=$count roots=1 limited=false$" "$log" && break
    sleep .1
  done
  grep -Eq "^MELANIA_FILE_INDEX_RESULTS sequence=$seq count=$count roots=1 limited=false$" "$log" ||
    { scrot -z -o "$out/melania-index-search-failure.png";cat "$log";exit 1; }
}
indexed_search 'nascondizefiro' 0
indexed_search 'fuorizefiro' 0
indexed_search 'caffe-progetto-indice' 1
sleep .4
scrot -z -o "$out/melania-start-ricerca-file.png"
# With no app/catalog match, Enter invokes the real indexed file button.
xdotool key Return
for _ in $(seq 1 100); do [[ -f "$tmp/index-opened" ]] && break; sleep .1; done
test "$(cat "$tmp/index-opened")" = "$HOME/Documenti/Caffè-progetto-indice.txt"
grep -Fqx 'MELANIA_FILE_INDEX_OPENED' "$log"
# Disable live through the persisted preference and prove the same query no
# longer exposes results or launches the handler. Settings enable above used
# the actual checkbox, this change exercises the live preference watcher.
sed -i 's/^start_file_search=true$/start_file_search=false/' "$XDG_CONFIG_HOME/melania/settings.conf"
sleep .8
before_build="$(grep -Fc MELANIA_FILE_INDEX_BUILD_BEGIN "$log" || true)"
rm -f "$tmp/index-opened"
xdotool windowfocus --sync "$HOST_WINDOW"
xdotool mousemove 32 773 click 1
sleep .6
search 'caffe-progetto-indice' '^MELANIA_START_RESULTS query=caffe-progetto-indice count=0 first=-$'
xdotool key Return
sleep .4
test ! -e "$tmp/index-opened"
test "$(grep -Fc MELANIA_FILE_INDEX_BUILD_BEGIN "$log" || true)" -eq "$before_build"
xdotool key Escape
echo 'MELANIA_START_FILE_INDEX_REAL=PASS' | tee -a "$log"
# Reopen the real Files program from a fresh process in the isolated
# Wayland session. Disk persistence must survive normal application shutdown.
files_pid="$(awk '/MELANIA_CLIENT_STARTED program=.*melania-files pid=/{sub(/.*pid=/,""); print; exit}' "$log")"
[[ "$files_pid" =~ ^[0-9]+$ ]]
"$BIN/melania-winctl" close "$files"
for _ in $(seq 1 100); do ! kill -0 "$files_pid" 2>/dev/null && break; sleep .1; done
! kill -0 "$files_pid" 2>/dev/null || { cat "$log"; exit 1; }
before_restart="$(grep -Fc "MELANIA_FOLDER_STATE_INITIAL view=medium-icons sort=0 reverse=true scroll=$saved_scroll" "$log" || true)"
env WAYLAND_DISPLAY="$WAYLAND_DISPLAY" "$BIN/melania-files" "$memory_a" >>"$log" 2>&1 &
reopened_pid=$!
for _ in $(seq 1 100); do
  [[ "$(grep -Fc "MELANIA_FOLDER_STATE_INITIAL view=medium-icons sort=0 reverse=true scroll=$saved_scroll" "$log" || true)" -gt "$before_restart" ]] && break
  sleep .1
done
[[ "$(grep -Fc "MELANIA_FOLDER_STATE_INITIAL view=medium-icons sort=0 reverse=true scroll=$saved_scroll" "$log" || true)" -gt "$before_restart" ]]
sleep .8
scrot -z -o "$out/melania-files-folder-memory-restarted.png"
echo 'MELANIA_FOLDER_MEMORY_RESTART=PASS' | tee -a "$log"

python3 - "$out" <<'PY'
from PIL import Image,ImageChops
from pathlib import Path
import sys
out=Path(sys.argv[1])
files=Image.open(out/'melania-luna-a-archive-copper-files.png').convert('RGB')
start=Image.open(out/'melania-luna-a-start.png').convert('RGB')
desktop=Image.open(out/'melania-luna-a-desktop.png').convert('RGB')
assert files.size==desktop.size==start.size==(1280,800)
view_menu=Image.open(out/'melania-files-menu-visualizzazione.png').convert('RGB')
delta=ImageChops.difference(files.crop((60,215,1210,265)),view_menu.crop((60,215,1210,265)))
assert sum(1 for p in delta.getdata() if max(p)>12)>=3000,'inline view selector did not visibly render'

for first,second in [('small-icons','large-icons'),('list','details'),('medium-icons','large-icons')]:
    a=Image.open(out/f'melania-files-view-{first}.png').convert('RGB')
    b=Image.open(out/f'melania-files-view-{second}.png').convert('RGB')
    difference=ImageChops.difference(a.crop((252,218,939,665)),b.crop((252,218,939,665)))
    assert sum(1 for p in difference.getdata() if max(p)>12)>=3000, ('view did not change real pixels',first,second)

# Closing the selector must reclaim its height; no transparent strip of wallpaper
# can remain between toolbar and normal opaque content after selecting a view.
for name in ('small-icons','medium-icons','large-icons','list','details'):
    im=Image.open(out/f'melania-files-view-{name}.png').convert('RGB')
    pixels=list(im.crop((260,219,925,258)).getdata())
    bright=sum(1 for r,g,b in pixels if min(r,g,b)>185)
    assert bright >= len(pixels)*0.75, ('closed view selector left a transparent gap',name,bright)
print('MELANIA_FILES_VIEW_STRIP_COLLAPSE=PASS')

# Check actual allocated icon centers and row/column pitch against compact
# Explorer-like limits, not only CSS selectors or generated pixels.
import re
geometry=(out/'approved-icons.log').read_text(errors='replace')
for mode,columns,dxmax,dymax in (
    ('small-icons',7,94,68),('medium-icons',5,118,92),('large-icons',4,145,120)):
    matches=re.findall(rf"^MELANIA_GRID_GEOMETRY mode={mode} count=8 boxes=([0-9:,]+)$",geometry,re.M)
    assert matches,('missing actual grid allocations',mode)
    boxes=[tuple(map(int,box.split(':'))) for box in matches[0].split(',')]
    assert len(boxes)==8,(mode,boxes)
    top=min(b[1] for b in boxes)
    row=sorted(b[0] for b in boxes if abs(b[1]-top)<=6)
    assert len(row)>=columns,('too few compact columns',mode,len(row),boxes)
    assert max([b-a for a,b in zip(row,row[1:])] or [0])<=dxmax,('columns spaced too far',mode,row)
    ys=sorted(set(b[1] for b in boxes))
    next_rows=[y for y in ys if y-top>6]
    if next_rows: assert next_rows[0]-top<=dymax,('rows spaced too far',mode,ys)
    print(f'MELANIA_COMPACT_GRID=PASS mode={mode} columns={len(row)}')
folder_open=Image.open(out/'melania-files-anteprima-cartella.png').convert('RGB')
folder_closed=Image.open(out/'melania-files-anteprima-cartella-chiusa.png').convert('RGB')
area=(250,215,942,672)
delta=ImageChops.difference(folder_open.crop(area),folder_closed.crop(area))
assert sum(1 for p in delta.getdata() if max(p)>12)>=3000,'folder hover did not visibly appear and disappear'
def orange(im):
    return sum(1 for r,g,b in im.crop(area).getdata() if r>200 and 110<g<195 and b<90)
assert orange(folder_open)>=orange(folder_closed)+400,'real hover thumbnails not visible'
print('MELANIA_FOLDER_HOVER_PIXELS=PASS')
drawer=Image.open(out/'melania-files-cassetto-temporaneo.png').convert('RGB')
baseline=Image.open(out/'melania-files-view-details.png').convert('RGB')
delta=ImageChops.difference(drawer.crop((250,505,1215,671)),baseline.crop((250,505,1215,671)))
assert sum(1 for p in delta.getdata() if max(p)>12)>=3000,'drawer did not visibly render'
print('MELANIA_DRAWER_PIXELS=PASS')
thumb=Image.open(out/'melania-taskbar-anteprima-finestra.png').convert('RGB')
delta=ImageChops.difference(files.crop((5,465,365,740)),thumb.crop((5,465,365,740)))
assert sum(1 for p in delta.getdata() if max(p)>12)>=3000, 'real taskbar preview was not visible'
preview_pixels=list(thumb.crop((15,583,250,725)).getdata())
bright=sum(1 for r,g,b in preview_pixels if min(r,g,b)>185)
assert bright>=1500 and len(set(preview_pixels))>=30, ('actual thumbnail content was blank',bright,len(set(preview_pixels)))

# Colored sidebar icons must be visible (not simply available in the theme).
sidebar=files.crop((70,225,120,670))
colorful=[p for p in sidebar.getdata() if max(p)-min(p)>65 and max(p)>120 and min(p)<165]
assert len(colorful)>=120, ('sidebar place artwork appears monochrome',len(colorful))

# Fixed window geometry comes from the actual 1280x800 nested window.
low=Image.open(out/'melania-aero-quasi-opaco.png').convert('RGB')
high=Image.open(out/'melania-aero-trasparente.png').convert('RGB')
contrast=Image.open(out/'melania-aero-alto-contrasto.png').convert('RGB')
assert low.size==high.size==contrast.size==(1280,800)
# Check transmission of the same high-chroma edges through the actual frame.
# A global gray tint alone cannot transfer the alternating red/blue pattern.
from PIL import ImageStat
backdrop=Image.open(out/'melania-aero-backdrop-reale.png').convert('RGB')
a=(675,82,700,98); b=(750,82,775,98)
def edge(im):
    x=ImageStat.Stat(im.crop(a)).mean
    y=ImageStat.Stat(im.crop(b)).mean
    return sum(abs(p-q) for p,q in zip(x,y))
raw,opaque,clear=edge(backdrop),edge(low),edge(high)
assert raw>=180, ('actual background fixture did not map',raw)
assert clear>=raw*.30 and clear>=opaque+35, ('background pattern not transmitted',raw,opaque,clear)
print(f'MELANIA_AERO_BACKDROP_TRANSMISSION=PASS raw={raw:.1f} quasi_opaco={opaque:.1f} trasparente={clear:.1f}')

for name,box in [('titlebar',(700,65,950,105)),('commands',(400,167,900,205)),('taskbar',(220,747,900,780))]:
    delta=ImageChops.difference(low.crop(box),high.crop(box))
    changed=sum(1 for p in delta.getdata() if max(p)>8)
    assert changed>=200, (name,'glass must visibly respond',changed)
# The content pane is not faded along with the chrome.
center=(440,270,500,630)
delta=ImageChops.difference(low.crop(center),high.crop(center))
assert sum(1 for p in delta.getdata() if max(p)>8) <= 150, 'file-list content unexpectedly faded'
delta=ImageChops.difference(high.crop((700,65,950,105)),contrast.crop((700,65,950,105)))
assert sum(1 for p in delta.getdata() if max(p)>8)>=200, 'high contrast did not replace glass'
print('MELANIA_AERO_GLASS_PIXELS=PASS')

fresh=Image.open(out/'melania-first-boot-desktop.png').convert('RGB')
hidden=Image.open(out/'melania-first-boot-trash-hidden.png').convert('RGB')
assert fresh.size==hidden.size==(1280,800)
delta=ImageChops.difference(fresh.crop((12,15,140,130)),hidden.crop((12,15,140,130)))
assert sum(1 for p in delta.getdata() if max(p)>12)>=300, 'Trash visibility did not change desktop pixels'

assert sum(1 for p in ImageChops.difference(files,desktop).getdata() if max(p)>12)>=100000, 'Files did not minimize'
difference=ImageChops.difference(desktop.crop((0,100,540,748)),start.crop((0,100,540,748)))
changed=sum(1 for r,g,b in difference.getdata() if max(r,g,b)>12)
assert changed>=5000, ('Start click did not reveal the actual menu',changed)
for x0,x1 in ((20,220),(235,470)):
    delta=ImageChops.difference(desktop.crop((x0,380,x1,690)),start.crop((x0,380,x1,690)))
    assert sum(1 for p in delta.getdata() if max(p)>12)>=3000, ('Missing real Start column',x0,x1)
# Warm copper and green pixels from the approved folder icons must be visible.
# Full window includes desktop icons and the actual Files listing, not mocked art.
pixels=list(files.getdata())
copper=sum(1 for r,g,b in pixels if 135<=r<=230 and 70<=g<=165 and 48<=b<=140 and r>g+28 and g>b+8)
green=sum(1 for r,g,b in pixels if 35<=r<=170 and 105<=g<=235 and 30<=b<=150 and g>r+22 and g>b+20)
assert copper>=30 and green>=30, (copper,green)
print(f'PASS: captured genuine approved-icon GTK desktop pixels: copper={copper}, green={green}')
PY
echo 'MELANIA_APPROVED_ICONS_SCREENSHOTS=PASS' | tee -a "$log"
