#!/usr/bin/env bash
# Sourced only by the authenticated, isolated Greetd fixture after seat validation.
[[ "$mode" == native && "$EUID" != 0 && "$LIBSEAT_BACKEND" == logind &&
   -x "$payload/lock-client" ]] || fail invalid_graphical_session_entry
root_observed() {
  local record="$base/$1"
  [[ -f "$record" && ! -L "$record" &&
     "$(stat -c '%u:%a' "$record")" == 0:444 &&
     "$(cat "$record")" == "$XDG_SESSION_ID" ]]
}
await_root() {
  local end=$((SECONDS+240))
  until root_observed "$1"; do
    (( SECONDS < end )) || fail "missing_root_observation: $1"
    if [[ -n "$child" ]]; then kill -0 "$child" || fail compositor_left_authenticated_session; fi
    sleep .1
  done
}
child=
await_root native-observed
# Exercise the packaged observer in this actual login, before any
# compositor opens the KMS device. Ignore caller-supplied identity and bus.
observed="$(XDG_SESSION_ID=not-the-real-login DBUS_SYSTEM_BUS_ADDRESS=unix:path=/nonexistent \
  /usr/bin/melania-native-diagnostic --inspect-native-login)" ||
  fail installed_native_observer_refused_active_session
[[ "$observed" == "MELANIA_NATIVE_LOGIN_OBSERVATION=$XDG_SESSION_ID uid=$EUID seat=seat0 vt=1" ]] ||
  fail installed_native_observer_wrong_active_session
printf '%s\n' "$observed"
client_pid=
cleanup_lock() {
  if [[ -n "$client_pid" ]]; then kill -TERM "$client_pid" 2>/dev/null || true; wait "$client_pid" || true; fi
  if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; fi
}
trap cleanup_lock EXIT
export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
  MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
  MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
  MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
  MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU MELANIA_NATIVE_QEMU_LIVE_LOCK_HOLD=YES_DISPOSABLE_QEMU \
  MELANIA_NATIVE_QEMU_LIVE_LOCK_GRAPHICAL=AUTH_DISPOSABLE_QEMU MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_INSTALLED_LOCK_SHORTCUT=YES_DISPOSABLE_QEMU
exec {console_fd}<&0
/usr/bin/melania-native-diagnostic --experimental-installed-seat <&"$console_fd" > "$work/render.log" 2>&1 &
child=$!
socket=
end=$((SECONDS+35))
while ((SECONDS < end)); do
  socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/render.log" | head -n1)"
  [[ -z "$socket" ]] || break
  kill -0 "$child" || fail installed_graphical_compositor_exited
  sleep .1
done
[[ "$socket" =~ ^melania-native-seat-[1-8]$ && -S "$XDG_RUNTIME_DIR/$socket" &&
   "$(stat -c %u "$XDG_RUNTIME_DIR/$socket")" == "$EUID" &&
   "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native ]] ||
  fail no_installed_graphical_compositor_socket
printf '%s\n' "$child" > "$work/.lock-pid"
mv -T -- "$work/.lock-pid" "$work/lock-pid"
WAYLAND_DISPLAY="$socket" MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM \
  MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_LIVE_LOCK_HOLD_CLIENT=YES_DISPOSABLE_QEMU MELANIA_QEMU_LIVE_LOCK_INPUT_CLIENT=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_LIVE_LOCK_SHORTCUT_CLIENT=YES_DISPOSABLE_QEMU \
  "$payload/lock-client" > "$work/client.log" 2>&1 &
client_pid=$!
await_root lock-complete
kill -TERM "$child"
wait "$child" || fail installed_graphical_compositor_cleanup_failed
child=
wait "$client_pid" || fail original_installed_graphical_client_did_not_close
client_pid=
awk '
  /^MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true$/ && !q {q=NR}
  /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ && !r {r=NR}
  /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ && !d {d=NR}
  /^MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true$/ && !s {s=NR}
  END {exit !(q && q < r && r < d && d < s)}
' "$work/render.log" || fail installed_graphical_console_restore_unverified
for marker in LOCAL_SHORTCUT INPUT_ISOLATED REQUEST_RECHECKED CURRENT_FRONTS_RECHECKED STATE_PUBLISHED; do
  grep -Fqx "MELANIA_NATIVE_QEMU_LIVE_LOCK_${marker}=true" "$work/render.log" ||
    fail "missing_installed_graphical_protection: $marker"
done
grep -Fqx 'MELANIA_NATIVE_SECONDARY_VIRTUAL_CRTC_DISABLED=true' "$work/render.log" &&
  grep -Fqx 'MELANIA_QEMU_LIVE_LOCK_CLIENT_SERVER_CLOSED=true' "$work/client.log" ||
  fail installed_graphical_shutdown_evidence_missing
printf '%s\n' 'MELANIA_QEMU_DM_GRAPHICAL_LOCK_SESSION_PASS=true' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
