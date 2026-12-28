#!/usr/bin/env bash
# Real local playback and inspector pixels inside an isolated nested session.
set -euo pipefail
ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
BIN="$ROOT/target/debug"
out="$ROOT/reports/files-media"
mkdir -p "$out"
tmp="$(mktemp -d)"
log="$out/files-media.log"
pid=''
pulse=''
cleanup(){
  if [[ -n "$pid" ]];then kill "$pid" 2>/dev/null || true;wait "$pid" 2>/dev/null || true;fi
  if [[ -n "$pulse" ]];then kill "$pulse" 2>/dev/null || true;wait "$pulse" 2>/dev/null || true;fi
  rm -rf -- "$tmp"
}
trap cleanup EXIT
trap 'scrot -z -o "$out/media-failure.png" || true;cat "$log" || true' ERR
export HOME="$tmp/home" XDG_RUNTIME_DIR="$tmp/run" XDG_CONFIG_HOME="$tmp/config" XDG_DATA_HOME="$tmp/data" XDG_STATE_HOME="$tmp/state"
export PATH="$BIN:$PATH" MELANIA_ROOT="$ROOT" GDK_BACKEND=wayland
export MELANIA_SMOKE_FILES_MEDIA=1 MELANIA_SMOKE_FILES_GRID=1 MELANIA_SMOKE_FILES_TABS=1
mkdir -m 700 -p "$HOME" "$XDG_RUNTIME_DIR" "$XDG_CONFIG_HOME/melania" "$XDG_DATA_HOME" "$XDG_STATE_HOME"
mkdir -p "$HOME/Desktop"
printf 'XDG_DESKTOP_DIR="$HOME/Desktop"\n' > "$XDG_CONFIG_HOME/user-dirs.dirs"
printf 'icon_theme=Melania-Fluent-Light\naero_glass=true\nfiles_view_mode=details\n' > "$XDG_CONFIG_HOME/melania/settings.conf"

# A real private audio sink (no speaker required) and a silent PCM fixture.
# No system audio settings or external media are used.
for cmd in gst-launch-1.0 gst-inspect-1.0 pulseaudio pactl; do command -v "$cmd"; done
export PULSE_SERVER="unix:$tmp/pulse.sock"
export GST_PLUGIN_FEATURE_RANK=pulsesink:512
gst-inspect-1.0 pulsesink >/dev/null
pulseaudio --daemonize=no --exit-idle-time=-1 --log-target=stderr --use-pid-file=no -n \
    --load="module-native-protocol-unix socket=$tmp/pulse.sock auth-anonymous=1" \
    --load="module-null-sink sink_name=melania_media_test" > "$out/audio-test.log" 2>&1 &
pulse=$!
for _ in $(seq 1 50);do pactl info >/dev/null 2>&1 && break;sleep .1;done
pactl info
pactl set-default-sink melania_media_test
python3 - "$HOME" <<'PY'
from pathlib import Path
from PIL import Image
import sys,wave,struct
home=Path(sys.argv[1])
with wave.open(str(home/'1-Audio.wav'),'wb') as wav:
    wav.setnchannels(1);wav.setsampwidth(2);wav.setframerate(16000)
    wav.writeframes(b'\x00\x00'*(16000*15))
# Deliberate, known camera tags and synthetic image; the metadata is actually
# encoded into its JPEG APP1 EXIF segment, not supplied to Melania separately.
p=home/'2-Photo.jpg'
Image.new('RGB',(160,96),(220,40,120)).save(p)
tiff=bytearray(b'II*\x00\x08\x00\x00\x00')
tiff+=struct.pack('<H',3)
tiff+=struct.pack('<HHI4s',0x10f,2,4,b'ABC\x00')
tiff+=struct.pack('<HHI4s',0x110,2,4,b'CAM\x00')
tiff+=struct.pack('<HHII',0x8769,4,1,50)
tiff+=struct.pack('<I',0)
tiff+=struct.pack('<H',1)
tiff+=struct.pack('<HHII',0x9003,2,20,68)
tiff+=struct.pack('<I',0)
tiff+=b'2026:12:28 11:22:33\x00'
jpeg=p.read_bytes()
app=b'Exif\x00\x00'+tiff
p.write_bytes(jpeg[:2]+b'\xff\xe1'+struct.pack('>H',len(app)+2)+app+jpeg[2:])
(home/'3-Plain.txt').write_text('Documento di prova')
PY
gst-launch-1.0 -q videotestsrc pattern=smpte num-buffers=240 ! \
  video/x-raw,width=320,height=180,framerate=15/1 ! videoconvert ! vp8enc deadline=1 ! \
  webmmux ! filesink location="$HOME/4-Video.webm"
