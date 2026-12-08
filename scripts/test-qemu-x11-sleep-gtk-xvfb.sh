#!/usr/bin/env bash
# Xvfb validates this test client's actual Xlib/GTK behavior, never S3/KMS.
set -euo pipefail
[[ $# == 3 && "${DISPLAY:-}" =~ ^:[0-9]+$ ]] || exit 78
normal="$(realpath -e "$1")"
sleep_probe="$(realpath -e "$2")"
report="$(realpath -m "$3")"
mkdir -p "$report"
pid=''
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
}
trap cleanup EXIT
export GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none
unset MELANIA_QEMU_X11_SLEEP_ROUNDTRIP MELANIA_QEMU_X11_MULTIHEAD_GEOMETRY
wait_log() {
  local file="$1" marker="$2"
  for ((i=0;i<100;i++)); do
    if grep -Eq "$marker" "$file"; then return; fi
    if ! kill -0 "$pid" 2>/dev/null; then break; fi
    sleep .05
  done
  cat "$file" >&2
  return 1
}
starttime() {
  local record
  local -a fields
  record="$(cat "/proc/$1/stat")"
  read -r -a fields <<< "${record##*) }"
  printf '%s\n' "${fields[19]}"
}
capture_window() {
  local xid="$1" name="$2" rgb="$3" rendered
  for ((i=0;i<40;i++)); do
    xwd -silent -id "$xid" -out "$report/$name.xwd"
    convert "xwd:$report/$name.xwd" "$report/$name.ppm"
    rendered="$(convert "$report/$name.ppm" -crop 1x1+24+24 -depth 8 rgb:- | od -An -tu1 | xargs)"
    if [[ "$rendered" == "$rgb" ]]; then return; fi
    sleep .05
  done
  printf 'Wrong Xvfb pixels: wanted %s, got %s\n' "$rgb" "$rendered" >&2
  return 1
}
CODE=0
MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=YES_DISPOSABLE_QEMU "$normal" X11 >/dev/null 2>"$report/normal-opt-in-refusal.log" || CODE=$?
[[ $CODE == 2 ]] && grep -Fq 'explicitly built test binary' "$report/normal-opt-in-refusal.log"
"$normal" X11 >"$report/normal.log" 2>&1 &
pid=$!
wait_log "$report/normal.log" '^MELANIA_QEMU_CLIP_X11_CLIENT_READY=true$'
normal_xid="$(timeout 5s xdotool search --sync --onlyvisible --name '^X11$' | head -n1)"
capture_window "$normal_xid" normal '214 59 36'
xdotool windowfocus --sync "$normal_xid" key F6
wait_log "$report/normal.log" '^MELANIA_QEMU_CLIP_X11_COPY_REQUEST=true$'
! grep -Fq 'MELANIA_QEMU_X11_CONTINUITY_' "$report/normal.log"
cleanup
pid=''
CODE=0
MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=invalid "$sleep_probe" X11 >"$report/invalid-opt-in.log" 2>&1 || CODE=$?
[[ $CODE == 2 ]]
MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=YES_DISPOSABLE_QEMU "$sleep_probe" X11 >"$report/continuity.log" 2>&1 &
pid=$!
wait_log "$report/continuity.log" '^MELANIA_QEMU_X11_CONTINUITY_BEFORE role=X11 '
before="$(sed -n 's/^MELANIA_QEMU_X11_CONTINUITY_BEFORE //p' "$report/continuity.log")"
[[ "$before" =~ ^role=X11\ pid=([1-9][0-9]*)\ start=([1-9][0-9]*)\ xid=(0x[1-9a-f][0-9a-f]*)\ size=([1-9][0-9]*x[1-9][0-9]*)$ ]]
actual_pid="${BASH_REMATCH[1]}"
actual_start="${BASH_REMATCH[2]}"
xid="${BASH_REMATCH[3]}"
[[ "$actual_pid" == "$pid" && "$actual_start" == "$(starttime "$pid")" &&
   "$(readlink "/proc/$pid/exe")" == "$sleep_probe" ]]
capture_window "$xid" before '214 59 36'
xdotool windowfocus --sync "$xid" key F9
wait_log "$report/continuity.log" '^MELANIA_QEMU_X11_CONTINUITY_AFTER role=X11 '
after="$(sed -n 's/^MELANIA_QEMU_X11_CONTINUITY_AFTER //p' "$report/continuity.log")"
[[ "$before" == "$after" && "$actual_start" == "$(starttime "$pid")" ]]
capture_window "$xid" after '94 201 88'
xdotool key F9
sleep .2
[[ "$(grep -c '^MELANIA_QEMU_X11_CONTINUITY_AFTER role=X11 ' "$report/continuity.log")" == 1 ]]
cmp -s "$report/before.ppm" "$report/after.ppm" && exit 1
printf '%s\n' 'MELANIA_XVFB_X11_ORIGINAL_CLIENT_SINGLE_REDRAW_PASS=true'
