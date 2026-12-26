#!/usr/bin/env bash
# Sourced only after the actual Greetd/PAM/logind checks in login-session.sh.
# This witness sends no Wayland requests and does not create any DRM output.
set -Eeuo pipefail
[[ "$mode" == native && "$EUID" != 0 &&
   "$(cat "$payload/login-workload")" == packaged-preview &&
   -f "$base/DISPOSABLE" && "$(stat -c %u "$base/DISPOSABLE")" == 0 ]] ||
  fail no_authenticated_packaged_preview
expected_outputs="$(cat "$payload/packaged-preview-outputs")"
[[ "$expected_outputs" =~ ^[12]$ ]] || fail missing_packaged_preview_output_count
continuity=no
if [[ -e "$payload/packaged-preview-lock" ]]; then
  [[ ( "$expected_outputs" == 2 || ( "$expected_outputs" == 1 &&
       -f "$payload/packaged-preview-outputs" && ! -L "$payload/packaged-preview-outputs" &&
       "$(stat -c '%u:%a' "$payload/packaged-preview-outputs")" == 0:444 &&
       -f "$payload/packaged-preview-mixed-scale" && ! -L "$payload/packaged-preview-mixed-scale" &&
       "$(stat -c '%u:%a' "$payload/packaged-preview-mixed-scale")" == 0:444 &&
       ( "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-single-lock-revert ||
         "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-single-lock-s3-revert ) ) ) &&
     "$(stat -c '%u:%a:%F' "$payload/packaged-preview-lock")" == '0:444:regular file' &&
     "$(cat "$payload/packaged-preview-lock")" == ordinary-lock ]] ||
    fail untrusted_packaged_lock_witness
  [[ "$(stat -c '%u:%a' /usr/libexec/melania/pam-verifier)" == 0:755 &&
     "$(stat -c '%u:%a' /etc/pam.d/melania-native-lock)" == 0:644 ]] ||
    fail packaged_lock_support_is_not_installed
  continuity=YES_DISPOSABLE_QEMU
fi
mixed_scale_preview=no
combined_display_lock=no
combined_display_x11=no
combined_display_sleep=no
combined_kept_sleep=no
combined_kept_raw_sleep=no
combined_kept_raw_both_sleep=no
combined_display_active_lock=no
generic_display=no
single_display=no
single_geometry=scale
generic_x11=no
generic_egl_retry=no
installed_withdrawal=no
active_geometry=no
selected_survivor=no
selected_survivor_shell_probe=no
scale_decision=expire
gui_decision=no
trial_scale=150
repeat_scale=no
repeat_keep=no
primary_scale=no
orientation_trial=no
combined_rotated_scale=no
refresh_trial=no
resolution_trial=no
scene_roles=4
packaged_entry=--packaged-session
if [[ -e "$payload/packaged-preview-mixed-scale" ]]; then
  [[ -f "$payload/packaged-preview-mixed-scale" &&
     ! -L "$payload/packaged-preview-mixed-scale" &&
     "$(stat -c '%u:%a' "$payload/packaged-preview-mixed-scale")" == 0:444 ]] ||
    fail untrusted_packaged_mixed_scale_witness_identity
  case "$(cat "$payload/packaged-preview-mixed-scale")" in
    mixed-scale|mixed-scale-expire) scale_decision=expire ;;
    mixed-scale-revert) scale_decision=revert ;;
    mixed-scale-keep) scale_decision=keep ;;
    mixed-scale-gui-revert) scale_decision=revert; gui_decision=revert; scene_roles=5 ;;
    mixed-scale-gui-keep) scale_decision=keep; gui_decision=keep; scene_roles=5 ;;
    mixed-scale-gui-expire) scale_decision=expire; gui_decision=expire; scene_roles=5 ;;
    mixed-scale-gui-revert-175) scale_decision=revert; gui_decision=revert; scene_roles=5; trial_scale=210 ;;
    mixed-scale-revert-175) scale_decision=revert; trial_scale=210 ;;
    mixed-scale-repeat-revert) scale_decision=revert; repeat_scale=yes ;;
    mixed-scale-repeat-keep-revert) scale_decision=keep; repeat_scale=yes; repeat_keep=yes ;;
    mixed-scale-primary-revert) scale_decision=revert; primary_scale=yes ;;
    mixed-scale-gui-revert-primary) scale_decision=revert; primary_scale=yes; gui_decision=revert; scene_roles=5 ;;
    mixed-scale-gui-keep-primary) scale_decision=keep; primary_scale=yes; gui_decision=keep; scene_roles=5 ;;
    mixed-scale-gui-expire-primary) scale_decision=expire; primary_scale=yes; gui_decision=expire; scene_roles=5 ;;
    mixed-scale-orientation-right90-revert) scale_decision=revert; orientation_trial=right90-revert; scene_roles=4 ;;
    mixed-scale-orientation-primary90-revert) scale_decision=revert; orientation_trial=primary90-revert; scene_roles=4 ;;
    mixed-scale-orientation-gui-right90-revert) scale_decision=revert; orientation_trial=right90-revert; gui_decision=revert; scene_roles=5 ;;
    mixed-scale-orientation-right90-keep) scale_decision=keep; orientation_trial=right90-keep; scene_roles=4 ;;
    mixed-scale-orientation-right90-expire) scale_decision=expire; orientation_trial=right90-expire; scene_roles=4 ;;
    mixed-scale-orientation-right90-keep-scale-revert) scale_decision=keep; orientation_trial=right90-keep-scale-revert; combined_rotated_scale=yes; scene_roles=4 ;;
    mixed-scale-refresh-right-revert) scale_decision=revert; refresh_trial=right-refresh-revert; scene_roles=4 ;;
    mixed-scale-refresh-right-keep) scale_decision=keep; refresh_trial=right-refresh-keep; scene_roles=4 ;;
    mixed-scale-refresh-right-expire) scale_decision=expire; refresh_trial=right-refresh-expire; scene_roles=4 ;;
    mixed-scale-resolution-right-revert) scale_decision=revert; resolution_trial=right-resolution-revert; scene_roles=4 ;;
    mixed-scale-resolution-right-keep) scale_decision=keep; resolution_trial=right-resolution-keep; scene_roles=4 ;;
    mixed-scale-resolution-right-expire) scale_decision=expire; resolution_trial=right-resolution-expire; scene_roles=4 ;;
    mixed-scale-resolution-gui-right-revert) scale_decision=revert; resolution_trial=right-resolution-revert; gui_decision=revert; scene_roles=5 ;;
    mixed-scale-resolution-right-reject-retry) scale_decision=revert; resolution_trial=right-resolution-reject-retry; scene_roles=4 ;;
    mixed-scale-generic-display-egl-retry) scale_decision=revert; generic_display=yes; generic_egl_retry=yes; scene_roles=4 ;;
    mixed-scale-generic-display-revert) scale_decision=revert; generic_display=yes; scene_roles=4 ;;
    mixed-scale-generic-display-single-revert) scale_decision=revert; generic_display=yes; single_display=yes; primary_scale=yes; scene_roles=3 ;;
    mixed-scale-generic-display-single-orientation-revert) scale_decision=revert; generic_display=yes; single_display=yes; single_geometry=orientation; primary_scale=yes; scene_roles=3 ;;
    mixed-scale-generic-display-single-resolution-revert) scale_decision=revert; generic_display=yes; single_display=yes; single_geometry=resolution; primary_scale=yes; scene_roles=3 ;;
    mixed-scale-generic-display-single-refresh-revert) scale_decision=revert; generic_display=yes; single_display=yes; single_geometry=refresh; primary_scale=yes; scene_roles=3 ;;
    mixed-scale-generic-display-withdrawal) scale_decision=revert; generic_display=yes; installed_withdrawal=yes; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-primary) scale_decision=revert; generic_display=yes; installed_withdrawal=primary; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-survivor-scale) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; selected_survivor=yes; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-survivor-scale-shell-repaint) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; selected_survivor=yes; selected_survivor_shell_probe=yes; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-survivor-orientation) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; selected_survivor=yes; active_geometry=orientation; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-survivor-resolution) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; selected_survivor=yes; active_geometry=resolution; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-preview) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-orientation-preview) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; active_geometry=orientation; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-resolution-preview) scale_decision=revert; generic_display=yes; installed_withdrawal=preview; active_geometry=resolution; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-app-race) scale_decision=revert; generic_display=yes; installed_withdrawal=app-race; scene_roles=4 ;;
    mixed-scale-generic-display-withdrawal-shell-race) scale_decision=revert; generic_display=yes; installed_withdrawal=shell-race; scene_roles=4 ;;
    mixed-scale-generic-display-xwayland-reconnect) scale_decision=revert; generic_display=yes; generic_x11=yes; installed_withdrawal=reconnect; scene_roles=5 ;;
    mixed-scale-generic-display-reconnect) scale_decision=revert; generic_display=yes; installed_withdrawal=reconnect; scene_roles=4 ;;
    mixed-scale-generic-display-single-lock-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && "$expected_outputs" == 1 &&
         ! -e "$payload/packaged-preview-s3" ]] || fail single_ordinary_lock_scope_invalid
      scale_decision=revert; generic_display=yes; single_display=yes; primary_scale=yes; combined_display_lock=yes; scene_roles=3 ;;
    mixed-scale-generic-display-single-lock-s3-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && "$expected_outputs" == 1 &&
         -f "$payload/packaged-preview-s3" && "$(cat "$payload/packaged-preview-s3")" == deep &&
         ! -e "$payload/packaged-preview-s3-awake" ]] || fail single_protected_sleep_scope_invalid
      scale_decision=revert; generic_display=yes; single_display=yes; primary_scale=yes; combined_display_lock=yes; combined_display_sleep=yes; scene_roles=3 ;;
    mixed-scale-generic-display-lock-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && ! -e "$payload/packaged-preview-s3" ]] ||
        fail combined_lock_requires_the_ordinary_PAM_fixture
      scale_decision=revert; generic_display=yes; combined_display_lock=yes; scene_roles=3 ;;
    mixed-scale-generic-display-lock-active-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && ! -e "$payload/packaged-preview-s3" ]] ||
        fail combined_lock_requires_the_ordinary_PAM_fixture
      scale_decision=revert; generic_display=yes; combined_display_lock=yes; combined_display_active_lock=yes; scene_roles=3 ;;
    mixed-scale-generic-display-xwayland-lock-s3-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && -f "$payload/packaged-preview-s3" &&
         "$(cat "$payload/packaged-preview-s3")" == deep && ! -e "$payload/packaged-preview-s3-awake" ]] ||
        fail combined_lock_requires_the_protected_S3_PAM_fixture
      scale_decision=revert; generic_display=yes; generic_x11=yes; combined_display_lock=yes; combined_display_sleep=yes; combined_display_x11=yes; scene_roles=4 ;;
    mixed-scale-generic-display-kept-raw-lock-s3-revert|mixed-scale-generic-display-kept-raw-both-lock-s3-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && "$expected_outputs" == 2 &&
         -f "$payload/packaged-preview-s3" && "$(cat "$payload/packaged-preview-s3")" == deep &&
         ! -e "$payload/packaged-preview-s3-awake" ]] ||
        fail combined_lock_requires_the_protected_kept_raw_S3_PAM_fixture
      scale_decision=revert; generic_display=yes; combined_display_lock=yes; combined_display_sleep=yes; combined_kept_raw_sleep=yes; scene_roles=3
      if [[ "$(cat "$payload/packaged-preview-mixed-scale")" == mixed-scale-generic-display-kept-raw-both-lock-s3-revert ]]; then
        combined_kept_raw_both_sleep=yes
      fi ;;
    mixed-scale-generic-display-kept-lock-s3-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && -f "$payload/packaged-preview-s3" &&
         "$(cat "$payload/packaged-preview-s3")" == deep && ! -e "$payload/packaged-preview-s3-awake" ]] ||
        fail combined_lock_requires_the_protected_S3_PAM_fixture
      scale_decision=revert; generic_display=yes; combined_display_lock=yes; combined_display_sleep=yes; combined_kept_sleep=yes; scene_roles=3 ;;
    mixed-scale-generic-display-lock-s3-revert)
      [[ "$continuity" == YES_DISPOSABLE_QEMU && -f "$payload/packaged-preview-s3" &&
         "$(cat "$payload/packaged-preview-s3")" == deep && ! -e "$payload/packaged-preview-s3-awake" ]] ||
        fail combined_lock_requires_the_protected_S3_PAM_fixture
      scale_decision=revert; generic_display=yes; combined_display_lock=yes; combined_display_sleep=yes; scene_roles=3 ;;

    *) fail untrusted_packaged_scale_decision ;;
  esac
  [[ ( "$single_display" == yes && "$expected_outputs" == 1 &&
        ( "$continuity" == no || "$combined_display_lock" == yes ) ) ||
     ( "$single_display" == no && "$expected_outputs" == 2 ) ]] || fail packaged_display_incompatible_output_count
  [[ "$continuity" == no || "$combined_display_lock" == yes ]] ||
    fail packaged_mixed_scale_incompatible_probe
  [[ "$(grep -Ec '^[a-f0-9]{64}  packaged-preview-mixed-scale$' "$payload/SHA256SUMS")" == 1 ]] ||
    fail untrusted_packaged_mixed_scale_witness_manifest
  [[ "$(sha256sum < "$payload/packaged-preview-mixed-scale" | cut -d' ' -f1)" == \
     "$(grep -E '^[a-f0-9]{64}  packaged-preview-mixed-scale$' "$payload/SHA256SUMS" | cut -d' ' -f1)" ]] ||
    fail untrusted_packaged_mixed_scale_witness_digest
  # The root-verified witness alone chooses the expected test geometry.
  trial_width=$((1280+(1024*120+trial_scale-1)/trial_scale))
  trial_raster="$((360*trial_scale/120))x$((224*trial_scale/120))"
  trial_height=800; wire_prefix=180; scene_candidate="120,$trial_scale"
  if [[ "$primary_scale" == yes ]]; then
    trial_width=1707; trial_height=640; wire_prefix=120; scene_candidate="150,180"
  fi
  mixed_scale_preview=YES_DISPOSABLE_QEMU
  if [[ "$generic_x11" == yes ]]; then
    packaged_entry=--packaged-session-generic-display-xwayland-preview
  elif [[ "$generic_display" == yes ]]; then
    packaged_entry=--packaged-session-generic-display-preview
  else
    packaged_entry=--packaged-session-mixed-scale-preview
  fi
fi
holder=/usr/lib/melania-native-diagnostic/melania-native
shell_root=/usr/lib/melania-desktop-preview/target/debug
[[ "$(stat -c '%u:%a' "$holder")" == 0:755 &&
   -x "$shell_root/melania-panel" && -x "$shell_root/melania-desktop-surface" ]] ||
  fail missing_real_packaged_preview_binaries
# Independent proof of the packaged portal policy and exact vendor children.
portal_config=/usr/share/xdg-desktop-portal/melania-native-portals.conf
[[ -f "$portal_config" && ! -L "$portal_config" &&
   "$(stat -c '%u:%a' "$portal_config")" == 0:644 &&
   "$(dpkg-query -S -- "$portal_config")" == "melania-native-diagnostic: $portal_config" ]] ||
  fail missing_packaged_native_portal_policy
child=
settings_pid=
x11_pid=
client_pid=
shutdown_packaged_child() {
  local code=$?
  if [[ -n "$x11_pid" ]]; then kill -TERM "$x11_pid" 2>/dev/null || true; wait "$x11_pid" || true; fi
  if [[ -n "$settings_pid" ]]; then kill -TERM "$settings_pid" 2>/dev/null || true; wait "$settings_pid" || true; fi
  if [[ -n "$client_pid" ]]; then kill -TERM "$client_pid" 2>/dev/null || true; wait "$client_pid" || true; fi
  if [[ -n "$child" ]]; then
    kill -TERM "$child" 2>/dev/null || true
    wait "$child" || true
  fi
  return "$code"
}
trap shutdown_packaged_child EXIT
# Independent read-only inventory. "connected" and "enabled" are distinct;
# neither observation replaces the compositor's per-CRTC boot receipts.
record_drm_inventory() {
  local phase="$1" entry status enabled count=0
  for entry in /sys/class/drm/card[0-9]*-*; do
    [[ -r "$entry/status" && -r "$entry/enabled" ]] || continue
    [[ "${entry##*/}" =~ ^card[0-9]+-[A-Za-z0-9-]+$ ]] || continue
    status=unknown enabled=unknown
    { read -r status < "$entry/status"; } 2>/dev/null || status=unknown
    { read -r enabled < "$entry/enabled"; } 2>/dev/null || enabled=unknown
    case "$status" in connected|disconnected|unknown) ;; *) status=unknown ;; esac
    case "$enabled" in enabled|disabled) ;; *) enabled=unknown ;; esac
    printf 'MELANIA_QEMU_DM_DRM_CONNECTOR phase=%s name=%s status=%s enabled=%s\n' \
      "$phase" "${entry##*/}" "$status" "$enabled"
    count=$((count+1))
  done
  printf 'MELANIA_QEMU_DM_DRM_INVENTORY phase=%s connectors=%s\n' "$phase" "$count"
}
record_drm_inventory before > "$work/render.log"
# Retain the real PAM-provided session ID and owned runtime. There is
# deliberately no fixture variable, fake HOME, or redirected console input.
env -i PATH=/usr/bin:/bin TERM="${TERM:-linux}"   HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME"   XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" XDG_SESSION_ID="$XDG_SESSION_ID"   LIBSEAT_BACKEND=logind "$holder" "$packaged_entry" >> "$work/render.log" 2>&1 &
child=$!
# Keep the real first-frame gate, but give each independently
# verified shell bootstrap phase its own bounded budget. Slow TCG
# portal startup can leave almost no time for the desktop's first
# SHM commit under the old aggregate 45-second clock.
end=$((SECONDS+45))
while ((SECONDS < end)); do
  if grep -Fq 'MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log"; then break; fi
  kill -0 "$child" || fail installed_packaged_compositor_exited
  sleep .1
done
grep -Fq 'MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log" ||
  fail packaged_panel_first_scanout_timeout
end=$((SECONDS+25))
while ((SECONDS < end)); do
  if grep -Fq 'MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log"; then break; fi
  kill -0 "$child" || fail installed_packaged_compositor_exited
  sleep .1
