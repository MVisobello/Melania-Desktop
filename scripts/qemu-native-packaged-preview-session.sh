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
  [[ "$expected_outputs" == 2 &&
     "$(stat -c '%u:%a:%F' "$payload/packaged-preview-lock")" == '0:444:regular file' &&
     "$(cat "$payload/packaged-preview-lock")" == ordinary-lock ]] ||
    fail untrusted_packaged_lock_witness
  [[ "$(stat -c '%u:%a' /usr/libexec/melania/pam-verifier)" == 0:755 &&
     "$(stat -c '%u:%a' /etc/pam.d/melania-native-lock)" == 0:644 ]] ||
    fail packaged_lock_support_is_not_installed
  continuity=YES_DISPOSABLE_QEMU
fi
holder=/usr/lib/melania-native-diagnostic/melania-native
shell_root=/usr/lib/melania-desktop-preview/target/debug
[[ "$(stat -c '%u:%a' "$holder")" == 0:755 &&
   -x "$shell_root/melania-panel" && -x "$shell_root/melania-desktop-surface" ]] ||
  fail missing_real_packaged_preview_binaries
child=
shutdown_packaged_child() {
  local code=$?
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
env -i PATH=/usr/bin:/bin TERM="${TERM:-linux}"   HOME="$HOME" USER="$USER" LOGNAME="$LOGNAME"   XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" XDG_SESSION_ID="$XDG_SESSION_ID"   LIBSEAT_BACKEND=logind "$holder" --packaged-session >> "$work/render.log" 2>&1 &
child=$!
end=$((SECONDS+45))
while ((SECONDS < end)); do
  if grep -Fq 'MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log"; then break; fi
  kill -0 "$child" || fail installed_packaged_compositor_exited
  sleep .1
done
if ! grep -Fq 'MELANIA_NATIVE_DESKTOP_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log"; then
  grep -Fq 'MELANIA_NATIVE_SHELL_BOOTSTRAP_FIRST_FRAME=true' "$work/render.log" ||
    fail packaged_panel_first_scanout_timeout
  fail packaged_desktop_first_scanout_timeout
fi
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
if [[ "$continuity" == YES_DISPOSABLE_QEMU ]]; then
  # The root observer checks /proc/exe. Publish only after exec and the
  # installed shell process checks above, never while env is still running.
  printf '%s\n' "$child" > "$work/.ordinary-lock-pid"
  mv -T -- "$work/.ordinary-lock-pid" "$work/ordinary-lock-pid"
fi
if [[ "$expected_outputs" == 2 ]]; then
  # The hash-checked disposable payload is a separate ordinary XDG client.
  # Only the client gets the test opt-in; the compositor stays unchanged.
  [[ -f "$payload/client" && "$(stat -c %a "$payload/client")" == 555 ]] ||
    fail packaged_native_client_wrong_payload
  deadline=$((SECONDS+15))
  until grep -Eq '^MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_KMS_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$' "$work/render.log"; do
    (( SECONDS < deadline )) || fail packaged_x11_window_missing_scanout
    kill -0 "$child" || fail packaged_x11_window_compositor_exited
    sleep .1
  done
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_START=true' >> "$work/render.log"
  client_fixture=()
  client_budget=30s
  if [[ "$continuity" == YES_DISPOSABLE_QEMU ]]; then
    client_fixture=(MELANIA_QEMU_PACKAGED_APP_CONTINUITY=YES_DISPOSABLE_QEMU)
    client_budget=125s
    if [[ -f "$payload/packaged-preview-s3" ]]; then
      client_fixture+=(MELANIA_QEMU_PACKAGED_APP_WAKE_POINTER=YES_DISPOSABLE_QEMU)
    fi
  fi
  timeout --signal=TERM --kill-after=3s "$client_budget" \
    env -i PATH=/usr/bin:/bin HOME="$HOME" XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
    WAYLAND_DISPLAY="$socket" MELANIA_QEMU_CONTINUOUS_CLIENT=YES_QEMU_VM \
    "${client_fixture[@]}" "$payload/client" > "$work/client.log" 2>&1 ||
    fail packaged_native_app_failed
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
  fi
  awk -F= '
    /^MELANIA_NATIVE_CONTINUOUS_CLIENT_ACKED=[1-9][0-9]*$/ {
      if ($2 != ++seen) bad=1
    }
    END {exit !(seen==12 && !bad)}
  ' "$work/client.log" || fail packaged_native_app_missing_ordered_callbacks
  [[ "$(readlink "/proc/$child/exe")" == "$holder" &&
     "$(readlink "/proc/$panel/exe")" == "$shell_root/melania-panel" &&
     "$(readlink "/proc/$desktop/exe")" == "$shell_root/melania-desktop-surface" ]] ||
    fail packaged_runtime_retired_during_app
  grep -Fxq 'MELANIA_INSTALLED_XWAYLAND_QEMU_S3_ORIGINAL_ROLE_PINNED=true' "$work/render.log" ||
    fail packaged_x11_s3_original_role_not_pinned
  grep -Fxq 'MELANIA_INSTALLED_XWAYLAND_QEMU_S3_ORIGINAL_ROLE_RESTORED=true' "$work/render.log" ||
    fail packaged_x11_s3_original_role_not_restored
  printf '%s\n' 'MELANIA_QEMU_DM_PACKAGED_APP_CALLBACKS=12' >> "$work/render.log"
  deadline=$((SECONDS+18))
  until awk '
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_KMS_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
      split($1,v,"=")
      if (!old) old=v[2]
      if (pixels && !clicked && v[2]!=old && scanouts[v[2],$2,$3]) fresh_seq=$2
      if (amber && fresh_seq && v[2]!=old && $2+0>fresh_seq+0 && scanouts[v[2],$2,$3]) click_scanout=1
    }
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_S3_ORIGINAL_ROLE_RESTORED=true$/ {restored=NR}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_REQUESTED=true$/ {if(restored) request=NR}
    /^MELANIA_NATIVE_INSTALLED_SHM_SCANOUT_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
      split($1,v,"="); if(request) scanouts[v[2],$2,$3]=1
    }
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_PAINT_PIXELS_MATCH=true$/ {if(request) pixels=1}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_CLIENT_PASS=true$/ {if(request) client=1}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_X11_CLICK_RECEIVED=true$/ {if(client && fresh_seq) clicked=1}
    /^MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_CLICK_PIXELS_MATCH=true$/ {if(clicked) amber=1}
    END {exit !(old && request && fresh_seq && client && clicked && amber && click_scanout)}
  ' "$work/render.log"; do
    (( SECONDS < deadline )) || fail packaged_original_x11_missing_repaint_or_click_scanout
    kill -0 "$child" || fail packaged_x11_redraw_compositor_exited
    sleep .1
  done
  printf '%s\n' 'MELANIA_INSTALLED_XWAYLAND_QEMU_POST_S3_REDRAW_AND_CLICK_SCANOUT_PASS=true' >> "$work/render.log"
  deadline=$((SECONDS+8))
  until grep -Fxq 'MELANIA_INSTALLED_XWAYLAND_QEMU_AUTH_CLIENT_PASS=true' "$work/render.log"; do
    (( SECONDS < deadline )) || fail packaged_xwayland_authorized_client_missing
    kill -0 "$child" || fail packaged_xwayland_compositor_exited
    sleep .1
  done
  grep -Fxq 'MELANIA_INSTALLED_XWAYLAND_QEMU_WM_READY=true' "$work/render.log" ||
    fail packaged_xwayland_wm_not_ready

