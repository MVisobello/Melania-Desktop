#!/usr/bin/env bash
# Real headless wlroots outputs and screencopy, isolated from the host session.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "$0")/.." && pwd)"
out="$ROOT/reports/output-wallpapers"
mkdir -p "$out"
tmp="$(mktemp -d)"
pid= surface_pid=
cleanup(){
  [[ -z "$surface_pid" ]] || { kill "$surface_pid" 2>/dev/null || true; wait "$surface_pid" 2>/dev/null || true; }
  [[ -z "$pid" ]] || { kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; }
  cp "$tmp/labwc.log" "$out/labwc.log" 2>/dev/null || true
  cp "$tmp/surface.log" "$out/surface.log" 2>/dev/null || true
  rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -m 700 -p "$tmp/runtime" "$tmp/config/melania" "$tmp/home/Desktop" "$tmp/data" "$tmp/state"
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/runtime" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data" XDG_STATE_HOME="$tmp/state"
export WLR_BACKENDS=headless WLR_HEADLESS_OUTPUTS=2 WLR_RENDERER=pixman
export GDK_BACKEND=wayland GSK_RENDERER=cairo GTK_A11Y=none MELANIA_EXTERNAL_COMPOSITOR=labwc MELANIA_SMOKE_OUTPUT_WALLPAPERS=1
unset DISPLAY WAYLAND_DISPLAY MELANIA_WALLPAPER
python3 - "$tmp" <<'PY'
from PIL import Image,ImageDraw
from pathlib import Path
import sys
root=Path(sys.argv[1])
Image.new("RGB",(640,480),(225,24,24)).save(root/"red.png")
Image.new("RGB",(640,480),(15,191,34)).save(root/"green.png")
p=Image.new("RGB",(1280,480),(225,24,24))
ImageDraw.Draw(p).rectangle((640,0,1279,479),fill=(15,191,34))
p.save(root/"panorama.png")
PY
cat > "$tmp/config/melania/settings.conf" <<CONF
desktop_wallpaper=$tmp/panorama.png
desktop_wallpaper_fit=fill
desktop_show_icons=false
CONF
labwc -C "$tmp/config" >"$tmp/labwc.log" 2>&1 &
pid=$!
for _ in $(seq 1 100); do
  socket="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'wayland-*' -print -quit)"
  [[ -n "$socket" ]] && break
  kill -0 "$pid" || { cat "$tmp/labwc.log";exit 1; }
  sleep .1
done
[[ -S "$socket" ]]
export WAYLAND_DISPLAY="$(basename "$socket")"
mapfile -t heads < <(wlr-randr | awk '/^[^[:space:]]/{print $1}')
[[ "${#heads[@]}" == 2 ]] || { wlr-randr; exit 1; }
wlr-randr --output "${heads[0]}" --custom-mode 640x480 --pos 0,0 --output "${heads[1]}" --custom-mode 640x480 --pos 640,0
wlr-randr | tee "$out/outputs.txt"
"$ROOT/target/debug/melania-desktop-surface" >"$tmp/surface.log" 2>&1 &
surface_pid=$!
wait_for(){
  local pattern="$1"
  for _ in $(seq 1 100); do
    grep -Eq "$pattern" "$tmp/surface.log" && return 0
    kill -0 "$surface_pid" || break
    sleep .1
  done
  cat "$tmp/surface.log";return 1
}
wait_for '^MELANIA_WALLPAPER_MODE=Common outputs=2 span=false$'
key_for(){
  awk -v connector="$1" '$1=="MELANIA_WALLPAPER_OUTPUT" && $2=="connector="connector {sub(/^key=/,"",$3);key=$3}END{print key}' "$tmp/surface.log"
}
key0="$(key_for "${heads[0]}")";key1="$(key_for "${heads[1]}")"
[[ "$key0" =~ ^[0-9a-f]+$ && "$key1" =~ ^[0-9a-f]+$ && "$key0" != "$key1" ]]
printf 'mode=per-output\noutput.%s=%s/red.png\noutput.%s=%s/green.png\n' "$key0" "$tmp" "$key1" "$tmp" >"$tmp/config/melania/wallpaper-outputs.conf"
wait_for '^MELANIA_WALLPAPER_MODE=PerOutput outputs=2 span=false$'
sleep .35
grim -o "${heads[0]}" "$out/per-output-left.png"
grim -o "${heads[1]}" "$out/per-output-right.png"
printf 'mode=span\n' >"$tmp/config/melania/wallpaper-outputs.conf"
wait_for '^MELANIA_WALLPAPER_MODE=Span outputs=2 span=true$'
sleep .35
grim -o "${heads[0]}" "$out/span-left.png"
grim -o "${heads[1]}" "$out/span-right.png"
python3 - "$out" <<'PY'
from pathlib import Path
from PIL import Image
import sys
root=Path(sys.argv[1])
for name,target in [
    ('per-output-left.png',(225,24,24)),('per-output-right.png',(15,191,34)),
    ('span-left.png',(225,24,24)),('span-right.png',(15,191,34))]:
    im=Image.open(root/name).convert("RGB")
    assert im.size==(640,480), (name,im.size)
    for x,y in ((80,80),(320,240),(560,400)):
        pixel=im.getpixel((x,y))
        assert max(abs(a-b) for a,b in zip(pixel,target))<=4,(name,pixel,target)
print("MELANIA_OUTPUT_WALLPAPER_REAL_PIXELS=PASS")
PY
# Disable the secondary (not the compositor-assigned interactive desktop).
primary="$(awk '$1=="MELANIA_WALLPAPER_OUTPUT" && $NF=="primary=true"{sub(/^connector=/,"",$2);v=$2}END{print v}' "$tmp/surface.log")"
secondary="${heads[0]}"
[[ "$secondary" != "$primary" ]] || secondary="${heads[1]}"
wlr-randr --output "$secondary" --off
wait_for '^MELANIA_WALLPAPER_MODE=Span outputs=1 span=true$'
# A reduced topology must recompute the panorama over the single active
# screen, not just report a marker with its previous half still painted.
sleep .35
grim -o "$primary" "$out/single-active.png"
python3 - "$out/single-active.png" <<'PYPIX'
from PIL import Image
import sys
im=Image.open(sys.argv[1]).convert("RGB")
assert im.size==(640,480), im.size
for x,target in [(120,(225,24,24)),(520,(15,191,34))]:
    assert max(abs(a-b) for a,b in zip(im.getpixel((x,240)),target))<=4
print("MELANIA_OUTPUT_WALLPAPER_SINGLE_ACTIVE=PASS")
PYPIX
kill -0 "$pid"
wlr-randr --output "$secondary" --on --custom-mode 640x480 --pos "$([[ "$secondary" == "${heads[0]}" ]] && echo 0 || echo 640)",0
# Require a fresh render marker, not a stale result from the pre-disconnect run.
for _ in $(seq 1 100);do
  [[ "$(grep -c '^MELANIA_WALLPAPER_MODE=Span outputs=2 span=true$' "$tmp/surface.log")" -ge 2 ]] && break
  sleep .1
done
[[ "$(grep -c '^MELANIA_WALLPAPER_MODE=Span outputs=2 span=true$' "$tmp/surface.log")" -ge 2 ]]
sleep .35
kill -0 "$pid"
kill -0 "$surface_pid"
grim -o "${heads[0]}" "$out/restored-left.png"
grim -o "${heads[1]}" "$out/restored-right.png"
python3 - "$out" <<'PY'
from PIL import Image
from pathlib import Path
import sys
root=Path(sys.argv[1])
for name,color in [('restored-left.png',(225,24,24)),('restored-right.png',(15,191,34))]:
    im=Image.open(root/name).convert("RGB")
    assert max(abs(a-b) for a,b in zip(im.getpixel((320,240)),color))<=4
print("MELANIA_OUTPUT_WALLPAPER_HOTPLUG=PASS")
PY
