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
  frames=24 client_timeout=100s
  client_extra=()
  persistent=no
  if [[ -f "$payload/login-workload" ]]; then
    [[ "$(cat "$payload/login-workload")" == persistent && -f "$payload/login-measure.py" ]] ||
      fail invalid_authenticated_workload
    persistent=yes
    frames=48 client_timeout=175s
    client_extra+=(MELANIA_QEMU_CONTINUOUS_CLIENT_IDLE_AFTER=24)
  fi
  readiness_profile=off
  if [[ -e "$payload/login-readiness" ]]; then
    [[ "$persistent" == yes ]] || fail readiness_requires_persistent_login
    readiness_profile="$(cat "$payload/login-readiness")"
    case "$readiness_profile" in
      ready) export MELANIA_NATIVE_READY_WAKE_QEMU=AUTHENTICATED_PERSISTENT_QEMU ;;
      poll) unset MELANIA_NATIVE_READY_WAKE_QEMU ;;
      *) fail unknown_readiness_sample ;;
    esac
  fi
  export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU
  if [[ "$persistent" == yes ]]; then
    export MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU
    export MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU
  else
    export MELANIA_NATIVE_QEMU_FRAME_TARGET=24 MELANIA_QEMU_CONTINUOUS_FRAMES=24
  fi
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
  MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES="$frames" \
    WAYLAND_DISPLAY="$socket" env "${client_extra[@]}" \
      timeout --signal=TERM --kill-after=3s "$client_timeout" "$payload/client" \
      > "$work/client.log" 2>&1 || fail actual_Wayland_client_failed
  if [[ "$persistent" == yes ]]; then
    # App stopped committing after frame 48. Capture process-only
    # resources during a separate measured quiet window; this is QEMU,
    # and a missing GPU counter is not reported as zero utilisation.
    grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=48' "$work/client.log" ||
      fail missing_real_idle_resume_or_frames
    [[ "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native &&
       -S "$XDG_RUNTIME_DIR/$socket" ]] || fail native_exited_before_idle_sample
    if [[ "$readiness_profile" != off ]]; then
      # Authenticate that the application teardown's last scanout has
      # reached KMS before sampling an untouched compositor at rest.
      for ((i=0;i<100;i++)); do
        [[ "$(grep -Fxc 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=49' "$work/render.log")" == 1 ]] && break
        kill -0 "$child" 2>/dev/null || fail compositor_stopped_before_idle_marker
        sleep .1
      done
      [[ "$(grep -Fxc 'MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=49' "$work/render.log")" == 1 &&
         "$(grep -c '^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=' "$work/render.log")" == 49 ]] ||
        fail compositor_not_at_known_quiet_scanout
      idle_binary="$(sha256sum "/proc/$child/exe" | cut -d' ' -f1)"
      [[ "$idle_binary" =~ ^[0-9a-f]{64}$ ]] || fail missing_exact_idle_executable_digest
    fi
    /usr/bin/python3 "$payload/login-measure.py" "$child" --seconds 12 --workload idle --memory-interval 3 \
      > "$work/idle-resources.json" || fail unavailable_authenticated_idle_sample
    /usr/bin/python3 - "$work/idle-resources.json" "$child" <<'PY_RESOURCES'
import json
import math
from pathlib import Path
import sys
doc=json.loads(Path(sys.argv[1]).read_text())
cpu=doc.get("cpu_pct_of_one_core")
if (doc.get("pid")!=int(sys.argv[2]) or doc.get("workload")!="idle" or
    not 12<=doc.get("seconds",0)<=13 or not isinstance(cpu,(float,int)) or
    isinstance(cpu,bool) or not math.isfinite(cpu) or cpu<0):
    raise SystemExit(1)
print("MELANIA_QEMU_DM_NATIVE_IDLE_SAMPLE="+json.dumps(doc,separators=(",",":")))
PY_RESOURCES
    [[ "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native &&
       -S "$XDG_RUNTIME_DIR/$socket" ]] || fail native_exited_during_idle_sample
    if [[ "$readiness_profile" != off ]]; then
      [[ "$(grep -c '^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=' "$work/render.log")" == 49 ]] ||
        fail unsolicited_present_during_idle_sample
      [[ "$(sha256sum "/proc/$child/exe" | cut -d' ' -f1)" == "$idle_binary" ]] ||
        fail idle_executable_digest_changed
      printf 'MELANIA_QEMU_DM_IDLE_BINARY_SHA256=%s\n' "$idle_binary"
      printf '%s\n' 'MELANIA_QEMU_DM_IDLE_PRESENT_COUNT_UNCHANGED=49'
    fi
    kill -TERM "$child" || fail persistent_native_did_not_accept_shutdown_signal
  fi
  wait "$child" || fail native_shutdown_failed
  child=''
  if [[ "$persistent" == yes ]]; then
    grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' "$work/render.log" ||
      fail persistent_native_shutdown_or_restore_missing
    case "$readiness_profile" in
      ready)
        grep -Eq '^MELANIA_NATIVE_READY_WAKE_SAMPLE idle_waits=[1-9][0-9]* listener=[1-9][0-9]* client=[1-9][0-9]*$' "$work/render.log" ||
          fail no_authenticated_socket_readiness
        printf '%s\n' 'MELANIA_QEMU_DM_IDLE_PROFILE=ready'
        ;;
      poll)
        ! grep -Eq '^MELANIA_NATIVE_READY_WAKE_SAMPLE ' "$work/render.log" || fail poll_control_used_readiness
        printf '%s\n' 'MELANIA_QEMU_DM_IDLE_PROFILE=poll'
        ;;
    esac
  fi
  for ((i=1;i<=frames;i++)); do

    [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i" "$work/render.log")" == 1 &&
       "$(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$i" "$work/client.log")" == 1 ]] ||
      fail "unverified_Wayland_KMS_frame_$i"
  done
  [[ ! -e "$XDG_RUNTIME_DIR/$socket" ]] || fail stale_native_socket
  awk -v final_frame="$frames" '
    $0=="MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=" final_frame {frame=NR}
    /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ {restore=NR}
    /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {closed=NR}
    END {exit !(frame && frame<restore && restore<closed)}
  ' "$work/render.log" || fail no_ordered_native_DRM_release
  if [[ "$persistent" == yes ]]; then printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PERSISTENT_IDLE_VERIFIED=true'; fi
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
