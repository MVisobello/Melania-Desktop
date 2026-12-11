#!/usr/bin/env bash
# Run only from the signed focused disposable-VM entry point.
set -euo pipefail
test "${MELANIA_QEMU_OWNED_REFRESH_GUEST:-}" = YES_DISPOSABLE_QEMU
work="$(mktemp -d)"
server_pid='' client_pid='' gtk_pid=''
trap 'for pid in "$gtk_pid" "$client_pid" "$server_pid"; do [[ -z "$pid" ]] || kill -TERM "$pid" 2>/dev/null || true; done
  for f in "$work"/*.log; do [[ ! -f "$f" ]] || { echo "--- ${f##*/}"; cat "$f"; }; done
  rm -rf "$work"' EXIT
base=/mnt/melania-native
read -r decision < "$base/refresh-decision.txt"
case "$decision" in expire|keep|revert) ;; *) exit 64 ;; esac
first=/sys/class/drm/card0-Virtual-1
second=/sys/class/drm/card0-Virtual-2
probe() {
  MELANIA_QEMU_NATIVE_REFRESH_PROBE=YES_DISPOSABLE_QEMU   MELANIA_QEMU_NATIVE_REFRESH_DUAL_INVENTORY=YES_DISPOSABLE_QEMU   MELANIA_QEMU_DUAL_REFRESH_KERNEL_OFFERS=YES_DISPOSABLE_QEMU   MELANIA_QEMU_ACTIVE_SELECTED_RATE_CAPTURE=YES_DISPOSABLE_QEMU     timeout 15s python3 "$base/refresh-inspect.py" "$@"
}
test "$(cat "$first/status")" = connected
test "$(cat "$first/enabled")" = enabled
test "$(cat "$second/status")" = disconnected
test "$(cat "$second/enabled")" = disabled
left_hash="$(sha256sum < "$first/edid" | cut -d' ' -f1)"
probe --kernel-offers-boundary closed > "$work/closed.json"
printf '%s\n' on > "$second/status"
probe --kernel-offers-boundary stock > "$work/stock.json"
printf '%s\n' off > "$second/status"
probe --wait-right-kernel-notification "$left_hash"
printf '%s\n' on > "$second/status"
probe --kernel-offers-boundary changed > "$work/offers.json"
wait_line() {
  local timeout="$1" file="$2" pattern="$3"
  local end=$((SECONDS+timeout))
  until grep -Eq "$pattern" "$file"; do
    if [[ -n "$server_pid" ]] && ! kill -0 "$server_pid" 2>/dev/null; then
      echo "Owned refresh compositor stopped before $pattern" >&2
      return 1
    fi
    (( SECONDS < end )) || { echo "Owned refresh missing $pattern" >&2; return 1; }
    sleep .05
  done
}
# Match the ordinary disposable two-head compositor startup contract.
env \
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM \
  MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_PREFLIGHT=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE_ROUNDTRIP=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_MULTIHEAD_ASYNC_PREVIEW=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_QEMU_GTK_SECONDARY_STARTUP=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_QEMU_OWNED_SELECTED_REFRESH=YES_DISPOSABLE_QEMU \
  "$base/melania-native" --experimental-wayland-seat </dev/tty1 > "$work/server.log" 2>&1 &