test -s "$HOME/4-Video.webm"

"$BIN/melania-compositor" --command "$BIN/melania-desktop-surface" --command "$BIN/melania-panel" --command "$BIN/melania-files" >"$log" 2>&1 &
pid=$!
wait_for(){
  local pattern="$1"
  for _ in $(seq 1 160);do grep -Eq "$pattern" "$log" && return 0;kill -0 "$pid";sleep .1;done
  echo "Missing marker: $pattern" >&2;return 1
}
wait_for '^MELANIA_GRID_GEOMETRY mode=details count=5 boxes='
export MELANIA_CONTROL_SOCKET="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-*control.sock' -print -quit)"
test -S "$MELANIA_CONTROL_SOCKET"
files="$("$BIN/melania-winctl" list | awk -F '\t' '/Melania Files/ {print $1;exit}')"
[[ "$files" =~ ^[0-9]+$ ]]
"$BIN/melania-winctl" activate "$files"
host="$(xdotool search --onlyvisible --pid "$pid" 2>/dev/null | head -n1 || true)"
if [[ -z "$host" ]];then host="$(xdotool search --onlyvisible --name . | head -n1)";fi
xdotool windowfocus --sync "$host"
sleep .5
click_tile(){
  local box x y
  box="$(awk -v i="$1" '$1=="MELANIA_GRID_GEOMETRY"&&$2=="mode=details"&&$3=="count=5"{split(substr($4,7),a,",");v=a[i]}END{print v}' "$log")"
  [[ "$box" =~ ^[0-9]+:[0-9]+:[0-9]+:[0-9]+$ ]]
  IFS=: read -r x y _ _ <<< "$box"
  xdotool mousemove "$((x+59))" "$((y+57))" click 1
}
click_control(){
  local x y
  read -r x y < <(awk -v key="$1" '$1==key{split($2,a,"=");split($3,b,"=");x=a[2];y=b[2]}END{print x,y}' "$log")
  [[ "$x" =~ ^[0-9]+$ && "$y" =~ ^[0-9]+$ ]]
  xdotool mousemove "$((x+59))" "$((y+57))" click 1
}
click_tile 2
wait_for '^MELANIA_MEDIA_PLAY_CONTROL '
sleep .35
! grep -q '^MELANIA_MEDIA_PREPARED ' "$log"
! grep -q '^MELANIA_MEDIA_ADVANCING ' "$log"
click_control MELANIA_MEDIA_PLAY_CONTROL
wait_for '^MELANIA_MEDIA_PREPARED audio=true video=false seekable=true duration=[1-9][0-9]+$'
wait_for '^MELANIA_MEDIA_ADVANCING position=[1-9][0-9]+ video=false$'
# The test plays into the private virtual sink; prove that a real sink input
# is attached, not just a media timestamp from a decoder without audio.
pactl list short sink-inputs | tee "$out/audio-sink-inputs.txt"
test -s "$out/audio-sink-inputs.txt"
wait_for '^MELANIA_MEDIA_SEEK_CONTROL '
sleep .5
scrot -z -o "$out/melania-files-audio.png"
click_control MELANIA_MEDIA_PLAY_CONTROL
wait_for '^MELANIA_MEDIA_PAUSED position=[1-9][0-9]+$'
before="$(grep -c '^MELANIA_MEDIA_ADVANCING ' "$log")"
sleep .7
[[ "$(grep -c '^MELANIA_MEDIA_ADVANCING ' "$log")" == "$before" ]]
click_control MELANIA_MEDIA_SEEK_CONTROL
wait_for '^MELANIA_MEDIA_SEEK_REQUEST position=[1-9][0-9]+$'
click_control MELANIA_MEDIA_VOLUME_CONTROL
wait_for '^MELANIA_MEDIA_VOLUME value=0\.[0-4][0-9]$'
click_control MELANIA_MEDIA_PLAY_CONTROL
# Verify actual playback resumed near the seek destination rather than just a
# synthetic click log. For a 15s clip, the 70% seek must cross 7s.
for _ in $(seq 1 100);do
  awk '/^MELANIA_MEDIA_ADVANCING /{split($2,p,"=");if(p[2]>7000000)ok=1}END{exit !ok}' "$log" && break
  sleep .1
