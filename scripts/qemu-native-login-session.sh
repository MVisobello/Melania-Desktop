#!/usr/bin/env bash
# This is an immutable QEMU guest fixture command, not a packaged session launcher.
set -Eeuo pipefail
umask 077
export PATH=/usr/bin:/bin
base=/run/melania-native-login
payload=/mnt/melania-native-package
work="$base/user"
[[ "$EUID" != 0 && -f "$base/DISPOSABLE" && "$(stat -c %u "$base/DISPOSABLE")" == 0 &&
   "$(id -un)" == melania-vm-user ]] || exit 78
vendor="$(cat /sys/class/dmi/id/sys_vendor)"
model="$(cat /sys/class/dmi/id/product_name)"
[[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* || "$vendor $model" == *KVM* ]] || exit 78
mode="${1:-}"
[[ $# == 1 && ( "$mode" == native || "$mode" == labwc ) ]] || exit 78
exec >> "$work/$mode.log" 2>&1
fail() { printf 'MELANIA_QEMU_DM_SESSION_FAIL=%s\n' "$*"; exit 1; }
[[ -n "${XDG_SESSION_ID:-}" && "$XDG_SESSION_ID" =~ ^[A-Za-z0-9]+$ &&
   "${XDG_RUNTIME_DIR:-}" == "/run/user/$EUID" && -d "$XDG_RUNTIME_DIR" &&
   "$(stat -c '%u:%a' "$XDG_RUNTIME_DIR")" == "$EUID:700" ]] || fail missing_private_PAM_session
[[ "$(loginctl show-session "$XDG_SESSION_ID" -p Service --value)" == greetd &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p User --value)" == "$EUID" &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p Type --value)" == wayland &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p Remote --value)" == no &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p Seat --value)" == seat0 &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p Active --value)" == yes &&
   "$(loginctl show-session "$XDG_SESSION_ID" -p VTNr --value)" == 1 &&
   "$(cat /sys/class/tty/tty0/active)" == tty1 &&
   "$(readlink /proc/self/fd/0)" == /dev/tty1 ]] || fail not_authenticated_active_DRM_seat
[[ -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]] || fail stale_display
printf 'MELANIA_QEMU_DM_AUTHENTICATED_SESSION=%s uid=%s id=%s\n' "$mode" "$EUID" "$XDG_SESSION_ID"
export LIBSEAT_BACKEND=logind
child=''
cleanup() {
  if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; fi
}
trap cleanup EXIT
if [[ "$mode" == native ]]; then
  export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_QEMU_FRAME_TARGET=24 \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU MELANIA_QEMU_CONTINUOUS_FRAMES=24
  exec {console_fd}<&0
  /usr/bin/melania-native-diagnostic --experimental-wayland-seat <&"$console_fd" > "$work/render.log" 2>&1 &
  child=$!
  socket=''
  for ((i=0;i<320;i++)); do
    socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/render.log" | head -n1)"
    [[ -n "$socket" ]] && break
    kill -0 "$child" 2>/dev/null || break
    sleep .1
  done
  [[ "$socket" =~ ^melania-native-seat-[1-8]$ && -S "$XDG_RUNTIME_DIR/$socket" &&
     "$(stat -c %u "$XDG_RUNTIME_DIR/$socket")" == "$EUID" ]] || fail no_installed_wayland_socket
  [[ "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native ]] ||
    fail not_the_installed_session_binary
  grep -Fxq 'MELANIA_NATIVE_IN_PROCESS_KMS_WORKER_STARTED=true' "$work/render.log" || fail missing_KMS_worker
  MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES=24 \
    WAYLAND_DISPLAY="$socket" timeout --signal=TERM --kill-after=3s 100s "$payload/client" \
      > "$work/client.log" 2>&1 || fail actual_Wayland_client_failed
  wait "$child" || fail native_shutdown_failed
  child=''
  for ((i=1;i<=24;i++)); do
    [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i" "$work/render.log")" == 1 &&
       "$(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$i" "$work/client.log")" == 1 ]] ||
      fail "unverified_Wayland_KMS_frame_$i"
  done
  [[ ! -e "$XDG_RUNTIME_DIR/$socket" ]] || fail stale_native_socket
  awk '
    /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=24$/ {frame=NR}
    /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ {restore=NR}
    /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {closed=NR}
    END {exit !(frame && frame<restore && restore<closed)}
  ' "$work/render.log" || fail no_ordered_native_DRM_release
  printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
else
  [[ -f "$work/native.log" ]] &&
    grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$work/native.log" ||
    fail labwc_started_before_native_release
  # The fallback is a second display-manager login, not a renderer swap
  # inside the old process and never a change to the default session.
  # Noble's packaged wlroots EGL device enumeration crashes with this
  # virtio fixture. Use its explicit CPU renderer only for the Labwc fallback,
  # while still requiring the real DRM backend on the authenticated seat.
  WLR_BACKENDS=drm,libinput WLR_RENDERER=pixman \
  /usr/bin/labwc -C "$work/empty-config" -s "/usr/bin/bash $payload/login-labwc-client.sh" \
    > "$work/labwc-server.log" 2>&1 &
  child=$!
  for ((i=0;i<300;i++)); do
    [[ -f "$work/labwc-client.ok" ]] && break
    kill -0 "$child" 2>/dev/null || break
    sleep .1
  done
  [[ -f "$work/labwc-client.ok" && "$(readlink "/proc/$child/exe")" == /usr/bin/labwc ]] ||
    fail no_real_labwc_client
  kill -TERM "$child"
  wait "$child" || fail labwc_shutdown_failed
  child=''
  printf '%s\n' 'MELANIA_QEMU_DM_LABWC_PIXMAN_DRM_FIXTURE=true'
  printf '%s\n' 'MELANIA_QEMU_DM_LABWC_CLIENT_AND_LOGOUT=true'
fi