done
grep -Fq 'MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log" ||
  fail packaged_desktop_first_scanout_timeout
read_pid() { sed -n "s/^$1=//p" "$work/render.log"; }
panel="$(read_pid MELANIA_NATIVE_SHELL_BOOTSTRAP_CHILD_PID)"
desktop="$(read_pid MELANIA_NATIVE_DESKTOP_BOOTSTRAP_CHILD_PID)"
socket="$(read_pid MELANIA_NATIVE_WAYLAND_SOCKET_READY)"
[[ "$panel" =~ ^[1-9][0-9]*$ && "$desktop" =~ ^[1-9][0-9]*$ &&
   "$panel" != "$desktop" && "$socket" =~ ^melania-native-seat-[1-8]$ &&
   -S "$XDG_RUNTIME_DIR/$socket" &&
   "$(stat -c %u "$XDG_RUNTIME_DIR/$socket")" == "$EUID" &&
   "$(readlink "/proc/$child/exe")" == "$holder" &&
   "$(readlink "/proc/$panel/exe")" == "$shell_root/melania-panel" &&
   "$(readlink "/proc/$desktop/exe")" == "$shell_root/melania-desktop-surface" &&
   "$(awk '$1=="PPid:" {print $2}' "/proc/$panel/status")" == "$child" &&
   "$(awk '$1=="PPid:" {print $2}' "/proc/$desktop/status")" == "$child" ]] ||
  fail packaged_shell_not_owned_by_installed_compositor
