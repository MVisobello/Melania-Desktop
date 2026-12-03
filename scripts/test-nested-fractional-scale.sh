#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
tmp="$(mktemp -d)"
pid=""
cleanup() {
  if [[ -n "$pid" ]]; then kill "$pid" 2>/dev/null || true; wait "$pid" 2>/dev/null || true; fi
  if [[ -f "$tmp/compositor.log" ]]; then cat "$tmp/compositor.log"; fi
  rm -rf "$tmp"
}
trap cleanup EXIT
mkdir -m 700 "$tmp/runtime" "$tmp/config"
export XDG_RUNTIME_DIR="$tmp/runtime"
export XDG_CONFIG_HOME="$tmp/config"
export MELANIA_NESTED_SCALE_120=180
export MELANIA_DEBUG_RENDER=1
unset WAYLAND_DISPLAY
export WINIT_UNIX_BACKEND=x11 LIBGL_ALWAYS_SOFTWARE=1
protocols="$(pkg-config --variable=pkgdatadir wayland-protocols)"
for pair in "stable/xdg-shell/xdg-shell.xml:xdg-shell" "staging/fractional-scale/fractional-scale-v1.xml:fractional-scale" "stable/viewporter/viewporter.xml:viewporter"; do
  xml="${pair%:*}"; name="${pair#*:}"
  wayland-scanner client-header "$protocols/$xml" "$tmp/$name-client.h"
  wayland-scanner private-code "$protocols/$xml" "$tmp/$name-protocol.c"
done
cc -std=c11 -O2 -I"$tmp" scripts/fractional-scale-client.c "$tmp/"*-protocol.c $(pkg-config --cflags --libs wayland-client) -o "$tmp/client"
target/debug/melania-compositor >"$tmp/compositor.log" 2>&1 &
pid=$!
for _ in $(seq 1 200); do
  socket="$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -type s -name 'melania-[0-9]*' ! -name '*control*' ! -name '*preview*' -printf '%f\n' | head -n 1)"
  [[ -n "$socket" ]] && break
  kill -0 "$pid"
  sleep .1
done
[[ -n "$socket" ]]
export WAYLAND_DISPLAY="$socket"
timeout 20 "$tmp/client" | tee "$tmp/client.log"
grep -F 'MELANIA_FRACTIONAL_CLIENT_FRAME preferred=180 buffer=300x180 logical=200x120' "$tmp/client.log"
grep -F 'MELANIA_NESTED_OUTPUT_SCALE_120=180' "$tmp/compositor.log"
grep -E 'MELANIA_RENDER .*xdg=[1-9][0-9]* ' "$tmp/compositor.log"
echo MELANIA_FRACTIONAL_SCALE_SMOKE_OK