done
awk '/^MELANIA_MEDIA_ADVANCING /{split($2,p,"=");if(p[2]>7000000)ok=1}END{exit !ok}' "$log"
click_tile 3
wait_for '^MELANIA_MEDIA_STOPPED$'
wait_for '^MELANIA_PHOTO_METADATA .*160 × 96.*Marca: ABC.*Fotocamera: CAM.*Scattata: 2026:12:28 11:22:33$'
sleep .35
scrot -z -o "$out/melania-files-photo-metadata.png"
# Wait for the new selection's actual control allocation.
previous="$(grep -c '^MELANIA_MEDIA_PLAY_CONTROL ' "$log")"
click_tile 5
for _ in $(seq 1 50);do [[ "$(grep -c '^MELANIA_MEDIA_PLAY_CONTROL ' "$log")" -gt "$previous" ]] && break;sleep .1;done
[[ "$(grep -c '^MELANIA_MEDIA_PLAY_CONTROL ' "$log")" -gt "$previous" ]]
click_control MELANIA_MEDIA_PLAY_CONTROL
wait_for '^MELANIA_MEDIA_PREPARED audio=false video=true seekable=true duration=[1-9][0-9]+$'
wait_for '^MELANIA_MEDIA_ADVANCING position=[1-9][0-9]+ video=true$'
wait_for '^MELANIA_MEDIA_FRAME '
sleep .5
scrot -z -o "$out/melania-files-video.png"
# Inspect the actual allocated video texture, not the background wallpaper
# or an unrelated preview. Its synthetic SMPTE color bars must be present.
python3 - "$log" "$out/melania-files-video.png" <<'PY'
from PIL import Image
from pathlib import Path
import re,sys
matches=re.findall(r'^MELANIA_MEDIA_FRAME x=(\d+) y=(\d+) w=(\d+) h=(\d+)$',Path(sys.argv[1]).read_text(),re.M)
x,y,w,h=map(int,matches[-1]);assert w>=100 and h>=70
im=Image.open(sys.argv[2]).convert('RGB').crop((x+59,y+57,x+59+w,y+57+h))
r=g=b=0
for red,green,blue in im.getdata():
    r+=red>140 and green<90 and blue<100
    g+=green>140 and red<100 and blue<100
    b+=blue>140 and red<100 and green<100
assert min(r,g,b)>30,(r,g,b)
PY
# Switching tabs cancels the real player and never resumes on return.
stopped="$(grep -c '^MELANIA_MEDIA_STOPPED$' "$log")"
xdotool key --clearmodifiers ctrl+t
for _ in $(seq 1 100);do [[ "$(grep -c '^MELANIA_MEDIA_STOPPED$' "$log")" -gt "$stopped" ]] && break;sleep .1;done
[[ "$(grep -c '^MELANIA_MEDIA_STOPPED$' "$log")" -gt "$stopped" ]]
before="$(grep -c '^MELANIA_MEDIA_ADVANCING ' "$log")"
sleep .7
[[ "$(grep -c '^MELANIA_MEDIA_ADVANCING ' "$log")" == "$before" ]]
"$BIN/melania-winctl" close "$files"
echo "MELANIA_FILES_MEDIA_REAL=PASS" | tee "$out/media-result.txt"