fi
kill -TERM "$child"
wait "$child" || fail packaged_preview_did_not_restore_console
child=
record_drm_inventory after >> "$work/render.log"
[[ ! -e "$XDG_RUNTIME_DIR/$socket" && ! -e "/proc/$panel" && ! -e "/proc/$desktop" ]] ||
  fail packaged_preview_resources_not_retired
awk -v heads="$expected_outputs" '
  /^MELANIA_INSTALLED_XWAYLAND_QEMU_SHELL_READY_FOR_WINDOW=true$/ {shellready=NR; shellready_count++}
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
    split($1,v,"=")
    scanouts[v[2],$2,$3]=1
  }
  /^MELANIA_INSTALLED_XWAYLAND_QEMU_WINDOW_KMS_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    split($1,v,"=")
    if (!scanouts[v[2],$2,$3]) invalid++
    if (!app) xwindow=NR
  }
  /^MELANIA_INSTALLED_XWAYLAND_QEMU_COEXISTING_WAYLAND_TICKET=[1-9][0-9]* [1-9][0-9]* [1-9][0-9]*$/ {
    split($1,v,"=")
    if (app && !appdone && seen[v[2],$2,$3]==1) coexist++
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
              (heads==1 || (starts==1 && finishes==1 && desktop<app && app<appdone &&
               appdone<restore && shellready_count==1 && desktop<shellready && shellready<xwindow && xwindow<app && coexist>=1 && appframes==12 && !invalid)))}
' "$work/render.log" || fail packaged_preview_missing_ordered_KMS_and_restore
printf 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_OUTPUTS=%s\n' "$expected_outputs"
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_PACKAGED_PREVIEW_SESSION_PASS=true'
# Existing Greetd fixture requires this to start a fresh Labwc login.
printf '%s\n' 'MELANIA_QEMU_DM_NATIVE_CLIENT_AND_RELEASE=true'