# Call only the pinned user's D-Bus broker; never activate a service.
# Verify each fixed vendor service is an exact direct child of the
# installed compositor and retain its unique name across the awake/S3
# workload. The actual compositor's own pidfd and broker proofs still apply.
broker_call() {
  timeout 3s busctl --address="unix:path=$XDG_RUNTIME_DIR/bus" --timeout=2s     call org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus "$@"
}
portal_broker_id() {
  local value
  value="$(broker_call GetId)" || return 1
  [[ "$value" =~ ^s\ \"([0-9a-f]{32})\"$ ]] || return 1
  printf '%s\n' "${BASH_REMATCH[1]}"
}
portal_owner() {
  local name="$1" exe="$2" value unique pid uid
  value="$(broker_call GetNameOwner s "$name")" || return 1
  [[ "$value" =~ ^s\ \"(:[0-9]+\.[0-9]+)\"$ ]] || return 1
  unique="${BASH_REMATCH[1]}"
  pid="$(broker_call GetConnectionUnixProcessID s "$unique")" || return 1
  uid="$(broker_call GetConnectionUnixUser s "$unique")" || return 1
  [[ "$pid" =~ ^u\ ([1-9][0-9]*)$ && "$uid" == "u $EUID" ]] || return 1
  pid="${BASH_REMATCH[1]}"
  [[ "$(readlink "/proc/$pid/exe")" == "$exe" &&
     "$(awk '$1=="PPid:" {print $2}' "/proc/$pid/status")" == "$child" &&
     "$(broker_call GetNameOwner s "$name")" == "s \"$unique\"" ]] || return 1
  printf '%s\n' "$unique"
}
gtk_name=org.freedesktop.impl.portal.desktop.gtk
frontend_name=org.freedesktop.portal.Desktop
gtk_exe=/usr/libexec/xdg-desktop-portal-gtk
frontend_exe=/usr/libexec/xdg-desktop-portal
broker_before="$(portal_broker_id)" || fail packaged_portal_broker_unverified
gtk_owner="$(portal_owner "$gtk_name" "$gtk_exe")" || fail packaged_gtk_portal_owner_unverified
frontend_owner="$(portal_owner "$frontend_name" "$frontend_exe")" || fail packaged_frontend_portal_owner_unverified
[[ "$gtk_owner" != "$frontend_owner" &&
   "$(portal_broker_id)" == "$broker_before" ]] || fail packaged_portal_owner_collision
grep -Fxq 'MELANIA_NATIVE_PORTALS_READY=true' "$work/render.log" ||
  fail packaged_portal_ready_receipt_missing
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PORTAL_EXACT_CHILDREN_VERIFIED=true' >> "$work/render.log"
if [[ "$continuity" == YES_DISPOSABLE_QEMU ]]; then
  # The root observer checks /proc/exe. Publish only after exec and the
  # installed shell process checks above, never while env is still running.
  printf '%s\n' "$child" > "$work/.ordinary-lock-pid"
  mv -T -- "$work/.ordinary-lock-pid" "$work/ordinary-lock-pid"
fi
if [[ "$single_display" == yes ]]; then
  [[ "$expected_outputs" == 1 && -f "$payload/client" && "$(stat -c %u:%a "$payload/client")" == 0:555 ]] ||
    fail packaged_single_client_wrong_payload
  scale_socket="$(sed -n 's/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET=//p' "$work/render.log")"
  [[ "$scale_socket" == "$XDG_RUNTIME_DIR/melania-$child-display-preview.sock" &&
     -S "$scale_socket" && "$(stat -c '%u:%a' "$scale_socket")" == "$EUID:600" ]] ||
    fail packaged_single_display_endpoint_not_authenticated
  grep -Fxq 'MELANIA_NATIVE_INSTALLED_ORIGINAL_DISPLAY_COUNT=1' "$work/render.log" ||
    fail packaged_single_original_display_missing
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_START=true' >> "$work/render.log"
  single_budget=150s
  if [[ "$combined_display_lock" == yes ]]; then single_budget=300s; fi
  timeout --signal=TERM --kill-after=3s "$single_budget" env -i PATH=/usr/bin:/bin HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    WAYLAND_DISPLAY="$socket" MELANIA_QEMU_PACKAGED_SINGLE_DISPLAY=YES_DISPOSABLE_QEMU \
    "MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET=$scale_socket" "$payload/client" > "$work/client.log" 2>&1 ||
    { cat "$work/client.log" >> "$work/render.log"; fail packaged_single_client_failed; }
  cat "$work/client.log" >> "$work/render.log"
  grep -Fxq 'MELANIA_QEMU_SINGLE_CLIENT_PASS=true' "$work/client.log" &&
    awk -v geometry="$single_geometry" -v lock="$combined_display_lock" '/^MELANIA_QEMU_SINGLE_APP_CALLBACK=[1-9][0-9]* scale120=[1-9][0-9]*$/ {
      split($1,p,"=");split($2,s,"="); if(p[2]!=++n || s[2]!=((n==3 && geometry=="scale" || n==9 && lock=="yes")?150:120)) bad=1}
      END {exit !(n==12 && !bad)}' "$work/client.log" || fail packaged_single_original_callbacks_missing
  candidate_width=1024; candidate_height=640
  if [[ "$single_geometry" == scale ]]; then
    grep -Fxq 'MELANIA_QEMU_SINGLE_SCALE_CANDIDATE=150' "$work/client.log" &&
    grep -Fxq 'MELANIA_QEMU_SINGLE_SCALE_ROUNDTRIP=120,150,120' "$work/client.log" ||
      fail packaged_single_scale_wire_missing
  elif [[ "$single_geometry" == orientation ]]; then
    candidate_width=800; candidate_height=1280
    grep -Fxq 'MELANIA_QEMU_SINGLE_GEOMETRY_CANDIDATE=orientation raw=1280x800@74994 transform=270' "$work/client.log" &&
    grep -Fxq 'MELANIA_QEMU_SINGLE_GEOMETRY_ROUNDTRIP=orientation raw=1280x800@74994 transform=0' "$work/client.log" ||
      fail packaged_single_orientation_wire_missing
  elif [[ "$single_geometry" == refresh ]]; then
    original_rate="$(sed -n 's/^MELANIA_QEMU_SINGLE_ORIGINAL_RAW=1024x768@\([1-9][0-9]*\)$/\1/p' "$work/client.log")"
    actual_rate="$(sed -n 's/^MELANIA_QEMU_SINGLE_GEOMETRY_CANDIDATE=refresh raw=1024x768@\([1-9][0-9]*\) transform=0$/\1/p' "$work/client.log")"
    [[ "$original_rate" =~ ^[1-9][0-9]*$ && "$actual_rate" =~ ^[1-9][0-9]*$ && "$actual_rate" != "$original_rate" ]] ||
      fail packaged_single_original_refresh_catalog_missing
    target_connector="$(sed -n "s/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\\([1-9][0-9]*\\) size=1024x768 refresh_millihz=$original_rate$/\\1/p" "$work/render.log")"
    [[ "$target_connector" =~ ^[1-9][0-9]*$ ]] &&
    grep -Eq "^MELANIA_QEMU_SINGLE_REFRESH_CATALOG connector=$target_connector row=[0-9]+ current=true raw=1024x768@$original_rate$" "$work/client.log" &&
    grep -Eq "^MELANIA_QEMU_SINGLE_REFRESH_CATALOG connector=$target_connector row=[0-9]+ current=false raw=1024x768@$actual_rate$" "$work/client.log" &&
    grep -Fxq "MELANIA_QEMU_SINGLE_GEOMETRY_ROUNDTRIP=refresh raw=1024x768@$original_rate transform=0" "$work/client.log" &&
    grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_WAYLAND_PUBLISHED generation=9223372036854775810 restored=false connector=$target_connector refresh_millihz=$actual_rate" "$work/render.log" &&
    grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_WAYLAND_PUBLISHED generation=9223372036854775811 restored=true connector=$target_connector refresh_millihz=$original_rate" "$work/render.log" &&
    awk '/^MELANIA_NATIVE_INSTALLED_REFRESH_KMS generation=/ {
      if (++count[$2]!=1 || cookies[$5]++ || $4 !~ /^crtc=[1-9][0-9]*$/ || $6 !~ /^sequence=[0-9]+$/ ||
         ($2=="generation=9223372036854775810" && $3!="restored=false") ||
         ($2=="generation=9223372036854775811" && $3!="restored=true")) bad=1;
      if (!crtc) crtc=$4; else if(crtc!=$4) bad=1
    } END {exit !(count["generation=9223372036854775810"]==1 && count["generation=9223372036854775811"]==1 && !bad)}' "$work/render.log" &&
    ! grep -Eq '^MELANIA_NATIVE_INSTALLED_(SCALE|RESOLUTION)_REPAINT_KMS generation=922337203685477581[01] ' "$work/render.log" &&
    ! grep -Eq '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=922337203685477581[01] ' "$work/render.log" ||
      fail packaged_single_original_refresh_not_verified
  else
    candidate_width=800; candidate_height=600
    grep -Fxq 'MELANIA_QEMU_SINGLE_GEOMETRY_CANDIDATE=resolution raw=800x600@60317 transform=0' "$work/client.log" &&
    grep -Fxq 'MELANIA_QEMU_SINGLE_GEOMETRY_ROUNDTRIP=resolution raw=1280x800@74994 transform=0' "$work/client.log" &&
    awk '/^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=922337203685477581[01] / {
      if (++count[$2]!=1 || ($2=="generation=9223372036854775810" && $3!="restored=false") ||
         ($2=="generation=9223372036854775811" && $3!="restored=true")) bad=1;
      if (!crtc) crtc=$4; else if(crtc!=$4) bad=1
    } END {exit !(count["generation=9223372036854775810"]==1 && count["generation=9223372036854775811"]==1 && !bad)}' "$work/render.log" ||
      fail packaged_single_raw_resolution_wire_or_atomic_receipt_missing
  fi
  if [[ "$single_geometry" != refresh ]]; then
  awk -v geometry="$single_geometry" '
    /^MELANIA_NATIVE_INSTALLED_(SCALE|RESOLUTION)_REPAINT_KMS generation=922337203685477581[01] connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$/ {
      if (geometry=="resolution" && $1!="MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS" ||
          geometry!="resolution" && $1!="MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS") bad=1;
      if (++count[$2]!=1) bad=1; if(!conn) {conn=$3;crtc=$4} else if(conn!=$3 || crtc!=$4) bad=1}
      END {exit !(count["generation=9223372036854775810"]==1 && count["generation=9223372036854775811"]==1 && !bad)}' "$work/render.log" &&
    awk -v w="$candidate_width" -v h="$candidate_height" '/^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=922337203685477581[01] slot=[12] / {
      key=$2 SUBSEP $3; if (++config[key]!=1) bad=1; serial[key]=$4; size[key]=$5 SUBSEP $6;
      width=($2=="generation=9223372036854775810"?w:1280);
      height=($3=="slot=1"?60:($2=="generation=9223372036854775810"?h:800));
      if ($5!="width=" width || $6!="height=" height) bad=1}
      /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=922337203685477581[01] slot=[12] / {
      key=$2 SUBSEP $3; if (++ack[key]!=1 || serial[key]!=$4 || size[key]!=$5 SUBSEP $6) bad=1}
      END {for(g=0;g<2;g++)for(s=1;s<=2;s++){key=(g?"generation=9223372036854775811":"generation=9223372036854775810") SUBSEP ("slot=" s);
      if(config[key]!=1 || ack[key]!=1) bad=1} exit !(!bad)}' "$work/render.log" ||
    fail packaged_single_real_scale_roundtrip_not_verified
  fi
  if [[ "$single_geometry" != scale ]]; then
    printf 'MELANIA_QEMU_DM_PACKAGED_SINGLE_GEOMETRY_PASS=%s\n' "$single_geometry" >> "$work/render.log"
  fi
  if [[ "$combined_display_lock" == yes ]]; then
    # Actual retained input continuation and both scale roundtrips surround
    # the real independently observed lock/PAM transaction on one original
    # head. Require all four actual receipts and same connector/CRTC.
    awk -v sleep="$combined_display_sleep" '
      /^MELANIA_QEMU_SINGLE_SCALE_ROUNDTRIP=120,150,120$/ {first=NR; f++}
      /^MELANIA_QEMU_SINGLE_APP_CALLBACK=6 scale120=120$/ {six=NR}
      /^MELANIA_QEMU_SINGLE_PROTECTED_CATALOG_BEFORE revision=[1-9][0-9]* connector=[1-9][0-9]*$/ {
        split($2,a,"="); seed=a[2]+0; before=NR; b++}
      /^MELANIA_QEMU_PACKAGED_APP_HELD_AFTER_6=true$/ {held=NR; h++}
      /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F7=true$/ {f7=NR; k++}
      /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true$/ {f9=NR; u++}
      /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_WAKE_POINTER=true$/ {pointer=NR; p++}
      /^MELANIA_QEMU_SINGLE_APP_CALLBACK=7 scale120=120$/ {seven=NR}
      /^MELANIA_QEMU_SINGLE_PROTECTED_SCALE_ROUNDTRIP=120,150,120$/ {second=NR; s++}
      /^MELANIA_QEMU_SINGLE_PROTECTED_FRESH_CATALOG=[1-9][0-9]* old=[1-9][0-9]*$/ {
        split($1,a,"="); split($2,bv,"="); if (bv[2]+0!=seed || a[2]+0!=seed+(sleep=="yes")) bad=1; fresh=NR; c++}
      END {exit !(f==1 && h==1 && k==1 && u==1 && b==1 && s==1 && c==1 &&
        first<six && six<before && before<held && held<f7 && f7<f9 && f9<seven && seven<second && second<fresh &&
        (sleep=="yes"?p==1 && f9<pointer && pointer<seven:p==0) && !bad)}
    ' "$work/client.log" || fail single_protected_original_role_or_catalog_missing
    awk -v sleep="$combined_display_sleep" '
      /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=150 roles=3$/ {c[++nc]=NR}
      /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120 roles=3$/ {r[++nr]=NR}
      /^MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true$/ {lock=NR; l++}
      /^MELANIA_NATIVE_INSTALLED_LOCK_REJECTED_REARMED=true$/ {if(sleep=="no"){deny=NR; d++}else bad=1}
      /^MELANIA_NATIVE_INSTALLED_LOCK_DESKTOP_RESTORED=true$/ {if(sleep=="no"){unlock=NR; u++}else bad=1}
      /^MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true$/ {if(sleep=="yes"){deny=NR; d++}else bad=1}
      /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {if(sleep=="yes"){unlock=NR; u++}else bad=1}
      /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[0-3] connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
        if(++count[$2]!=1) bad=1; if(!conn){conn=$3;crtc=$4}else if(conn!=$3 || crtc!=$4) bad=1}
      END {for(i=0;i<4;i++)if(count["generation=922337203685477581" i]!=1)bad=1;
        exit !(nc==2 && nr==2 && l==1 && d==1 && u==1 && c[1]<r[1] && r[1]<lock &&
          lock<deny && deny<unlock && unlock<c[2] && c[2]<r[2] && !bad)}
    ' "$work/render.log" || fail single_protected_real_KMS_or_PAM_order_missing
    awk '
      /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=922337203685477581[23] slot=[12] / {
        key=$2 SUBSEP $3; if (++config[key]!=1) bad=1; serial[key]=$4; size[key]=$5 SUBSEP $6;
        width=($2=="generation=9223372036854775812"?1024:1280);
        height=($3=="slot=1"?60:($2=="generation=9223372036854775812"?640:800));
        if ($5!="width=" width || $6!="height=" height) bad=1}
      /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=922337203685477581[23] slot=[12] / {
        key=$2 SUBSEP $3; if (++ack[key]!=1 || serial[key]!=$4 || size[key]!=$5 SUBSEP $6) bad=1}
      END {for(g=2;g<4;g++)for(s=1;s<=2;s++){key=("generation=922337203685477581" g) SUBSEP ("slot=" s);
        if(config[key]!=1 || ack[key]!=1)bad=1} exit !(!bad)}
    ' "$work/render.log" || fail single_protected_fresh_shell_reflow_missing
    if [[ "$combined_display_sleep" == yes ]]; then
      awk '
        /^MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_SEED_PINNED revision=[1-9][0-9]* next_generation=9223372036854775812$/ {
          split($2,p,"="); before=p[2]+0; seed=NR; sc++}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true$/ {retired=NR}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_FRAME_BOUND=true$/ {protected=NR}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_CHANNEL_REOPENED revision=[1-9][0-9]* next_generation=9223372036854775812$/ {
          split($2,p,"="); if(p[2]+0!=before+1)bad=1; channel=NR; cc++}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {normal=NR}
        END {exit !(sc==1 && cc==1 && seed<retired && retired<protected && protected<channel && channel<normal && !bad)}
      ' "$work/render.log" || fail single_protected_wake_channel_not_fresh
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_WAKE_STALE_REJECTED=true' >> "$work/render.log"
    fi
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SINGLE_PROTECTED_PASS=true' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_LOCK_ROUNDTRIPS_VERIFIED=true' >> "$work/render.log"
  fi
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SINGLE_DISPLAY_PASS=true' 'MELANIA_QEMU_DM_PACKAGED_APP_CALLBACKS=12' >> "$work/render.log"
fi
if [[ "$expected_outputs" == 2 ]]; then
  # The hash-checked disposable payload is a separate ordinary XDG client.
  # Only the client gets the test opt-in; the compositor stays unchanged.
  [[ -f "$payload/client" && "$(stat -c %a "$payload/client")" == 555 ]] ||
    fail packaged_native_client_wrong_payload
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_START=true' >> "$work/render.log"
  client_fixture=()
  if [[ "$mixed_scale_preview" == YES_DISPOSABLE_QEMU && "$combined_display_lock" == no ]]; then
    client_fixture=(MELANIA_QEMU_CONTINUOUS_TWO_CLIENTS=YES_QEMU_VM
      MELANIA_QEMU_EXPECT_SHM_ONLY_GPU=YES_QEMU_VM
      MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_SHM=YES_DISPOSABLE_QEMU
      MELANIA_QEMU_EXPECT_NATIVE_MULTIHEAD_MIXED_SCALE=YES_DISPOSABLE_QEMU
      MELANIA_QEMU_PACKAGED_APP_MIXED_SCALE=YES_DISPOSABLE_QEMU
      "MELANIA_QEMU_PACKAGED_TRIAL_SCALE=$trial_scale" "MELANIA_QEMU_PACKAGED_REPEAT_SCALE=$repeat_scale"
      "MELANIA_QEMU_PACKAGED_REPEAT_KEEP=$repeat_keep" "MELANIA_QEMU_PACKAGED_PRIMARY_SCALE=$primary_scale"
      "MELANIA_QEMU_PACKAGED_GENERIC_X11_DISPLAY=$(if [[ "$generic_x11" == yes ]]; then echo YES_DISPOSABLE_QEMU; else echo no; fi)"
      "MELANIA_QEMU_PACKAGED_GENERIC_DISPLAY=$(if [[ "$generic_display" == yes ]]; then echo YES_DISPOSABLE_QEMU; else echo no; fi)"
      "MELANIA_QEMU_PACKAGED_ORIENTATION=$orientation_trial" "MELANIA_QEMU_PACKAGED_REFRESH=$refresh_trial" "MELANIA_QEMU_PACKAGED_RESOLUTION=$resolution_trial")
    if [[ "$installed_withdrawal" == yes || "$installed_withdrawal" == shell-race ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=YES_DISPOSABLE_QEMU)
    elif [[ "$installed_withdrawal" == primary ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=PRIMARY_DISPOSABLE_QEMU)
    elif [[ "$installed_withdrawal" == app-race ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=APP_RACE_DISPOSABLE_QEMU)
    elif [[ "$selected_survivor" == yes ]]; then
      case "$active_geometry" in
        no) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_SURVIVOR_SCALE_DISPOSABLE_QEMU) ;;
        orientation) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_SURVIVOR_ORIENTATION_DISPOSABLE_QEMU) ;;
        resolution) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_SURVIVOR_RESOLUTION_DISPOSABLE_QEMU) ;;
        *) fail invalid_selected_survivor_geometry ;;
      esac
    elif [[ "$installed_withdrawal" == preview ]]; then
      case "$active_geometry" in
        orientation) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_ORIENTATION_DISPOSABLE_QEMU) ;;
        resolution) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_RESOLUTION_DISPOSABLE_QEMU) ;;
        *) client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=ACTIVE_PREVIEW_DISPOSABLE_QEMU) ;;
      esac
    elif [[ "$installed_withdrawal" == reconnect ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL=RECONNECT_DISPOSABLE_QEMU)
    fi
    # Only the root-owned, digest-checked witness chooses the test.
    scale_socket="$(sed -n 's/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET=//p' "$work/render.log")"
    [[ "$scale_socket" == "$XDG_RUNTIME_DIR/melania-$child-display-preview.sock" &&
       -S "$scale_socket" && "$(stat -c '%u:%a' "$scale_socket")" == "$EUID:600" ]] ||
      fail packaged_scale_decision_endpoint_not_authenticated
    if [[ "$gui_decision" != no ]]; then
      client_fixture+=("MELANIA_QEMU_PACKAGED_GUI_SOCKET=$scale_socket" "MELANIA_QEMU_PACKAGED_GUI_DECISION=$gui_decision")
    else
      client_fixture+=("MELANIA_QEMU_PACKAGED_SCALE_SELECT_SOCKET=$scale_socket")
    fi
    if [[ "$scale_decision" != expire && "$gui_decision" == no ]]; then
      if [[ "$scale_decision" == revert ]]; then
        client_fixture+=("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET=$scale_socket")
      else
        client_fixture+=("MELANIA_QEMU_PACKAGED_SCALE_KEEP_SOCKET=$scale_socket")
        if [[ "$repeat_keep" == yes || "$combined_rotated_scale" == yes ]]; then
          client_fixture+=("MELANIA_QEMU_PACKAGED_SCALE_REVERT_SOCKET=$scale_socket")
        fi
      fi
    fi
  elif [[ "$continuity" != YES_DISPOSABLE_QEMU ]]; then
    client_fixture=(MELANIA_QEMU_PACKAGED_APP_INTEGER_SCALE=2)
  fi
  # Scaled fixture: 12 independently deadline-bounded frames (10s each)
  # plus five seconds for startup. The old 30s whole-process cap fired
  # while a GPU frame was still in flight. No per-frame relaxation.
  client_budget=125s
  # Includes the deliberate 52-second retained Keep witness plus the
  # second transaction. Individual frame and preview bounds stay intact.
  if [[ "$repeat_keep" == yes || "$combined_rotated_scale" == yes ]]; then client_budget=185s; fi
  if [[ "$generic_x11" == yes ]]; then client_budget=185s; fi
  if [[ "$continuity" == YES_DISPOSABLE_QEMU ]]; then
    client_fixture=(MELANIA_QEMU_PACKAGED_APP_CONTINUITY=YES_DISPOSABLE_QEMU)
    client_budget=125s
    if [[ "$combined_display_x11" == yes ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_APP_X11_SLEEP=YES_DISPOSABLE_QEMU)
      client_budget=185s
    fi
    if [[ "$combined_display_lock" == yes ]]; then
      scale_socket="$(sed -n 's/^MELANIA_NATIVE_QEMU_MODE_PREVIEW_SOCKET=//p' "$work/render.log")"
      [[ "$scale_socket" == "$XDG_RUNTIME_DIR/melania-$child-display-preview.sock" &&
         -S "$scale_socket" && "$(stat -c '%u:%a' "$scale_socket")" == "$EUID:600" ]] ||
        fail combined_lock_display_endpoint_not_authenticated
      client_fixture+=("MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_SOCKET=$scale_socket")
      if [[ "$combined_kept_sleep" == yes ]]; then
        client_fixture+=(MELANIA_QEMU_PACKAGED_APP_KEPT_SLEEP=YES_DISPOSABLE_QEMU)
      fi
      if [[ "$combined_kept_raw_sleep" == yes ]]; then
        client_fixture+=(MELANIA_QEMU_PACKAGED_APP_KEPT_RAW_SLEEP=YES_DISPOSABLE_QEMU)
        client_budget=185s
        if [[ "$combined_kept_raw_both_sleep" == yes ]]; then client_budget=220s; fi
      fi
      if [[ "$combined_display_active_lock" == yes ]]; then
        client_fixture+=(MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ACTIVE=YES_DISPOSABLE_QEMU)
      fi
    fi
    if [[ -f "$payload/packaged-preview-s3" ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_APP_WAKE_POINTER=YES_DISPOSABLE_QEMU)
    fi
  fi
  run_client() {
    timeout --signal=TERM --kill-after=3s "$client_budget" \
      env -i PATH=/usr/bin:/bin HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
      WAYLAND_DISPLAY="$socket" MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
      "${client_fixture[@]}" "$payload/client" > "$work/client.log" 2>&1
  }
  client_status=0
  if [[ "$gui_decision" != no ]]; then
    [[ -x "$shell_root/melania-settings" &&
       "$(stat -c '%u:%a:%F' "$shell_root/melania-settings")" == '0:755:regular file' ]] ||
      fail missing_real_packaged_settings
    run_client &
    client_pid=$!
    end=$((SECONDS+35))
    while ((SECONDS < end)); do
      if grep -Fxq 'MELANIA_QEMU_PACKAGED_GUI_WAITING=true' "$work/client.log"; then break; fi
      kill -0 "$client_pid" || fail packaged_gui_original_clients_exited_early
      sleep .1
    done
    grep -Fxq 'MELANIA_QEMU_PACKAGED_GUI_WAITING=true' "$work/client.log" ||
      fail packaged_gui_original_clients_not_ready
    env -i PATH=/usr/bin:/bin HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME" \
      XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" XDG_SESSION_ID="$XDG_SESSION_ID" \
      DBUS_SESSION_BUS_ADDRESS="unix:path=$XDG_RUNTIME_DIR/bus" \
      WAYLAND_DISPLAY="$socket" GDK_BACKEND=wayland GSK_RENDERER=cairo \
      MELANIA_DISPLAY_PREVIEW_SOCKET="$scale_socket" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_DECISION="$gui_decision" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_SCALE="$trial_scale" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_PRIMARY="$primary_scale" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_ORIENTATION="$orientation_trial" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_RESOLUTION="$resolution_trial" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_WITNESS="$payload/packaged-preview-mixed-scale" \
      MELANIA_QEMU_PACKAGED_SETTINGS_GUI_LOG="$work/client.log" \
      "$shell_root/melania-settings" display > "$work/settings.log" 2>&1 &
    settings_pid=$!
    end=$((SECONDS+5))
    while ((SECONDS < end)) && [[ "$(readlink "/proc/$settings_pid/exe" || true)" != "$shell_root/melania-settings" ]]; do sleep .1; done
    [[ "$(readlink "/proc/$settings_pid/exe")" == "$shell_root/melania-settings" ]] ||
      fail packaged_gui_settings_identity_unverified
    wait "$client_pid" || client_status=$?
    client_pid=
    grep -E '^MELANIA_SETTINGS_PACKAGED_GUI_(ADMITTED|CHOICE_SELECTED|SCALE_CLICKED|ORIENTATION_CLICKED|RESOLUTION_CLICKED|BANNER_VISIBLE|COUNTDOWN_TICKED|REVERT_CLICKED|KEEP_CLICKED|BANNER_CLOSED)=true$|^MELANIA_SETTINGS_PACKAGED_GUI_RETRY_CLICKED count=[23]$|^MELANIA_SETTINGS_PACKAGED_GUI_TIMEOUT phase=[0-9]+$' "$work/settings.log" >> "$work/render.log" || true
    if ((client_status==0)); then
      gui_markers=(ADMITTED CHOICE_SELECTED BANNER_VISIBLE BANNER_CLOSED)
      if [[ "$resolution_trial" != no ]]; then gui_markers+=(RESOLUTION_CLICKED)
      elif [[ "$orientation_trial" == no ]]; then gui_markers+=(SCALE_CLICKED); else gui_markers+=(ORIENTATION_CLICKED); fi
      case "$gui_decision" in
        revert) gui_markers+=(REVERT_CLICKED) ;;
        keep) gui_markers+=(KEEP_CLICKED) ;;
        expire) gui_markers+=(COUNTDOWN_TICKED) ;;
      esac
      for marker in "${gui_markers[@]}"; do
        [[ "$(grep -Fxc "MELANIA_SETTINGS_PACKAGED_GUI_${marker}=true" "$work/settings.log")" == 1 ]] || fail packaged_gui_missing_widget_receipt
      done
      if [[ "$gui_decision" == expire ]]; then
        ! grep -Eq '^MELANIA_SETTINGS_PACKAGED_GUI_(REVERT|KEEP)_CLICKED=true$' "$work/settings.log" ||
          fail packaged_gui_expiry_clicked_decision
      fi
      [[ "$(readlink "/proc/$settings_pid/exe")" == "$shell_root/melania-settings" ]] || fail packaged_gui_settings_retired_early
      grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=5 connector=[0-9]+ scale120=[0-9]+$' "$work/render.log" ||
        fail packaged_gui_settings_missing_real_output_enter
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_GUI_WIDGETS_VERIFIED=true' >> "$work/render.log"
    fi
    kill -TERM "$settings_pid" 2>/dev/null || true
    wait "$settings_pid" || true
    settings_pid=
  elif [[ "$generic_x11" == yes ]]; then
    # The real X server is a private authenticated child of the installed
    # compositor. Locate its exact per-session auth file without reading
    # or logging cookie contents or searching another user's display.
    end=$((SECONDS+20))
    while ((SECONDS < end)); do
      grep -Fxq 'MELANIA_PACKAGED_X11_READY=true' "$work/render.log" && break
      kill -0 "$child" || fail packaged_generic_x11_renderer_exited
      sleep .1
    done
    grep -Fxq 'MELANIA_PACKAGED_X11_READY=true' "$work/render.log" || fail packaged_generic_x11_not_ready
    shopt -s nullglob
    xauth_files=("$XDG_RUNTIME_DIR"/melania-xauth-*/Xauthority)
    shopt -u nullglob
    [[ "${#xauth_files[@]}" == 1 && -f "${xauth_files[0]}" && ! -L "${xauth_files[0]}" &&
       "$(stat -c '%u:%a' "${xauth_files[0]}")" == "$EUID:600" &&
       "$(stat -c '%u:%a' "$(dirname "${xauth_files[0]}")")" == "$EUID:700" ]] ||
      fail packaged_generic_x11_authority_unverified
    xauth="${xauth_files[0]}"
    stage="$XDG_RUNTIME_DIR/melania-display-x11-stage"
    [[ ! -e "$stage" && ! -L "$stage" ]] || fail packaged_generic_x11_stage_exists
    x11_fifo="$work/display-x11-fifo"
    mkfifo -m 0600 "$x11_fifo"
    exec {x11_fd}<>"$x11_fifo"
    x11_title='Melania Display X11'
    x11_id() {
      env -i PATH=/usr/bin:/bin HOME="$HOME" DISPLAY=:317 XAUTHORITY="$xauth"         xwininfo -root -tree | awk -v title="\"$x11_title\"" 'index($0,title) {print $1}'
    }
    ticket_count() { grep -c '^MELANIA_PACKAGED_X11_WINDOW_KMS_ACK_TICKET=' "$work/render.log" || true; }
    wait_ticket_after() {
      local baseline="$1" end=$((SECONDS+16))
      while ((SECONDS < end)); do
        [[ "$(ticket_count)" -gt "$baseline" ]] && return 0
        kill -0 "$x11_pid" || return 1
        sleep .1
      done
      return 1
    }
    publish_stage() {
      local value="$1"
      (umask 077; printf '%s\n' "$value" > "$stage.tmp")
      mv -T -- "$stage.tmp" "$stage"
    }
    wait_client_line() {
      local marker="$1" end=$((SECONDS+35))
      while ((SECONDS < end)); do
        grep -Fqx "$marker" "$work/client.log" && return 0
        kill -0 "$client_pid" || return 1
        sleep .1
      done
      return 1
    }
    run_client &
    client_pid=$!
    wait_client_line 'MELANIA_QEMU_PACKAGED_GENERIC_X11_WAITING=true' || fail packaged_generic_x11_clients_not_ready
    base_ticket="$(ticket_count)"
    env -i PATH=/usr/bin:/bin HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME" DISPLAY=:317 XAUTHORITY="$xauth"       xterm -title "$x11_title" -geometry 30x8 -e sh -c 'printf "%s\n" "Melania X11 original"; while IFS= read -r line; do printf "%s\n" "$line"; done < "$1"' sh "$x11_fifo" > "$work/x11.log" 2>&1 &
    x11_pid=$!
    wait_ticket_after "$base_ticket" || fail packaged_generic_x11_initial_paint_missing
    [[ "$(readlink "/proc/$x11_pid/exe")" == /usr/bin/xterm ]] || fail packaged_generic_x11_app_identity_unverified
    original_xid="$(x11_id)"
    [[ "$original_xid" =~ ^0x[0-9a-f]+$ ]] || fail packaged_generic_x11_window_identity_missing
    printf '%s\n' 'MELANIA_QEMU_PACKAGED_GENERIC_X11_ORIGINAL_PAINT=true' >> "$work/render.log"
    publish_stage ready
    if [[ "$combined_display_x11" == yes ]]; then
      xid_decimal=$((16#${original_xid#0x}))
      wait_client_line 'MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_DISPLAY_SETTLED frame=3' ||
        fail packaged_x11_sleep_initial_display_missing
      base_ticket="$(ticket_count)"
      printf '%s\n' 'Original X11 before protected sleep' >&"$x11_fd"
      wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
        fail packaged_x11_sleep_presleep_paint_missing
      printf '%s\n' 'MELANIA_QEMU_PACKAGED_X11_SLEEP_PRESLEEP_PAINT=true' >> "$work/render.log"
      publish_stage presleep-painted
      # Real host-driven S3, PAM rejection/success and original Wayland
      # F9+pointer remain required by the existing independent fixture.
      end=$((SECONDS+100))
      while ((SECONDS < end)); do
        grep -Fxq 'MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_WAKE_READY=true' "$work/client.log" && break
        kill -0 "$client_pid" || fail packaged_x11_sleep_client_exited
        sleep .1
      done
      grep -Fxq 'MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_WAKE_READY=true' "$work/client.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true' "$work/render.log" ||
        fail packaged_x11_sleep_original_session_not_resumed
      base_ticket="$(ticket_count)"
      printf '%s\n' 'Original X11 after protected wake' >&"$x11_fd"
      wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
        fail packaged_x11_sleep_wake_paint_missing
      printf '%s\n' 'MELANIA_QEMU_PACKAGED_X11_SLEEP_WAKE_PAINT=true' >> "$work/render.log"
      publish_stage wake-painted
      wait_client_line 'MELANIA_QEMU_PACKAGED_APP_X11_SLEEP_DISPLAY_SETTLED frame=9' ||
        fail packaged_x11_sleep_postwake_display_missing
      base_ticket="$(ticket_count)"
      printf '%s\n' 'Original X11 after new display transaction' >&"$x11_fd"
      wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
        fail packaged_x11_sleep_postdisplay_paint_missing
      printf '%s\n' 'MELANIA_QEMU_PACKAGED_X11_SLEEP_POSTDISPLAY_PAINT=true' >> "$work/render.log"
      publish_stage postdisplay-painted
    else
    wait_client_line 'MELANIA_QEMU_PACKAGED_SCALE_WIRE_CANDIDATE=120,150' || fail packaged_generic_x11_candidate_missing
    base_ticket="$(ticket_count)"
    printf '%s\n' 'Melania X11 during scale' >&"$x11_fd"
    wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
      fail packaged_generic_x11_candidate_paint_missing
    printf '%s\n' 'MELANIA_QEMU_PACKAGED_GENERIC_X11_CANDIDATE_PAINT=true' >> "$work/render.log"
    publish_stage candidate-painted
    wait_client_line 'MELANIA_QEMU_PACKAGED_SCALE_WIRE_ROUNDTRIP=120,150,120' || fail packaged_generic_x11_restoration_missing
    base_ticket="$(ticket_count)"
    printf '%s\n' 'Melania X11 restored' >&"$x11_fd"
    wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
      fail packaged_generic_x11_restored_paint_missing
    printf '%s\n' 'MELANIA_QEMU_PACKAGED_GENERIC_X11_RESTORED_PAINT=true' >> "$work/render.log"
    publish_stage restored-painted
    xid_decimal=$((16#${original_xid#0x}))
    wait_topology_role() {
      local phase="$1" end=$((SECONDS+20))
      while ((SECONDS < end)); do
        grep -Eq "^MELANIA_NATIVE_INSTALLED_TOPOLOGY_X11_ROLE_VERIFIED phase=$phase slot=[3-9][0-9]* xid=$xid_decimal x=-?[0-9]+ y=-?[0-9]+ width=[1-9][0-9]* height=[1-9][0-9]* moved=(true|false)$" "$work/render.log" && return 0
        kill -0 "$x11_pid" || return 1
        sleep .1
      done
      return 1
    }
    wait_topology_wire() {
      local marker="$1" end=$((SECONDS+35))
      while ((SECONDS < end)); do
        grep -Eq "$marker" "$work/client.log" && return 0
        kill -0 "$client_pid" || return 1
        sleep .1
      done
      return 1
    }
    wait_topology_wire '^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_WIRE_VERIFIED role_a=[0-9]+ role_b=[0-9]+ removed_global=[0-9]+$' &&
      wait_topology_role withdrawal || fail packaged_generic_x11_withdrawal_role_missing
    base_ticket="$(ticket_count)"
    printf '%s\n' 'Melania X11 after monitor withdrawal' >&"$x11_fd"
    wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
      fail packaged_generic_x11_withdrawal_paint_missing
    printf '%s\n' 'MELANIA_QEMU_PACKAGED_GENERIC_X11_WITHDRAWAL_PAINT=true' >> "$work/render.log"
    publish_stage withdrawal-painted
    wait_topology_wire '^MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_FRESH_GLOBAL ' &&
      wait_topology_role reconnect || fail packaged_generic_x11_reconnect_role_missing
    base_ticket="$(ticket_count)"
    printf '%s\n' 'Melania X11 after monitor reconnect' >&"$x11_fd"
    wait_ticket_after "$base_ticket" && [[ "$(x11_id)" == "$original_xid" ]] ||
      fail packaged_generic_x11_reconnect_paint_missing
    printf '%s\n' 'MELANIA_QEMU_PACKAGED_GENERIC_X11_RECONNECT_PAINT=true' >> "$work/render.log"
    publish_stage reconnect-painted
    fi
    wait "$client_pid" || client_status=$?
    client_pid=
    [[ "$(x11_id)" == "$original_xid" ]] || fail packaged_generic_x11_original_app_replaced
    kill -TERM "$x11_pid" 2>/dev/null || true
    wait "$x11_pid" || true
    x11_pid=
    exec {x11_fd}>&-
    rm -f -- "$stage" "$x11_fifo"
  elif run_client; then
    :
  else
    client_status=$?
  fi
  if ((client_status!=0)); then
    printf 'MELANIA_QEMU_DM_PACKAGED_APP_EXIT_STATUS=%s\n' "$client_status" >> "$work/render.log"
    # Preserve bounded, numeric failure evidence only; never export arbitrary
    # Wayland errors, local paths, or data belonging to other clients.
    grep -E '^MELANIA_QEMU_PACKAGED_APP_INTEGER_(COMMITTED=[1-9][0-9]*|(ROUNDTRIP_FAILED|DEADLINE)=[1-9][0-9]* callbacks=[0-9]+ released=(true|false))$' "$work/client.log" >> "$work/render.log" || true
    fail packaged_native_app_failed
  fi
  if [[ "$continuity" == YES_DISPOSABLE_QEMU ]]; then
    wake_pointer=no; [[ ! -f "$payload/packaged-preview-s3" ]] || wake_pointer=yes
    awk -v wake_pointer="$wake_pointer" '
      /^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=6$/ {six=NR}
      /^MELANIA_QEMU_PACKAGED_APP_HELD_AFTER_6=true$/ {held=NR; holds++}
      /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true$/ {returned=NR; returns++}
      /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_WAKE_POINTER=true$/ {pointer=NR; pointers++}
      /^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=7$/ {seven=NR}
      END {exit !(holds==1 && returns==1 && six && six<held && held<returned && returned<seven &&
                  (wake_pointer=="no" ? pointers==0 : pointers==1 && returned<pointer && pointer<seven))}
    ' "$work/client.log" || fail packaged_original_role_did_not_continue
    if [[ "$combined_display_lock" == yes ]]; then
      # Real original role, actual two roundtrips around the independently
      # observed PAM lock; neither scripted IPC nor the client's marker
      # alone is sufficient to prove a protected display session.
      awk -v active="$combined_display_active_lock" -v raw="$combined_kept_raw_sleep" -v both="$combined_kept_raw_both_sleep" '
        /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW frame=3 connector=[1-9][0-9]* raw=800x600@60317 role=[1-9][0-9]*$/ {
          if(raw=="yes" && active=="no"){first=NR; role=$5; right=$3; f++}else bad=1}
        /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_PRIMARY frame=4 connector=[1-9][0-9]* raw=800x600@60317 role=[1-9][0-9]*$/ {
          if(both!="yes" || $3==right || $5!=role)bad=1; primary=NR; pb++}
        /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_AFTER_WAKE=true$/ {raw_after=NR; rw++}
        /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_RAW_BOTH_AFTER_WAKE=true$/ {both_after=NR; bw++}
        /^MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ROUNDTRIP frame=3 generation=9223372036854775810 role=[1-9][0-9]*$/ {if(active=="no"){first=NR; role=$4; f++}else bad=1}
        /^MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ACTIVE_CANDIDATE frame=3 generation=9223372036854775810 role=[1-9][0-9]*$/ {if(active=="yes"){first=NR; role=$4; f++}else bad=1}
        /^MELANIA_QEMU_PACKAGED_APP_ACTIVE_LOCK_READY generation=9223372036854775810 remaining_ms=[1-9][0-9]*$/ {
          split($3,m,"="); if(m[2]+0<15000 || m[2]+0>50000) bad=1;
          ready=NR; a++;
        }
        /^MELANIA_QEMU_PACKAGED_APP_HELD_AFTER_6=true$/ {held=NR}
        /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true$/ {returned=NR}
        /^MELANIA_QEMU_PACKAGED_APP_ACTIVE_LOCK_STALE_DECISION_REJECTED=true$/ {stale=NR; t++}
        /^MELANIA_QEMU_PACKAGED_APP_LOCK_DISPLAY_ROUNDTRIP frame=9 generation=922337203685477581[24] role=[1-9][0-9]*$/ {
          second=NR; s++; if ($4!=role || $3!=(both=="yes"?"generation=9223372036854775814":"generation=9223372036854775812")) bad=1}
        END {exit !(f==1 && s==1 && first<held && held<returned && returned<second &&
            (raw=="yes"?rw==1 && returned<raw_after && raw_after<second:rw==0) &&
            (both=="yes"?pb==1 && bw==1 && first<primary && primary<held && raw_after<both_after && both_after<second:pb==0 && bw==0) &&
            (active=="yes"?a==1 && t==1 && first<ready && ready<held && returned<stale && stale<second:a==0 && t==0) && !bad)}
      ' "$work/client.log" || fail combined_lock_original_display_roundtrips_missing
      if [[ "$combined_kept_raw_sleep" == yes ]]; then
        awk -v both="$combined_kept_raw_both_sleep" '
          BEGIN {
            g1="generation=9223372036854775810";
            g2="generation=9223372036854775812";
            s1=(both=="yes"?"generation=9223372036854775814":g2);
            s2=(both=="yes"?"generation=9223372036854775815":"generation=9223372036854775813");
            changes=(both=="yes"?2:1)
          }
          /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=922337203685477581[02] restored=false crtc=[1-9][0-9]* sequence=[0-9]+$/ {
            if(($2!=g1 && ($2!=g2 || both!="yes")) || raw_crtc[$2,$4]++)bad=1; rc[$2]++}
          /^MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS generation=922337203685477581[02] connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
            if(($2!=g1 && ($2!=g2 || both!="yes")) || raw_repaint[$2,$4]++ || !raw_crtc[$2,$4])bad=1;
            candidate[$2]=NR; rp[$2]++}
          /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KEPT connector=[1-9][0-9]* width=800 height=600$/ {
            if(keep_connector[$2]++)bad=1; kept[++k]=NR}
          /^MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true$/ {lock=NR; l++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_SEED_PINNED=true$/ {seed=NR; sd++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true$/ {retired=NR}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_KMS crtc=[1-9][0-9]* sequence=[0-9]+$/ {
            if(wake_crtc[$2]++)bad=1; if(!raw_crtc[g1,$2] || (both=="yes" && !raw_crtc[g2,$2]))bad=1; events=NR; e++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_BLACK_FRONTS=2 connector=[1-9][0-9]* width=800 height=600$/ {
            if(wake_conn[$2]++ || !keep_connector[$2])bad=1; black=NR; b++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_BRIDGE_PROTECTED_VERIFIED=true$/ {protected=NR; p++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true$/ {deny=NR; d++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_RAW_BRIDGE_NORMAL_VERIFIED=true$/ {bridge_normal=NR; bn++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {normal=NR; n++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=3$/ {second=NR; s++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=3$/ {restore=NR; r++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[2345] connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
            if(($2!=s1 && $2!=s2) || count[$2,$4]++)bad=1; total[$2]++}
          END {exit !(rc[g1]==2 && rp[g1]==2 && (both=="yes"?rc[g2]==2 && rp[g2]==2 && kept[1]<candidate[g2] && candidate[g2]<kept[2]:rc[g2]==0 && rp[g2]==0) &&
             k==changes && l==1 && sd==1 && e==2 && b==changes && p==1 && d==1 && bn==1 && n==1 &&
             s==1 && r==1 && candidate[g1]<kept[1] && kept[changes]<lock && lock<seed && seed<retired && retired<events &&
             events<black && black<protected && protected<deny && deny<bridge_normal && bridge_normal<normal &&
             normal<second && second<restore && total[s1]==2 && total[s2]==2 && !bad)}
        ' "$work/render.log" || fail kept_raw_sleep_timing_protected_KMS_or_PAM_order_missing
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_RAW_SLEEP_VERIFIED=true' >> "$work/render.log"
        if [[ "$combined_kept_raw_both_sleep" == yes ]]; then
          printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_RAW_BOTH_SLEEP_VERIFIED=true' >> "$work/render.log"
        fi
      elif [[ "$combined_kept_sleep" == yes ]]; then
        awk '
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=3$/ {first=NR; f++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_KEPT=120,150 roles=3$/ {keep=NR; k++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_KEPT_SOFTWARE_SEED=120,150$/ {seed=NR; seeds++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true$/ {deny=NR; d++}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {normal=NR; n++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,180 roles=3$/ {second=NR; s++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,150 roles=3$/ {restore=NR; r++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[023] connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
            if (connector[$2,$3]++ || crtc[$2,$4]++) bad=1; count[$2]++;
          }
          /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=9223372036854775811 / {bad=1}
          END {exit !(f==1 && k==1 && seeds==1 && d==1 && n==1 && s==1 && r==1 &&
             first<keep && keep<seed && seed<deny && deny<normal && normal<second && second<restore &&
             count["generation=9223372036854775810"]==2 && count["generation=9223372036854775812"]==2 &&
             count["generation=9223372036854775813"]==2 && !bad)}
        ' "$work/render.log" &&
        awk '
          /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_SCALE frame=3 scale120=150 role=[1-9][0-9]*$/ {first=NR; role=$4; f++}
          /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true$/ {wake=NR}
          /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_KEPT_SCALE frame=9 scale120=150 role=[1-9][0-9]*$/ {second=NR; s++; if(role!=$4)bad=1}
          END {exit !(f==1 && s==1 && first<wake && wake<second && !bad)}
        ' "$work/client.log" || fail kept_sleep_scale_or_original_role_not_verified
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_KEPT_SLEEP_VERIFIED=true' >> "$work/render.log"
      else
      awk -v sleep="$combined_display_sleep" -v roles="$scene_roles" '
        $0=="MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=" roles {c[++nc]=NR}
        $0=="MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=" roles {r[++nr]=NR}
        /^MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true$/ {lock=NR; l++}
        /^MELANIA_NATIVE_INSTALLED_LOCK_REJECTED_REARMED=true$/ {if(sleep=="no"){deny=NR; d++}else bad=1}
        /^MELANIA_NATIVE_INSTALLED_LOCK_DESKTOP_RESTORED=true$/ {if(sleep=="no"){unlock=NR; u++}else bad=1}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_AUTH_DENIED_PROTECTED=true$/ {if(sleep=="yes"){deny=NR; d++}else bad=1}
        /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {if(sleep=="yes"){unlock=NR; u++}else bad=1}
        /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[0-3] connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
          if (connector[$2,$3]++ || crtc[$2,$4]++) bad=1; count[$2]++;
        }
        END {
          for (i=0;i<4;i++) if (count["generation=922337203685477581" i]!=2) bad=1;
          exit !(nc==2 && nr==2 && l==1 && d==1 && u==1 && c[1]<r[1] && r[1]<lock &&
                 lock<deny && deny<unlock && unlock<c[2] && c[2]<r[2] && !bad)
        }
      ' "$work/render.log" || fail combined_lock_real_KMS_or_PAM_order_missing
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_LOCK_ROUNDTRIPS_VERIFIED=true' >> "$work/render.log"
      if [[ "$combined_display_active_lock" == yes ]]; then
        awk '
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=3$/ {if(++c==1) candidate=NR}
          /^MELANIA_NATIVE_INSTALLED_LOCK_INPUT_FENCED_FOR_DISPLAY_ROLLBACK=true$/ {fence=NR; f++}
          /^MELANIA_NATIVE_INSTALLED_LOCK_DISPLAY_ROLLBACK_REQUESTED generation=9223372036854775810$/ {rollback=NR; b++}
          /^MELANIA_NATIVE_INSTALLED_SCALE_REVERT_ACCEPTED generation=9223372036854775810$/ {bad=1}
          /^MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=3$/ {if(++r==1) restored=NR}
          /^MELANIA_NATIVE_INSTALLED_LOCK_DISPLAY_SETTLED=true$/ {settled=NR; s++}
          /^MELANIA_NATIVE_INSTALLED_LOCK_PROMPT_PRESENTED=true$/ {prompt=NR; p++}
          END {exit !(c==2 && r==2 && f==1 && b==1 && s==1 && p==1 && candidate<fence &&
            fence<rollback && rollback<restored && restored<settled && settled<prompt && !bad)}
        ' "$work/render.log" || fail active_display_lock_did_not_restore_before_protection
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_ACTIVE_DISPLAY_LOCK_ROLLBACK_VERIFIED=true' >> "$work/render.log"
      fi
      if [[ "$combined_display_sleep" == yes ]]; then
        awk '
          /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_SLEEP_CATALOG revision=[1-9][0-9]* connector=[1-9][0-9]*$/ {
            split($2,a,"="); old=a[2]+0; seed=NR; sc++
          }
          /^MELANIA_QEMU_PACKAGED_APP_ORIGINAL_ROLE_F9=true$/ {f9=NR}
          /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_WAKE_STALE_CATALOG_REJECTED old_revision=[1-9][0-9]* new_revision=[1-9][0-9]*$/ {
            split($2,p,"=");split($3,n,"=");
            if(p[2]+0!=old || n[2]+0!=old+1) bad=1; reject=NR; rc++
          }
          /^MELANIA_QEMU_PACKAGED_APP_DISPLAY_WAKE_STALE_DECISION_REJECTED=true$/ {decision=NR; dc++}
          END {exit !(sc==1 && rc==1 && dc==1 && seed<f9 && f9<reject && reject<decision && !bad)}
        ' "$work/client.log" || fail combined_protected_display_stale_catalog_or_confirmation
        # Each confirmed raw transaction consumes two generations. The
        # two-mode fixture must therefore reopen at 5814, not the earlier
        # one-mode/scale fixture's 5812. Compare the full wire token as a
        # string (these 64-bit generations exceed awk's exact numeric range).
        awk -v both="$combined_kept_raw_both_sleep" '
          BEGIN {expected=(both=="yes"?"next_generation=9223372036854775814":"next_generation=9223372036854775812")}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_SEED_PINNED revision=[1-9][0-9]* next_generation=[1-9][0-9]*$/ {
            split($2,p,"="); before=p[2]+0; if($3!=expected) bad=1; seed=NR; sc++
          }
          /^MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true$/ {retired=NR}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_PROTECTED_FRAME_BOUND=true$/ {protected=NR}
          /^MELANIA_NATIVE_INSTALLED_SLEEP_DISPLAY_CHANNEL_REOPENED revision=[1-9][0-9]* next_generation=[1-9][0-9]*$/ {
            split($2,p,"="); if(p[2]+0!=before+1 || $3!=expected) bad=1; channel=NR; cc++
          }
          /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {normal=NR}
          END {exit !(sc==1 && cc==1 && seed<retired && retired<protected && protected<channel && channel<normal && !bad)}
        ' "$work/render.log" || fail combined_protected_display_channel_not_fresh
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_WAKE_STALE_REJECTED=true' >> "$work/render.log"
        if [[ "$combined_display_x11" == yes ]]; then
          awk -v xid="$xid_decimal" '
            /^MELANIA_NATIVE_INSTALLED_SLEEP_X11_ROLE_VERIFIED phase=before slot=[1-9][0-9]* xid=[1-9][0-9]*$/ {
              before=NR; b++; slot=$3; if ($4!="xid=" xid) bad=1
            }
            /^MELANIA_NATIVE_INSTALLED_SLEEP_X11_ROLE_VERIFIED phase=after slot=[1-9][0-9]* xid=[1-9][0-9]*$/ {
              after=NR; a++; if ($3!=slot || $4!="xid=" xid) bad=1
            }
            /^MELANIA_QEMU_PACKAGED_X11_SLEEP_PRESLEEP_PAINT=true$/ {pre=NR; p++}
            /^MELANIA_NATIVE_INSTALLED_SLEEP_DRM_RETIRED=true$/ {retired=NR}
            /^MELANIA_NATIVE_INSTALLED_SLEEP_NORMAL_SESSION_RESTORED=true$/ {normal=NR}
            /^MELANIA_QEMU_PACKAGED_X11_SLEEP_WAKE_PAINT=true$/ {wake=NR; w++}
            /^MELANIA_QEMU_PACKAGED_X11_SLEEP_POSTDISPLAY_PAINT=true$/ {post=NR; d++}
            END {exit !(b==1 && a==1 && p==1 && w==1 && d==1 && pre<before && before<retired &&
                        retired<after && after<normal && normal<wake && wake<post && !bad)}
          ' "$work/render.log" || fail protected_x11_sleep_original_role_or_paint_missing
          printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_DISPLAY_X11_SLEEP_VERIFIED=true' >> "$work/render.log"
        fi
      fi
    fi
  fi
  if [[ "$mixed_scale_preview" == YES_DISPOSABLE_QEMU && "$combined_display_lock" == no ]]; then
    awk '
      /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=[1-9][0-9]* window=[AB]$/ {
        split($1,index_parts,"="); seen++;
        if (index_parts[2]!=seen || $2!=(seen%2?"window=A":"window=B")) bad=1
      }
      END {exit !(seen==12 && !bad)}
    ' "$work/client.log" || fail packaged_mixed_scale_missing_ordered_callbacks
    awk '
      /^MELANIA_QEMU_PACKAGED_APP_MIXED_WALL_MS=[1-9][0-9]* elapsed_ms=[0-9]+$/ {
        split($1,index_parts,"="); split($2,ms,"="); seen++;
        if (index_parts[2]!=seen || ms[2]>=10000) bad=1
      }
      END {exit !(seen==12 && !bad)}
    ' "$work/client.log" || fail packaged_mixed_scale_missing_wall_receipts
    for mode in '1280x800 refresh_millihz=74994' '1024x768 refresh_millihz=74993'; do
      [[ "$(grep -Fxc "MELANIA_QEMU_XDG_SHM_MULTIHEAD_CLIENT_MODE size=$mode" "$work/client.log")" == 1 ]] &&
      [[ "$(grep -Ec "^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=[0-9]+ size=$mode$" "$work/render.log")" == 1 ]] ||
        fail packaged_mixed_scale_inconsistent_mode
    done
    if [[ "$generic_display" == yes ]]; then
      grep -Fxq 'MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=2 verified=2' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_GENERIC_DISPLAY_BOOT_VERIFIED=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_GENERIC_DISPLAY_BRIDGE_VERIFIED=true' "$work/render.log" &&
      ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477580[89] ' "$work/render.log" ||
        fail packaged_generic_display_boot_not_verified
    else
    awk '
      /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477580[89] connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$/ {
        generation=$2; connector=$3; crtc=$4;
        if (++counts[generation SUBSEP connector]>1 || ++crtcs[generation SUBSEP crtc]>1) bad=1;
        if (generation=="generation=9223372036854775808") trial++;
        else restored++;
      }
      END {exit !(trial==2 && restored==2 && !bad)}
    ' "$work/render.log" || fail packaged_mixed_scale_missing_repaint_receipts

    fi
    if [[ "$refresh_trial" == no && "$resolution_trial" == no && "$active_geometry" != resolution && "$combined_rotated_scale" == no ]]; then
    repaint_decision="$scale_decision"
    if [[ "$installed_withdrawal" == preview ]]; then repaint_decision=withdraw; fi
    awk -v decision="$repaint_decision" '
      /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[01] connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$/ {
        generation=$2; connector=$3; crtc=$4;
        if (++counts[generation SUBSEP connector]>1 || ++crtcs[generation SUBSEP crtc]>1) bad=1;
        if (generation=="generation=9223372036854775810") trial++;
        else restored++;
      }
      END {exit !(trial==2 && restored==((decision=="keep" || decision=="withdraw")?0:2) && !bad)}
    ' "$work/render.log" || fail packaged_mixed_scale_missing_scene_repaint_receipts
    fi
    if [[ "$generic_display" == yes ]]; then
      selected="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED //p' "$work/render.log")"
      target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
      if [[ "$installed_withdrawal" == preview && "$active_geometry" != no ]]; then
        [[ "$target_connector" =~ ^[1-9][0-9]*$ ]] &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,120 roles=4' "$work/render.log" &&
        grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,120' "$work/client.log" &&
        grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_STALE_TRIAL_REJECTED=true' "$work/client.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_PREVIEW_RETIRED generation=9223372036854775810' "$work/render.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_PREVIEW_RETIRED generation=9223372036854775810' "$work/render.log" &&
        ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_(SCENE_RESTORED=|REVERT_ACCEPTED |KEEP_ACCEPTED )' "$work/render.log" &&
        ! grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_(WIRE_ROUNDTRIP=|IPC_REVERT_ACCEPTED |IPC_KEEP_SETTLED )' "$work/client.log" ||
          fail installed_active_geometry_trial_not_verified
        if [[ "$active_geometry" == orientation ]]; then
          grep -Eq "^MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED revision=[1-9][0-9]* connector=$target_connector degrees=90$" "$work/render.log" &&
          grep -Fxq "MELANIA_QEMU_PACKAGED_ACTIVE_GEOMETRY_WIRE=orientation connector=$target_connector width=1024 height=768 refresh_millihz=74993 transform=270" "$work/client.log" &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=2048x1024' "$work/render.log" ||
            fail active_withdrawal_orientation_candidate_missing
        else
          grep -Eq "^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED revision=[1-9][0-9]* connector=$target_connector mode=[0-9]+$" "$work/render.log" &&
          grep -Fxq "MELANIA_QEMU_PACKAGED_ACTIVE_GEOMETRY_WIRE=resolution connector=$target_connector width=800 height=600 refresh_millihz=60317 transform=0" "$work/client.log" &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=2080x800' "$work/render.log" &&
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RESOLUTION_PAIR_RETIRED generation=9223372036854775810' "$work/render.log" ||
            fail active_withdrawal_resolution_candidate_missing
          awk '
            /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=9223372036854775810 restored=false crtc=[1-9][0-9]* sequence=[0-9]+$/ {
              if (crtc[$4]++) bad=1; modes++
            }
            /^MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS generation=9223372036854775810 connector=[1-9][0-9]* crtc=[1-9][0-9]* fb=[1-9][0-9]*$/ {
              if (connectors[$3]++ || repaint_crtc[$4]++) bad=1; paints++
            }
            /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=9223372036854775811/ {bad=1}
            END {exit !(modes==2 && paints==2 && !bad)}
          ' "$work/render.log" || fail active_withdrawal_missing_actual_raw_candidate_modeset
        fi
        printf '%s\n' "MELANIA_QEMU_DM_PACKAGED_ACTIVE_GEOMETRY_WITHDRAWAL_VERIFIED=$active_geometry" >> "$work/render.log"
      elif [[ "$installed_withdrawal" == preview ]]; then
        [[ "$target_connector" =~ ^[1-9][0-9]*$ &&
           "$selected" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ scale120=150$ &&
           "$(grep -c '^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED ' "$work/render.log")" == 1 ]] &&
        grep -Fxq "MELANIA_QEMU_PACKAGED_SCALE_SELECTION_ACCEPTED $selected" "$work/client.log" &&
        grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=$scene_roles" "$work/render.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=2100x800' "$work/render.log" &&
        grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_WIRE_CANDIDATE=120,150' "$work/client.log" &&
        grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,120' "$work/client.log" &&
        grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_STALE_TRIAL_REJECTED=true' "$work/client.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_PREVIEW_RETIRED generation=9223372036854775810' "$work/render.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_PREVIEW_RETIRED generation=9223372036854775810' "$work/render.log" &&
        [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=450x280' "$work/render.log")" == 1 ]] &&
        ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_(SCENE_RESTORED=|REVERT_ACCEPTED |KEEP_ACCEPTED )' "$work/render.log" &&
        ! grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_(WIRE_ROUNDTRIP=|IPC_REVERT_ACCEPTED |IPC_KEEP_SETTLED )' "$work/client.log" ||
          fail installed_active_trial_withdrawal_not_verified
      else
      [[ "$target_connector" =~ ^[1-9][0-9]*$ &&
         "$selected" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ scale120=150$ &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED ' "$work/render.log")" == 1 ]] &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_SCALE_SELECTION_ACCEPTED $selected" "$work/client.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,150 roles=$scene_roles" "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=2100x800' "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,120 roles=$scene_roles" "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=2304x800' "$work/render.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_WIRE_CANDIDATE=120,150' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_WIRE_ROUNDTRIP=120,150,120' "$work/client.log" &&
      grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,120' "$work/client.log" &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=450x280' "$work/render.log")" == 1 ]] &&
      ! grep -Eq '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=922337203685477581[01] ' "$work/render.log" &&
      ! grep -q '^MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_CONFIRMED=' "$work/render.log" ||
        fail packaged_generic_display_roundtrip_not_verified
      if [[ "$generic_egl_retry" == yes ]]; then
        awk '
          $1=="MELANIA_NATIVE_INSTALLED_TYPED_EGL_TEST_INJECTED" {
            n++; seq=$2; gen=$3; conn=$4; back=$5; sub(/^back=/,"fb=",back); injected=NR;
            if($6!="pinned_fronts=2" || seq !~ /^sequence=[1-9][0-9]*$/ || gen !~ /^generation=[1-9][0-9]*$/ ||
               conn !~ /^connector=[1-9][0-9]*$/ || back !~ /^fb=[1-9][0-9]*$/) bad=1
          }
          $1=="MELANIA_NATIVE_INSTALLED_TYPED_EGL_CONTEXT_REBUILT" {
            rebuilt++; if(!injected || $2!=seq || $3!=gen || $4!=conn || $5!="pinned_fronts=2") bad=1;
            recovered=NR
          }
          $1=="MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT" {
            if($2==seq && $3==gen) {
              scan++; if(!recovered || $4!=conn || $6!=back || $5 !~ /^crtc=[1-9][0-9]*$/) bad=1; scanline=NR
            }
          }
          /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=/ {
            split($1,p,"="); if("sequence=" p[2]==seq && $2==gen) {
              ack++; if(!scanline || scanline>=NR) bad=1; ackline=NR
            }
          }
          END {exit !(n==1 && rebuilt==1 && scan==1 && ack==1 && injected<recovered && recovered<scanline && scanline<ackline && !bad)}
        ' "$work/render.log" || fail installed_typed_egl_same_frame_receipt_missing
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_GENERIC_EGL_RETRY_PASS=true' >> "$work/render.log"
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_GENERIC_DISPLAY_PASS=true' >> "$work/render.log"
      fi
      if [[ "$installed_withdrawal" != no ]]; then
        withdrawal_generation=9223372036854775812
        if [[ "$installed_withdrawal" == preview ]]; then withdrawal_generation=9223372036854775811; fi
        original_primary="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1280x800 refresh_millihz=74994$/\1/p' "$work/render.log")"
        survivor="$original_primary"
        removed_connector="$target_connector"
        if [[ "$installed_withdrawal" == primary || "$selected_survivor" == yes ]]; then survivor="$target_connector"; removed_connector="$original_primary"; fi
        [[ "$survivor" =~ ^[1-9][0-9]*$ && "$removed_connector" =~ ^[1-9][0-9]*$ && "$survivor" != "$removed_connector" &&
           "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_ADMITTED survivor=$survivor removed=$removed_connector" "$work/render.log")" == 1 &&
           "$(grep -Ec "^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_DETACHED generation=$withdrawal_generation survivor=$survivor removed=$removed_connector written=(true|false)$" "$work/render.log")" == 1 &&
           "$(grep -Ec "^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_REPAINT generation=$withdrawal_generation connector=$survivor crtc=[1-9][0-9]* fb=[1-9][0-9]*$" "$work/render.log")" == 1 &&
           "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_PUBLISHED survivor=$survivor removed=$removed_connector roles=$scene_roles" "$work/render.log")" == 1 &&
           "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RENDERER_REJOINED survivor=$survivor removed=$removed_connector" "$work/render.log")" == 1 ]] ||
          fail installed_withdrawal_missing_actual_kernel_and_bridge_repaint
        if [[ "$selected_survivor" == yes ]]; then
          [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_GEOMETRY_RESTORED generation=9223372036854775810 connector=$survivor" "$work/render.log")" == 1 &&
             "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_SURVIVOR_GEOMETRY_RESTORED generation=$withdrawal_generation connector=$survivor" "$work/render.log")" == 1 &&
             "$(grep -Fxc 'MELANIA_QEMU_PACKAGED_SELECTED_SURVIVOR_ORIGINAL_WIRE=1024x768@74993 origin=0,0 scale120=120 transform=0' "$work/client.log")" == 1 ]] ||
            fail selected_survivor_original_geometry_not_restored
        fi
        awk -v survivor="$survivor" '
          /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_RENDERER_REJOINED / {rejoin=NR}
          /^MELANIA_NATIVE_INSTALLED_RECONNECT_RENDERER_REJOINED / {reconnect=NR}
          /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_SCANOUT sequence=/ && rejoin && !reconnect {
            if ($4!="connector=" survivor) wrong=1
            count++
          }
          END {exit !(rejoin && count>=2 && !wrong)}
        ' "$work/render.log" || fail installed_withdrawal_missing_new_survivor_scanouts
        awk '
          /^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_ARMED=true$/ {armed=NR}
          /^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_WIRE_VERIFIED role_a=[0-9]+ role_b=[0-9]+ removed_global=[0-9]+$/ {wire=NR; wires++}
          /^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_FRESH_CALLBACK=11 role=[0-9]+$/ {a=NR}
          /^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_FRESH_CALLBACK=12 role=[0-9]+$/ {b=NR}
          END {exit !(armed && wires==1 && armed<wire && wire<a && a<b)}
        ' "$work/client.log" || fail installed_withdrawal_lost_original_wire_and_callbacks
        if [[ "$installed_withdrawal" == reconnect ]]; then
          [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_RECONNECT_BRIDGE_ADMITTED survivor=$survivor returning=$target_connector" "$work/render.log")" == 1 &&
             "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_RECONNECT_ATOMIC_READBACK survivor=$survivor returning=$target_connector" "$work/render.log")" == 1 &&
             "$(grep -Ec "^MELANIA_NATIVE_INSTALLED_RECONNECT_DISPATCH_ADOPTED routing_revision=[1-9][0-9]* survivor=$survivor returning=$target_connector$" "$work/render.log")" == 1 &&
             "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_RECONNECT_FRESH_REPAINT generation=9223372036854775814 survivor=$survivor returning=$target_connector" "$work/render.log")" == 1 &&
             "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_RECONNECT_BRIDGE_PUBLISHED survivor=$survivor returning=$target_connector roles=$scene_roles" "$work/render.log")" == 1 &&
             "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_RECONNECT_RENDERER_REJOINED survivor=$survivor returning=$target_connector" "$work/render.log")" == 1 ]] ||
            fail installed_reconnect_missing_actual_kernel_and_bridge_repaint
          awk -v survivor="$survivor" -v returning="$target_connector" '
            /^MELANIA_NATIVE_INSTALLED_RECONNECT_REPAINT_KMS generation=9223372036854775814 / {
              if ($3=="connector=" survivor) a++;
              else if ($3=="connector=" returning) b++;
              else bad=1;
              if (crtc[$4]++ || fb[$5]++) bad=1
            }
            END {exit !(a==1 && b==1 && !bad)}
          ' "$work/render.log" || fail installed_reconnect_missing_two_fresh_crtc_receipts
          awk '
            /^MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_WIRE_VERIFIED role_a=[1-9][0-9]* role_b=[1-9][0-9]* removed_global=[1-9][0-9]*$/ {
              split($2,ra,"=");split($3,rb,"=");split($4,removed,"="); prior=NR; priors++
            }
            /^MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_ARMED=true$/ {armed=NR}
            /^MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_FRESH_GLOBAL old=[1-9][0-9]* new=[1-9][0-9]* survivor=[1-9][0-9]* old_proxy=[1-9][0-9]* new_proxy=[1-9][0-9]* survivor_proxy=[1-9][0-9]* role_a=[1-9][0-9]* role_b=[1-9][0-9]* reused=(true|false)$/ {
              split($2,a,"=");split($3,b,"=");split($4,s,"=");
              split($5,op,"=");split($6,np,"=");split($7,sp,"=");
              split($8,aa,"=");split($9,bb,"=");
              if (priors!=1 || prior>=armed || a[2]!=removed[2] ||
                  a[2]==s[2] || b[2]==s[2] || op[2]==np[2] || op[2]==sp[2] || np[2]==sp[2] ||
                  aa[2]!=ra[2] || bb[2]!=rb[2] || ra[2]==rb[2] ||
                  $10!=(a[2]==b[2]?"reused=true":"reused=false")) bad=1;
              wire=NR;wires++
            }
            /^MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_FRESH_CALLBACK=(9|10|11|12) role=[1-9][0-9]*$/ {
              split($1,p,"=");split($2,who,"=");
              if (!wire || p[2]!=9+count++ || who[2]!=(p[2]%2?ra[2]:rb[2])) bad=1
            }
            /^MELANIA_QEMU_PACKAGED_INSTALLED_RECONNECT_CATALOG_VERIFIED revision=[1-9][0-9]* connector=[1-9][0-9]*$/ {catalog=NR}
            END {exit !(armed && wires==1 && armed<wire && catalog>wire && count==4 && !bad)}
          ' "$work/client.log" || fail installed_reconnect_lost_original_roles_new_global_or_catalog
        fi
      fi
    elif [[ "$combined_rotated_scale" == yes ]]; then
      first="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED //p' "$work/render.log")"
      second="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED //p' "$work/render.log")"
      target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
      [[ "$target_connector" =~ ^[1-9][0-9]*$ &&
         "$first" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ degrees=90$ &&
         "$second" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ scale120=150$ &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED ' "$work/render.log")" == 1 &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED ' "$work/render.log")" == 1 ]] &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_ORIENTATION_SELECTION_ACCEPTED $first" "$work/client.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_ROTATED_SCALE_SELECTED $second" "$work/client.log" &&
      awk '
        /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[0-3] connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$/ {
          if (++counts[$2 SUBSEP $3]>1 || ++crtcs[$2 SUBSEP $4]>1) bad=1;
          n[$2]++;
        }
        END {exit !(n["generation=9223372036854775810"]==2 &&
          n["generation=9223372036854775811"]==0 &&
          n["generation=9223372036854775812"]==2 &&
          n["generation=9223372036854775813"]==2 && !bad)}
      ' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_REQUESTED=/ {sub(/^.*REQUESTED=/,""); request[++requested]=$0}
        /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_ACCEPTED=/ {sub(/^.*ACCEPTED=/,""); accepted[++seen]=$0}
        END {if(requested!=4||seen!=4) exit 1; for(i=1;i<=4;i++) if(request[i]!=accepted[i]||(i>1&&request[i]==request[i-1])) exit 1}
      ' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=1792x800' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=1895x820' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=1792x800' "$work/render.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_CANDIDATE=normal,270 raw=1024x768 scale120=180' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_ROTATED_SCALE_WIRE_CANDIDATE=180,150 transform=270 raw=1024x768@74993' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_ROTATED_SCALE_WIRE_ROUNDTRIP=180,150,180 transform=270 raw=1024x768@74993' "$work/client.log" &&
      grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
      grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775812 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
      awk '/^MELANIA_QEMU_PACKAGED_ORIENTATION_KEEP_PAST_DEADLINE=270 raw=1024x768 scale120=180 elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=52000) good++} END {exit !(good==1)}' "$work/client.log" &&
      ! grep -q '^MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=' "$work/client.log" &&
      ! grep -q '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=6 / {a=NR}
        /^MELANIA_QEMU_PACKAGED_ROTATED_SCALE_WIRE_CANDIDATE=/ {b=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=7 / {c=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=8 / {d=NR}
        /^MELANIA_QEMU_PACKAGED_ROTATED_SCALE_WIRE_ROUNDTRIP=/ {e=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=9 / {f=NR}
        END {exit !(a&&a<b&&b<c&&c<d&&d<e&&e<f)}
      ' "$work/client.log" &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=450x280' "$work/render.log")" == 1 &&
         "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == 4 ]] &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" ||
        fail packaged_rotated_scale_not_verified
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_ROTATED_SCALE_PASS=true' >> "$work/render.log"
    elif [[ "$orientation_trial" != no ]]; then
      selected="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED //p' "$work/render.log")"
      if [[ "$orientation_trial" == primary90-revert ]]; then
        target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1280x800 refresh_millihz=74994$/\1/p' "$work/render.log")"
        trial_viewport=1483x1280
        trial_wire='normal,270 raw=1280x800 scale120=120 seam=800'
        restored_wire='normal,270,normal raw=1280x800 scale120=120 seam=1280'
      else
        target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
        trial_viewport=1792x800
        trial_wire='normal,270 raw=1024x768 scale120=180'
        restored_wire='normal,270,normal raw=1024x768 scale120=180'
      fi
      [[ "$target_connector" =~ ^[1-9][0-9]*$ &&
         "$selected" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ degrees=90$ &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_ORIENTATION_SELECTED ' "$work/render.log")" == 1 ]] &&
      { if [[ "$gui_decision" == no ]]; then
          [[ "$(grep -Fxc "MELANIA_QEMU_PACKAGED_ORIENTATION_SELECTION_ACCEPTED $selected" "$work/client.log")" == 1 ]];
        else
          grep -Fxq 'MELANIA_QEMU_DM_PACKAGED_GUI_WIDGETS_VERIFIED=true' "$work/render.log" &&
          grep -Fxq 'MELANIA_SETTINGS_PACKAGED_GUI_ORIENTATION_CLICKED=true' "$work/render.log";
        fi; } &&
      ! grep -q '^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED ' "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=$trial_viewport" "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_BRIDGE_VERIFIED=candidate roles=$scene_roles" "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,180 roles=$scene_roles" "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_CANDIDATE=$trial_wire" "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_CONFIRMATION_STARTED seconds=50' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_REQUESTED=/ {sub(/^.*REQUESTED=/,""); request[++requested]=$0}
        /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_ACCEPTED=/ {sub(/^.*ACCEPTED=/,""); accepted[++seen]=$0}
        END {if(requested!=2||seen!=2) exit 1; for(i=1;i<=2;i++) if(request[i]!=accepted[i]||(i>1&&request[i]==request[i-1])) exit 1}
      ' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 / {a=NR}
        /^MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_CANDIDATE=/ {b=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 / {c=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=4 / {d=NR}
        /^MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=/ || /^MELANIA_QEMU_PACKAGED_ORIENTATION_KEEP_PAST_DEADLINE=/ {e=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=5 / {f=NR}
        END {exit !(a&&a<b&&b<c&&c<d&&d<e&&e<f)}
      ' "$work/client.log" &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == 5 ]] &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_BRIDGE_VERIFIED=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_CONFIRMED=120,180' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_VIEWPORT=1963x800' "$work/render.log" &&
      grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=3 connector=[0-9]+ scale120=120$' "$work/render.log" &&
      grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=4 connector=[0-9]+ scale120=180$' "$work/render.log" ||
        fail packaged_installed_orientation_not_verified
      if [[ "$scale_decision" == keep ]]; then
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_KEEP_ACCEPTED generation=9223372036854775810' "$work/render.log" &&
        awk '/^MELANIA_NATIVE_INSTALLED_SCALE_KEEP_SETTLED generation=9223372036854775810 elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log" &&
        grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
        awk '/^MELANIA_QEMU_PACKAGED_ORIENTATION_KEEP_PAST_DEADLINE=270 raw=1024x768 scale120=180 elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=52000) good++} END {exit !(good==1)}' "$work/client.log" &&
        grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_KEPT=120,180 roles=$scene_roles" "$work/render.log" &&
        ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_(EXPIRED_RESTORED|REVERTED) elapsed_ms=' "$work/render.log" &&
        ! grep -q '^MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=' "$work/client.log" ||
          fail packaged_orientation_keep_not_verified
      else
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=1963x800' "$work/render.log" &&
        grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_BRIDGE_VERIFIED=restored roles=$scene_roles" "$work/render.log" &&
        grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,180 roles=$scene_roles" "$work/render.log" &&
        grep -Fxq "MELANIA_QEMU_PACKAGED_ORIENTATION_WIRE_ROUNDTRIP=$restored_wire" "$work/client.log" ||
          fail packaged_orientation_restoration_not_verified
        if [[ "$scale_decision" == revert ]]; then
          grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REVERT_ACCEPTED generation=9223372036854775810' "$work/render.log" &&
          { if [[ "$gui_decision" == no ]]; then
              grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log";
            else grep -Fxq 'MELANIA_SETTINGS_PACKAGED_GUI_REVERT_CLICKED=true' "$work/render.log"; fi; } &&
          awk '/^MELANIA_NATIVE_INSTALLED_SCALE_REVERTED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_orientation_early_revert_not_verified
        else
          ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_(REVERT|KEEP)_ACCEPTED ' "$work/render.log" &&
          awk '/^MELANIA_NATIVE_INSTALLED_SCALE_EXPIRED_RESTORED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=50000 && $0+0<=65000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_orientation_expiry_not_verified
        fi
      fi
      if [[ "$orientation_trial" == primary90-revert ]]; then
        # Both anchored original shell layers must independently supply
        # the new extent and real ordinary KMS receipt on each transition.
        awk '
          /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=/ {
            key=$2 SUBSEP $3; if (++config[key]!=1) bad=1; serial[key]=$4; size[key]=$5 SUBSEP $6;
          }
          /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=/ {
            key=$2 SUBSEP $3;
            if (++receipt[key]!=1 || serial[key]!=$4 || size[key]!=$5 SUBSEP $6) bad=1;
            sequence=$7; sub(/^sequence=/,"",sequence); seq[key]=sequence;
          }
          /^MELANIA_NATIVE_RETAINED_(PANEL|DESKTOP)_KMS_ACK=/ {
            sequence=$1; sub(/^.*=/,"",sequence); ordinary[$3 SUBSEP sequence]++;
          }
          END {
            for (g=0;g<2;g++) for (s=1;s<=2;s++) {
              gen=(g?"generation=9223372036854775811":"generation=9223372036854775810");
              key=gen SUBSEP ("slot=" s);
              expected=(g?"width=1280":"width=800") SUBSEP (s==1?"height=60":(g?"height=800":"height=1280"));
              if(config[key]!=1 || receipt[key]!=1 || size[key]!=expected ||
                  ordinary[("slot=" s) SUBSEP seq[key]]!=1) bad=1;
            }
            exit !!bad;
          }
        ' "$work/render.log" &&
        awk '
          /^MELANIA_QEMU_PACKAGED_PRIMARY_LAYER_SETTLED_BEFORE_FRAME3 elapsed_ms=/ {
            if (++settled!=1 || frame3) bad=1;
            split($2,e,"="); split($3,r,"=");
            if (e[2] !~ /^[0-9]+$/ || e[2]+0>=16000 ||
                r[2] !~ /^[0-9]+$/ || r[2]+0<1 || r[2]+0>50000) bad=1;
          }
          /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 window=A$/ {
            if (++frame3!=1 || settled!=1) bad=1;
          }
          END {if (settled!=1 || frame3!=1) bad=1; exit !!bad}
        ' "$work/client.log" || fail packaged_primary_orientation_shell_reflow_not_verified
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_PRIMARY_ORIENTATION_LAYER_REFLOW_VERIFIED=true' >> "$work/render.log"
      else
        ! grep -q '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=' "$work/render.log" ||
          fail packaged_secondary_orientation_changed_primary_layer
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_ORIENTATION_PASS=true' >> "$work/render.log"
    elif [[ "$resolution_trial" == right-resolution-reject-retry ]]; then
      first="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED //p' "$work/render.log" | sed -n '1p')"
      second="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED //p' "$work/render.log" | sed -n '2p')"
      target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
      chosen="$(sed -n "s/^MELANIA_QEMU_PACKAGED_RESOLUTION_SELECTION_ACCEPTED $second width=\([0-9][0-9]*\) height=\([0-9][0-9]*\) refresh_millihz=\([0-9][0-9]*\)$/\1 \2 \3/p" "$work/client.log")"
      read -r raw_w raw_h raw_rate <<< "$chosen"
      [[ "$target_connector" =~ ^[1-9][0-9]*$ &&
         "$first" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ mode=[0-9]+$ &&
         "$second" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ mode=[0-9]+$ &&
         "$raw_w" =~ ^[1-9][0-9]*$ && "$raw_h" =~ ^[1-9][0-9]*$ && "$raw_rate" =~ ^[1-9][0-9]*$ &&
         "$raw_w"x"$raw_h" != 1024x768 &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED ' "$work/render.log")" == 2 ]] &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_RESOLUTION_REJECTION_SELECTED $first" "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_RESOLUTION_REJECTED_BEFORE_WRITE generation=9223372036854775810 reason=resolution retained and trial swapchains exceed allocation budget' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_RESOLUTION_REJECTION_VERIFIED=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_RESOLUTION_REJECTION_WIRE_UNCHANGED=1024x768@74993' "$work/client.log" &&
      ! grep -Eq '^MELANIA_NATIVE_INSTALLED_RESOLUTION_(KMS|REPAINT_KMS|DISPATCH_ADOPTED) generation=922337203685477581[01] ' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=/ {if (++m[$2 SUBSEP $4]>1) bad=1; n[$2]++}
        /^MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS generation=/ {
          if (!m[$2 SUBSEP $4] || ++f[$2 SUBSEP $4]>1) bad=1;
          p[$2]++;
        }
        END {exit !(n["generation=9223372036854775812"]==2 && n["generation=9223372036854775813"]==2 &&
          p["generation=9223372036854775812"]==2 && p["generation=9223372036854775813"]==2 && !bad)}
      ' "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_CANDIDATE=${raw_w}x${raw_h}@${raw_rate} scale120=180" "$work/client.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=1024x768@74993,${raw_w}x${raw_h}@${raw_rate},1024x768@74993 scale120=180" "$work/client.log" &&
      grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775812 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
      awk '
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 / {a=NR}
        /^MELANIA_QEMU_PACKAGED_RESOLUTION_REJECTION_WIRE_UNCHANGED=/ {b=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 / {c=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=6 / {d=NR}
        /^MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_CANDIDATE=/ {e=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=7 / {f=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=8 / {g=NR}
        /^MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=/ {h=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=9 / {i=NR}
        END {exit !(a&&a<b&&b<c&&c<d&&d<e&&e<f&&f<g&&g<h&&h<i)}
      ' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" ||
        fail packaged_resolution_rejection_retry_not_verified
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_RESOLUTION_REJECTION_RETRY_PASS=true' >> "$work/render.log"
    elif [[ "$resolution_trial" != no ]]; then
      selected="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED //p' "$work/render.log")"
      target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
      target_crtc="$(sed -n "s/^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=9223372036854775808 connector=$target_connector crtc=\([0-9][0-9]*\) fb=[0-9][0-9]*$/\1/p" "$work/render.log")"
      if [[ "$gui_decision" != no ]]; then
        grep -Fxq 'MELANIA_QEMU_DM_PACKAGED_GUI_WIDGETS_VERIFIED=true' "$work/render.log" ||
          fail packaged_resolution_gui_widget_receipt_missing
        chosen="$(sed -n 's/^MELANIA_SETTINGS_PACKAGED_GUI_RESOLUTION_CHOICE=\([0-9][0-9]*\)x\([0-9][0-9]*\)@\([0-9][0-9]*\)$/\1 \2 \3/p' "$work/settings.log" | tail -n 1)"
      else
      chosen="$(sed -n "s/^MELANIA_QEMU_PACKAGED_RESOLUTION_SELECTION_ACCEPTED $selected width=\([0-9][0-9]*\) height=\([0-9][0-9]*\) refresh_millihz=\([0-9][0-9]*\)$/\1 \2 \3/p" "$work/client.log")"
      fi
      read -r raw_w raw_h raw_rate <<< "$chosen"
      [[ "$target_connector" =~ ^[1-9][0-9]*$ && "$target_crtc" =~ ^[1-9][0-9]*$ &&
         "$selected" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ mode=[0-9]+$ &&
         "$raw_w" =~ ^[1-9][0-9]*$ && "$raw_h" =~ ^[1-9][0-9]*$ && "$raw_rate" =~ ^[1-9][0-9]*$ &&
         "$raw_w"x"$raw_h" != 1024x768 &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_RESOLUTION_SELECTED ' "$work/render.log")" == 1 ]] ||
         fail packaged_resolution_selection_not_verified
      expected_width=$((1280+(raw_w*120+179)/180))
      expected_height=$(((raw_h*120+179)/180))
      ((expected_height>=800)) || expected_height=800
      awk -v target="crtc=$target_crtc" -v decision="$scale_decision" '
        /^MELANIA_NATIVE_INSTALLED_RESOLUTION_KMS generation=/ {
          if ($4 !~ /^crtc=[0-9]+$/ || $5 !~ /^sequence=[0-9]+$/ || ++m[$2 SUBSEP $4]>1) bad=1;
          if($2=="generation=9223372036854775810" && $3=="restored=false") a++;
          else if($2=="generation=9223372036854775811" && $3=="restored=true") b++;
          else bad=1;
        }
        /^MELANIA_NATIVE_INSTALLED_RESOLUTION_REPAINT_KMS generation=/ {
          if (!m[$2 SUBSEP $4] || ++f[$2 SUBSEP $4]>1 || ++c[$2 SUBSEP $3]>1 || $5 !~ /^fb=[0-9]+$/) bad=1;
          if($2=="generation=9223372036854775810") ca++;
          else if($2=="generation=9223372036854775811") cb++;
          else bad=1;
        }
        END {n=(decision=="keep"?0:2); exit !(a==2 && b==n && ca==2 && cb==n &&
          m["generation=9223372036854775810" SUBSEP target]==1 &&
          m["generation=9223372036854775811" SUBSEP target]==n/2 && !bad)}
      ' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_RESOLUTION_DISPATCH_ADOPTED generation=9223372036854775810 restored=false' "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=${expected_width}x${expected_height}" "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_CANDIDATE=${raw_w}x${raw_h}@${raw_rate} scale120=180" "$work/client.log" &&
      ! grep -q '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 / {a=NR}
        /^MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_CANDIDATE=/ {b=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 / {c=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=4 / {d=NR}
        /^MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=/ || /^MELANIA_QEMU_PACKAGED_RESOLUTION_KEEP_PAST_DEADLINE=/ {e=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=5 / {f=NR}
        END {exit !(a&&a<b&&b<c&&c<d&&d<e&&e<f)}
      ' "$work/client.log" &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == 5 ]] &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true' "$work/client.log" ||
        fail packaged_installed_resolution_not_verified
      if [[ "$scale_decision" == keep ]]; then
        grep -Fxq "MELANIA_NATIVE_INSTALLED_RESOLUTION_KEPT connector=$target_connector width=$raw_w height=$raw_h" "$work/render.log" &&
        grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
        awk -v wanted="MELANIA_QEMU_PACKAGED_RESOLUTION_KEEP_PAST_DEADLINE=${raw_w}x${raw_h}@${raw_rate} scale120=180 elapsed_ms=" '
           index($0,wanted)==1 {sub(/^.*=/,""); if ($0+0>=52000) good++} END {exit !(good==1)}
        ' "$work/client.log" &&
        ! grep -q '^MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=' "$work/client.log" &&
        ! grep -Fq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored' "$work/render.log" ||
          fail packaged_resolution_keep_not_verified
      else
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_RESOLUTION_DISPATCH_ADOPTED generation=9223372036854775811 restored=true' "$work/render.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=1963x800' "$work/render.log" &&
        grep -Fxq "MELANIA_QEMU_PACKAGED_RESOLUTION_WIRE_ROUNDTRIP=1024x768@74993,${raw_w}x${raw_h}@${raw_rate},1024x768@74993 scale120=180" "$work/client.log" ||
          fail packaged_resolution_restoration_not_verified
        if [[ "$scale_decision" == revert ]]; then
          { if [[ "$gui_decision" != no ]]; then
            grep -Fxq 'MELANIA_SETTINGS_PACKAGED_GUI_REVERT_CLICKED=true' "$work/render.log" &&
            ! grep -q '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED ' "$work/client.log";
          else
            grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log";
          fi; } &&
          awk '/^MELANIA_NATIVE_INSTALLED_SCALE_REVERTED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_resolution_manual_revert_not_verified
        else
          ! grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_(REVERT_ACCEPTED|KEEP_SETTLED)' "$work/client.log" &&
          awk '/^MELANIA_NATIVE_INSTALLED_SCALE_EXPIRED_RESTORED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=50000 && $0+0<=65000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_resolution_expiry_not_verified
        fi
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_RESOLUTION_PASS=true' >> "$work/render.log"
    elif [[ "$refresh_trial" != no ]]; then
      selected="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_REFRESH_SELECTED //p' "$work/render.log")"
      target_connector="$(sed -n 's/^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=\([0-9][0-9]*\) size=1024x768 refresh_millihz=74993$/\1/p' "$work/render.log")"
      target_crtc="$(sed -n "s/^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=9223372036854775808 connector=$target_connector crtc=\([0-9][0-9]*\) fb=[0-9][0-9]*$/\1/p" "$work/render.log")"
      selected_rate="$(sed -n "s/^MELANIA_QEMU_PACKAGED_REFRESH_SELECTION_ACCEPTED $selected refresh_millihz=\([0-9][0-9]*\)$/\1/p" "$work/client.log")"
      [[ "$target_connector" =~ ^[1-9][0-9]*$ && "$target_crtc" =~ ^[1-9][0-9]*$ &&
         "$selected" =~ ^revision=[1-9][0-9]*\ connector=$target_connector\ mode=[0-9]+$ &&
         "$selected_rate" =~ ^[1-9][0-9]*$ && "$selected_rate" != 74993 &&
         "$(grep -c '^MELANIA_NATIVE_INSTALLED_REFRESH_SELECTED ' "$work/render.log")" == 1 ]] &&
      awk -v crtc="crtc=$target_crtc" -v decision="$scale_decision" '
        /^MELANIA_NATIVE_INSTALLED_REFRESH_KMS generation=/ {
          if ($4!=crtc || cookies[$5]++ || $6 !~ /^sequence=[0-9]+$/) bad=1;
          if($2=="generation=9223372036854775810" && $3=="restored=false") a++;
          else if($2=="generation=9223372036854775811" && $3=="restored=true") b++;
          else bad=1;
        }
        END {exit !(a==1 && b==(decision=="keep"?0:1) && !bad)}
      ' "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_WAYLAND_PUBLISHED generation=9223372036854775810 restored=false connector=$target_connector refresh_millihz=$selected_rate" "$work/render.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_READY generation=9223372036854775810 connector=$target_connector" "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_REFRESH_WIRE_CANDIDATE=74993,$selected_rate raw=1024x768 scale120=180" "$work/client.log" &&
      ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[01] ' "$work/render.log" &&
      ! grep -q '^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=' "$work/render.log" &&
      awk '
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=2 / {a=NR}
        /^MELANIA_QEMU_PACKAGED_REFRESH_WIRE_CANDIDATE=/ {b=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 / {c=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=4 / {d=NR}
        /^MELANIA_QEMU_PACKAGED_REFRESH_WIRE_ROUNDTRIP=/ || /^MELANIA_QEMU_PACKAGED_REFRESH_KEEP_PAST_DEADLINE=/ {e=NR}
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=5 / {f=NR}
        END {exit !(a&&a<b&&b<c&&c<d&&d<e&&e<f)}
      ' "$work/client.log" &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == 5 ]] &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_BRIDGE_VERIFIED=true' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_CONFIRMED=120,180' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_VIEWPORT=1963x800' "$work/render.log" &&
      grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=3 connector=[0-9]+ scale120=120$' "$work/render.log" &&
      grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=4 connector=[0-9]+ scale120=180$' "$work/render.log" ||
        fail packaged_installed_refresh_not_verified
      if [[ "$scale_decision" == keep ]]; then
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_REFRESH_SETTLED generation=9223372036854775810 restored=false' "$work/render.log" &&
        grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_CONSOLE_WITNESS connector=$target_connector" "$work/render.log" &&
        awk '/^MELANIA_NATIVE_INSTALLED_REFRESH_SETTLEMENT_MS generation=9223372036854775810 restored=false elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log" &&
        grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
        awk -v wanted="MELANIA_QEMU_PACKAGED_REFRESH_KEEP_PAST_DEADLINE=$selected_rate raw=1024x768 scale120=180 elapsed_ms=" '
           index($0,wanted)==1 {sub(/^.*=/,""); if ($0+0>=52000) good++} END {exit !(good==1)}
        ' "$work/client.log" &&
        ! grep -q '^MELANIA_QEMU_PACKAGED_REFRESH_WIRE_ROUNDTRIP=' "$work/client.log" ||
          fail packaged_refresh_keep_not_verified
      else
        grep -Fxq "MELANIA_NATIVE_INSTALLED_REFRESH_WAYLAND_PUBLISHED generation=9223372036854775811 restored=true connector=$target_connector refresh_millihz=74993" "$work/render.log" &&
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_REFRESH_SETTLED generation=9223372036854775811 restored=true' "$work/render.log" &&
        grep -Fxq "MELANIA_QEMU_PACKAGED_REFRESH_WIRE_ROUNDTRIP=74993,$selected_rate,74993 raw=1024x768 scale120=180" "$work/client.log" ||
          fail packaged_refresh_restoration_not_verified
        if [[ "$scale_decision" == revert ]]; then
          grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
          awk '/^MELANIA_NATIVE_INSTALLED_REFRESH_SETTLEMENT_MS generation=9223372036854775811 restored=true elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_refresh_manual_revert_not_verified
        else
          ! grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_(REVERT_ACCEPTED|KEEP_SETTLED)' "$work/client.log" &&
          awk '/^MELANIA_NATIVE_INSTALLED_REFRESH_SETTLEMENT_MS generation=9223372036854775811 restored=true elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=50000 && $0+0<=65000) good++} END {exit !(good==1)}' "$work/render.log" ||
            fail packaged_refresh_expiry_not_verified
        fi
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_REFRESH_PASS=true' >> "$work/render.log"
    else
    selected="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED //p' "$work/render.log" | sed -n '1p')"
    [[ "$(grep -c '^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED ' "$work/render.log")" == "$(if [[ "$repeat_scale" == yes ]]; then echo 2; else echo 1; fi)" ]] || fail unexpected_scale_selection_count
    [[ "$selected" =~ ^revision=[1-9][0-9]*\ connector=[1-9][0-9]*\ scale120=${trial_scale}$ ]] &&
    { if [[ "$gui_decision" != no ]]; then
        grep -Fxq 'MELANIA_QEMU_DM_PACKAGED_GUI_WIDGETS_VERIFIED=true' "$work/render.log";
      else
        [[ "$(grep -Fxc "MELANIA_QEMU_PACKAGED_SCALE_SELECTION_ACCEPTED $selected" "$work/client.log")" == 1 ]];
      fi; } &&
    grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_BRIDGE_VERIFIED=candidate roles=$scene_roles" "$work/render.log" &&
    awk -v repeats="$repeat_scale" '
      /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_REQUESTED=/ {sub(/^.*REQUESTED=/,""); request[++requested]=$0}
      /^MELANIA_NATIVE_INSTALLED_SCALE_BOUNDARY_ACCEPTED=/ {sub(/^.*ACCEPTED=/,""); accepted[++seen]=$0}
      END {n=(repeats=="yes"?4:2); if(requested!=n||seen!=n) exit 1; for(i=1;i<=n;i++) if(request[i]!=accepted[i]||(i>1&&request[i]==request[i-1])) exit 1}
    ' "$work/render.log" &&
    grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=${trial_width}x$trial_height" "$work/render.log" &&
    grep -Fxq "MELANIA_QEMU_PACKAGED_SCALE_WIRE_CANDIDATE=$wire_prefix,$trial_scale" "$work/client.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_CONFIRMATION_STARTED seconds=50' "$work/render.log" &&
    grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=$scene_candidate roles=$scene_roles" "$work/render.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_CANDIDATE=120,150 crtcs=2' "$work/render.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_RESTORED=120,180 crtcs=2' "$work/render.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_BRIDGE_VERIFIED=true' "$work/render.log" &&
    grep -Fxq 'MELANIA_QEMU_DIRECT_SHM_TWO_OUTPUT_ENTERS_BEFORE_CALLBACKS=true' "$work/client.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_CONFIRMED=120,180' "$work/render.log" &&
    grep -Fxq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_BOOT_VIEWPORT=1963x800' "$work/render.log" &&
    grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=3 connector=[0-9]+ scale120=120$' "$work/render.log" &&
    grep -Eq '^MELANIA_NATIVE_DIRECT_SHM_OUTPUT_ENTER slot=4 connector=[0-9]+ scale120=180$' "$work/render.log" ||
      fail packaged_mixed_scale_not_verified
    if [[ "$scale_decision" == keep ]]; then
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_KEEP_ACCEPTED generation=9223372036854775810' "$work/render.log" &&
      awk '/^MELANIA_NATIVE_INSTALLED_SCALE_KEEP_SETTLED generation=9223372036854775810 elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); elapsed=$0+0; if (elapsed>0 && elapsed<50000) good++} END {exit !(good==1)}' "$work/render.log" &&
      grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_KEEP_SETTLED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log" &&
      awk '/^MELANIA_QEMU_PACKAGED_SCALE_KEEP_PAST_DEADLINE elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>=52000) good++} END {exit !(good==1)}' "$work/client.log" &&
      { if [[ "$repeat_keep" == yes ]]; then
          ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SCALE_EXPIRED_RESTORED elapsed_ms=' "$work/render.log" &&
          awk '/^MELANIA_NATIVE_INSTALLED_SCALE_REVERTED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); if ($0+0>0 && $0+0<50000) good++} END {exit !(good==1)}' "$work/render.log";
        else ! grep -Eq 'MELANIA_NATIVE_INSTALLED_SCALE_(EXPIRED_RESTORED|REVERTED) elapsed_ms=' "$work/render.log"; fi; } &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_KEPT=$scene_candidate roles=$scene_roles" "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=$scene_candidate" "$work/client.log" &&
      [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=$trial_raster" "$work/render.log")" == "$(if [[ "$repeat_keep" == yes ]]; then echo 4; else echo 5; fi)" ]] &&
      { if [[ "$primary_scale" == yes ]]; then
          [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == 5 ]] &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_PRIMARY_KEPT_SEAM=1024' "$work/client.log";
        else ! grep -Fq 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log"; fi; } ||
        fail packaged_mixed_scale_keep_not_verified
    else
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_BRIDGE_VERIFIED=restored roles=$scene_roles" "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=1963x800' "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_SCALE_WIRE_ROUNDTRIP=$wire_prefix,$trial_scale,$wire_prefix" "$work/client.log" &&
      grep -Fxq "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,180 roles=$scene_roles" "$work/render.log" &&
      grep -Fxq 'MELANIA_QEMU_NATIVE_XDG_SHM_MULTIHEAD_SCALES=120,180' "$work/client.log" &&
      [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=$trial_raster" "$work/render.log")" == 1 ]] &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=540x336' "$work/render.log")" == "$(if [[ "$primary_scale" == yes ]]; then echo 5; elif [[ "$repeat_scale" == yes ]]; then echo 3; else echo 4; fi)" ]] ||
        fail packaged_mixed_scale_restoration_not_verified
      if [[ "$scale_decision" == revert ]]; then
        grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REVERT_ACCEPTED generation=9223372036854775810' "$work/render.log" &&
        { if [[ "$gui_decision" != no ]]; then
            grep -Fxq 'MELANIA_QEMU_DM_PACKAGED_GUI_WIDGETS_VERIFIED=true' "$work/render.log";
          else
            grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775810 remaining_ms=[1-9][0-9]*$' "$work/client.log";
          fi; } &&
        grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_SETTLED=true' "$work/client.log" &&
        awk -v repeats="$repeat_scale" '/^MELANIA_NATIVE_INSTALLED_SCALE_REVERTED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); elapsed=$0+0; if (elapsed>0 && elapsed<50000) good++} END {exit !(good==(repeats=="yes"?2:1))}' "$work/render.log" ||
          fail packaged_mixed_scale_early_revert_not_verified
      else
        awk '/^MELANIA_NATIVE_INSTALLED_SCALE_EXPIRED_RESTORED elapsed_ms=[0-9]+$/ {sub(/^.*=/,""); elapsed=$0+0; if (elapsed>=50000 && elapsed<=65000) good++} END {exit !(good==1)}' "$work/render.log" ||
          fail packaged_mixed_scale_expiry_not_verified
        if [[ "$gui_decision" == expire ]]; then
          grep -Fxq 'MELANIA_QEMU_PACKAGED_GUI_EXPIRE_SETTLED=true' "$work/client.log" ||
            fail packaged_gui_expiry_status_not_settled
        fi
      fi
    fi
    if [[ "$repeat_scale" == yes ]]; then
      # The second real transaction must use a later catalog serial and
      # later actual KMS generations, not replay the first trial receipts.
      second="$(sed -n 's/^MELANIA_NATIVE_INSTALLED_SCALE_SELECTED //p' "$work/render.log" | tail -1)"
      restore_scale=180; restore_width=1963; restore_count=2
      if [[ "$repeat_keep" == yes ]]; then restore_scale=150; restore_width=2100; restore_count=1; fi
      [[ "$second" =~ ^revision=[1-9][0-9]*\ connector=[1-9][0-9]*\ scale120=210$ ]] &&
      [[ "${second%% connector=*}" != "${selected%% connector=*}" ]] &&
      [[ "$(grep -Fxc "MELANIA_QEMU_PACKAGED_SCALE_SELECTION_ACCEPTED $second" "$work/client.log")" == 1 ]] &&
      awk '
        /^MELANIA_NATIVE_INSTALLED_SCALE_REPAINT_KMS generation=922337203685477581[23] connector=[0-9]+ crtc=[0-9]+ fb=[0-9]+$/ {
          if (++conn[$2 SUBSEP $3]>1 || ++crtc[$2 SUBSEP $4]>1) bad=1; total[$2]++;
        }
        END {exit !(total["generation=9223372036854775812"]==2 && total["generation=9223372036854775813"]==2 && !bad)}
      ' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=candidate viewport=1866x800' "$work/render.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_SCENE_CANDIDATE=120,210 roles=4' "$work/render.log" &&
      [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,$restore_scale roles=4" "$work/render.log")" == "$restore_count" ]] &&
      [[ "$(grep -Fxc "MELANIA_NATIVE_INSTALLED_SCALE_WAYLAND_PUBLISHED=restored viewport=${restore_width}x800" "$work/render.log")" == "$restore_count" ]] &&
      [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_MIXED_SCALE_SHM_LOGICAL=360x224 raster=630x392' "$work/render.log")" == 1 ]] &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_REVERT_ACCEPTED generation=9223372036854775812' "$work/render.log" &&
      grep -Fxq "MELANIA_QEMU_PACKAGED_SCALE_WIRE_ROUNDTRIP=$restore_scale,210,$restore_scale" "$work/client.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_STALE_PREVIOUS_TRANSACTION_REJECTED=true' "$work/client.log" &&
      grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_NEXT_GENERATION=9223372036854775814' "$work/render.log" ||
        fail packaged_repeated_scale_not_verified
      if [[ "$repeat_keep" == yes ]]; then
        ! grep -Fxq 'MELANIA_NATIVE_INSTALLED_SCALE_SCENE_RESTORED=120,180 roles=4' "$work/render.log" &&
        grep -Fxq 'MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_SETTLED=true' "$work/client.log" &&
        grep -Eq '^MELANIA_QEMU_PACKAGED_SCALE_IPC_REVERT_ACCEPTED generation=9223372036854775812 remaining_ms=[1-9][0-9]*$' "$work/client.log" || fail packaged_repeated_keep_baseline_not_verified
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SCALE_KEPT_BASELINE_VERIFIED=true' >> "$work/render.log"
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SCALE_REPEAT_VERIFIED=true' >> "$work/render.log"
    fi
    if [[ "$primary_scale" == yes ]]; then
      # Real shell configure identities and subsequent ordinary KMS ACKs
      # must be present for both changed primary layer extents and their
      # restoration. The initial scale repaint itself is not a layer ACK.
      awk -v decision="$scale_decision" '
        /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_CONFIGURE generation=/ {
          key=$2 SUBSEP $3; if (++config[key]!=1) bad=1; serial[key]=$4; size[key]=$5 SUBSEP $6;
        }
        /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=/ {
          key=$2 SUBSEP $3;
          if (++receipt[key]!=1 || serial[key]!=$4 || size[key]!=$5 SUBSEP $6) bad=1;
          sequence=$7; sub(/^sequence=/,"",sequence); seq[key]=sequence;
        }
        /^MELANIA_NATIVE_RETAINED_(PANEL|DESKTOP)_KMS_ACK=/ {
          sequence=$1; sub(/^.*=/,"",sequence); ordinary[$3 SUBSEP sequence]++;
        }
        END {
          for (g=0;g<(decision=="keep"?1:2);g++) for (s=1;s<=2;s++) {
            gen=(g?"generation=9223372036854775811":"generation=9223372036854775810");
            key=gen SUBSEP ("slot=" s);
            expected=(g?"width=1280":"width=1024") SUBSEP (s==1?"height=60":(g?"height=800":"height=640"));
            if (config[key]!=1 || receipt[key]!=1 || size[key]!=expected ||
                ordinary[("slot=" s) SUBSEP seq[key]]!=1) bad=1;
          }
          if (decision=="keep") for(s=1;s<=2;s++){
            key="generation=9223372036854775811" SUBSEP ("slot=" s);
            if(config[key]||receipt[key]) bad=1;
          }
          exit !!bad;
        }
      ' "$work/render.log" &&
      grep -Fxq 'MELANIA_QEMU_PACKAGED_PRIMARY_SEAM=1024' "$work/client.log" &&
      awk '
        /^MELANIA_QEMU_PACKAGED_PRIMARY_LAYER_SETTLED_BEFORE_FRAME3 elapsed_ms=/ {
          if (++settled!=1 || frame3) bad=1;
          split($2,e,"="); split($3,r,"=");
          if (e[2] !~ /^[0-9]+$/ || e[2]+0>=16000 ||
              r[2] !~ /^[0-9]+$/ || r[2]+0<1 || r[2]+0>50000) bad=1;
        }
        /^MELANIA_NATIVE_CONTINUOUS_TWO_WINDOW_ACKED=3 window=A$/ {
          if (++frame3!=1 || settled!=1) bad=1;
        }
        END {if (settled!=1 || frame3!=1) bad=1; exit !!bad}
      ' "$work/client.log" &&
      { if [[ "$scale_decision" == keep ]]; then
          ! grep -Fxq 'MELANIA_QEMU_PACKAGED_PRIMARY_SEAM=1280' "$work/client.log" &&
          grep -Fxq 'MELANIA_QEMU_PACKAGED_PRIMARY_KEPT_SEAM=1024' "$work/client.log";
        else grep -Fxq 'MELANIA_QEMU_PACKAGED_PRIMARY_SEAM=1280' "$work/client.log"; fi; } ||
        fail packaged_primary_layer_reflow_not_verified
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_PRIMARY_LAYER_REFLOW_VERIFIED=true' >> "$work/render.log"
    fi
    fi
    if [[ "$installed_withdrawal" == preview ]]; then
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SCALE_DECISION_PASS=withdrawal' >> "$work/render.log"
    else
      printf 'MELANIA_QEMU_DM_PACKAGED_SCALE_DECISION_PASS=%s\n' "$scale_decision" >> "$work/render.log"
    fi
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_MIXED_SCALE_PASS=true' >> "$work/render.log"
  else
    awk -F= '
      /^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=[1-9][0-9]*$/ {
        if ($2 != ++seen) bad=1
      }
      END {exit !(seen==12 && !bad)}
    ' "$work/client.log" || fail packaged_native_app_missing_ordered_callbacks
  fi
  if [[ "$mixed_scale_preview" != YES_DISPOSABLE_QEMU && "$continuity" != YES_DISPOSABLE_QEMU ]]; then
    grep -Fxq 'MELANIA_QEMU_PACKAGED_APP_INTEGER_SCALE=2' "$work/client.log" &&
    [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_SHM_INTEGER_LOGICAL=360x224 raster=720x448' "$work/render.log")" == 12 ]] ||
      fail packaged_native_app_integer_scale_not_verified
    # Actual monotonic wall-time receipt, not the compositor's synthetic
    # callback timestamp. All twelve must be below the 10s client bound.
    awk '
      /^MELANIA_QEMU_PACKAGED_APP_INTEGER_WALL_MS=[0-9]+ elapsed_ms=[0-9]+$/ {
        split($1,index_parts,"="); split($2,time_parts,"=");
        if (index_parts[2]!=++seen || time_parts[2]>=10000) bad=1
      }
      END {exit !(seen==12 && !bad)}
    ' "$work/client.log" || fail packaged_native_app_integer_per_frame_deadline_not_verified
    # Exactly two allocation slots for the same-size app; every later
    # receipt must recycle one of its own retired renderer textures.
    awk '
      /^MELANIA_NATIVE_INSTALLED_SHM_INTEGER_TEXTURE_UPDATE=[0-9]+ reused=(true|false)$/ {
        seen++; want=(seen<=2?"reused=false":"reused=true"); if ($2!=want) bad=1
      }
      END {exit !(seen==12 && !bad)}
    ' "$work/render.log" || fail packaged_native_app_integer_texture_reuse_not_verified
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_INTEGER_SCALE_PASS=true' >> "$work/render.log"
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_INTEGER_TEXTURE_REUSE_PASS=true' >> "$work/render.log"
  fi
  [[ "$(readlink "/proc/$child/exe")" == "$holder" &&
     "$(readlink "/proc/$panel/exe")" == "$shell_root/melania-panel" &&
     "$(readlink "/proc/$desktop/exe")" == "$shell_root/melania-desktop-surface" ]] ||
    fail packaged_runtime_retired_during_app
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_CALLBACKS=12' >> "$work/render.log"
fi
[[ "$(portal_owner "$gtk_name" "$gtk_exe")" == "$gtk_owner" &&
   "$(portal_owner "$frontend_name" "$frontend_exe")" == "$frontend_owner" &&
   "$(portal_broker_id)" == "$broker_before" ]] ||
  fail packaged_portal_ownership_changed_during_workload
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PORTAL_EXACT_CHILDREN_CONTINUED=true' >> "$work/render.log"
kill -TERM "$child"
wait "$child" || fail packaged_preview_did_not_restore_console
if [[ "$installed_withdrawal" != no ]]; then
  if [[ "$installed_withdrawal" == reconnect ]]; then
    [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_RECONNECT_CONSOLE_COHORT_RESTORED=true' "$work/render.log")" == 1 ]] ||
      fail installed_reconnect_original_two_head_console_not_restored
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_RECONNECT_PASS=true' >> "$work/render.log"
  else
    [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_CONSOLE_SURVIVOR_RESTORED=true' "$work/render.log")" == 1 ]] ||
      fail installed_withdrawal_survivor_console_not_restored
  fi
  if [[ "$installed_withdrawal" == app-race || "$installed_withdrawal" == shell-race ]]; then
    kind=SHELL; [[ "$installed_withdrawal" == shell-race ]] || kind=APP
    if [[ "$kind" == APP ]]; then
      grep -Fxq 'MELANIA_QEMU_PACKAGED_INSTALLED_WITHDRAWAL_APP_CALLBACK_AFTER_WIRE=true' "$work/client.log" ||
        fail installed_withdrawal_app_callback_preceded_survivor_wire
    fi
    # Match the exact genuine old frame, retained and new KMS proof.
    awk -v kind="$kind" '
      $1=="MELANIA_NATIVE_INSTALLED_WITHDRAWAL_" kind "_RACE_HELD" {held=NR; identity=$2 " " $3; h++}
      $1=="MELANIA_NATIVE_INSTALLED_WITHDRAWAL_" kind "_DRAIN_PARKED" {parked=NR; if ($2 " " $3!=identity) bad=1; p++}
      $1=="MELANIA_NATIVE_INSTALLED_WITHDRAWAL_" kind "_DRAIN_RETAINED" {retained=NR; if ($2 " " $3!=identity) bad=1; r++}
      /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_REPAINT / {repaint=NR}
      $1=="MELANIA_NATIVE_INSTALLED_WITHDRAWAL_" kind "_DRAIN_PRESENTED" {presented=NR; if ($2 " " $3!=identity) bad=1; d++}
      END {exit !(h==1 && p==1 && r==1 && d==1 && held<parked && parked<retained && retained<repaint && repaint<presented && !bad)}
    ' "$work/render.log" || fail installed_withdrawal_exact_quarantine_not_proven
  fi
  if [[ "$installed_withdrawal" == primary || "$selected_survivor" == yes ]]; then
    shell_generation=9223372036854775812
    [[ "$selected_survivor" == no ]] || shell_generation=9223372036854775811
    grep -Fq 'MELANIA_NATIVE_LAYER_MONITOR_CHANGE_DELEGATED=true' "$work/render.log" &&
    ! grep -Eq '^MELANIA_NATIVE_INSTALLED_SHELL_OUTPUT_PINNED slot=[12] ' "$work/render.log" &&
    [[ "$(grep -Fxc 'MELANIA_NATIVE_INSTALLED_WITHDRAWAL_GLOBAL_DISABLED=true' "$work/render.log")" == 1 &&
       "$(grep -Ec "^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=$shell_generation slot=1 serial=[1-9][0-9]* width=1024 height=60 sequence=[1-9][0-9]*$" "$work/render.log")" == 1 &&
       "$(grep -Ec "^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=$shell_generation slot=2 serial=[1-9][0-9]* width=1024 height=768 sequence=[1-9][0-9]*$" "$work/render.log")" == 1 ]] ||
      fail installed_primary_withdrawal_automatic_shell_reflow_not_verified
    if [[ "$selected_survivor" == yes ]]; then
      if [[ "$selected_survivor_shell_probe" == yes ]]; then
        awk '
          /^MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_PROBE_WAITING=true$/ {wait=NR; w++}
          /^MELANIA_QEMU_GTK_WITHDRAWAL_REAL_REDRAW_REQUESTED=1$/ {css=NR; c++}
          /^MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_REPAINT_PARKED slot=1$/ {park=NR; p++}
          /^MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_PROBE_PARKED_BEFORE_KMS=true$/ {armed=NR; a++}
          /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_BRIDGE_ADMITTED / {admitted=NR}
          /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_REPAINT / {repaint=NR}
          /^MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET=/ && park && !repaint {bad=1}
          /^MELANIA_NATIVE_INSTALLED_LAYER_REFLOW_KMS_ACK generation=9223372036854775811 slot=1 / {ack=NR; k++}
          END {exit !(w==1 && c==1 && p==1 && a==1 && k==1 &&
            wait<css && css<park && park<armed && armed<admitted && admitted<repaint && repaint<ack && !bad)}
        ' "$work/render.log" || fail selected_survivor_shell_actual_quarantine_not_proven
        printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SELECTED_SURVIVOR_SHELL_QUARANTINE_PASS=true' >> "$work/render.log"
      fi
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_SELECTED_SURVIVOR_WITHDRAWAL_PASS=true' >> "$work/render.log"
    else
      printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_PRIMARY_WITHDRAWAL_PASS=true' >> "$work/render.log"
    fi
  else
    # The managed private library correctly uses automatic output
    # selection. Require exact old panel/desktop slots bound to the
    # KMS-verified surviving connector after withdrawal and reconnect.
    # Retain the old explicit pin evidence for a legacy pinned session.
    awk -v reconnect="$installed_withdrawal" '
      /^MELANIA_NATIVE_RETAINED_(PANEL|DESKTOP)_KMS_ACK=[1-9][0-9]* connector=[1-9][0-9]* slot=[12]$/ {
        if (!initial[$3]) initial[$3]=$2; else if (initial[$3]!=$2) bad=1;
      }
      /^MELANIA_NATIVE_INSTALLED_SHELL_OUTPUT_PINNED slot=[12] connector=[1-9][0-9]*$/ {
        if (++pin[$2]!=1) bad=1; pinned[$2]=$3;
      }
      /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_SURVIVOR_REPAINT / {
        if (++paint!=1) bad=1; survivor=$3; sub(/^survivor=/,"connector=",survivor);
      }
      /^MELANIA_NATIVE_INSTALLED_TOPOLOGY_SHELL_BINDING / {
        phase=$2; slot=$3; key=phase SUBSEP slot;
        if ($4!=survivor || $4!=initial[slot] || ++binding[key]!=1 ||
            $5 !~ /^automatic=(true|false)$/ || !paint) bad=1;
        automatic[slot]=$5;
        if (phase=="phase=withdrawal") withdrawn[slot]=$5;
        else if (phase!="phase=reconnect" || withdrawn[slot]!=$5) bad=1;
      }
      /MELANIA_NATIVE_LAYER_MONITOR_CHANGE_DELEGATED=true/ {delegated++}
      END {
        for (i=1;i<=2;i++) {
          slot="slot=" i;
          if (!initial[slot] || binding["phase=withdrawal" SUBSEP slot]!=1 ||
              (reconnect=="reconnect" && binding["phase=reconnect" SUBSEP slot]!=1)) bad=1;
          if (automatic[slot]=="automatic=true") {
            if (pin[slot] || !delegated) bad=1;
          } else if (pin[slot]!=1 || pinned[slot]!=survivor) bad=1;
        }
        if (automatic["slot=1"]!=automatic["slot=2"]) bad=1;
        exit !(paint==1 && !bad)
      }
    ' "$work/render.log" || fail installed_withdrawal_original_shell_binding_not_verified
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_ORIGINAL_SHELL_BINDINGS_VERIFIED=true' >> "$work/render.log"
  fi
  if [[ "$generic_x11" == yes && "$combined_display_x11" == no ]]; then
    for phase in ORIGINAL CANDIDATE RESTORED WITHDRAWAL RECONNECT; do
      [[ "$(grep -Fxc "MELANIA_QEMU_PACKAGED_GENERIC_X11_${phase}_PAINT=true" "$work/render.log")" == 1 ]] ||
        fail packaged_generic_x11_paint_receipt_missing
    done
    printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_GENERIC_X11_TOPOLOGY_PASS=true' >> "$work/render.log"
  fi
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_INSTALLED_WITHDRAWAL_PASS=true' >> "$work/render.log"
fi
# After reap prove the two original unique connections vanished, independent
# of the compositor receipt. Do not query or replace any new well-known owner.
[[ "$(portal_broker_id)" == "$broker_before" &&
   "$(broker_call NameHasOwner s "$gtk_owner")" == 'b false' &&
   "$(broker_call NameHasOwner s "$frontend_owner")" == 'b false' &&
   "$(broker_call NameHasOwner s "$gtk_owner")" == 'b false' &&
   "$(broker_call NameHasOwner s "$frontend_owner")" == 'b false' &&
   "$(portal_broker_id)" == "$broker_before" ]] ||
  fail packaged_portal_exact_children_not_retired
grep -Fxq 'MELANIA_NATIVE_PORTALS_RETIRED=true' "$work/render.log" &&
  ! grep -Eq '^MELANIA_NATIVE_PORTAL_RETIREMENT_FAILED=|^MELANIA_NATIVE_QA_PORTAL_EARLY_HANDOFF_WRITTEN=' "$work/render.log" ||
  fail packaged_portal_retirement_receipt_missing
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PORTAL_EXACT_CHILDREN_RETIRED=true' >> "$work/render.log"
child=
record_drm_inventory after >> "$work/render.log"
[[ ! -e "$XDG_RUNTIME_DIR/$socket" && ! -e "/proc/$panel" && ! -e "/proc/$desktop" ]] ||
  fail packaged_preview_resources_not_retired
awk -v heads="$expected_outputs" -v single="$single_display" -v gui="$gui_decision" -v appwithdraw="$installed_withdrawal" '
  /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_BOOT_SCANOUT outputs=[1-9][0-9]* verified=[1-9][0-9]*$/ {
    split($2,a,"="); split($3,b,"="); if(a[2]==heads && b[2]==heads) boot=NR; boots++
  }
  /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_MODE connector=[1-9][0-9]* size=[1-9][0-9]*x[1-9][0-9]* refresh_millihz=[1-9][0-9]*$/ {
    if (routes[$2]++) duplicates++; modes++
  }
  /^MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true / {panel=NR; panels++}
  /^MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true / {desktop=NR; desktops++}
  /^MELANIA_QEMU_DM_PACKAGED_APP_START=true$/ {app=NR; starts++}
  /^MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    if (app && !appdone) {
      split($1, v, "=")
      scanouts[v[2],$2,$3]=1
      scanout_epoch[$2]=v[2]; scanout_generation[$2]=$3; scanout_count[$2]++
    }
  }
  /^MELANIA_NATIVE_XDG_SHM_MULTIHEAD_KMS_ACK=[1-9][0-9]* generation=[1-9][0-9]*$/ {
    if (app && !appdone) {
      split($1,seq,"="); split($2,gen,"=")
      rawack_gen[seq[2]]=gen[2]; rawack_count[seq[2]]++; rawack_line[seq[2]]=NR
    }
  }
  /^MELANIA_NATIVE_INSTALLED_WITHDRAWAL_APP_DRAIN_PRESENTED sequence=[1-9][0-9]* slot=[3-9][0-9]*$/ {
    if (app && !appdone) {
      split($2,seq,"="); n=seq[2]; epoch=scanout_epoch[n]; generation=scanout_generation[n]
      if (appwithdraw!="app-race" || ++drained!=1 || scanout_count[n]!=1 ||
          rawack_count[n]!=1 || rawack_line[n]>=NR || generation!=rawack_gen[n] ||
          !scanouts[epoch,n,generation] || seen[epoch,n,generation]++ ||
          (last_epoch==epoch && n+0<=last_seq)) invalid++
      last_epoch=epoch; last_seq=n+0; appframes++
    }
  }
  /^MELANIA_NATIVE_INSTALLED_SHM_KMS_ACK_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    if (app && !appdone) {
      split($1,v,"=")
      if (!scanouts[v[2],$2,$3] || seen[v[2],$2,$3]++ ||
          (last_epoch == v[2] && $2+0<=last_seq)) invalid++
      last_epoch=v[2]; last_seq=$2+0
      appframes++
    }
  }
  /^MELANIA_QEMU_DM_PACKAGED_APP_CALLBACKS=12$/ {appdone=NR; finishes++}
  /^MELANIA_NATIVE_SEAT_DRM_FD_IDENTITY_VERIFIED_POST_ROLLBACK=true$/ {restore=NR}
  /^MELANIA_NATIVE_LIBSEAT_DRM_RELEASED=true$/ {released=NR}
  END {exit !(boots==1 && modes==heads && !duplicates && panels==1 && desktops==1 &&
              boot && boot<panel && panel<desktop && desktop<restore && restore<released &&
              ((heads==1 && single!="yes") || (starts==1 && finishes==1 && desktop<app && app<appdone &&
               appdone<restore && (gui!="no" ? appframes>=13 : appframes==12) &&
               (appwithdraw!="app-race" || drained==1) && !invalid)))}
' "$work/render.log" || fail packaged_preview_missing_ordered_KMS_and_restore
printf 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_OUTPUTS=%s\n' "$expected_outputs"
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_SESSION_PASS=true'
# Existing Greetd fixture requires this to start a fresh Labwc login.
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
