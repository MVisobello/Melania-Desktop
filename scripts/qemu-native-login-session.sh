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
refusal=no
runtime_incomplete=no
if [[ -f "$payload/login-workload" ]]; then
  case "$(cat "$payload/login-workload")" in
    startup-refusal) refusal=yes ;;
    runtime-incomplete) runtime_incomplete=yes ;;
    packaged-preview)
      if [[ "$mode" == native ]]; then
        source "$payload/login-packaged-preview-session.sh"
        exit 0
      fi ;;
    graphical-lock)
      if [[ "$mode" == native ]]; then
        source "$payload/login-lock-session.sh"
        exit 0
      fi ;;
  esac
fi
child=''
# In the persistent one-client fixture, disconnect schedules one more
# presentation: the now-empty scene. The client's last callback alone does
# not mark the beginning of a quiet measurement window.
idle_scene_settled() {
  local log=$1 last=$2
  awk -v last="$last" -v clear="$((last+1))" '
    $0=="MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=" last { app=NR; n_app++ }
    /^MELANIA_NATIVE_WINDOW_REMOVED=1$/ { removed=NR; n_removed++ }
    $0=="MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=" clear { flip=NR; n_flip++ }
    $0=="MELANIA_NATIVE_CONTINUOUS_KMS_ACK=" clear " generation=" clear { bridge=NR; n_bridge++ }
    /^MELANIA_NATIVE_CONTINUOUS_FRAME_SUBMITTED=/ {
      split($0, part, /[= ]+/)
      if (part[2]+0>clear) newer=1
    }
    END { exit !(n_app==1 && n_removed==1 && n_flip==1 && n_bridge==1 &&
                 app<removed && removed<flip && flip<bridge && !newer) }
  ' "$log"
}
cleanup() {
  if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; fi
}
trap cleanup EXIT
if [[ "$mode:$refusal" == native:yes ]]; then
  # Root must first pin our actual live PAM/logind session. The installed
  # executable then takes its real pre-Wayland gate; nothing fakes its exit.
  for ((i=0;i<100;i++)); do
    [[ -f "$base/native-observed" ]] && break
    sleep .2
  done
  [[ "$(cat "$base/native-observed")" == "$XDG_SESSION_ID" ]] || fail root_did_not_pin_native_session
  code=0
  env -u MELANIA_NATIVE_WAYLAND_EXPERIMENT \
    MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    /usr/bin/melania-native-diagnostic --experimental-wayland-seat > "$work/render.log" 2>&1 || code=$?
  [[ $code == 78 && "$(cat "$work/render.log")" == \
    'NATIVE_STAGE1_BLOCKED: MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM required' ]] ||
    fail wrong_installed_startup_failure
  for socket in "$XDG_RUNTIME_DIR"/melania-native-seat-*; do
    [[ ! -e "$socket" && ! -L "$socket" ]] || fail unexpected_native_socket_after_refusal
  done
  printf 'MELANIA_QEMU_DM_NATIVE_STARTUP_REFUSED=78 id=%s\n' "$XDG_SESSION_ID"
  exit 78