server_pid=$!
wait_line 23 "$work/server.log" '^MELANIA_NATIVE_WAYLAND_SOCKET_READY='
socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/server.log")"
endpoint="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_LIVE_MODE_SOCKET=//p' "$work/server.log")"
test -S "$XDG_RUNTIME_DIR/$socket"
test -S "$endpoint"
[[ "$endpoint" == "$XDG_RUNTIME_DIR"/melania-*-display-preview.sock ]]
env MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM   MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU MELANIA_QEMU_OWNED_REFRESH_CLIENT=YES_DISPOSABLE_QEMU   MELANIA_QEMU_OWNED_REFRESH_DECISION="$decision" WAYLAND_DISPLAY="$socket" timeout -k 2s 106s "$base/melania-two-continuous-client" > "$work/client.log" 2>&1 &
client_pid=$!
wait_line 13 "$work/server.log" '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=2 generation=2$'
probe --dual-secondary-active-rate 60004 > "$work/before.json"
env MELANIA_DISPLAY_PREVIEW_SOCKET="$endpoint" MELANIA_QEMU_GTK_DISPLAY_FIXTURE=YES_DISPOSABLE_QEMU   MELANIA_QEMU_GTK_DISPLAY_SERVER_LOG="$work/server.log" MELANIA_QEMU_GTK_DISPLAY_FIXTURE_OUTPUT=secondary   MELANIA_QEMU_GTK_OWNED_REFRESH=YES_DISPOSABLE_QEMU MELANIA_QEMU_OWNED_REFRESH_DECISION="$decision" MELANIA_QEMU_OWNED_REFRESH_MEASURED="$work/held.measured" GDK_BACKEND=x11 GTK_A11Y=none GSK_RENDERER=cairo   timeout -k 3s 21s xvfb-run -a "$base/melania-gtk-display-fixture" --ignored --exact   qemu_display_fixture::gtk_settings_keeps_live_native_display --nocapture > "$work/gtk.log" 2>&1 &
gtk_pid=$!
wait_line 18 "$work/gtk.log" '^MELANIA_QEMU_GTK_OWNED_REFRESH_TRY=1024x768@74993$'
wait_line 4 "$work/server.log" '^MELANIA_NATIVE_SELECTED_LIVE_REFRESH_APPLY=[1-9][0-9]* after_frame=2$'
probe --dual-secondary-active-rate 74993 > "$work/candidate.json"
touch "$XDG_RUNTIME_DIR/owned-refresh-candidate-sampled"
wait_line 9 "$work/server.log" '^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=4 generation=4$'
probe --dual-secondary-active-rate 74993 > "$work/held.json"
touch "$work/held.measured"
wait "$gtk_pid"; gtk_pid=''
if [[ "$decision" == keep ]]; then
  wait_line 10 "$work/server.log" '^MELANIA_NATIVE_SELECTED_LIVE_REFRESH_KEEP=true$'
  # The same client is held at frame 5 until an independent kernel sample
  # proves Keep survived beyond the real confirmation deadline.
  start="$(cut -d' ' -f1 /proc/uptime)"
  sleep 51
  end="$(cut -d' ' -f1 /proc/uptime)"
  python3 -c 'from decimal import Decimal as D; import sys; print(int((D(sys.argv[2])-D(sys.argv[1]))*1000))'     "$start" "$end" > "$work/kept-duration-ms"
  probe --dual-secondary-active-rate 74993 > "$work/settled.json"
  touch "$XDG_RUNTIME_DIR/owned-refresh-kept-sampled"
else
  wait_for_restore=59
  [[ "$decision" != revert ]] || wait_for_restore=10
  wait_line "$wait_for_restore" "$work/server.log" '^MELANIA_NATIVE_SELECTED_LIVE_REFRESH_RESTORE_MS=[0-9]+$'
  probe --dual-secondary-active-rate 60004 > "$work/settled.json"
  touch "$XDG_RUNTIME_DIR/owned-refresh-restored-sampled"
fi
wait "$client_pid"; client_pid=''
grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=12 generation=12' "$work/server.log"
kill -TERM "$server_pid"
wait_line 13 "$work/server.log" '^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$'
wait "$server_pid"; server_pid=''
grep -Fqx 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_PINNED_CONSOLE_RESTORED=true' "$work/server.log"
printf '%s\n' off > "$second/status"
probe --wait-right-kernel-reset "$left_hash"
printf '%s\n' on > "$second/status"
probe --kernel-offers-boundary stock > "$work/reset.json"
printf '%s\n' detect > "$second/status"
probe --kernel-offers-boundary closed > "$work/final.json"
cmp "$work/closed.json" "$work/final.json"
python3 "$base/refresh-verify.py" "$work" "$decision"
