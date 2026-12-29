#!/usr/bin/env bash
# Real GTK smoke using a disposable HOME and a dedicated X11 + D-Bus session.
# Requires a built melania-files, xvfb-run, gio/GVfs trash provider, xdotool, scrot.
set -euo pipefail
binary="$(realpath "${1:-target/release/melania-files}")"
proof="$(realpath -m "${2:-/tmp/melania-trash-places-proof}")"
for cmd in xvfb-run dbus-run-session gio xdotool scrot;do command -v "$cmd" >/dev/null||{ echo "Missing $cmd";exit 77;};done
test -x "$binary"
tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
export HOME="$tmp/home" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data" XDG_CACHE_HOME="$tmp/cache"
export GDK_BACKEND=x11 GSK_RENDERER=cairo
export MELANIA_SMOKE_FILES_PLACES=1 MELANIA_SMOKE_TRASH_TAB=1 MELANIA_SMOKE_FILES_LISTING=1
mkdir -p "$HOME"/{Scrivania,Documenti,"Foto di Famiglia",Scaricati,Musica,Video} "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_CACHE_HOME" "$proof"
cat > "$XDG_CONFIG_HOME/user-dirs.dirs" <<'DIRS'
XDG_DESKTOP_DIR="$HOME/Scrivania"
XDG_DOCUMENTS_DIR="$HOME/Documenti"
XDG_PICTURES_DIR="$HOME/Foto di Famiglia"
XDG_DOWNLOAD_DIR="$HOME/Scaricati"
XDG_MUSIC_DIR="$HOME/Musica"
XDG_VIDEOS_DIR="$HOME/Video"
DIRS
printf 'aero_glass=true\nfiles_view_mode=medium-icons\n' >"$XDG_CONFIG_HOME/melania/settings.conf"
printf 'recover-me\n' >"$HOME/Documenti/Recover-fixture.txt"
printf 'original\n' >"$HOME/Documenti/Collision-fixture.txt"
export binary proof
xvfb-run -a -s '-screen 0 1024x768x24' dbus-run-session -- bash <<'INNER'
set -euo pipefail
pid=''
trap 'if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null||true;wait "$pid" 2>/dev/null||true;fi' EXIT
# Abort before any UI selection unless the GVfs backend proves that it is
# using the disposable profile; never restore anything in the host Trash.
gio trash "$HOME/Documenti/Recover-fixture.txt" "$HOME/Documenti/Collision-fixture.txt" || { echo "GIO trash backend unavailable";exit 77; }
test -f "$XDG_DATA_HOME/Trash/files/Recover-fixture.txt"
test -f "$XDG_DATA_HOME/Trash/files/Collision-fixture.txt"
entries="$(gio list trash:/// | sort)"
test "$entries" = "$(printf 'Collision-fixture.txt\nRecover-fixture.txt')"
printf 'keep-existing\n' >"$HOME/Documenti/Collision-fixture.txt"
log="$proof/trash-places.log"
"$binary" "$HOME" >"$log" 2>&1 & pid=$!
wait_for(){ for _ in $(seq 1 150);do grep -Eq "$1" "$log"&&return 0;sleep .1;done;cat "$log";return 1; }
wait_for '^MELANIA_PLACE_GEOMETRY Documenti '
win="$(xdotool search --onlyvisible --name 'home — Melania Files'|tail -1)"
xdotool windowfocus --sync "$win"
click_place(){
    local xy x y
    xy="$(awk -v label="$1" '$1=="MELANIA_PLACE_GEOMETRY"&&$2==label{print $3,$4}' "$log"|tail -1)"
    read -r x y <<<"$xy";xdotool mousemove --window "$win" "$x" "$y" click 1
}
click_place Documenti
wait_for '^MELANIA_PLACE_NAVIGATED=.*Documenti icon=folder-documents$'
wait_for '^MELANIA_CURRENT_FOLDER_ICON=folder-documents path=.*Documenti$'
scrot -z -o "$proof/documenti.png"
click_place Immagini
wait_for '^MELANIA_PLACE_NAVIGATED=.*Foto di Famiglia icon=folder-pictures$'
wait_for '^MELANIA_CURRENT_FOLDER_ICON=folder-pictures path=.*Foto di Famiglia$'
scrot -z -o "$proof/immagini.png"
# Local sidebar navigation must open Cestino in the original window/tab.
click_place Cestino
wait_for '^MELANIA_TRASH_TAB_RENDERED mode=medium-icons count=2$'
test "$(xdotool getwindowname "$win")" = 'Cestino — Melania Files'
scrot -z -o "$proof/trash-grid.png"
xdotool key --clearmodifiers alt+Left
sleep .35
test "$(xdotool getwindowname "$win")" = 'Foto di Famiglia — Melania Files'
xdotool key --clearmodifiers alt+Right
sleep .35
test "$(xdotool getwindowname "$win")" = 'Cestino — Melania Files'
for mode in '1 small-icons' '2 medium-icons' '3 large-icons' '4 list' '5 details';do
    read -r key name <<<"$mode"
    xdotool key --clearmodifiers "ctrl+$key"
    wait_for "^MELANIA_TRASH_TAB_RENDERED mode=$name count=2$"
done
scrot -z -o "$proof/trash-details.png"
# No destructive Delete/F2 handling while in Trash.
xdotool key --clearmodifiers ctrl+a Delete
test "$(gio list trash:///|wc -l)" = 2
wait_for '^MELANIA_TRASH_RESTORE_GEOMETRY '
read -r rx ry <<<"$(awk '$1=="MELANIA_TRASH_RESTORE_GEOMETRY"{print $2,$3}' "$log"|tail -1)"
xdotool mousemove --window "$win" "$rx" "$ry" click 1
wait_for '^MELANIA_TRASH_RESTORED=1 refused=1$'
grep -Fxq 'recover-me' "$HOME/Documenti/Recover-fixture.txt"
grep -Fxq 'keep-existing' "$HOME/Documenti/Collision-fixture.txt"
test "$(gio list trash:///)" = Collision-fixture.txt
# Separate desktop-style command opens a normal browser window on the virtual URI.
"$binary" trash:/// >>"$log" 2>&1
for _ in $(seq 1 60);do [[ "$(xdotool search --onlyvisible --name 'Cestino — Melania Files'|wc -l)" -ge 2 ]]&&break;sleep .1;done
test "$(xdotool search --onlyvisible --name 'Cestino — Melania Files'|wc -l)" -ge 2
scrot -z -o "$proof/trash-desktop-open.png"
echo 'MELANIA_FILES_TRASH_PLACES=PASS'
INNER
