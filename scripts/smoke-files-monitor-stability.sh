#!/usr/bin/env bash
# Real GTK/X11 test, isolated virtual display, synthetic directory and D-Bus.
# Build first: cargo build --release -p melania-files
# Run: scripts/smoke-files-monitor-stability.sh target/release/melania-files /tmp/melania-monitor-proof
set -euo pipefail
binary="$(realpath "${1:-target/release/melania-files}")"
proof="$(realpath -m "${2:-/tmp/melania-monitor-proof}")"
for required in xvfb-run dbus-run-session xdotool scrot; do
    command -v "$required" >/dev/null || { echo "Missing $required; GTK smoke not run." >&2; exit 77; }
done
test -x "$binary"
mkdir -p "$proof"
export binary proof
xvfb-run -a -s '-screen 0 1024x768x24' dbus-run-session -- bash <<'INNER'
set -euo pipefail
tmp="$(mktemp -d)"
trap 'if [[ -n "${pid:-}" ]];then kill "$pid" 2>/dev/null||true;wait "$pid" 2>/dev/null||true;fi; rm -rf "$tmp"' EXIT
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
export GDK_BACKEND=x11 GSK_RENDERER=cairo
export MELANIA_SMOKE_FILES_LISTING=1 MELANIA_SMOKE_FILES_VIEW=1 MELANIA_SMOKE_FILES_GRID=1
export MELANIA_SMOKE_FILES_MONITOR_STABILITY=1 MELANIA_SMOKE_FILES_TOOLBAR=1 MELANIA_SMOKE_DRAWER=1
mkdir -p "$HOME/fixture" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME"
printf 'aero_glass=true\nfiles_view_mode=medium-icons\n' > "$XDG_CONFIG_HOME/melania/settings.conf"
printf 'stable\n' > "$HOME/fixture/A-file.txt"
printf 'log\n' > "$HOME/fixture/Z-log.txt"
mkdir "$HOME/fixture/Folder"
log="$proof/files.log"
"$binary" "$HOME/fixture" >"$log" 2>&1 & pid=$!
wait_for(){ for _ in $(seq 1 150);do grep -Eq "$1" "$log"&&return 0;sleep .1;done;cat "$log";return 1; }
wait_for '^MELANIA_FILES_LISTING_READY count=3$'
wait_for '^MELANIA_GRID_GEOMETRY mode=medium-icons count=3 boxes='
win="$(xdotool search --onlyvisible --name 'fixture — Melania Files'|tail -1)"
xdotool windowfocus --sync "$win"
tile="$(sed -nE 's/^MELANIA_GRID_GEOMETRY mode=medium-icons count=3 boxes=([^,]+),.*/\1/p' "$log"|tail -1)"
IFS=: read -r tx ty tw th <<<"$tile"
xdotool mousemove --window "$win" "$tx" "$ty" click 1
# Move pointer off tile: a hover overlay must not affect frame comparison.
xdotool mousemove --window "$win" 10 5
sleep .3
scrot -z -o "$proof/before-log-changes.png"
renders_before="$(grep -c '^MELANIA_FILES_LISTING_READY count=3$' "$log")"
for i in $(seq 1 9);do printf '%s\n' "$i" >>"$HOME/fixture/Z-log.txt";sleep .4;done
wait_for '^MELANIA_MONITOR_RETAINED_WIDGETS selected=1 scroll='
sleep .4
renders_after="$(grep -c '^MELANIA_FILES_LISTING_READY count=3$' "$log")"
test "$renders_before" = "$renders_after"
scrot -z -o "$proof/after-log-changes.png"
# Structural changes must still appear and disappear promptly.
printf 'new\n' >"$HOME/fixture/New.txt"
wait_for '^MELANIA_FILES_LISTING_READY count=4$'
mv "$HOME/fixture/New.txt" "$HOME/fixture/Renamed.txt"
for _ in $(seq 1 100);do [[ "$(grep -c '^MELANIA_FILES_LISTING_READY count=4$' "$log")" -ge 2 ]]&&break;sleep .1;done
test "$(grep -c '^MELANIA_FILES_LISTING_READY count=4$' "$log")" -ge 2
# True removal of this disposable fixture only.
rm "$HOME/fixture/Renamed.txt"
for _ in $(seq 1 100);do [[ "$(grep -c '^MELANIA_FILES_LISTING_READY count=3$' "$log")" -gt "$renders_after" ]]&&break;sleep .1;done
test "$(grep -c '^MELANIA_FILES_LISTING_READY count=3$' "$log")" -gt "$renders_after"
# Resize and verify all view options fit/wrap rather than clipping horizontally.
old_width="$(xdotool getwindowgeometry --shell "$win"|sed -n 's/^WIDTH=//p')"
xdotool windowsize "$win" 880 560
sleep .3
width="$(xdotool getwindowgeometry --shell "$win"|sed -n 's/^WIDTH=//p')"
view="$(awk '$1=="MELANIA_TOOLBAR_GEOMETRY" && $2=="view" {print $3,$4}' "$log"|tail -1)"
read -r vx vy <<<"$view"
# The right group stays anchored to the edge of the resized window.
xdotool mousemove --window "$win" "$((vx+width-old_width))" "$vy" click 1
wait_for '^MELANIA_VIEW_WRAP controls=[1-9][0-9]* inside_horizontal=true$'
scrot -z -o "$proof/view-options-wrapped.png"
xdotool key Escape
# The drawer's real GDK FileList drop path is also exercised by the
# Wayland smoke. Here collect one selected item with the keyboard first.
# Stable tile geometry is reported when the latest structural change renders.
tile="$(sed -nE 's/^MELANIA_GRID_GEOMETRY mode=medium-icons count=3 boxes=([^,]+),.*/\1/p' "$log"|tail -1)"
IFS=: read -r tx ty tw th <<<"$tile"
xdotool mousemove --window "$win" "$tx" "$ty" click 1
xdotool key --clearmodifiers ctrl+shift+d
wait_for '^MELANIA_DRAWER_VISIBLE count=1$'
wait_for '^MELANIA_DRAWER_GEOMETRY close '
# Drag from the second tile into the panel while an unrelated file changes.
second="$(sed -nE 's/^MELANIA_GRID_GEOMETRY mode=medium-icons count=3 boxes=[^,]+,([^,]+),.*/\1/p' "$log"|tail -1)"
IFS=: read -r sx sy sw sh <<<"$second"
dock="$(awk '$1=="MELANIA_DRAWER_GEOMETRY" && $2=="close"{print $3,$4}' "$log"|tail -1)"
read -r dx dy <<<"$dock"
xdotool mousemove --window "$win" "$sx" "$sy" mousedown 1
sleep .15
xdotool mousemove_relative -- 18 14
printf 'during-drag
' >> "$HOME/fixture/Z-log.txt"
sleep .3
xdotool mousemove --window "$win" "$((dx-180))" "$((dy+45))"
sleep .7
xdotool mouseup 1
wait_for '^MELANIA_DRAWER_DROP_ACCEPTED count=1$'
wait_for '^MELANIA_DRAWER_VISIBLE count=2$'
test -f "$HOME/fixture/A-file.txt"
test -d "$HOME/fixture/Folder"
scrot -z -o "$proof/drawer-open.png"
if grep -E 'Finalizing GtkButton .*children left|GtkPopover.*final' "$log";then exit 1;fi
echo 'MELANIA_FILES_MONITOR_STABILITY=PASS'
INNER
