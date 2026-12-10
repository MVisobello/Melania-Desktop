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
  esac
fi
dual_admission=no
if [[ -e "$payload/login-dual-profile" || -L "$payload/login-dual-profile" ]]; then
  [[ "$runtime_incomplete" == yes && -f "$payload/login-dual-profile" &&
     ! -L "$payload/login-dual-profile" && "$(stat -c '%u:%a' "$payload/login-dual-profile")" == 0:444 &&
     "$(cat "$payload/login-dual-profile")" == greetd-dual-admission ]] || fail invalid_dual_admission_profile
  dual_admission=yes
fi
dual_prepare=no
prepare_profile="$payload/login-dual-prepare-profile"
if [[ -e "$prepare_profile" || -L "$prepare_profile" ]]; then
  [[ "$dual_admission" == yes && -f "$prepare_profile" && ! -L "$prepare_profile" &&
     "$(stat -c '%u:%a:%s' "$prepare_profile")" == 0:444:20 &&
     "$(cat "$prepare_profile")" == greetd-dual-prepare &&
     "$(findmnt -no FSTYPE,OPTIONS --target "$prepare_profile")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
    fail invalid_dual_prepare_profile
  dual_prepare=yes
fi
unset MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_PREPARE
dual_terminal=no
terminal_profile="$payload/login-terminal-admission-profile"
if [[ -e "$terminal_profile" || -L "$terminal_profile" ]]; then
  [[ "$dual_admission" == yes && "$dual_prepare" == no && -f "$terminal_profile" &&
     ! -L "$terminal_profile" && "$(stat -c '%u:%a:%s' "$terminal_profile")" == 0:444:26 &&
     "$(cat "$terminal_profile")" == greetd-terminal-boot-only &&
     "$(findmnt -no FSTYPE,OPTIONS --target "$terminal_profile")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
    fail invalid_terminal_boot_profile
  dual_terminal=yes
fi
parked_profile="$payload/login-terminal-parked-profile"
if [[ -e "$parked_profile" || -L "$parked_profile" ]]; then
  [[ "$dual_admission:$dual_prepare:$dual_terminal" == yes:no:no && -f "$parked_profile" &&
     ! -L "$parked_profile" && "$(stat -c '%u:%a:%s' "$parked_profile")" == 0:444:35 &&
     "$(cat "$parked_profile")" == greetd-terminal-parked-readonly-v1 &&
     "$(findmnt -no FSTYPE,OPTIONS --target "$parked_profile")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
    fail invalid_terminal_parked_profile
  dual_terminal=yes
fi
tagged_profile="$payload/login-terminal-tagged-operation-profile"
if [[ -e "$tagged_profile" || -L "$tagged_profile" ]]; then
  [[ "$dual_admission:$dual_prepare:$dual_terminal" == yes:no:no && -f "$tagged_profile" &&
     ! -L "$tagged_profile" && "$(stat -c '%u:%a:%s' "$tagged_profile")" == 0:444:36 &&
     "$(cat "$tagged_profile")" == greetd-terminal-tagged-operation-v1 &&
     "$(findmnt -no FSTYPE,OPTIONS --target "$tagged_profile")" =~ ^iso9660[[:space:]]ro(,|$) ]] ||
    fail invalid_terminal_tagged_profile
  dual_terminal=yes
fi
child=''
cleanup() {
  if [[ -n "$child" ]]; then kill -TERM "$child" 2>/dev/null || true; wait "$child" || true; fi
}
trap cleanup EXIT
if [[ "$mode:$dual_terminal" == native:yes ]]; then
  for ((i=0;i<100;i++)); do
    [[ -f "$base/native-observed" ]] && break
    sleep .2
  done
  [[ "$(cat "$base/native-observed")" == "$XDG_SESSION_ID" ]] || fail root_did_not_pin_terminal_session
  exec {console_fd}<&0
  env -i PATH=/usr/bin:/bin HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    XDG_SESSION_ID="$XDG_SESSION_ID" XDG_SESSION_TYPE=wayland LIBSEAT_BACKEND=logind \
    MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ADMISSION=YES_DISPOSABLE_QEMU \
    MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
    MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
    MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU \
    MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT=YES_DISPOSABLE_QEMU \
    MELANIA_NATIVE_QEMU_GREETD_DUAL_READBACK=YES_DISPOSABLE_QEMU \
    /usr/bin/melania-native-diagnostic --experimental-wayland-seat <&"$console_fd" >"$work/render.log" 2>&1 &
  child=$!
  for ((i=0;i<320;i++)); do
    grep -Fxq 'MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true' "$work/render.log" && break
    kill -0 "$child" 2>/dev/null || fail terminal_worker_exited_before_nomination
    sleep .1
  done
  [[ "$(grep -Fxc 'MELANIA_NATIVE_QEMU_GREETD_TERMINAL_BOOT_HELD_NO_WAYLAND=true' "$work/render.log")" == 1 &&
     "$(readlink "/proc/$child/exe")" == /usr/lib/melania-native-diagnostic/melania-native ]] ||
    fail terminal_worker_no_live_boot_receipt
  # The root observer independently validates this PID. Never create
  # runtime-ready or provide a made-up Wayland socket.
  printf '%s\n' "$child" > "$work/terminal-ready.pending"
  mv -T -- "$work/terminal-ready.pending" "$work/terminal-ready"
  wait "$child" || fail terminal_runtime_shutdown_failed
  child=''
  [[ "$(grep -Fxc 'MELANIA_NATIVE_QEMU_GREETD_TERMINAL_ORIGINAL_CONSOLE_RELEASED=true' "$work/render.log")" == 1 ]] ||
    fail terminal_original_console_not_released
  ! grep -Fq 'MELANIA_NATIVE_WAYLAND_SOCKET_READY=' "$work/render.log" ||
    fail terminal_unexpected_wayland_socket
  printf 'MELANIA_QEMU_DM_GREETD_TERMINAL_NATIVE_CLEAN=true id=%s\n' "$XDG_SESSION_ID"
  exit 0
elif [[ "$mode:$refusal" == native:yes ]]; then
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
  fi
  export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM \
    MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM \
    MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM \
    MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM \
    MELANIA_NATIVE_GPU_WAYLAND_KMS=YES_DISPOSABLE_QEMU \
    MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU
  if [[ "$dual_admission" == yes ]]; then
    export MELANIA_NATIVE_PERSISTENT_KMS=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_PERSISTENT_GPU_WAYLAND=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_DIRECT_SHM_ONLY=YES_DISPOSABLE_QEMU MELANIA_NATIVE_DIRECT_GPU_MULTIWINDOW=YES_QEMU_VM \
      MELANIA_NATIVE_RETAINED_SHM_GPU=YES_QEMU_VM MELANIA_NATIVE_XDG_SHM_MULTIHEAD=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOTSTRAP=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_XDG_SHM_MULTIHEAD_ORACLE=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_XDG_SHM_DUAL_BLACK_BOOT=YES_DISPOSABLE_QEMU \
      MELANIA_NATIVE_QEMU_GREETD_DUAL_READBACK=YES_DISPOSABLE_QEMU
    if [[ "$dual_prepare" == yes ]]; then
      export MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_PREPARE=YES_DISPOSABLE_QEMU
    fi
  elif [[ "$persistent" == yes ]]; then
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
  if [[ "$dual_admission" == no ]]; then
    MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_CLIENT_FRAMES="$frames" \
      WAYLAND_DISPLAY="$socket" env "${client_extra[@]}" \
        timeout --signal=TERM --kill-after=3s "$client_timeout" "$payload/client" \
        > "$work/client.log" 2>&1 || fail actual_Wayland_client_failed
  fi
  if [[ "$runtime_incomplete" == yes && "$dual_admission" == no ]]; then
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
  if [[ "$dual_admission" == yes ]]; then
    [[ "$(grep -Fxc 'MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2' "$work/render.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_NATIVE_QEMU_DUAL_BLACK_BOOT_PASS=true' "$work/render.log")" == 1 &&
       "$(grep -Fxc 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2' "$work/render.log")" == 1 ]] ||
      fail missing_real_dual_startup_receipts
    offscreen_count="$(grep -Fxc 'MELANIA_NATIVE_QEMU_GREETD_DUAL_TAGGED_SPARES_PREPARED_OFFSCREEN=2' "$work/render.log" || true)"
    case "$dual_prepare:$offscreen_count" in
      yes:1|no:0) ;;
      *) fail wrong_dual_offscreen_preparation_receipt ;;
    esac
    printf '%s %s\n' "$child" "$socket" > "$work/runtime-ready.pending"
    mv -T -- "$work/runtime-ready.pending" "$work/runtime-ready"
    for ((i=0;i<200;i++)); do
      [[ -e "$base/greetd-dual-shutdown" ]] && break
      kill -0 "$child" 2>/dev/null || fail compositor_exited_before_root_readback
      sleep .1
    done
    [[ -f "$base/greetd-dual-shutdown" && ! -L "$base/greetd-dual-shutdown" &&
       "$(stat -c %u "$base/greetd-dual-shutdown")" == 0 &&
       "$(cat "$base/greetd-dual-shutdown")" == "$XDG_SESSION_ID $child" ]] ||
      fail original_session_not_pinned_for_dual_cleanup
    kill -TERM "$child" || fail dual_compositor_did_not_accept_graceful_stop
    wait "$child" || fail dual_compositor_shutdown_failed
    child=''
    awk '
      /^MELANIA_NATIVE_QEMU_GREETD_DUAL_BOOT_READBACK=2$/ {live=NR; a++}
      /^MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true$/ {quiet=NR; q++}
      /^MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_CONSUMED=true$/ {restore=NR; r++}
      /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {released=NR; f++}
      /^MELANIA_NATIVE_QEMU_DUAL_CONSOLE_RETIREMENT_RELEASED=true$/ {done=NR; d++}
      END {exit !(a==1 && q==1 && r==1 && f==1 && d==1 && live<quiet &&
                  quiet<restore && restore<released && released<done)}
    ' "$work/render.log" || fail missing_exact_dual_console_retirement
    printf 'MELANIA_QEMU_DM_GREETD_DUAL_NATIVE_CLEAN=true id=%s\n' "$XDG_SESSION_ID"
    exit 0
  fi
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
    kill -TERM "$child" || fail persistent_native_did_not_accept_shutdown_signal
  fi
  wait "$child" || fail native_shutdown_failed
  child=''
  if [[ "$persistent" == yes ]]; then
    grep -Fxq 'MELANIA_NATIVE_GPU_WAYLAND_PERSISTENT_ROLLBACK_PASS=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_QUIESCED_WITH_LIVE_SEAT=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_PERSISTENT_KMS_SHUTDOWN_OK=true' "$work/render.log" ||
      fail persistent_native_shutdown_or_restore_missing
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