elif [[ "$mode" == native ]]; then
  frames=24 client_timeout=100s
  client_extra=()
  persistent=no
  idle_arm=''
  if [[ "$runtime_incomplete" == yes ]]; then
    # Stock finite compositor target stays 24; this finite client supplies
    # only twelve real frames, then retires. No test kill or crash injection.
    for ((i=0;i<100;i++)); do
      [[ -f "$base/native-observed" ]] && break
      sleep .2
    done
    [[ "$(cat "$base/native-observed")" == "$XDG_SESSION_ID" ]] || fail root_did_not_pin_native_session
    frames=12
  elif [[ -f "$payload/login-workload" ]]; then
    [[ "$(cat "$payload/login-workload")" == persistent && -f "$payload/login-measure.py" ]] ||
      fail invalid_authenticated_workload
    persistent=yes
    frames=48 client_timeout=175s
    client_extra+=(MELANIA_QEMU_CONTINUOUS_CLIENT_IDLE_AFTER=24)
    if [[ -f "$payload/login-idle-arm" ]]; then
      idle_arm="$(cat "$payload/login-idle-arm")"
      [[ "$idle_arm" == poll || "$idle_arm" == ready ]] || fail invalid_idle_comparison_arm
      printf 'MELANIA_QEMU_DM_IDLE_ARM=%s\n' "$idle_arm"
    fi
  fi
  export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU
  unset MELANIA_NATIVE_COPIED_ACK_TRACE_QEMU
  if [[ -f "$payload/login-pacing-trace" ]]; then
    [[ "$persistent" == yes && ( "$idle_arm" == poll || "$idle_arm" == ready ) &&
       "$(cat "$payload/login-pacing-trace")" == YES_DISPOSABLE_QEMU ]] ||
      fail invalid_installed_pacing_trace
    export MELANIA_NATIVE_COPIED_ACK_TRACE_QEMU=YES_DISPOSABLE_QEMU
  fi
  if [[ "$persistent" == yes ]]; then
    export MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU
    export MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU
    unset MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_QEMU
    if [[ "$idle_arm" == ready ]]; then
      export MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_QEMU=YES_DISPOSABLE_QEMU
    fi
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
  if [[ "$runtime_incomplete" == yes ]]; then
    for ((i=1;i<=12;i++)); do
      [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i" "$work/render.log")" == 1 &&
         "$(grep -Ec "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$i generation=[1-9][0-9]*$" "$work/render.log")" == 1 &&
         "$(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$i" "$work/client.log")" == 1 ]] ||
        fail "unverified_runtime_Wayland_KMS_frame_$i"
    done
    [[ "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native &&
       -S "$XDG_RUNTIME_DIR/$socket" ]] || fail native_exited_before_runtime_witness
    printf '%s %s\n' "$child" "$socket" > "$work/runtime-ready.pending"
    mv -T -- "$work/runtime-ready.pending" "$work/runtime-ready"
    code=0
    wait "$child" || code=$?
    child=''
    [[ $code == 1 ]] && awk '
      /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=12$/ {frame=NR; f++}
      /^MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true$/ {restore=NR; r++}
      /^MELANIA_NATIVE_IN_PROCESS_KMS_ERROR=finite KMS frame exceeded its original absolute deadline$/ {timed=NR; t++}
      /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED_AFTER_ERROR=true$/ {release=NR; d++}
      /^MELANIA_NATIVE_IN_PROCESS_KMS_ERROR_CLEANUP_ATTEMPTED=true$/ {clean=NR; c++}
      /^Melania QEMU Wayland input bridge: QEMU Wayland input bridge incomplete: focused=(true|false) keys=0 buttons=0$/ {fatal=NR; e++}
      /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=24$|^MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true$/ {bad=1}
      END {exit !(f==1 && r==1 && t==1 && d==1 && c==1 && e==1 && !bad &&
                  frame<restore && restore<timed && timed<release && release<clean && clean<fatal)}
    ' "$work/render.log" || fail wrong_runtime_failure_or_DRM_cleanup
    [[ ! -e "$XDG_RUNTIME_DIR/$socket" && ! -L "$XDG_RUNTIME_DIR/$socket" &&
       ! -e "$XDG_RUNTIME_DIR/$socket.lock" && ! -L "$XDG_RUNTIME_DIR/$socket.lock" ]] ||
      fail stale_native_socket_after_runtime_failure
    printf 'MELANIA_QEMU_DM_NATIVE_RUNTIME_INCOMPLETE=1 id=%s frames=12/24\n' "$XDG_SESSION_ID"
    exit 1
  fi
  if [[ "$persistent" == yes ]]; then
    # Measure after the app's final frame AND its disconnect repaint.
    # These are process-only QEMU readings; an unavailable GPU counter is
    # not reported as zero utilisation.
    grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_CLIENT_IDLE_AFTER_24=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_CLIENT_RESUMED_AFTER_IDLE=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_CONTINUOUS_CLIENT_EXTENDED_FRAMES_PASS=48' "$work/client.log" ||
      fail missing_real_idle_resume_or_frames
    [[ "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native &&
       -S "$XDG_RUNTIME_DIR/$socket" ]] || fail native_exited_before_idle_sample
    for ((i=0;i<100;i++)); do
      idle_scene_settled "$work/render.log" "$frames" && break
      kill -0 "$child" 2>/dev/null || fail native_exited_before_idle_scene_settled
      sleep .05
    done
    idle_scene_settled "$work/render.log" "$frames" || fail idle_scene_not_settled
    /usr/bin/python3 "$payload/login-measure.py" "$child" --seconds 12 --workload idle --memory-interval 3 --clock-window \
      > "$work/idle-resources.json" || fail unavailable_authenticated_idle_sample
    idle_scene_settled "$work/render.log" "$frames" || fail compositor_submitted_during_idle_sample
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
    kill -TERM "$child" || fail persistent_native_did_not_accept_shutdown_signal
  fi
  wait "$child" || fail native_shutdown_failed
  child=''
  if [[ "$persistent" == yes ]]; then
    grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' "$work/render.log" ||
      fail persistent_native_shutdown_or_restore_missing
    if [[ "$idle_arm" == ready ]]; then
      awk '
      /^MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_SAMPLE / {
        count++; split($2,idle,"="); split($5,wake,"=")
        if (idle[2]+0>=20 && wake[2]+0>0) good++
      }
      END { exit !(count==1 && good==1) }
      ' "$work/render.log" || fail missing_copied_scene_readiness_wake
    elif grep -q '^MELANIA_NATIVE_COPIED_SCENE_READY_WAKE_SAMPLE ' "$work/render.log"; then
      fail unexpected_copied_scene_readiness_wake
    fi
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
  if [[ "$refusal" == yes || "$runtime_incomplete" == yes ]]; then
    previous="$(cat "$base/fresh-login-authorized")"
    [[ "$previous" =~ ^[A-Za-z0-9]+$ && "$previous" != "$XDG_SESSION_ID" ]] ||
      fail old_logind_session_not_retired
  else
    [[ -f "$work/native.log" ]] &&
      grep -Fxq 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true' "$work/native.log" ||
      fail labwc_started_before_native_release
  fi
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
