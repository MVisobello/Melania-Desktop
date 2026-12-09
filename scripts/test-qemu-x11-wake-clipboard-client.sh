#!/usr/bin/env bash
# Xvfb input exercises the isolated GTK protection only, never S3 or clipboard routing.
set -euo pipefail
probe="${1:?GTK fixture binary}"
normal="${2:?normal GTK binary}"
report="${3:?report directory}"
mkdir -p "$report"
token=3c14f09810daadac67293ca27c65528f
export GDK_BACKEND=x11 GSK_RENDERER=cairo GTK_A11Y=none
unset MELANIA_QEMU_X11_MULTIHEAD_GEOMETRY
set +e
MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN="$token" "$normal" X11 >"$report/normal.log" 2>&1
normal_status=$?
MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN=not-a-token "$probe" WAYLAND >"$report/invalid.log" 2>&1
invalid_status=$?
set -e
[[ "$normal_status" == 2 && "$invalid_status" == 2 ]]
child=
trap '[[ -z "$child" ]] || kill "$child" 2>/dev/null || true' EXIT
MELANIA_QEMU_X11_WAKE_CLIPBOARD_TOKEN="$token" MELANIA_QEMU_X11_SLEEP_ROUNDTRIP=YES_DISPOSABLE_QEMU \
  "$probe" X11 >"$report/client.log" 2>&1 &
child=$!
wait_for() {
  local marker="$1"
  for ((n=0;n<100;n++)); do
    grep -Eq "$marker" "$report/client.log" && return 0
    kill -0 "$child" 2>/dev/null || break
    sleep .05
  done
  cat "$report/client.log" >&2
  return 1
}
wait_for '^MELANIA_QEMU_X11_CONTINUITY_BEFORE role=X11 '
wid="$(xdotool search --onlyvisible --name '^X11$')"
[[ "$wid" =~ ^[0-9]+$ ]]
xdotool windowfocus --sync "$wid"
xdotool key F6 F7
sleep .15
! grep -Eq 'WAKE_CLIP_CLIENT|CLIP_X11_COPY_REQUEST|PASTE_FAILED' "$report/client.log"
xdotool key F9
wait_for '^MELANIA_QEMU_X11_CONTINUITY_AFTER role=X11 '
xdotool key F10
wait_for 'phase=armed digest=-'
xdotool key F6
digest="$(printf 'melania-wake:%s:X11' "$token" | sha256sum | cut -d' ' -f1)"
wait_for "phase=copy digest=$digest"
xdotool key F7
set +e
wait "$child"
status=$?
child=
set -e
[[ "$status" == 1 ]]
grep -Fxq 'MELANIA_QEMU_X11_WAKE_CLIP_FIXTURE_FAIL=paste_is_local_or_repeated' "$report/client.log"
! grep -Eq 'phase=pasted|PEER_BYTES_VERIFIED' "$report/client.log"
