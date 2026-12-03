#!/usr/bin/env bash
# Real nested Melania desktop, with actual GTK icon lookups and compositor pixels.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
export MELANIA_ROOT="$ROOT"
BIN="$ROOT/target/debug"
color="${1:?choose yellow or green}"
case "$color" in
  yellow) expected=Melania-Fluent-Light ;;
  green) expected=Melania-Fluent-Light-folders-green ;;
  *) exit 2 ;;
esac
out="$ROOT/reports/folder-colors"
mkdir -p "$out"
tmp="$(mktemp -d)"
pid=''
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/runtime" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data"
export XDG_STATE_HOME="$tmp/state" GDK_BACKEND=wayland
export MELANIA_SMOKE_FOLDER_COLORS=1 MELANIA_SMOKE_FILES_LISTING=1
mkdir -m 700 -p "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
mkdir -p "$HOME/Desktop/Cartella" "$HOME/Desktop/Immagini" "$HOME/Desktop/Progetti"
mkdir -p "$HOME/Archivio" "$HOME/Progetti" "$HOME/Download" "$HOME/Immagini" "$HOME/Documenti" "$HOME/Musica"
printf 'Materiale dimostrativo\n' > "$HOME/Note.txt"
printf 'folder_color=%s\n' "$color" > "$XDG_CONFIG_HOME/melania/settings.conf"
log="$out/$color.log"
"$BIN/melania-compositor" --command "$BIN/melania-desktop-surface" \
  --command "$BIN/melania-panel" --command "$BIN/melania-files" >"$log" 2>&1 &
pid=$!
found=0
for _ in $(seq 1 200); do
  kill -0 "$pid"
  if grep -Fqx "MELANIA_PANEL_ICON_THEME_SELECTED=$expected" "$log" &&
     grep -q '^MELANIA_FILES_LISTING_READY count=[1-9]' "$log"; then found=1; break; fi
  sleep .15
done
[[ "$found" == 1 ]] || { cat "$log"; exit 1; }
themes="$ROOT/dist/melania-fluent-icons"
grep -Fq "MELANIA_FILES_FOLDER_COLOR_LOOKUP folder $themes/$expected/places/" "$log"
for glyph in folder-documents folder-projects folder-download user-trash user-trash-full; do
  grep -Fq "MELANIA_FILES_FOLDER_COLOR_LOOKUP $glyph $themes/Melania-Fluent-Light/places/" "$log"
done
MELANIA_CONTROL_SOCKET="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*control.sock' -print -quit)"
export MELANIA_CONTROL_SOCKET
test -S "$MELANIA_CONTROL_SOCKET"
files="$("$BIN/melania-winctl" list | awk -F '\t' '/Melania Files/ {print $1;exit}')"
[[ "$files" =~ ^[0-9]+$ ]]
"$BIN/melania-winctl" activate "$files"
sleep 1
scrot -z -o "$out/melania-aero-$color.png"
thumb="$("$BIN/melania-winctl" preview "$files")"
cp -- "$thumb" "$out/file-$color.bmp"
test -s "$out/melania-aero-$color.png"
echo "MELANIA_REAL_FOLDER_SCREENSHOT=$color"
