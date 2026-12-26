#!/usr/bin/env bash
# The package test runs only in the disposable guest. No login registration.
set -euo pipefail
umask 077
fail() { printf 'MELANIA_QEMU_INSTALLED_NATIVE_FAIL=%s\n' "$*" >&2; exit 1; }
[[ "${MELANIA_QEMU_INSTALLED_NATIVE:-}" == YES_DISPOSABLE_QEMU && $EUID == 0 ]] ||
  fail disposable_guest_opt_in_required
vendor="$(cat /sys/class/dmi/id/sys_vendor 2>/dev/null || true)"
model="$(cat /sys/class/dmi/id/product_name 2>/dev/null || true)"
[[ "$vendor $model" == *QEMU* || "$vendor $model" == *Bochs* || "$vendor $model" == *KVM* ]] ||
  fail qemu_dmi_required
[[ -c /dev/tty0 && -c /dev/tty1 && -c /dev/dri/card0 ]] || fail missing_virtual_vt_or_drm
payload=/mnt/melania-native-package
archive="$payload/candidate.deb"
launcher=/usr/bin/melania-native-diagnostic
native=/usr/lib/melania-native-diagnostic/melania-native
client="$payload/client"
work="$(mktemp -d)"
server_pid=''
installed=0
lock_installed=0
fixture_runtime=/run/melania-native-qemu
runtime_created=0
cleanup() {
  if [[ -n "$server_pid" ]]; then kill -TERM "$server_pid" 2>/dev/null || true; wait "$server_pid" || true; fi
  if [[ "$runtime_created" == 1 ]]; then rmdir "$fixture_runtime" 2>/dev/null || true; fi
  if [[ "$lock_installed" == 1 ]]; then apt-get purge -y melania-native-lock-support || true; fi
  if [[ "$installed" == 1 ]]; then apt-get remove -y melania-native-diagnostic || true; fi
  cat "$work/server.log" "$work/client.log" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
snapshot() {
  local dir
  for dir in /usr/share/wayland-sessions /usr/share/xsessions /etc/lightdm /etc/gdm3 /etc/sddm.conf.d /etc/greetd; do
    if [[ -d "$dir" ]]; then find "$dir" -type f -print0; fi
  done | LC_ALL=C sort -z | xargs -0r sha256sum
  if [[ -L /etc/systemd/system/display-manager.service ]]; then
    printf 'display-manager=%s\n' "$(readlink /etc/systemd/system/display-manager.service)"
  fi
}
! dpkg-query -W -f='${Status}' melania-native-diagnostic 2>/dev/null | grep -Fxq 'install ok installed' ||
  fail diagnostic_already_installed
(cd "$payload" && sha256sum -c --strict SHA256SUMS)
[[ "$(grep -Ec '^[a-f0-9]{64}  guest-apt[.]sh$' "$payload/SHA256SUMS")" == 1 ]] ||
  fail missing_verified_apt_provisioner
source "$payload/guest-apt.sh"
s3_stage() {
  if [[ -f "$payload/packaged-preview-s3" ]]; then
    printf 'MELANIA_QEMU_PACKAGED_S3_BOOTSTRAP=%s\n' "$1"
  fi
}
s3_stage archive_metadata
[[ "$(dpkg-deb -f "$archive" Package)" == melania-native-diagnostic && -x "$client" ]] ||
  fail wrong_package_or_client
version="$(cat "$payload/expected-version")"
commit="$(cat "$payload/expected-commit")"
[[ "$(dpkg-deb -f "$archive" Version)" == "$version" ]] || fail wrong_archive_version
package_binary_hash() {
  dpkg-deb --fsys-tarfile "$1" |
    tar -xO ./usr/lib/melania-native-diagnostic/melania-native | sha256sum | cut -d' ' -f1
}
verify_installed_identity() {
  local expected_version=$1 expected_commit=$2 expected_hash=$3
  [[ "$(dpkg-query -W -f='${Status}' melania-native-diagnostic)" == 'install ok installed' &&
     "$(dpkg-query -W -f='${Version}' melania-native-diagnostic)" == "$expected_version" &&
     "$(cat /usr/lib/melania-native-diagnostic/COMMIT)" == "$expected_commit" &&
     -x "$launcher" && -x "$native" && ! -L "$launcher" && ! -L "$native" &&
     "$(sha256sum "$native" | cut -d' ' -f1)" == "$expected_hash" ]] ||
    fail wrong_installed_package_identity
}
require_not_ready() {
  runuser -u nobody -- env -i PATH=/usr/bin:/bin "$launcher" --capabilities > "$work/cap"
  grep -Fxq 'NATIVE_SESSION_READY=false' "$work/cap" || fail package_claimed_production_native_ready
}
[[ "$commit" =~ ^[0-9a-f]{40}$ ]] || fail wrong_archive_commit
s3_stage archive_binary_hash
new_hash="$(package_binary_hash "$archive")" || fail unable_to_read_archive_binary
[[ "$new_hash" =~ ^[0-9a-f]{64}$ ]] || fail wrong_archive_binary_hash
previous="$payload/previous.deb"
old_version='' old_commit='' old_hash=''
# These are the same bootstrap packages formerly installed by cloud-init.
# Install before capturing the pre-Melania session files (Greetd adds its
# own distro configuration); do not reroute or change the mask/login gate.
bootstrap=(seatd libwayland-client0 libegl-mesa0 libgl1-mesa-dri)
if [[ -f "$payload/login-opt-in" ]]; then
  [[ "$(cat "$payload/login-opt-in")" == YES_DISPOSABLE_QEMU ]] || fail invalid_display_manager_opt_in
  bootstrap+=(greetd labwc wayland-utils libpam-systemd)
  if [[ -f "$payload/login-workload" && "$(cat "$payload/login-workload")" == packaged-preview ]]; then
    for component in login-packaged-preview-session.sh packaged-preview-shell.deb; do
      [[ -f "$payload/$component" && ! -L "$payload/$component" &&
         "$(grep -Ec "^[a-f0-9]{64}  ${component//./[.]}$" "$payload/SHA256SUMS")" == 1 ]] ||
        fail missing_verified_packaged_preview_payload
    done
    bootstrap+=(libgtk-4-1)
  fi
fi
if [[ -e "$payload/desktop-opt-in" || -e "$payload/melania-desktop-surface" || -e "$payload/wallpaper.png" ]]; then
  [[ -x "$payload/melania-desktop-surface" && -f "$payload/wallpaper.png" &&
     ( ( "$(cat "$payload/desktop-opt-in")" == YES_DISPOSABLE_QEMU &&
         "$(cat "$payload/panel-opt-in")" == INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ) ||
       ( "$(cat "$payload/desktop-opt-in")" == AUTH_DISPOSABLE_QEMU &&
         "$(cat "$payload/panel-opt-in")" == INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ) ) ]] ||
    fail invalid_installed_desktop_payload
  for component in desktop-opt-in melania-desktop-surface wallpaper.png; do
    [[ "$(grep -Ec "^[a-f0-9]{64}  ${component//./[.]}$" "$payload/SHA256SUMS")" == 1 ]] ||
      fail missing_verified_desktop_payload
  done
fi
if [[ -e "$payload/desktop-pointer-opt-in" ]]; then
  pointer_payload="$(cat "$payload/desktop-pointer-opt-in")"
  [[ ( ( ( "$pointer_payload" == YES_DISPOSABLE_QEMU || "$pointer_payload" == START_DISPOSABLE_QEMU ||
           "$pointer_payload" == START_SEARCH_DISPOSABLE_QEMU ||
           "$pointer_payload" == START_SETTINGS_DISPOSABLE_QEMU ) &&
         "$(cat "$payload/desktop-opt-in")" == YES_DISPOSABLE_QEMU &&
         "$(cat "$payload/panel-opt-in")" == INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ) ||
       ( "$pointer_payload" == START_LOCK_DISPOSABLE_QEMU &&
         "$(cat "$payload/desktop-opt-in")" == AUTH_DISPOSABLE_QEMU &&
         "$(cat "$payload/panel-opt-in")" == INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ) ) &&
     "$(grep -Ec '^[a-f0-9]{64}  desktop-pointer-opt-in$' "$payload/SHA256SUMS")" == 1 ]] ||
    fail invalid_installed_desktop_pointer_payload
  if [[ "$pointer_payload" == START_SETTINGS_DISPOSABLE_QEMU ]]; then
    [[ -f "$payload/melania-settings" && ! -L "$payload/melania-settings" &&
       "$(stat -c '%u:%a' "$payload/melania-settings")" == 0:555 &&
       "$(grep -Ec '^[a-f0-9]{64}  melania-settings$' "$payload/SHA256SUMS")" == 1 ]] ||
      fail invalid_installed_settings_payload
  fi
fi
if [[ -e "$payload/panel-opt-in" || -e "$payload/melania-panel" ||
      -e "$payload/libgtk4-layer-shell.so.0" ]]; then
  [[ "$(cat "$payload/login-opt-in")" == YES_DISPOSABLE_QEMU &&
     "$(cat "$payload/login-workload")" == graphical-lock &&
     ( "$(cat "$payload/panel-opt-in")" == INSTALLED_LOCK_DISPOSABLE_QEMU ||
       "$(cat "$payload/panel-opt-in")" == INSTALLED_SHELL_STARTUP_DISPOSABLE_QEMU ||
       "$(cat "$payload/panel-opt-in")" == INSTALLED_EMPTY_SHELL_LOCK_DISPOSABLE_QEMU ) &&
     -x "$payload/melania-panel" && -f "$payload/libgtk4-layer-shell.so.0" ]] ||
    fail invalid_installed_panel_payload
  for component in panel-opt-in melania-panel libgtk4-layer-shell.so.0; do
    [[ "$(grep -Ec "^[a-f0-9]{64}  ${component//./[.]}$" "$payload/SHA256SUMS")" == 1 ]] ||
      fail missing_verified_panel_payload
  done
  bootstrap+=(dbus-user-session libgtk-4-1 gsettings-desktop-schemas)
fi
s3_stage signed_dependencies
apt_install_from_fresh_lists -y "${bootstrap[@]}" || fail signed_apt_bootstrap_failed
s3_stage dependencies_installed
snapshot > "$work/sessions.before"
if [[ -e "$previous" || -e "$payload/previous-version" || -e "$payload/previous-commit" ]]; then
  [[ "$(cat "$payload/login-opt-in")" == YES_DISPOSABLE_QEMU &&
     "$(cat "$payload/login-workload")" == persistent &&
     -f "$previous" && -f "$payload/previous-version" && -f "$payload/previous-commit" ]] ||
    fail package_transition_requires_persistent_disposable_login
  for prior_entry in previous.deb previous-version previous-commit; do
    [[ "$(grep -Ec "^[a-f0-9]{64}  ${prior_entry//./[.]}$" "$payload/SHA256SUMS")" == 1 ]] ||
      fail unauthenticated_reference_package_manifest
  done
  old_version="$(cat "$payload/previous-version")"
  old_commit="$(cat "$payload/previous-commit")"
  old_hash="$(package_binary_hash "$previous")"
  [[ "$old_commit" =~ ^[0-9a-f]{40}$ && "$old_hash" =~ ^[0-9a-f]{64}$ &&
     "$old_commit" != "$commit" && "$old_hash" != "$new_hash" &&
     "$(dpkg-deb -f "$previous" Package)" == melania-native-diagnostic &&
     "$(dpkg-deb -f "$previous" Architecture)" == amd64 &&
     "$(dpkg-deb -f "$previous" Version)" == "$old_version" ]] ||
    fail invalid_reference_package
  dpkg --compare-versions "$old_version" lt "$version" || fail previous_version_not_older
  apt_install_from_fresh_lists -y --no-install-recommends "$previous" || fail signed_apt_reference_install_failed
  installed=1
  verify_installed_identity "$old_version" "$old_commit" "$old_hash"
  require_not_ready
  snapshot > "$work/sessions.older"
  cmp "$work/sessions.before" "$work/sessions.older"
  printf 'MELANIA_QEMU_DM_ARCHIVE_BEFORE_VERIFIED=%s %s\n' "$old_commit" "$old_version"
fi
apt_install_from_fresh_lists -y --no-install-recommends "$archive" || fail signed_apt_candidate_install_failed
installed=1
verify_installed_identity "$version" "$commit" "$new_hash"
if [[ -n "$old_version" ]]; then
  snapshot > "$work/sessions.upgraded"
  cmp "$work/sessions.before" "$work/sessions.upgraded"
  printf 'MELANIA_QEMU_DM_ARCHIVE_UPGRADE_VERIFIED=%s %s\n' "$commit" "$version"
fi
printf 'MELANIA_QEMU_INSTALLED_NATIVE_ARCHIVE_VERIFIED=%s %s\n' "$commit" "$version"
require_not_ready
code=0
runuser -u nobody -- env -i PATH=/usr/bin:/bin MELANIA_EXPERIMENTAL_SEAT=1 \
  MELANIA_KMS_TEST_ONLY=YES_QEMU_VM MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  "$launcher" --experimental-wayland-seat </dev/null > "$work/closed" 2>&1 || code=$?
[[ $code == 78 ]] && grep -Fxq 'NATIVE_STAGE1_BLOCKED: Only a dedicated /dev/ttyN console is permitted' "$work/closed" || fail launcher_failed_to_refuse_non_vt
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_NON_VT_REFUSED=true'
lock_archive="$payload/lock-support.deb"
lock_verifier=/usr/libexec/melania/pam-verifier
lock_policy=/etc/pam.d/melania-native-lock
if [[ -e "$lock_archive" || -L "$lock_archive" ]]; then
  # The root-owned one-output protected VM fixture is independent of
  # dual-output protection. The package admission must not require two
  # outputs unconditionally, nor allow arbitrary single-output markers.
  ordinary_lock_count_ok=no
  count_file="$payload/packaged-preview-outputs"
  profile_file="$payload/packaged-preview-mixed-scale"
  if [[ -f "$count_file" && ! -L "$count_file" &&
        "$(stat -c '%u:%a' "$count_file")" == 0:444 &&
        "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-outputs$' "$payload/SHA256SUMS")" == 1 ]]; then
    case "$(cat "$count_file")" in
      2) ordinary_lock_count_ok=yes ;;
      1)
        if [[ -f "$profile_file" && ! -L "$profile_file" &&
              "$(stat -c '%u:%a' "$profile_file")" == 0:444 &&
              "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-mixed-scale$' "$payload/SHA256SUMS")" == 1 ]]; then
          case "$(cat "$profile_file")" in
            mixed-scale-generic-display-single-lock-revert)
              if [[ ! -e "$payload/packaged-preview-s3" && ! -L "$payload/packaged-preview-s3" ]]; then
                ordinary_lock_count_ok=yes
              fi ;;
            mixed-scale-generic-display-single-lock-s3-revert)
              if [[ -f "$payload/packaged-preview-s3" && ! -L "$payload/packaged-preview-s3" &&
                 "$(stat -c '%u:%a' "$payload/packaged-preview-s3")" == 0:444 &&
                 "$(cat "$payload/packaged-preview-s3")" == deep &&
                 "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-s3$' "$payload/SHA256SUMS")" == 1 &&
                 ! -e "$payload/packaged-preview-s3-awake" && ! -L "$payload/packaged-preview-s3-awake" ]]; then
                ordinary_lock_count_ok=yes
              fi ;;
          esac
        fi ;;
    esac
  fi
  [[ -f "$lock_archive" && ! -L "$lock_archive" &&
     "$(cat "$payload/login-opt-in")" == YES_DISPOSABLE_QEMU &&
     ( ! -e "$payload/login-workload" ||
       ( "$(cat "$payload/login-workload")" == graphical-lock &&
         "$(grep -Ec '^[a-f0-9]{64}  login-lock-session[.]sh$' "$payload/SHA256SUMS")" == 1 ) ||
       ( "$(cat "$payload/login-workload")" == packaged-preview &&
         -f "$payload/packaged-preview-lock" && ! -L "$payload/packaged-preview-lock" &&
         "$(stat -c '%u:%a' "$payload/packaged-preview-lock")" == 0:444 &&
         "$(cat "$payload/packaged-preview-lock")" == ordinary-lock &&
         "$ordinary_lock_count_ok" == yes &&
         "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-lock$' "$payload/SHA256SUMS")" == 1 ) ) &&
     ! -e "$previous" &&
     "$(grep -Ec '^[a-f0-9]{64}  lock-support[.]deb$' "$payload/SHA256SUMS")" == 1 &&
     "$(dpkg-deb -f "$lock_archive" Package)" == melania-native-lock-support &&
     "$(dpkg-deb -f "$lock_archive" Architecture)" == amd64 &&
     "$(dpkg-deb -f "$lock_archive" Version)" == "$version" ]] ||
    fail invalid_lock_support_archive
  ! dpkg-query -W melania-native-lock-support >/dev/null 2>&1 ||
    fail lock_support_already_registered
  for path in "$lock_verifier" "$lock_policy"; do
    [[ ! -e "$path" && ! -L "$path" ]] || fail preexisting_lock_support_file
  done
  lock_installed=1
  apt_install_from_fresh_lists -y --no-install-recommends "$lock_archive" ||
    fail signed_apt_lock_support_install_failed
  [[ "$(dpkg-query -W -f='${Status} ${Version}' melania-native-lock-support)" == "install ok installed $version" ]] ||
    fail wrong_installed_lock_support
  for path in "$lock_verifier" "$lock_policy"; do
    [[ -f "$path" && ! -L "$path" ]] || fail wrong_installed_lock_support_file
    dpkg-deb --fsys-tarfile "$lock_archive" | tar -xO ".$path" | cmp - "$path" ||
      fail lock_support_file_does_not_match_archive
  done
  [[ "$(stat -c '%u:%g:%a' "$lock_verifier")" == 0:0:755 &&
     "$(stat -c '%u:%g:%a' "$lock_policy")" == 0:0:644 ]] ||
    fail unsafe_installed_lock_support_permissions
  snapshot > "$work/sessions.lock-staged"
  cmp "$work/sessions.before" "$work/sessions.lock-staged"
  printf 'MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_VERIFIED=%s\n' "$(sha256sum < "$lock_archive" | cut -d' ' -f1)"
fi
if [[ -f "$payload/login-opt-in" ]]; then
  [[ "$(cat "$payload/login-opt-in")" == YES_DISPOSABLE_QEMU ]] || fail invalid_display_manager_opt_in
  MELANIA_QEMU_INSTALLED_NATIVE_LOGIN=YES_DISPOSABLE_QEMU bash "$payload/login-guest.sh" ||
    fail actual_display_manager_lifecycle_failed
  snapshot > "$work/sessions.after"
  cmp "$work/sessions.before" "$work/sessions.after"
  if [[ -n "$old_version" ]]; then
    apt_install_from_fresh_lists -y --allow-downgrades --no-install-recommends "$previous" || fail signed_apt_reference_downgrade_failed
    verify_installed_identity "$old_version" "$old_commit" "$old_hash"
    require_not_ready
    snapshot > "$work/sessions.downgraded"
    cmp "$work/sessions.before" "$work/sessions.downgraded"
    printf 'MELANIA_QEMU_DM_ARCHIVE_DOWNGRADE_VERIFIED=%s %s\n' "$old_commit" "$old_version"
  fi
  if [[ "$lock_installed" == 1 ]]; then
    apt-get purge -y melania-native-lock-support
    lock_installed=0
    for path in "$lock_verifier" "$lock_policy"; do
      [[ ! -e "$path" && ! -L "$path" ]] || fail lock_support_purge_left_files
    done
    printf '%s\n' 'MELANIA_QEMU_INSTALLED_LOCK_PACKAGE_PURGED=true'
  fi
  apt-get remove -y melania-native-diagnostic
  installed=0
  [[ ! -e "$launcher" && ! -e "$native" ]] || fail uninstall_left_runtime
  snapshot > "$work/sessions.after"
  cmp "$work/sessions.before" "$work/sessions.after"
  printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_DISPLAY_MANAGER_RETURNED=true'
  exit 0
fi
# The first two buffers are DMA-BUF, but the client creates its frame 3-12
# wl_shm backing files under this canonical runtime path from the existing
# direct GPU fixture. Do not follow or reuse any pre-existing directory.
[[ ! -e "$fixture_runtime" && ! -L "$fixture_runtime" ]] || fail fixture_runtime_already_exists
mkdir -m 0700 "$fixture_runtime"
runtime_created=1
systemctl start seatd
[[ -S /run/seatd.sock ]] || fail seatd_missing
unset DISPLAY WAYLAND_DISPLAY
export XDG_RUNTIME_DIR="$fixture_runtime" LIBSEAT_BACKEND=seatd
export MELANIA_EXPERIMENTAL_SEAT=1 MELANIA_KMS_TEST_ONLY=YES_QEMU_VM
# Match the finite direct GPU KMS fixture. The opt-ins apply to this process
# only and are still enforced by the installed Rust executable.
env MELANIA_NATIVE_WAYLAND_EXPERIMENT=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_PIXELS=YES_QEMU_VM MELANIA_NATIVE_LIVE_STREAM=YES_QEMU_VM \
  MELANIA_NATIVE_PRESENT_FRAME_CALLBACKS=YES_QEMU_VM MELANIA_NATIVE_CONTINUOUS_KMS=YES_QEMU_VM \
  MELANIA_NATIVE_IN_PROCESS_KMS=YES_QEMU_VM MELANIA_NATIVE_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_NATIVE_CLIENT_DMABUF_KMS=YES_QEMU_VM MELANIA_NATIVE_CLIENT_DMABUF_DOUBLE_GPU=YES_QEMU_VM \
  MELANIA_NATIVE_DIRECT_CLIENT_GBM=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_KMS=YES_DISPOSABLE_QEMU \
  MELANIA_QEMU_CONTINUOUS_FRAMES=12 timeout --signal=TERM --kill-after=3s 76s \
  "$launcher" --experimental-wayland-seat < /dev/tty1 > "$work/server.log" 2>&1 &
server_pid=$!
socket=''
for ((i=0;i<300;i++)); do
  socket="$(sed -n 's/^MELANIA_NATIVE_WAYLAND_SOCKET_READY=//p' "$work/server.log" | head -n1)"
  [[ -n "$socket" ]] && break
  kill -0 "$server_pid" 2>/dev/null || break
  sleep .1
done
[[ -n "$socket" ]] && grep -Fxq 'MELANIA_NATIVE_QEMU_CLIENT_DMABUF_GPU_GLOBAL_READY=true' "$work/server.log" ||
  fail installed_compositor_not_ready
# Require the timeout child's actual kernel executable, not a stand-in that
# prints synthetic readiness or a copy placed on the immutable payload.
children="$(cat "/proc/$server_pid/task/$server_pid/children")"
read -r -a child_pids <<< "$children"
[[ ${#child_pids[@]} == 1 && "$(readlink "/proc/${child_pids[0]}/exe")" == "$native" ]] ||
  fail running_binary_not_the_installed_package
env MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DMABUF_KMS=YES_QEMU_VM \
  MELANIA_QEMU_CONTINUOUS_CLIENT_DOUBLE_GPU=YES_QEMU_VM MELANIA_QEMU_CLIENT_DIRECT_ORIENTATION=YES_QEMU_VM \
  WAYLAND_DISPLAY="$socket" timeout --signal=TERM --kill-after=3s 65s "$client" > "$work/client.log" 2>&1 ||
  fail actual_wayland_client_failed
wait "$server_pid" || fail compositor_or_KMS_restore_failed
server_pid=''
for ((i=1;i<=12;i++)); do
  [[ "$(grep -Fxc "MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=$i" "$work/server.log")" == 1 &&
     "$(grep -Ec "^MELANIA_NATIVE_CONTINUOUS_KMS_ACK=$i generation=[1-9][0-9]*$" "$work/server.log")" == 1 &&
     "$(grep -Fxc "MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=$i" "$work/client.log")" == 1 ]] ||
    fail "missing_unique_kernel_or_client_receipt_$i"
done
for marker in MELANIA_NATIVE_DIRECT_CLIENT_GBM_12_KMS_FRAMES_PASS=true \
  MELANIA_NATIVE_IN_PROCESS_KMS_FRAMES_PASS=12 MELANIA_NATIVE_GBM_KMS_CRTC_RESTORE=true \
  MELANIA_NATIVE_GBM_KMS_CONNECTOR_RESTORE=true MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true \
  MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true; do
  grep -Fxq "$marker" "$work/server.log" || fail "missing_$marker"
done
awk '
  /^MELANIA_NATIVE_GPU_WAYLAND_KMS_ACK=12$/ {k=NR}
  /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ {r=NR}
  /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {d=NR}
  END {exit !(k && k<r && r<d)}
' "$work/server.log" || fail bad_KMS_to_release_order
grep -Fxq 'MELANIA_QEMU_EXTERNAL_CLIENT_XRGB_DMA_BUF_KMS_ACKED=true' "$work/client.log" ||
  fail missing_real_client_Dmabuf_receipt
# Reject DMA-BUF GPU readback as in the direct fixture; intentional wl_shm
# backing files for frames 3-12 do not violate this guard.
! grep -Fq 'MELANIA_NATIVE_CLIENT_DMABUF_GPU_PIXELS_READBACK=' "$work/server.log" ||
  fail unexpected_CPU_staging
[[ ! -e "$XDG_RUNTIME_DIR/$socket" && ! -e "/proc/${child_pids[0]}/exe" ]] || fail unclean_Wayland_teardown
snapshot > "$work/sessions.after"
cmp "$work/sessions.before" "$work/sessions.after"
apt-get remove -y melania-native-diagnostic
installed=0
[[ ! -e "$launcher" && ! -e "$native" ]] || fail uninstall_left_runtime
snapshot > "$work/sessions.after"
cmp "$work/sessions.before" "$work/sessions.after"
printf '%s\n' 'MELANIA_QEMU_INSTALLED_NATIVE_KMS_RETURNED=true'
