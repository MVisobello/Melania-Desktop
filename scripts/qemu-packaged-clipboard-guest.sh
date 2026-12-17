#!/usr/bin/env bash
# Called only by the authenticated packaged preview fixture, not installed.
set -euo pipefail
[[ "$#" == 5 && "${MELANIA_QEMU_PACKAGED_CLIPBOARD:-}" == YES_DISPOSABLE_QEMU ]]
witness="$1" socket="$2" authority="$3" work="$4" compositor="$5"
[[ "$EUID" != 0 && "$compositor" =~ ^[1-9][0-9]*$ && -S "$XDG_RUNTIME_DIR/$socket" ]]
[[ ! -L "$witness" && "$(stat -c '%u:%a:%F' "$witness")" == '0:755:regular file' ]]
[[ "$authority" == "$XDG_RUNTIME_DIR"/melania-xauth-*/Xauthority && ! -L "$authority" ]]
[[ "$(stat -c '%u:%a:%F' "$authority")" == "$EUID:600:regular file" ]]
[[ ! -L "$work" && "$(stat -c '%u:%a:%F' "$work")" == "$EUID:700:directory" ]]
kill -0 "$compositor"
xpid= wpid=
trap 'for pid in "$xpid" "$wpid"; do if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi; done' EXIT
timeout -k 2s 100s env -i PATH=/usr/bin:/bin LC_ALL=C HOME="$HOME" GDK_BACKEND=x11 \
  MELANIA_QEMU_X11_MULTIHEAD_GEOMETRY=YES_DISPOSABLE_QEMU GSK_RENDERER=cairo DISPLAY=:317 XAUTHORITY="$authority" "$witness" X11 &
xpid=$!
timeout -k 2s 100s env -i PATH=/usr/bin:/bin LC_ALL=C HOME="$HOME" GDK_BACKEND=wayland \
  GSK_RENDERER=cairo XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" WAYLAND_DISPLAY="$socket" "$witness" WAYLAND &
wpid=$!
wait "$xpid"
xpid=
kill -0 "$compositor"
wait "$wpid"
wpid=
kill -0 "$compositor"
printf '%s\n' 'MELANIA_PACKAGED_CLIP_CLIENTS_EXITED_NORMALLY=true'
