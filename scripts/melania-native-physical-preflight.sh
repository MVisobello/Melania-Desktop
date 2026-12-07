#!/usr/bin/env bash
# Real, read-only dedicated-VT libseat/DRM/GBM smoke; NEVER a login test.
set -Eeuo pipefail
umask 077
deny() {
  printf 'MELANIA_PHYSICAL_PREFLIGHT_BLOCKED=%s\n' "$*" >&2
  printf 'NATIVE_SESSION_READY=false\n' >&2
  exit 78
}
# Never carry a caller's QEMU, VT, graphics, or library-loader flags
# into the four explicitly read-only probe invocations.
is_physical_detector_result() {
  [[ "$1" == 1 && "$2" == none ]]
}
matches_active_console() {
  local device="$1" controlling="$2" active="$3" session_vt="$4"
  [[ "$device" =~ ^/dev/tty([1-9][0-9]*)$ ]] || return 1
  local number="${BASH_REMATCH[1]}"
  local name="tty$number"
  # A redirected device FD is not proof of a controlling login VT.
  [[ "$controlling" == "$name" && "$active" == "$name" ]] || return 1
  [[ -z "$session_vt" || "$session_vt" == "$number" ]]
}
verify_active_console() {
  local controlling active
  [[ -t 0 ]] || return 1
  controlling="$(/usr/bin/ps -p "$$" -o tty=)" || return 1
  read -r controlling <<< "$controlling" || return 1
  IFS= read -r active < /sys/class/tty/tty0/active || return 1
  matches_active_console "$console" "$controlling" "$active" "${XDG_VTNR:-}"
}
prepare_private_report() {
  local requested="$1"
  if [[ -z "$requested" ]]; then
    mktemp -d -- "$HOME/melania-native-hardware-$(date -u +%Y%m%dT%H%M%SZ)-XXXXXXXX"
  else
    # A previous report (or a link in its place) is never overwritten.
    mkdir -m 700 -- "$requested" && printf '%s\n' "$requested"
  fi
}
hardware_binary_hash() {
  local sum
  sum="$(sha256sum < "$1")" || return 1
  sum="${sum%% *}"
  [[ "$sum" =~ ^[a-f0-9]{64}$ ]] || return 1
  printf '%s\n' "$sum"
}
run_read_only_hardware_probe() {
  local seconds="$1" binary="$2"
  shift 2
  local -a environment=(PATH=/usr/bin:/bin "HOME=$HOME" "XDG_RUNTIME_DIR=$XDG_RUNTIME_DIR"
    "USER=$(id -un)" "LOGNAME=$(id -un)" MELANIA_EXPERIMENTAL_SEAT=1)
  if [[ -n "${XDG_SESSION_ID:-}" ]]; then environment+=("XDG_SESSION_ID=$XDG_SESSION_ID"); fi
  if [[ -n "${XDG_SEAT:-}" ]]; then environment+=("XDG_SEAT=$XDG_SEAT"); fi
  if [[ -n "${XDG_VTNR:-}" ]]; then environment+=("XDG_VTNR=$XDG_VTNR"); fi
  if [[ -n "${LIBSEAT_BACKEND:-}" ]]; then
    case "$LIBSEAT_BACKEND" in
      logind|seatd) environment+=("LIBSEAT_BACKEND=$LIBSEAT_BACKEND") ;;
      *) return 78 ;;
    esac
  fi
  /usr/bin/env -i "${environment[@]}" /usr/bin/timeout --signal=TERM --kill-after=5s "$seconds" "$binary" "$@"
}
[[ "${MELANIA_NATIVE_PHYSICAL_ACK:-}" == "READ_ONLY_HARDWARE_PREFLIGHT" ]] ||
  deny 'explicit read-only hardware acknowledgement required'
[[ "$EUID" -ne 0 ]] || deny 'run as the logged-in user, never sudo'
[[ -z "${DISPLAY:-}" && -z "${WAYLAND_DISPLAY:-}" ]] ||
  deny 'desktop session detected; use a free VT'
console="$(readlink /proc/self/fd/0)" || deny 'controlling TTY unavailable'
[[ "$console" =~ ^/dev/tty[1-9][0-9]*$ ]] ||
  deny 'dedicated /dev/ttyN required, not SSH or a terminal emulator'
verify_active_console ||
  deny 'stdin, controlling terminal and the active local VT must agree'
[[ -n "${XDG_RUNTIME_DIR:-}" && -d "$XDG_RUNTIME_DIR" ]] ||
  deny 'XDG_RUNTIME_DIR missing'
[[ -d /dev/dri ]] || deny 'DRM device directory missing'
[[ -n "${HOME:-}" && -d "$HOME" ]] || deny 'HOME missing'
[[ "$(stat -c %u "$XDG_RUNTIME_DIR")" == "$(id -u)" ]] ||
  deny 'XDG_RUNTIME_DIR belongs to a different user'
[[ -x /usr/bin/systemd-detect-virt ]] || deny 'physical platform could not be classified'
virt_status=0
virt="$(/usr/bin/systemd-detect-virt)" || virt_status=$?
is_physical_detector_result "$virt_status" "$virt" ||
  deny 'virtualization detected or physical platform could not be classified'
[[ -x /usr/bin/timeout ]] || deny 'GNU timeout required'
root="$(cd "$(dirname "$0")/.." && pwd)"
binary="$(realpath -e -- "${MELANIA_NATIVE_BINARY:-$root/target/debug/melania-native}")" ||
  deny 'build the native Rust binary first'
[[ -f "$binary" && -x "$binary" ]] || deny 'native Rust binary is not executable'
original_binary="$(hardware_binary_hash "$binary")" || deny 'cannot identify the native Rust binary'
report="$(prepare_private_report "${MELANIA_NATIVE_PHYSICAL_REPORT_DIR:-}")" ||
  deny 'create the report in a new private directory (parent must exist)'
{
  printf 'UTC=%s\n' "$(date -u +%FT%TZ)"
  printf 'Kernel=%s\n' "$(uname -r)"
  printf 'Console=%s\n' "$console"
  printf 'ConsolePolicy=controlling_and_active_at_probe_boundaries\n'
  printf 'NativeBinarySHA256=%s\n' "$original_binary"
  printf 'NATIVE_SESSION_READY=false\n'
  printf 'NotTested=scanout, VT recovery, GPU hotplug, multi-CRTC rendering, client DMA-BUF, Xwayland, login\n'
} > "$report/manifest.txt"
failure=0
probe() {
  local name="$1" seconds="$2" marker="$3"
  shift 3
  printf 'MELANIA_PHYSICAL_TEST_START=%s\n' "$name"
  local code=0
  [[ "$(hardware_binary_hash "$binary")" == "$original_binary" ]] ||
    deny 'native Rust binary changed before the read-only probe'
  if ! verify_active_console; then
    printf '%s=BLOCKED:active_console_changed\n' "$name" >> "$report/manifest.txt"
    deny 'active console changed before the read-only probe'
  fi
  run_read_only_hardware_probe "$seconds" "$binary" "$@" > "$report/$name.log" 2>&1 || code=$?
  if ! verify_active_console; then
    printf '%s=BLOCKED:active_console_changed\n' "$name" >> "$report/manifest.txt"
    deny 'active console changed during the read-only probe'
  fi
  [[ "$(hardware_binary_hash "$binary")" == "$original_binary" ]] ||
    deny 'native Rust binary changed during the read-only probe'
  if [[ "$code" -eq 0 ]] && grep -Eq "$marker" "$report/$name.log"; then
    printf 'MELANIA_PHYSICAL_TEST_PASS=%s\n' "$name"
    printf '%s=PASS\n' "$name" >> "$report/manifest.txt"
  else
    printf 'MELANIA_PHYSICAL_TEST_FAILED=%s exit=%s\n' "$name" "$code" >&2
    printf '%s=FAIL:%s\n' "$name" "$code" >> "$report/manifest.txt"
    failure=1
  fi
}
probe seat_enum 35 '^MELANIA_NATIVE_INPUT_ENUMERATED ' --experimental-seat
[[ "$failure" -eq 0 ]] || deny 'no validated live libseat input inventory; refusing GPU probes'
probe drm_routes 60 '^MELANIA_NATIVE_ACTIVE_DRM_ROUTES=[1-9][0-9]* \(READ_ONLY\)' --experimental-drm
[[ "$failure" -eq 0 ]] || deny 'no validated stable physical CRTC route; refusing GPU probes'
probe gbm_offscreen 120 'Melania native offscreen GLES frames: OK \(NOT displayed\)' --experimental-offscreen
probe gbm_output 120 '^MELANIA_NATIVE_GBM_ALL_ACTIVE_OUTPUTS_SYNCHRONIZED=[1-8]$' --experimental-gbm-output
printf 'NATIVE_SESSION_READY=false\n' | tee -a "$report/manifest.txt"
printf 'MELANIA_PHYSICAL_PREFLIGHT_REPORT=%s\n' "$report"
[[ "$failure" -eq 0 ]] || exit 1
printf 'MELANIA_PHYSICAL_PREFLIGHT_COMPLETE=PASS_LIMITED\n'
# Passing does not establish physical modeset, multi-CRTC KMS output,
# real input delivery, Xwayland, VT recovery, or safe native login.
